//! Under the Desk routes faults into the task's own page table. The
//! receiver may only finish calls whose result is stable until handback.
use crate::state::{FaultRoute as Route, ReplyAction, Runtime};
use nanami_runtime::{ipc::ServiceRequest, Word};

#[cfg(target_arch = "x86_64")]
use super::{arch_syscalls::*, fixed_abi, scheduler::priority_bound};
#[cfg(target_arch = "x86_64")]
#[path = "local_calls.rs"]
mod local;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::super::{
        identity, metadata, private_memory, LinuxFile, LinuxFileKind, VirtualNode, STAT_SIZE, LINUX_FD_CLOEXEC, LINUX_F_GETFD,
    };
    use super::*;
    use core::mem::size_of;
    use nanami_uapi::os::FAULT_RECEIVER_IMAGE_BYTES;

    use crate::UTD_IMAGE as CODE;
    const _: () = assert!(super::super::LINUX_IOV_MAX == local::IOV_MAX);
    const _: () = assert!(STAT_SIZE == local::STAT_WORDS * size_of::<Word>());
    const _: () = assert!(CODE.len() <= local::IMAGE_OFFSET);
    const _: () =
        assert!(local::IMAGE_OFFSET + size_of::<local::Snapshot>() <= FAULT_RECEIVER_IMAGE_BYTES);
    const _: () = assert!(local::GETFD == LINUX_F_GETFD && LINUX_FD_CLOEXEC == 1);

    struct Current<'a> {
        runtime: &'a Runtime,
        pid: Word,
        brk: Word,
        credentials: nanami_client::vfs::PathCredentials,
        files: &'a [LinuxFile],
    }

    impl local::View for Current<'_> {
        fn pid(&self) -> Word {
            self.pid
        }
        fn program_break(&self) -> Word {
            self.brk
        }
        fn credential(&self, number: Word) -> Option<Word> {
            let field = identity::GETTERS.iter().find(|(nr, _)| *nr == number)?.1;
            identity::local(self.credentials, field)
                .or_else(|| self.runtime.identity_cache.cached(self.runtime.posix_port, field))
        }
        fn descriptor(&self, fd: Word) -> Option<local::Descriptor> {
            let file = *self.files.get(fd).filter(|file| file.is_open())?;
            let node = if file.kind == LinuxFileKind::VirtualFile {
                VirtualNode::from_id(file.resource)
            } else {
                None
            };
            let descriptor = local::Descriptor::new(
                file.flags & LINUX_FD_CLOEXEC != 0,
                node.is_some_and(VirtualNode::reads_as_eof),
                node.is_some_and(VirtualNode::discards_writes),
            );
            Some(if node == Some(VirtualNode::DevZero) && self.runtime.posix_shm_size >= local::PAGE {
                descriptor.with_zero_reads()
            } else {
                descriptor
            })
        }
    }

    pub fn observe(
        runtime: &mut Runtime,
        pid: Word,
        route: Route,
        number: Word,
        args: [Word; 6],
        result: isize,
    ) -> Result<(), ()> {
        if CODE.is_empty()
            || crate::common::syscall_profile::ENABLED
            || cfg!(feature = "syscall-scope")
            || runtime.syscall_filters.active(pid)
            || runtime.signals_pending
            || runtime.trace_ever_enabled
            || route == Route::Disabled
        {
            return Ok(());
        }
        let Some(call) =
            local::Call::decode(number, [args[0], args[1], args[2]]).filter(|_| result >= 0)
        else {
            // The original lookup already supplied the route. Only a broken
            // run of eligible calls needs an update to the task record.
            if matches!(route, Route::Counting(_)) {
                runtime.managed_process_mut(pid).ok_or(())?.fault_route = Route::Central;
            }
            return Ok(());
        };
        let Some(task) = runtime.managed_process(pid) else {
            return Ok(());
        };
        // Another task can complete this namespace's ID maps while this
        // thread runs. A local immutable snapshot cannot track such changes.
        if task.rootfs.user_ids.serial != 0
            || task.rootfs.pid_namespace.init != 0
            || task.tgid != pid
            || task.vm_group != pid
            || task.trace_enabled
            || task.diagnostics_enabled
            || task.exited
        {
            return Ok(());
        }
        let current = Current {
            runtime,
            pid,
            brk: task.program_break,
            credentials: task.rootfs.credentials,
            files: &task.files,
        };
        let matches = call.admits(&current, result as Word);
        let mut next = route;
        if !next.observe(matches) || runtime.vm_member_indices(pid).count() != 1 {
            if next != route {
                runtime.managed_process_mut(pid).ok_or(())?.fault_route = next;
            }
            return Ok(());
        }
        // CLONE_FILES is independent of CLONE_VM. An external sharer can
        // replace an FD even while this VM has only one thread.
        let files = if runtime.files_shared_with_live_task(pid) {
            &[][..]
        } else {
            current.files
        };
        let mut state = local::Snapshot::capture(&Current { files, ..current });
        if !call.admits(&state, result as Word) {
            runtime.managed_process_mut(pid).ok_or(())?.fault_route = Route::Central;
            return Ok(());
        }
        if call.writes_memory(result as Word) {
            if let local::Call::Stat(fd) = call {
                let Some(stat) = files.get(fd).copied().and_then(metadata::fixed_descriptor_stat) else {
                    runtime.managed_process_mut(pid).ok_or(())?.fault_route = Route::Central;
                    return Ok(());
                };
                state.set_stat(fd, |words| {
                    // STAT_SIZE is checked above. Encode user ABI fields only.
                    unsafe { stat.write(words.as_mut_ptr() as Word); }
                });
            }
            let output = state.authorize_call(call, [args[0], args[1], args[2]], result as Word);
            if !output.is_some_and(|page| {
                runtime.memory_access_allowed(pid, page, local::PAGE, 2)
                    && runtime.write_window.resident(pid, task.mappings.generation(), page)
            }) {
                runtime.managed_process_mut(pid).ok_or(())?.fault_route = Route::Central;
                return Ok(());
            }
            // Future local writes can target any aligned span of this page.
            private_memory::invalidate_write_origin(runtime, pid);
        } else if let Some(page) = call.input_page() {
            // Only this task can change its VM, and every VM mutation first
            // detaches this receiver. A private RAM alias proves the backing.
            // Alpha checks the actual hardware mapping during installation.
            let generation = task.mappings.generation();
            if !runtime.memory_access_allowed(pid, page, local::PAGE, 1)
                || !(runtime.read_window.resident(pid, generation, page)
                    || runtime.write_window.resident(pid, generation, page))
            {
                runtime.managed_process_mut(pid).ok_or(())?.fault_route = Route::Central;
                return Ok(());
            }
            state.authorize_input(page);
        }
        let installed = install_snapshot(runtime, pid, state)?;
        runtime.managed_process_mut(pid).ok_or(())?.fault_route = if installed {
            Route::Local
        } else {
            Route::Disabled
        };
        Ok(())
    }

    #[inline(never)]
    fn install_snapshot(runtime: &Runtime, pid: Word, state: local::Snapshot) -> Result<bool, ()> {
        let mut image = [0u8; FAULT_RECEIVER_IMAGE_BYTES];
        let page = state.required_page();
        image[..CODE.len()].copy_from_slice(CODE);
        // Snapshot is repr(C), fully initialized and has no padding.
        unsafe {
            image
                .as_mut_ptr()
                .add(local::IMAGE_OFFSET)
                .cast::<local::Snapshot>()
                .write_unaligned(state);
        }
        install(runtime, pid, &image, page)
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::observe;

// Placement hints only. Keep the normal mmap reservation cursor intact.
const PREFERRED: Word = 0x0000_7fff_fe80_0000;
const END: Word = 0x0000_7fff_ff00_0000;

/// The sole guest thread is blocked at installation. Every VM edit, fork,
/// external effect or signal frame first detaches the reservation.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn install(runtime: &Runtime, pid: Word,
    code: &[u8; nanami_uapi::os::FAULT_RECEIVER_IMAGE_BYTES], access: Option<(Word, bool)>,
) -> Result<bool, ()> {
    use super::{address_gap, LINUX_PAGE_SIZE as PAGE};
    use nanami_runtime::FaultReceiverState;
    use nanami_uapi::os::FAULT_RECEIVER_WINDOW_BYTES as WINDOW;
    let mappings = &runtime.managed_process(pid).ok_or(())?.mappings;
    for (mut start, limit) in [
        (PREFERRED, END),
        (
            super::LINUX_VIRTUAL_RESERVATION_BASE,
            super::LINUX_VIRTUAL_RESERVATION_LIMIT,
        ),
    ] {
        // Bound RPCs even when the supervisor cannot see some native mappings.
        for _ in 0..4 {
            let Some(base) = address_gap::private_first_fit_with(
                mappings.iter().map(|m| (m.base, m.size)),
                start,
                WINDOW,
                limit,
                start,
                |hint, align| mappings.indexed_gap(hint, WINDOW, limit, align),
            ) else {
                break;
            };
            let installed = match access {
                Some((page, writable)) => nanami_runtime::request_process_fault_receiver_with_page(
                    pid, base, code, page, writable,
                ),
                None => nanami_runtime::request_process_fault_receiver(pid, Some((base, code))),
            };
            match installed.map_err(|_| ())? {
                FaultReceiverState::Active => return Ok(true),
                FaultReceiverState::Inactive => return Ok(false),
                FaultReceiverState::Occupied => start = base + PAGE,
            }
        }
    }
    Ok(false)
}

