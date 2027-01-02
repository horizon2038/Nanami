//! A sealed task can route faults to a second PCB. Isolated receivers have
//! their own address space and one RX page. UtD receivers use guest mappings.
//! Neither gets the supervisor's stack, heap or management capabilities.
use super::*;
use crate::nanami_core::process::ProcessEntry;
use nun::capability_call::process_control_block::ConfigurationInfo;

const PCB: usize = 23;
const ROOT: usize = 24;
const BUFFER: usize = 25;
const CODE: usize = 26;
const PORT: usize = 27;
const IDLE_SPACE: usize = 28;
const STACK: usize = 29;
// Three single-use page tables in the task's private management root.
// The receiver's capability root holds only its two identified endpoints.
const TABLE_FIRST: usize = 30;
const CODE_TAIL: usize = TABLE_FIRST + 3;
const PRIVATE_LAYOUT: [(usize, Word); 4] = [(CODE, 5), (CODE_TAIL, 5), (BUFFER, 1), (STACK, 3)];
const _: () = assert!(nanami_uapi::os::FAULT_RECEIVER_PRIVATE_WINDOW_BYTES == PRIVATE_LAYOUT.len() * PAGE_SIZE);
const LAYOUT: [(usize, Word); 3] = [(CODE, 5), (BUFFER, 1), (STACK, 3)];
const WINDOW: Word = nanami_uapi::os::FAULT_RECEIVER_WINDOW_BYTES;
const _: () = assert!(WINDOW == LAYOUT.len() * PAGE_SIZE);

fn slot(task: &ProcessEntry, index: usize) -> Word {
    make_child_slot_descriptor(task.root_node, PROCESS_ROOT_RADIX, index)
}

#[derive(Clone, Copy)]
pub(super) enum Receiver {
    Unavailable,
    Quarantined,
    Idle { tail: bool },
    Running { base: Word, pages: usize, pager: Word, isolated: bool, tail: bool },
}

fn route(task: &ProcessEntry, port: usize) -> Result<(), CapabilityError> {
    let config = ConfigurationInfo::new(
        false, false, false, false, true, false, false, false, false, false, false,
    );
    arch::process_control_block::configure(
        task.pcb,
        config,
        0,
        0,
        0,
        0,
        slot(task, port),
        0,
        0,
        0,
        0,
        0,
        false,
    )
}

impl Alpha {
    // A new VM peer can move the source PCB back to its fork home. Require
    // handback first, including when a previous detach failed partway.
    pub(super) fn require_receiver_detached(&self, pid: Word) -> Result<(), CapabilityError> {
        if self.receivers.iter().any(|(owner, state)| {
            *owner == pid && matches!(state, Receiver::Running { .. } | Receiver::Quarantined)
        }) {
            return Err(CapabilityError::IllegalOperation);
        }
        Ok(())
    }

    fn create_receiver(&mut self, task: &ProcessEntry) -> Result<(), CapabilityError> {
        let caller = self
            .processes
            .find_entry_by_pid(task.reaper_pid)
            .filter(|p| !p.exited && p.root_node != 0)
            .ok_or(CapabilityError::PermissionDenied)?;
        let arena = self.process_arena_for_root(task.root_node)?;
        for (index, kind, bits) in [
            (PCB, CapabilityType::ProcessControlBlock, 14),
            (ROOT, CapabilityType::Node, PROCESS_ROOT_RADIX),
            (BUFFER, CapabilityType::Frame, 12),
            (CODE, CapabilityType::Frame, 12),
            (STACK, CapabilityType::Frame, 12),
            (PORT, CapabilityType::IpcPort, 0),
            (IDLE_SPACE, CapabilityType::AddressSpace, 0),
        ] {
            arch::generic::convert(arena, kind, bits, 1, task.root_node, index)?;
        }
        let root = slot(task, ROOT);
        arch::node::copy(root, 1, slot(task, PORT))?;
        arch::ipc_port::identify(slot(task, PORT), task.pid)?;
        arch::node::copy(root, 2, slot(&caller, PROCESS_SLOT_SERVICE_PORT))?;
        let callback = make_child_slot_descriptor(root, PROCESS_ROOT_RADIX, 2);
        arch::ipc_port::identify(callback, task.pid | nanami_uapi::os::FAULT_RECEIVER_BADGE)?;
        arch::node::demote(root, 2, IDENTIFIED_IPC_RIGHTS)?;
        Ok(())
    }

