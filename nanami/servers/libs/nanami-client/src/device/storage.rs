//! Boot storage selection shared by all block drivers.
use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};
use a9n_abi::CapabilityDescriptor;
use nanami_uapi::device::*;

/// Report 0/1 roots, or 2 for ambiguity/failed discovery. A zero-root driver
/// does not wait and may report again when its storage inventory changes. A
/// candidate waits for every boot-selected driver before publishing block-device.
/// Selection (including ambiguity) is final; late media never replaces a root.
/// Slots 28/29 are reserved by participating drivers for manager/timer IPC.
/// For repeated reports, use `select_storage_root_on_port` with an existing
/// connection instead of trying to populate slot 28 again.
pub fn select_storage_root(roots: Word) -> Result<bool, RequestError> {
    nanami_runtime::connect_service_by_name(DEVICE_MANAGER_SERVICE, 28)?;
    let manager = nanami_runtime::ipc::process_slot_descriptor(28);
    select_storage_root_on_port(manager, roots)
}

/// Reuse an existing manager connection for change-driven storage discovery.
/// Like `select_storage_root`, reserves slot 29 for a candidate's timer waits.
pub fn select_storage_root_on_port(
    manager: CapabilityDescriptor,
    roots: Word,
) -> Result<bool, RequestError> {
    let mut timer = None;
    let mut waits = 0;
    loop {
        let (status, decision, _) = call_port(
            manager,
            DEVICE_MANAGER_REQUEST_STORAGE_PROBE,
            roots,
            0,
            0,
            0,
            2,
        )?;
        if status != OS_RESPONSE_OK {
            return Err(RequestError::Status(status));
        }
        match decision {
            STORAGE_SELECTED => return Ok(true),
            STORAGE_NOT_SELECTED => return Ok(false),
            STORAGE_AMBIGUOUS => return Err(RequestError::Protocol),
            STORAGE_PENDING if roots != 1 => return Ok(false),
            STORAGE_PENDING => {}
            _ => return Err(RequestError::Protocol),
        }
        if waits >= 300 {
            return Err(RequestError::Transport);
        }
        if timer.is_none() && crate::registry::connect_timer_service(29).is_ok() {
            timer = Some(nanami_runtime::ipc::process_slot_descriptor(29));
        }
        if let Some(timer) = timer {
            crate::timer::timer_service_sleep_milliseconds(timer, 100)?;
            waits += 1;
        } else {
            nanami_runtime::yield_now();
        }
    }
}
