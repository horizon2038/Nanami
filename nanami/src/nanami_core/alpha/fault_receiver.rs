//! A supervised task may temporarily route faults to a second PCB in its
//! address space. Its IPC frame is read-only in userspace. Neither thread
//! gets the supervisor's stack, heap or management capabilities.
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
    Idle,
    Running { base: Word, pages: usize, pager: Word },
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
        let scalar = request.code == nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR;
        // Keep the IPC buffer private to A9N. A running VM sibling must
        // never be able to modify a receiver's stack or inspect its frame.
        let layout = if scalar { &LAYOUT[..1] } else { &LAYOUT[..] };
        let bytes = layout.len() * PAGE_SIZE;
        let check_page = request.code == nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
        use nanami_uapi::os::FAULT_RECEIVER_NO_FPU;
        let use_fpu = request.arg1 & FAULT_RECEIVER_NO_FPU == 0;
        let base = request.arg1 & !FAULT_RECEIVER_NO_FPU;
        let source = request.arg2;
        let direct = request.code == nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_VM;
        let len = if check_page || direct { PAGE_SIZE } else { request.arg3 };
        if scalar && len != PAGE_SIZE {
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
            || !(1..=PAGE_SIZE).contains(&len)
            || source.checked_add(len).is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }
        if scalar {
            if !self.processes.vm_users_sealed(pid) {
                return Ok(0);
            }
            // Receiver frames are deliberately absent from the guest RAM
            // index. Siblings reference the same VM through different caps.
            for &(other, state) in &self.receivers {
                if self.processes.memory_owner_pid(other) != task.memory_owner { continue; }
                match state {
                    Receiver::Quarantined => return Ok(0),
                    Receiver::Running { base: start, pages, .. }
                        if start < base + bytes && base < start + pages * PAGE_SIZE =>
                            return Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED),
                    _ => {}
                }
            }
        } else if task.memory_owner != pid || self.processes.has_memory_peers(pid) {
            return Ok(0);
        }
        // The supervisor checked its VMAs. It cannot see every resident
        // image page, lazy allocation or shared mapping owned by Alpha.
        let vm = self
            .processes
            .vm_space(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if check_page {
            use nanami_uapi::os::FAULT_RECEIVER_WRITABLE;
            let page = request.arg3 & !FAULT_RECEIVER_WRITABLE;
            let output = request.arg3 & FAULT_RECEIVER_WRITABLE != 0;
            let required = if output { 2 } else { 1 };
            if page == 0 || page >= 1usize << 47 || page % PAGE_SIZE != 0 {
                return Err(CapabilityError::InvalidArgument);
            }
            // A retained frame can still have no PTE. The receiver cannot
            // service a nested demand fault. Check the current translation
            // before acquiring slots, publishing code or changing routing.
            if vm.mapping_is_uncertain(page)
                || vm.hardware_permissions(page) & required == 0
                || (output && (vm.private_page_shared(page) || vm.private_page_cow_write(page)))
                || vm.find_frame(page).is_none()
                || vm.has_device_pages(page, page + PAGE_SIZE)
            {
                return Ok(0);
            }
        }
        let end = base + bytes;
        if (base..end).step_by(PAGE_SIZE).any(|va|
            vm.find_frame(va).is_some() || vm.mapping_is_uncertain(va))
            || vm.has_device_pages(base, end)
            || self.processes.lazy_mapping_overlaps(task.memory_owner, base, end)
            || self
                .processes
                .shared_memory_overlapping_range(task.memory_owner, base, bytes)
                .is_some()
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
            if self.receivers.iter().any(|(id, state)| *id == pid && !matches!(state, Receiver::Idle)) {
                return Ok(0);
            }
            let Some(endpoint) = self.receiver_pager(&task, pager)? else { return Ok(0); };
            Some(endpoint)
        } else { None };
        let index = self.receivers.iter().position(|(id, _)| *id == pid);
        let first = index.is_none();
        let index = match index {
            Some(i) => match self.receivers[i].1 {
                Receiver::Running { .. } | Receiver::Quarantined => {
                    return Err(CapabilityError::IllegalOperation);
                }
                Receiver::Unavailable => return Ok(0),
                Receiver::Idle => i,
            },
            None => {
                // Partially allocated slots stay owned by this arena until reap.
                self.receivers.push((pid, Receiver::Unavailable));
                if self.create_receiver(&task).is_err() {
                    return Ok(0);
                }
                self.receivers.len() - 1
            }
        };
        let mut payload = [0u8; PAGE_SIZE];
        self.copy_process_memory_into(task.reaper_pid, source, &mut payload[..len])?;
        // Reinitialise all three frames before publication. No stale stack or
        // IPC contents cross a handback, even when the PCB itself is reused.
        for (cap, _) in LAYOUT {
            let target = self.map_process_copy_frame(pid, slot(&task, cap), None)? as *mut u8;
            unsafe {
                if cap == CODE {
                    ptr::copy_nonoverlapping(payload.as_ptr(), target, PAGE_SIZE);
                } else {
                    ptr::write_bytes(target, 0, PAGE_SIZE);
                }
            }
        }
        // PageTables::release is keyed by descriptor, even when two
        // descriptors refer to the same address space. A peer may be
        // reaped while the owner still uses this table and its ready hint.
        let space = self.processes.memory_context(pid)
            .ok_or(CapabilityError::InvalidArgument)?.address_space;
        let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::InvalidArgument)?;
        for va in (base..end).step_by(PAGE_SIZE) {
            if !vm.page_tables_ready(va) {
                self.memory.ensure_page_tables(space, va, vm)?;
            }
        }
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
            arch::address_space::map(task.address_space, slot(&task, cap), base + offset * PAGE_SIZE, attr)?;
        }
        // From here on failure requires a stop or tear-down, never a retry.
        self.receivers[index].1 = Receiver::Running { base, pages: layout.len(), pager };
        // Reapply affinity and FPU permission on every arm. A reused PCB can
        // run a different image. A failed configure must not route or start.
        let config = ConfigurationInfo::new(
            true, first, first, false, false, true, true, false, true, true, true,
        );
        arch::process_control_block::configure(
            slot(&task, PCB),
            config,
            task.address_space,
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
        let Receiver::Running { base, pages, pager } = *state else {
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
        for (offset, &(cap, _)) in LAYOUT[..pages].iter().enumerate().rev() {
            arch::address_space::unmap(task.address_space, slot(task, cap), base + offset * PAGE_SIZE)?;
        }
        if pager != 0 {
            arch::node::remove(slot(task, ROOT), 3)?;
        }
        *state = Receiver::Idle;
        Ok(())
    }
}