    // IDLE_SPACE is private to the secondary PCB. Its intermediate tables
    // are reclaimed with the per-task arena, never charged to the guest VM
    // or retained in the shared page-table allocator. Only the leaf changes
    // between uses. The base is fixed across re-arms.
    fn prepare_isolated_receiver(&self, task: &ProcessEntry) -> Result<(), CapabilityError> {
        let space = slot(task, IDLE_SPACE);
        let base = nanami_uapi::os::ISOLATED_RECEIVER_ADDRESS;
        let depth = arch::address_space::get_unset_depth(space, base, 12)?;
        if depth > 3 {
            return Err(CapabilityError::InvalidArgument);
        }
        if depth != 0 {
            let arena = self.process_arena_for_root(task.root_node)?;
            for level in (1..=depth).rev() {
                let index = TABLE_FIRST + level - 1;
                arch::generic::convert(arena, CapabilityType::PageTable, level, 1,
                    task.root_node, index)?;
                arch::address_space::map(space, slot(task, index), base,
                    nun::capability_call::address_space::Attribute::ALL)?;
            }
        }
        Ok(())
    }

    pub(super) fn handle_fault_receiver(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<Word, CapabilityError> {
        let pid = request.arg0;
        let task = self
            .processes
            .find_entry_by_pid(pid)
            .filter(|p| {
                p.capabilities_sealed
                    && !p.exited
                    && pid != 0
                    && p.reaper_pid != 0
                    && p.reaper_pid == request.identifier
                    && p.pid != p.reaper_pid
            })
            .ok_or(CapabilityError::PermissionDenied)?;
        let isolated = request.code == nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_ISOLATED;
        let scalar = isolated || request.code == nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR;
        // Keep the IPC buffer private to A9N. A running VM sibling must
        // never be able to modify a receiver's stack or inspect its frame.
        use nanami_uapi::os::{FAULT_RECEIVER_EXTENDED, FAULT_RECEIVER_NO_FPU, FAULT_RECEIVER_PRIVATE_IMAGE_BYTES};
        let extended = request.arg1 & FAULT_RECEIVER_EXTENDED != 0;
        let layout = if scalar { &LAYOUT[..1] } else if extended { &PRIVATE_LAYOUT[..] } else { &LAYOUT[..] };
        let bytes = layout.len() * PAGE_SIZE;
        let check_page = request.code == nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
        let use_fpu = request.arg1 & FAULT_RECEIVER_NO_FPU == 0;
        let base = request.arg1 & !(FAULT_RECEIVER_NO_FPU | FAULT_RECEIVER_EXTENDED);
        let source = request.arg2;
        let direct = request.code == nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_VM;
        let image_size = if extended { FAULT_RECEIVER_PRIVATE_IMAGE_BYTES } else { PAGE_SIZE };
        let len = if check_page || direct { image_size } else { request.arg3 };
        if (extended && (scalar || len != image_size))
            || (scalar && len != PAGE_SIZE)
            || (isolated && (base != nanami_uapi::os::ISOLATED_RECEIVER_ADDRESS || use_fpu))
        {
            return Err(CapabilityError::InvalidArgument);
        }
        if (request.arg1, source, len) == (0, 0, 0) {
            arch::process_control_block::suspend(task.pcb)?;
            self.stop_receiver(&task)?;
            return Ok(0);
        }
        if base == 0
            || base > (1usize << 47) - bytes
            || base % PAGE_SIZE != 0
            || source == 0
            || !(1..=image_size).contains(&len)
            || source.checked_add(len).is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }
        if scalar && !self.processes.vm_users_sealed(pid) {
            return Ok(0);
        }
        if scalar && !isolated {
            // Receiver frames are deliberately absent from the guest RAM
            // index. Siblings reference the same VM through different caps.
            for &(other, state) in &self.receivers {
                if self.processes.memory_owner_pid(other) != task.memory_owner { continue; }
                match state {
                    Receiver::Quarantined => return Ok(0),
                    Receiver::Running { base: start, pages, isolated: false, .. }
                        if start < base + bytes && base < start + pages * PAGE_SIZE =>
                            return Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED),
                    _ => {}
                }
            }
        } else if !scalar && (task.memory_owner != pid || self.processes.has_memory_peers(pid)) {
            return Ok(0);
        }
        // The supervisor checked its VMAs. It cannot see every resident
        // image page, lazy allocation or shared mapping owned by Alpha.
        let vm = self
            .processes
            .vm_space(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if check_page {
            use nanami_uapi::os::{FAULT_RECEIVER_OUTPUT_PAIR, FAULT_RECEIVER_WRITABLE};
            let first = request.arg3 & !(FAULT_RECEIVER_WRITABLE | FAULT_RECEIVER_OUTPUT_PAIR);
            let output = request.arg3 & FAULT_RECEIVER_WRITABLE != 0;
            let pair = request.arg3 & FAULT_RECEIVER_OUTPUT_PAIR != 0;
            let pages = if pair { 2 } else { 1 };
            let required = if output { 2 } else { 1 };
            if first == 0 || first > (1usize << 47) - pages * PAGE_SIZE
                || first % PAGE_SIZE != 0 || (pair && !output)
            {
                return Err(CapabilityError::InvalidArgument);
            }
            // A retained frame can still have no PTE. The receiver cannot
            // service a nested demand fault. Check the current translation
            // before acquiring slots, publishing code or changing routing.
            for index in 0..pages {
                let page = first + index * PAGE_SIZE;
                if vm.mapping_is_uncertain(page)
                    || vm.hardware_permissions(page) & required == 0
                    || (output && (vm.private_page_shared(page) || vm.private_page_cow_write(page)))
                    || vm.find_frame(page).is_none()
                    || vm.has_device_pages(page, page + PAGE_SIZE)
                {
                    return Ok(0);
                }
            }
        }
        let end = base + bytes;
        if !isolated && ((base..end).step_by(PAGE_SIZE).any(|va|
            vm.find_frame(va).is_some() || vm.mapping_is_uncertain(va))
            || vm.has_device_pages(base, end)
            || self.processes.lazy_mapping_overlaps(task.memory_owner, base, end)
            || self
                .processes
                .shared_memory_overlapping_range(task.memory_owner, base, bytes)
                .is_some())
        {
            // No changes have been attempted. Only this response permits
            // the caller to try a different address.
            return Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED);
        }
        let pager = if direct {
            use nanami_uapi::os::{vm_cow_contains, VM_RECEIVER_COW, VM_RECEIVER_SPAN};
            let page = request.arg3;
            if page & VM_RECEIVER_COW != 0 {
                let start = page & !VM_RECEIVER_COW;
                if !vm_cow_contains(page, page) || (start < end && base < start + VM_RECEIVER_SPAN) {
                    return Err(CapabilityError::InvalidArgument);
                }
                if !vm.private_range_shared(start, start + VM_RECEIVER_SPAN) {
                    return Ok(0);
                }
            } else if page == 0 || page % PAGE_SIZE != 0 || page >= 1 << 47
                || (base..end).contains(&page)
            { return Err(CapabilityError::InvalidArgument); }
            page
        } else { 0 };
        #[cfg(feature = "alpha-entry")]
        let endpoint = if direct {
            if self.receivers.iter().any(|(id, state)| *id == pid && !matches!(state, Receiver::Idle { .. })) {
                return Ok(0);
            }
            let Some(endpoint) = self.receiver_pager(&task, pager)? else { return Ok(0); };
            Some(endpoint)
        } else { None };
        let index = self.receivers.iter().position(|(id, _)| *id == pid);
        let first = index.is_none();
        let (index, mut tail) = match index {
            Some(i) => match self.receivers[i].1 {
                Receiver::Running { .. } | Receiver::Quarantined => {
                    return Err(CapabilityError::IllegalOperation);
                }
                Receiver::Unavailable => return Ok(0),
                Receiver::Idle { tail } => (i, tail),
            },
            None => {
                // Partially allocated slots stay owned by this arena until reap.
                self.receivers.push((pid, Receiver::Unavailable));
                if self.create_receiver(&task).is_err() {
                    return Ok(0);
                }
                (self.receivers.len() - 1, false)
            }
        };
        // Allocate the extra frame on the first extended arm only. Scalar
        // peers never pay for it, including in a large thread group.
        if extended && !tail {
            let arena = self.process_arena_for_root(task.root_node)?;
            self.receivers[index].1 = Receiver::Unavailable;
            if arch::generic::convert(arena, CapabilityType::Frame, 12, 1, task.root_node, CODE_TAIL).is_err() {
                return Ok(0);
            }
            tail = true;
            if !first { self.receivers[index].1 = Receiver::Idle { tail }; }
        }
        // Use a single page of scratch. The copy window can change on any
        // source access, so map the destination only after staging each page.
        let mut payload = [0u8; PAGE_SIZE];
        for &(cap, _) in if extended { &PRIVATE_LAYOUT[..] } else { &LAYOUT[..] } {
            if cap == CODE || cap == CODE_TAIL {
                let offset = if cap == CODE { 0 } else { PAGE_SIZE };
                self.copy_process_memory_into(task.reaper_pid, source + offset,
                    &mut payload[..(len - offset).min(PAGE_SIZE)])?;
            }
            let target = self.map_process_copy_frame(pid, slot(&task, cap), None)? as *mut u8;
            unsafe {
                if cap == CODE || cap == CODE_TAIL {
                    ptr::copy_nonoverlapping(payload.as_ptr(), target, PAGE_SIZE);
                } else {
                    ptr::write_bytes(target, 0, PAGE_SIZE);
                }
            }
        }
        let receiver_space = if isolated {
            if self.prepare_isolated_receiver(&task).is_err() {
                // No route change has been attempted. Leave any partial
                // tables in the arena and keep handling faults centrally.
                self.receivers[index].1 = Receiver::Unavailable;
                return Ok(0);
            }
            slot(&task, IDLE_SPACE)
        } else {
            // Table ownership is keyed by descriptor. Always charge the VM
            // owner even when the task using its alias is reaped first.
            let space = self.processes.memory_context(pid)
                .ok_or(CapabilityError::InvalidArgument)?.address_space;
            let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::InvalidArgument)?;
            for va in (base..end).step_by(PAGE_SIZE) {
                if !vm.page_tables_ready(va) {
                    self.memory.ensure_page_tables(space, va, vm)?;
                }
            }
            task.address_space
        };
        // A transport failure may leave a PTE installed. Never reuse the
        // reservation or run either thread on an incomplete installation.
        #[cfg(feature = "alpha-entry")]
        if let Some(endpoint) = endpoint {
            let root = slot(&task, ROOT);
            let port = make_child_slot_descriptor(root, PROCESS_ROOT_RADIX, 3);
            self.receivers[index].1 = Receiver::Quarantined;
            arch::node::copy(root, 3, endpoint)?;
            arch::ipc_port::identify(port, task.pid | nanami_uapi::os::FAULT_RECEIVER_BADGE)?;
            arch::node::demote(root, 3, IDENTIFIED_IPC_RIGHTS)?;
        }
        self.receivers[index].1 = Receiver::Quarantined;
        for (offset, &(cap, rights)) in layout.iter().enumerate() {
            let attr = nun::capability_call::address_space::Attribute::from_bits(rights)
                .ok_or(CapabilityError::InvalidArgument)?;
            arch::address_space::map(receiver_space, slot(&task, cap), base + offset * PAGE_SIZE, attr)?;
        }
        // From here on failure requires a stop or tear-down, never a retry.
        self.receivers[index].1 = Receiver::Running { base, pages: layout.len(), pager, isolated, tail };
        // Reapply affinity and FPU permission on every arm. A reused PCB can
        // run a different image. A failed configure must not route or start.
        let config = ConfigurationInfo::new(
            true, first, first, false, false, true, true, false, true, true, true,
        );
        arch::process_control_block::configure(
            slot(&task, PCB),
            config,
            receiver_space,
            slot(&task, ROOT),
            slot(&task, BUFFER),
            0,
            0,
            base,
            end,
            0,
            4,
            task.affinity,
            use_fpu,
        )?;
        route(&task, PORT)?;
        arch::process_control_block::resume(slot(&task, PCB))?;
        Ok(1)
    }

    // Caller has already stopped the faulting thread. Detach the second PCB
    // before unmapping code, replacing the address space or recycling a frame.
    pub(super) fn stop_receiver(&mut self, task: &ProcessEntry) -> Result<(), CapabilityError> {
        let Some((_, state)) = self.receivers.iter_mut().find(|(id, _)| *id == task.pid) else {
            return Ok(());
        };
        let Receiver::Running { base, pages, pager, isolated, tail } = *state else {
            return Ok(());
        };
        let pcb = slot(task, PCB);
        arch::process_control_block::suspend(pcb)?;
        route(task, PROCESS_SLOT_FAULT_RESOLVER)?;
        let config = ConfigurationInfo::new(
            true, false, false, false, false, false, false, false, false, false, false,
        );
        arch::process_control_block::configure(
            pcb,
            config,
            slot(task, IDLE_SPACE),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            false,
        )?;
        let receiver_space = if isolated { slot(task, IDLE_SPACE) } else { task.address_space };
        let layout = if pages == PRIVATE_LAYOUT.len() { &PRIVATE_LAYOUT[..] } else { &LAYOUT[..pages] };
        for (offset, &(cap, _)) in layout.iter().enumerate().rev() {
            arch::address_space::unmap(receiver_space, slot(task, cap), base + offset * PAGE_SIZE)?;
        }
        if pager != 0 {
            arch::node::remove(slot(task, ROOT), 3)?;
        }
        *state = Receiver::Idle { tail };
        Ok(())
    }
}
