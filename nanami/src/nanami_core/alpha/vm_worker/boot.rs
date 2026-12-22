//! Bootstrap APs with private roots, independent page tables and private
//! stacks and IPC buffers. Share only the immutable image and control page.
use super::*;
use crate::nanami_core::vm_space::VmSpace;
use nun::capability_call::process_control_block::ConfigurationInfo;

extern "C" {
    static __alpha_ro: u8;
    static __alpha_rw: u8;
}

impl Alpha {
    pub(in super::super) fn start_vm_workers(&mut self) {
        let cores = self.processes.online_core_count();
        if cores < 2
            || crate::nanami_core::process::SAME_CORE_DIAGNOSTIC
            || option_env!("NANAMI_VM_WORKERS") == Some("0")
        {
            return;
        }
        if let Err(e) = arch::generic::convert(
            self.root.bootstrap_generic,
            CapabilityType::Node,
            BITS,
            1,
            self.root.root_descriptor,
            DIRECTORY,
        ) {
            crate::force_info!("[alpha.vm] directory unavailable {:?}", e);
            return;
        }
        let directory = make_root_slot_descriptor(self.root.root_radix, DIRECTORY);
        for cpu in 1..cores.min(1 << BITS) {
            match self.start_vm_worker(directory, cpu) {
                Ok(worker) => {
                    self.workers.push(worker);
                    crate::force_info!("[alpha.vm] started cpu={}", cpu);
                }
                // Partially created objects are never published or reused.
                Err(e) => crate::force_info!("[alpha.vm] unavailable cpu={} error={:?}", cpu, e),
            }
        }
    }

    fn start_vm_worker(&mut self, directory: Word, cpu: Word) -> Result<Worker, CapabilityError> {
        let generic = self.root.bootstrap_generic;
        arch::generic::convert(generic, CapabilityType::Node, BITS, 1, directory, cpu)?;
        let ctl = child(directory, cpu);
        let root = child(ctl, ROOT);
        for (slot, kind, bits) in [
            (PCB, CapabilityType::ProcessControlBlock, 14),
            (SPACE, CapabilityType::AddressSpace, 0),
            (ROOT, CapabilityType::Node, BITS),
        ] {
            arch::generic::convert(generic, kind, bits, 1, ctl, slot)?;
        }
        arch::generic::convert(generic, CapabilityType::IpcPort, 0, 1, root, PORT)?;
        let space = child(ctl, SPACE);
        let mut vm = VmSpace::new();
        // alpha_launch numbers image frames from VA 0x1000. Only the
        // initial 4 KiB leaves can be shared by slot without decoding a
        // huge leaf. A larger image keeps the ordinary Alpha path.
        let ro = ptr::addr_of!(__alpha_ro) as usize;
        let rw = ptr::addr_of!(__alpha_rw) as usize;
        if rw > 1 << 21 || ro >= rw || (ro | rw) % PAGE_SIZE != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        for (start, end, rights) in [(PAGE_SIZE, ro, 5), (ro, rw, 1)] {
            let attr = Attribute::from_bits(rights).ok_or(CapabilityError::InvalidArgument)?;
            let mut va = start;
            while va < end {
                self.memory.ensure_page_tables(space, va, &mut vm)?;
                let slot = va / PAGE_SIZE - 1;
                let count = ((end - va) / PAGE_SIZE).min(64);
                let node = self.launch_capabilities.frames;
                if count >= 3 {
                    let (status, done) =
                        arch::address_space::map_range(space, va, attr, node, slot, count);
                    status?;
                    if done != count {
                        return Err(CapabilityError::Fatal);
                    }
                    va += count * PAGE_SIZE;
                } else {
                    arch::address_space::map(
                        space,
                        make_child_slot_descriptor(node, 14, slot),
                        va,
                        attr,
                    )?;
                    va += PAGE_SIZE;
                }
            }
        }
        let local = self.launch_capabilities.address_space;
        let shared_va = SHARED_BASE + cpu * PAGE_SIZE;
        let rw = Attribute::READ | Attribute::WRITE;
        for slot in CONTROL..IPC + 1 + STACK_PAGES {
            arch::generic::convert(generic, CapabilityType::Frame, 12, 1, ctl, slot)?;
            let frame = child(ctl, slot);
            let va = if slot == CONTROL {
                shared_va
            } else {
                SHARED_BASE
            };
            self.memory
                .ensure_page_tables(local, va, self.processes.alpha_vm_space_mut())?;
            arch::address_space::map(local, frame, va, rw)?;
            unsafe {
                ptr::write_bytes(va as *mut u8, 0, PAGE_SIZE);
                if slot == CONTROL {
                    (va as *mut Shared).write(Shared::new());
                }
                if slot == IPC {
                    let offset = nun::TLS_BASE_OFFSET as usize * nun::BYTE_BITS;
                    ((va + offset) as *mut usize).write(BUFFER);
                }
            }
            if slot != CONTROL {
                arch::address_space::unmap(local, frame, va)?;
            }
        }
        self.memory.ensure_page_tables(space, STATE, &mut vm)?;
        let count = 2 + STACK_PAGES;
        let (status, done) = arch::address_space::map_range(space, STATE, rw, ctl, CONTROL, count);
        status?;
        if done != count {
            return Err(CapabilityError::Fatal);
        }
        let pcb = child(ctl, PCB);
        let config = ConfigurationInfo::new(
            true, true, true, false, false, true, true, true, true, true, true,
        );
        arch::process_control_block::configure(
            pcb,
            config,
            space,
            root,
            child(ctl, IPC),
            0,
            0,
            super::local::entry as *const () as usize,
            STACK_TOP - 8,
            arch_impl::ipc_buffer_tls_base(BUFFER),
            31,
            cpu,
            true,
        )?;
        arch::process_control_block::resume(pcb)?;
        Ok(Worker {
            cpu,
            root,
            space,
            shared: unsafe { &*(shared_va as *const Shared) },
            frames: [None; PAGES],
            active: None,
            disabled: false,
        })
    }
}