pub fn suspend(runtime: &mut Runtime, pid: Word, pcb: Word) -> Result<(), ()> {
    if let Some(task) = runtime.managed_process_mut(pid) {
        if task.fault_route == Route::Local {
            nanami_runtime::request_process_fault_receiver(pid, None).map_err(|_| ())?;
            task.fault_route = Route::Central;
            return Ok(());
        }
    }
    a9n_abi::arch::process_control_block::suspend(pcb).map_err(|_| ())
}

pub fn request(runtime: &mut Runtime, request: ServiceRequest) -> Option<ReplyAction> {
    use nanami_uapi::os::FAULT_RECEIVER_BADGE;
    if request.code != nanami_uapi::os::FAULT_RECEIVER_HAND_BACK
        || request.identifier & FAULT_RECEIVER_BADGE == 0
    {
        return None;
    }
    let pid = request.identifier ^ FAULT_RECEIVER_BADGE;
    let task = runtime.managed_process(pid)?;
    if task.fault_route != Route::Local || task.exited {
        return None;
    }
    let pcb = task.pcb;
    // A9N cancels the guest's unresolved fault and the peer's callback.
    // Only an unhandled invalid kernel call is rewound by suspend. Re-execute
    // it under the original resolver; memory faults already point at the IP.
    if suspend(runtime, pid, pcb).is_err()
        || a9n_abi::arch::process_control_block::resume(pcb).is_err()
    {
        super::signals_runtime::terminate(runtime, pid, 11);
    }
    if option_env!("NANAMI_UTD_DIAG") == Some("1") {
        nanami_runtime::println!(
            "[alter.utd.peer] pid={} local={} entry={:#x}",
            pid,
            request.arg0,
            request.arg1
        );
    }
    Some(ReplyAction::DropReply)
}
