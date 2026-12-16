//! A supervised task may temporarily route faults to a second PCB in its
//! address space. The peer has no management capabilities, no userspace IPC
//! buffer mapping, and no dependency on the supervisor's address space.
use super::*;
use crate::nanami_core::process::ProcessEntry;
use nun::capability_call::process_control_block::ConfigurationInfo;

const PCB: usize = 23;
const ROOT: usize = 24;
const BUFFER: usize = 25;
const CODE: usize = 26;
const PORT: usize = 27;
const IDLE_SPACE: usize = 28;

fn slot(task: &ProcessEntry, index: usize) -> Word {
    make_child_slot_descriptor(task.root_node, PROCESS_ROOT_RADIX, index)
}

#[derive(Clone, Copy)]
pub(super) enum Receiver {
    Unavailable,
    Idle,
    Running(Word),
}

fn route(task: &ProcessEntry, port: usize) -> Result<(), CapabilityError> {
    let config = ConfigurationInfo::new(
        false, false, false, false, true, false, false, false, false, false,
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
    )
}

impl Alpha {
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
        let (base, source, len) = (request.arg1, request.arg2, request.arg3);
        if (base, source, len) == (0, 0, 0) {
            arch::process_control_block::suspend(task.pcb)?;
            self.stop_receiver(&task)?;
            return Ok(0);
        }
        if base == 0
            || base >= 1usize << 47
            || base % PAGE_SIZE != 0
            || source == 0
            || !(1..=512).contains(&len)
            || source.checked_add(len).is_none()
        {
            return Err(CapabilityError::InvalidArgument);
        }
        if task.memory_owner != pid || self.processes.has_memory_peers(pid) {
            return Ok(0);
        }
        // The supervisor checked its VMAs. It cannot see every resident
        // image page, lazy allocation or shared mapping owned by Alpha.
        let vm = self
            .processes
            .vm_space(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        let end = base + PAGE_SIZE;
        if vm.find_frame(base).is_some()
            || vm.mapping_is_uncertain(base)
            || vm.has_device_pages(base, end)
            || self.processes.lazy_mapping_overlaps(pid, base, end)
            || self
                .processes
                .shared_memory_overlapping_range(pid, base, PAGE_SIZE)
                .is_some()
        {
            // No changes have been attempted. Only this response permits
            // the caller to try a different address.
            return Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED);
        }
        let index = self.receivers.iter().position(|(id, _)| *id == pid);
        let first = index.is_none();
        let index = match index {
            Some(i) => match self.receivers[i].1 {
                Receiver::Running(_) => return Err(CapabilityError::IllegalOperation),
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
        let mut payload = [0u8; 512];
        self.copy_process_memory_into(task.reaper_pid, source, &mut payload[..len])?;
        let frame = slot(&task, CODE);
        let target = self.map_process_copy_frame(pid, frame, None)? as *mut u8;
        unsafe {
            ptr::write_bytes(target, 0, PAGE_SIZE);
            ptr::copy_nonoverlapping(payload.as_ptr(), target, len);
        }
        let vm = self
            .processes
            .vm_space_mut(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        self.memory
            .ensure_page_tables(task.address_space, base, vm)?;
        let rx = nun::capability_call::address_space::Attribute::from_bits(5)
            .ok_or(CapabilityError::InvalidArgument)?;
        arch::address_space::map(task.address_space, frame, base, rx)?;
        // From here on failure requires a stop or tear-down, never a retry.
        self.receivers[index].1 = Receiver::Running(base);
        let config = ConfigurationInfo::new(
            true, first, first, false, false, true, true, false, true, true,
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
            base + PAGE_SIZE,
            0,
            4,
            task.affinity,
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
        let Receiver::Running(base) = *state else {
            return Ok(());
        };
        let pcb = slot(task, PCB);
        arch::process_control_block::suspend(pcb)?;
        route(task, PROCESS_SLOT_FAULT_RESOLVER)?;
        let config = ConfigurationInfo::new(
            true, false, false, false, false, false, false, false, false, false,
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
        )?;
        arch::address_space::unmap(task.address_space, slot(task, CODE), base)?;
        *state = Receiver::Idle;
        Ok(())
    }
}
