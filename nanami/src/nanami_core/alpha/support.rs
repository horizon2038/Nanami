use super::*;

// Environment names are 32-byte C strings. Return two words per request,
// preserving the complete field rather than truncating it to one IPC reply.
pub(super) fn encode_info_name_chunk(
    name: &[u8; 32],
    chunk: Word,
) -> Result<(Word, Word), CapabilityError> {
    const WORD_BYTES: usize = core::mem::size_of::<Word>();
    const CHUNK_BYTES: usize = 2 * WORD_BYTES;
    if chunk >= name.len() / CHUNK_BYTES {
        return Err(CapabilityError::InvalidArgument);
    }
    let start = chunk * CHUNK_BYTES;
    let mut first = [0u8; WORD_BYTES];
    let mut second = [0u8; WORD_BYTES];
    first.copy_from_slice(&name[start..start + WORD_BYTES]);
    second.copy_from_slice(&name[start + WORD_BYTES..start + CHUNK_BYTES]);
    Ok((Word::from_le_bytes(first), Word::from_le_bytes(second)))
}

pub(super) fn validate_process_device_slot(slot: usize) -> Result<(), CapabilityError> {
    if slot < PROCESS_DEVICE_SLOT_MIN || slot > PROCESS_DEVICE_SLOT_MAX {
        return Err(CapabilityError::InvalidArgument);
    }
    Ok(())
}

impl Alpha {
    /// Legacy transfers cannot overwrite framework-owned control/event aliases.
    /// Their removal must follow the Session/Binding withdrawal protocol.
    pub(super) fn validate_legacy_destination(
        &self,
        pid: Word,
        slot: Word,
    ) -> Result<(), CapabilityError> {
        validate_process_device_slot(slot)?;
        if slot == nanami_uapi::os::TASK_PCB_DIRECTORY_SLOT
            && self.processes.find_entry_by_pid(pid)
                .is_some_and(|p| p.root_types.has_pcb_directory())
        {
            return Err(CapabilityError::PermissionDenied);
        }
        if self.communication.bindings.owns_process_slot(pid, slot)
            || self.managed_events.owns_process_slot(pid, slot)
            || self
                .service_wake_slots
                .iter()
                .enumerate()
                .any(|(index, wake)| {
                    *wake == Some(slot)
                        && self
                            .communication
                            .bindings
                            .service(nanami_uapi::service::ServiceId(index + 1))
                            .is_ok_and(|service| service.manager == pid)
                })
        {
            return Err(CapabilityError::PermissionDenied);
        }
        Ok(())
    }
}

pub(super) fn validate_process_observer(
    caller_pid: usize,
    target_pid: usize,
    reaper_pid: usize,
) -> Result<(), CapabilityError> {
    if caller_pid == target_pid || reaper_pid == 0 || caller_pid == reaper_pid {
        return Ok(());
    }
    Err(CapabilityError::PermissionDenied)
}

pub(super) fn process_frame_directory_descriptor(
    process_root: CapabilityDescriptor,
) -> CapabilityDescriptor {
    make_child_slot_descriptor(process_root, PROCESS_ROOT_RADIX, PROCESS_SLOT_FRAME_NODE)
}

pub(super) fn process_frame_chunk_descriptor(
    process_root: CapabilityDescriptor,
    chunk_index: usize,
) -> CapabilityDescriptor {
    make_child_slot_descriptor(
        process_frame_directory_descriptor(process_root),
        PROCESS_FRAME_DIRECTORY_RADIX,
        chunk_index,
    )
}

pub(super) fn process_frame_descriptor(
    process_root: CapabilityDescriptor,
    global_slot: usize,
) -> CapabilityDescriptor {
    make_child_slot_descriptor(
        process_frame_chunk_descriptor(process_root, global_slot / PROCESS_FRAME_CHUNK_PAGES),
        PROCESS_FRAME_NODE_RADIX,
        global_slot % PROCESS_FRAME_CHUNK_PAGES,
    )
}

pub(super) fn max_usize(a: usize, b: usize) -> usize {
    if a > b {
        a
    } else {
        b
    }
}

pub(super) fn min_usize(a: usize, b: usize) -> usize {
    if a < b {
        a
    } else {
        b
    }
}

pub(super) fn select_irq_notification_alias_slot(
    ordinal: usize,
    notification_slot: usize,
    interrupt_slot: usize,
) -> usize {
    let mut slot =
        PROCESS_IRQ_NOTIFICATION_ALIAS_MIN + (ordinal % PROCESS_IRQ_NOTIFICATION_ALIAS_COUNT);
    if slot == notification_slot || slot == interrupt_slot {
        slot = PROCESS_IRQ_NOTIFICATION_ALIAS_MIN
            + ((ordinal + 1) % PROCESS_IRQ_NOTIFICATION_ALIAS_COUNT);
    }
    slot
}

pub(super) fn irq_notification_identifier(ordinal: usize) -> Result<usize, CapabilityError> {
    nanami_uapi::os::irq_notification_badge(ordinal).ok_or(CapabilityError::InvalidArgument)
}

pub(super) fn map_request_result_to_status(result: Result<(), CapabilityError>) -> (usize, usize) {
    match result {
        Ok(()) => (OS_RESPONSE_OK, 0),
        Err(CapabilityError::InvalidArgument) => (OS_RESPONSE_INVALID_ARGUMENT, 0),
        Err(CapabilityError::PermissionDenied) => (OS_RESPONSE_PERMISSION_DENIED, 0),
        Err(CapabilityError::InvalidDescriptor) => (OS_RESPONSE_INVALID_DESCRIPTOR, 0),
        Err(CapabilityError::IllegalOperation) => (OS_RESPONSE_ILLEGAL_OPERATION, 0),
        Err(CapabilityError::InvalidDepth) => (OS_RESPONSE_INVALID_ARGUMENT, 0),
        Err(CapabilityError::Fatal) => (OS_RESPONSE_FATAL, 0),
        Err(CapabilityError::DebugUnimplemented) => (OS_RESPONSE_FATAL, 0),
        Err(CapabilityError::TryAgain) => (OS_RESPONSE_INVALID_ARGUMENT, 0),
    }
}

pub(super) fn response_from_status_result(
    result: Result<(), CapabilityError>,
) -> (usize, usize, usize) {
    let (status, detail0) = map_request_result_to_status(result);
    (status, detail0, 0)
}

pub(super) fn response_from_detail_result(
    result: Result<usize, CapabilityError>,
) -> (usize, usize, usize) {
    match result {
        Ok(detail0) => (OS_RESPONSE_OK, detail0, 0),
        Err(error) => response_from_status_result(Err(error)),
    }
}

pub(super) fn response_from_details_result(
    result: Result<(usize, usize), CapabilityError>,
) -> (usize, usize, usize) {
    match result {
        Ok((detail0, detail1)) => (OS_RESPONSE_OK, detail0, detail1),
        Err(error) => response_from_status_result(Err(error)),
    }
}

pub(super) unsafe fn jump_to_relocated_stack(alpha_ptr: *mut Alpha, new_sp: usize) -> ! {
    unsafe { arch_impl::jump_to_relocated_stack(alpha_ptr, new_sp) }
}

#[inline(always)]
pub(super) fn align_down(value: usize, align: usize) -> usize {
    value & !(align - 1)
}

#[inline(always)]
pub(super) fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

pub(super) fn align_up_checked(value: usize, align: usize) -> Option<usize> {
    debug_assert!(align.is_power_of_two());
    value.checked_add(align - 1).map(|v| v & !(align - 1))
}

pub(super) fn create_alpha_os_port(
    root_descriptor: CapabilityDescriptor,
    root_radix: usize,
    bootstrap_generic: CapabilityDescriptor,
) -> Result<CapabilityDescriptor, CapabilityError> {
    info!(
        "convert IpcPort into root slot {:>3}",
        ORIGINAL_OS_PORT_SLOT
    );

    arch::generic::convert(
        bootstrap_generic,
        nun::CapabilityType::IpcPort,
        0,
        1,
        root_descriptor,
        ORIGINAL_OS_PORT_SLOT,
    )?;

    let descriptor = crate::nanami_utils::descriptor::make_root_slot_descriptor(
        root_radix,
        ORIGINAL_OS_PORT_SLOT,
    );
    let _ = arch::ipc_port::identify(descriptor, 0);
    info!(
        "slot {:>3} descriptor={:#018x}",
        ORIGINAL_OS_PORT_SLOT, descriptor
    );
    Ok(descriptor)
}

pub(super) fn pack_framebuffer_color_information(
    red_position: usize,
    red_size: usize,
    green_position: usize,
    green_size: usize,
    blue_position: usize,
    blue_size: usize,
) -> usize {
    (red_position & 0x1f)
        | ((red_size & 0x1f) << 5)
        | ((green_position & 0x1f) << 10)
        | ((green_size & 0x1f) << 15)
        | ((blue_position & 0x1f) << 20)
        | ((blue_size & 0x1f) << 25)
}

pub(super) fn decode_service_name_24(
    arg1: Word,
    arg2: Word,
    arg3: Word,
) -> Option<([u8; 24], usize)> {
    let mut raw = [0u8; 24];
    raw[0..8].copy_from_slice(&arg1.to_le_bytes());
    raw[8..16].copy_from_slice(&arg2.to_le_bytes());
    raw[16..24].copy_from_slice(&arg3.to_le_bytes());

    let mut len = 0usize;
    while len < raw.len() && raw[len] != 0 {
        len += 1;
    }
    if len == 0 {
        return None;
    }
    Some((raw, len))
}

pub(super) struct ControlText {
    raw: [u8; 16],
    len: usize,
}

pub(super) fn decode_control_text(arg0: Word, arg1: Word) -> ControlText {
    let mut raw = [0u8; 16];
    raw[0..8].copy_from_slice(&arg0.to_le_bytes());
    raw[8..16].copy_from_slice(&arg1.to_le_bytes());
    let mut len = 0usize;
    while len < raw.len() && raw[len] != 0 {
        len += 1;
    }
    ControlText { raw, len }
}

pub(super) fn bytes_equal(text: &ControlText, expected: &[u8]) -> bool {
    text.len == expected.len() && &text.raw[..text.len] == expected
}
