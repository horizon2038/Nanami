//! Isolated guests can use register-only identity replies in a private
//! address space. Under the Desk routes faults into the guest's page table.
//! A receiver may only finish calls whose result is stable until handback.
use crate::state::{FaultRoute as Route, ReplyAction, Runtime};
use nanami_runtime::{ipc::ServiceRequest, Word};

#[cfg(target_arch = "x86_64")]
use super::{arch_syscalls::*, fixed_abi, scheduler::priority_bound};
#[cfg(target_arch = "x86_64")]
// The separately linked RX image uses the dispatch half of this module.
#[allow(dead_code)]
#[path = "local_calls.rs"]
mod local;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use super::{arch_syscalls, ENOENT, ENOTDIR, LINUX_PAGE_SIZE};
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[path = "file_burst.rs"]
mod file_burst;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::super::{
        descriptors, guest_views, identity, local_readiness, metadata, posix, private_memory,
        LinuxFile, LinuxFileKind, VirtualNode, LINUX_POLLERR, LINUX_POLLHUP, LINUX_POLLNVAL,
        STAT_SIZE, LINUX_FD_CLOEXEC, LINUX_F_GETFD, LINUX_F_GETFL,
    };
    use super::*;
    use core::mem::size_of;
    use nanami_uapi::os::{FAULT_RECEIVER_IMAGE_BYTES, FAULT_RECEIVER_PRIVATE_IMAGE_BYTES};

    use crate::UTD_IMAGE as CODE;
    const _: () = assert!(super::super::LINUX_IOV_MAX == local::IOV_MAX);
    const _: () = assert!(local::POLL_ALWAYS == (LINUX_POLLERR | LINUX_POLLHUP | LINUX_POLLNVAL) as u16);
    const _: () = assert!(STAT_SIZE == local::STAT_WORDS * size_of::<Word>());
    const _: () = assert!(CODE.len() <= local::IMAGE_OFFSET);
    const _: () =
        assert!(local::IMAGE_OFFSET + size_of::<local::Snapshot>() <= FAULT_RECEIVER_PRIVATE_IMAGE_BYTES);
    const _: () = assert!(local::AGAIN == -(super::super::EAGAIN as isize) as Word);
    const _: () = assert!(local::GETFD == LINUX_F_GETFD && LINUX_FD_CLOEXEC == 1);
    const _: () = assert!(local::GETFL == LINUX_F_GETFL && local::SEEK_CUR == posix::POSIX_SEEK_CUR);

    struct Current<'a> {
        runtime: &'a Runtime,
        task: &'a crate::state::ManagedProcess,
        files: &'a [LinuxFile],
    }

    fn current_view(runtime: &Runtime, slot: usize) -> Current<'_> {
        let task = &runtime.managed[slot];
        Current { runtime, task, files: &task.files }
    }

    impl local::View for Current<'_> {
        fn pid(&self) -> Word { self.task.pid }
        fn session(&self) -> Word { self.task.job.session }
        fn program_break(&self) -> Word { self.task.program_break }
        fn cpu_mask(&self) -> Word { self.task.cpu_mask }
        fn clock(&self) -> local::Clock {
            let reader = &self.runtime.clock_reader;
            let port = self.runtime.timer_port;
            let (epoch, anchor) = self.runtime.realtime_anchor.unwrap_or((local::UNKNOWN, 0));
            let resolution_ns = reader.continuous_tick_hz(port)
                .filter(|&hz| hz != 0 && super::super::clocks::LOCAL)
                .map_or(0, |hz| 1_000_000_000usize.div_ceil(hz));
            local::Clock {
                calibration: reader.calibration(port).unwrap_or_default().map(|v| v as Word),
                epoch, anchor, resolution_ns,
            }
        }
        fn settings(&self) -> local::Settings {
            let task = self.task;
            local::Settings {
                cpu: self.runtime.guest_cpu(task.pid).unwrap_or(local::UNKNOWN),
                priority: (20 - task.job.nice) as Word,
                policy: if task.reset_on_fork { fixed_abi::POLICY_RESET_ON_FORK as Word } else { 0 },
                blocked: task.signals().map_or(0, |s| s.blocked as Word),
                robust: self.runtime.tasks.get(task.pid).map_or(0, |t| t.robust_list),
                dumpable: task.dumpable as Word,
                keep_caps: task.keep_capabilities as Word,
                no_new_privs: task.no_new_privs as Word,
                comm: task.comm,
                limits: fixed_abi::Limits { data: task.data_limit, core: task.core_limit, nofile: task.nofile },
            }
        }
        fn groups(&self) -> &[u32] {
            let root = &self.task.rootfs;
            &root.groups[..root.group_count as usize]
        }
        fn res_ids(&self, number: Word) -> Option<[Word; 3]> {
            let root = &self.task.rootfs;
            if root.root_len == 0 { return Some([self.identity(number)?; 3]); }
            Some([root.real_credentials, root.credentials, root.saved_credentials].map(|ids| {
                if number == SYS_GETUID { ids.uid as Word } else { ids.gid as Word }
            }))
        }
        fn identity(&self, number: Word) -> Option<Word> {
            let root = &self.task.rootfs;
            match number {
                SYS_GETPPID => return Some(self.task.parent_pid.max(1)),
                SYS_GETPGRP => return Some(self.task.job.group),
                SYS_GETUID if root.root_len != 0 => return Some(root.real_credentials.uid as Word),
                SYS_GETEUID if root.root_len != 0 => return Some(root.credentials.uid as Word),
                SYS_GETGID if root.root_len != 0 => return Some(root.real_credentials.gid as Word),
                SYS_GETEGID if root.root_len != 0 => return Some(root.credentials.gid as Word),
                _ => {}
            }
            let field = identity::GETTERS.iter().find(|(nr, _)| *nr == number)?.1;
            identity::local(root.credentials, field)
                .or_else(|| Some(identity::read(self.runtime, field)))
        }
        fn private_file(&self, fd: Word) -> Option<(Word, Option<Word>)> {
            let file = self.files.get(fd).filter(|f| f.kind == LinuxFileKind::Posix)?;
            let (flags, position) = posix::posix_private_file(&self.runtime.posix, file.posix_fd)?;
            Some((descriptors::regular_status(file.resource, flags), position))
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
            Some(if node == Some(VirtualNode::DevZero) && self.runtime.posix_scratch_size >= local::PAGE {
                descriptor.with_zero_reads()
            } else {
                descriptor
            })
        }
    }

    fn signal_record(
        task: &crate::state::ManagedProcess, number: Word, subject: Word,
    ) -> Option<[Word; 4]> {
        use alloc::rc::Rc;
        use crate::common::signals::AltStack;
        let signals = task.signals();
        match number {
            SYS_RT_SIGACTION => {
                let action = match signals {
                    Some(s) if Rc::strong_count(&s.actions) == 1 => s.action(subject),
                    Some(_) => return None,
                    None => Default::default(),
                };
                Some([action.handler, action.flags, action.restorer, action.mask as Word])
            }
            SYS_SIGALTSTACK => {
                // With a live stack SS_ONSTACK depends on the interrupted SP.
                let stack = signals.map_or(AltStack::DISABLED, |s| s.altstack);
                (stack == AltStack::DISABLED).then_some([stack.sp, stack.flags, stack.size, 0])
            }
            SYS_GETITIMER => {
                if let Some(s) = signals {
                    let timer = s.timer.get();
                    if Rc::strong_count(&s.timer) != 1 || timer.deadline.is_some() || timer.interval != 0 {
                        return None;
                    }
                }
                Some([0; 4])
            }
            _ => None,
        }
    }

    #[inline]
    pub fn observe(
        runtime: &mut Runtime,
        process: &crate::state::FaultProcess,
        number: Word,
        args: [Word; 6],
        result: isize,
    ) -> Result<(), ()> {
        if matches!(process.fault_route, Route::Cooling(_)) {
            let mut route = process.fault_route;
            route.observe(false, false);
            runtime.fault_routes[process.slot].set(route);
            return Ok(());
        }
        // Isolated receivers only see registers. In UtD only an empty
        // nonblocking receive or I/O on a virtual file can match. Skip
        // argument decoding and VM membership checks for other I/O.
        let possible = if process.mode == nanami_uapi::alter::ExecutionMode::Isolated {
            result >= 0 && (matches!(number, SYS_GETPID | SYS_GETTID | SYS_SCHED_YIELD)
                || local::IDENTITIES.contains(&number))
        } else {
            match number {
                SYS_RECVMSG | SYS_RECVFROM => result as Word == local::AGAIN,
                SYS_READ | SYS_READV | SYS_WRITE | SYS_WRITEV => result >= 0
                    && runtime.managed[process.slot].files.get(args[0])
                        .is_some_and(|file| file.kind == LinuxFileKind::VirtualFile),
                _ => true,
            }
        };
        if !possible {
            if matches!(process.fault_route, Route::Counting { .. }) {
                runtime.fault_routes[process.slot].set(Route::Central);
            }
            return Ok(());
        }
        admit(runtime, process, number, args, result)
    }

    fn admit(
        runtime: &mut Runtime,
        process: &crate::state::FaultProcess,
        number: Word,
        args: [Word; 6],
        result: isize,
    ) -> Result<(), ()> {
        let (pid, slot, route) = (process.pid, process.slot, process.fault_route);
        let isolated = process.mode == nanami_uapi::alter::ExecutionMode::Isolated;
        // Macro profiles count supervisor entries while preserving the
        // release receiver. Other profilers still request complete ledgers.
        let profiling = crate::common::syscall_profile::ENABLED || cfg!(feature = "syscall-scope");
        if CODE.is_empty()
            || (profiling && (isolated || option_env!("NANAMI_SCOPE_UTD") != Some("1")))
            || option_env!("NANAMI_LINUX_EXIT_TRACE").is_some()
            || runtime.syscall_filters.active(pid)
            || runtime.trace_ever_enabled
            || route == Route::Disabled
        {
            return Ok(());
        }
        let Some(call) =
            local::Call::decode_for(pid, number, [args[0], args[1], args[2], args[3], args[4]])
                .filter(|call| result >= 0 || matches!(call,
                    local::Call::FutexCompare(_) | local::Call::TryReceive { .. }))
        else {
            // The original lookup already supplied the route. Only a broken
            // run of eligible calls needs an update to the task record.
            if matches!(route, Route::Counting { .. }) {
                runtime.fault_routes[slot].set(Route::Central);
            }
            return Ok(());
        };
        let task = &runtime.managed[slot];
        // A peer can still install namespace ID maps, changing visible IDs.
        // The ordinary syscall return already diverted deliverable signals.
        // A deferred mmap bypasses that check and cannot enter a receiver.
        if task.pid != pid || task.trace_enabled || task.mmap_waiting
            || task.rootfs.user_ids.serial != 0
            || task.rootfs.pid_namespace.init != 0
            || task.diagnostics_enabled
            || task.exited
        {
            return Ok(());
        }
        let current = current_view(runtime, slot);
        let scalar = isolated || task.tgid != pid || task.vm_group != pid
            || runtime.vm_member_indices(pid).count() != 1;
        let mut next = route;
        let matches = if scalar {
            match number {
                SYS_GETPID => task.tgid == result as Word,
                SYS_GETTID => pid == result as Word,
                SYS_SCHED_YIELD => result == 0,
                _ => local::IDENTITIES.contains(&number) && call.admits(&current, result as Word),
            }
        } else {
            call.admits(&current, result as Word)
        };
        #[cfg(feature = "syscall-scope")]
        if matches {
            runtime.syscall_scope.receiver_sample(match route {
                Route::Counting { count, .. } => count + 1,
                _ => 1,
            });
        }
        let page = !scalar && (call.writes_memory(result as Word) || call.input_page().is_some());
        if !next.observe(matches, page) {
            if next != route { runtime.fault_routes[slot].set(next); }
            return Ok(());
        }
        install_admitted(runtime, process, number, &args, result, call, scalar)
    }

    // Keep the snapshots and their stack space off the ordinary return path.
    // The sampling hook can mutate the controller, so take a fresh view here.
    #[inline(never)]
    fn install_admitted(
        runtime: &mut Runtime,
        process: &crate::state::FaultProcess,
        number: Word,
        args: &[Word; 6],
        result: isize,
        call: local::Call,
        scalar: bool,
    ) -> Result<(), ()> {
        let (pid, slot) = (process.pid, process.slot);
        let task = &runtime.managed[slot];
        let current = current_view(runtime, slot);
        if scalar {
            let state = local::ThreadSnapshot::capture(task.tgid, &current);
            let installed = state.result(number) == Some(result as Word)
                && install_thread(runtime, slot, state)?;
            #[cfg(feature = "syscall-scope")]
            runtime.syscall_scope.receiver_attempt(true, installed);
            runtime.fault_routes[slot].set(if installed { Route::Local } else { Route::Disabled });
            return Ok(());
        }
        // CLONE_FILES is independent of CLONE_VM. An external sharer can
        // replace an FD even while this VM has only one thread.
        let files = if runtime.files_shared_with_live_task(pid) {
            &[][..]
        } else {
            current.files
        };
        let private = Current { files, ..current };
        let mut state = local::Snapshot::capture(&private);
        state.select_file(call, &private);
        if !call.admits(&state, result as Word) {
            runtime.fault_routes[slot].set(Route::Central);
            return Ok(());
        }
        if let local::Call::TryReceive { fd, .. } = call {
            if files.is_empty() || !local_readiness::empty_socket(runtime, pid, fd) {
                runtime.fault_routes[slot].set(Route::Cooling(64));
                return Ok(());
            }
            state.set_empty_socket(fd);
        }
        if let local::Call::EmptyEpoll(fd) = call {
            if files.is_empty() || !local_readiness::empty_epoll(runtime, pid, fd) {
                runtime.fault_routes[slot].set(Route::Cooling(64));
                return Ok(());
            }
            state.set_empty_epoll(fd);
        }
        if call.writes_memory(result as Word) {
            if let local::Call::Stored(nr @ (SYS_RT_SIGACTION | SYS_SIGALTSTACK | SYS_GETITIMER)) = call {
                let Some(words) = signal_record(task, nr, args[0]) else {
                    runtime.fault_routes[slot].set(Route::Cooling(64));
                    return Ok(());
                };
                state.set_signal(nr, args[0], words);
            }
            if let local::Call::Stored(SYS_GETCWD) = call {
                // CLONE_FS is independent of the address space. A sibling
                // can chdir while this VM has only one user.
                if runtime.managed.iter().any(|other| other.pid != 0 && other.pid != pid
                    && other.fs_group == task.fs_group)
                    || result as Word != task.cwd_len + 1
                    || !state.set_cwd(&task.cwd[..task.cwd_len])
                {
                    runtime.fault_routes[slot].set(Route::Cooling(64));
                    return Ok(());
                }
            }
            if let local::Call::Stored(SYS_FSTAT) = call {
                let fd = args[0];
                let Some(stat) = files.get(fd).copied().and_then(metadata::fixed_descriptor_stat) else {
                    runtime.fault_routes[slot].set(Route::Central);
                    return Ok(());
                };
                state.set_stat(fd, |bytes| {
                    // STAT_SIZE is checked above. Encode user ABI fields only.
                    unsafe { stat.write(bytes.as_mut_ptr() as Word); }
                });
            }
            let output = state.authorize_call(call, [args[0], args[1], args[2]], result as Word);
            if !output.is_some_and(|base| {
                (0..state.output_page_count()).all(|index| {
                    let page = base + index * local::PAGE;
                    runtime.memory_access_allowed(pid, page, local::PAGE, 2)
                        && runtime.write_window.resident(pid, task.mappings.generation(), page)
                })
            }) {
                runtime.fault_routes[slot].set(Route::Central);
                return Ok(());
            }
            if let local::Call::Poll = call {
                // The sample only selects an FD. Authorize both reading and
                // writing this private page. Dispatch checks the FD anew.
                let selected = (!files.is_empty()
                    && runtime.memory_access_allowed(pid, args[0] & !(local::PAGE - 1), local::PAGE, 1))
                    .then(|| guest_views::inspect_cached(runtime, pid, args[0], 4, |address| {
                        unsafe { (address as *const i32).read_unaligned() }
                    })).flatten()
                    .and_then(|fd| local_readiness::poll_mask(runtime, pid, fd).map(|mask| (fd, mask)));
                let Some((fd, mask)) = selected else {
                    runtime.fault_routes[slot].set(Route::Cooling(64));
                    return Ok(());
                };
                state.set_poll(fd as u32, mask);
            }
            // Future local writes can target any validated span in these pages.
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
                runtime.fault_routes[slot].set(Route::Central);
                return Ok(());
            }
            state.authorize_input(page);
        }
        let installed = install_snapshot(runtime, pid, state)?;
        #[cfg(feature = "syscall-scope")]
        runtime.syscall_scope.receiver_attempt(false, installed);
        runtime.fault_routes[slot].set(if installed { Route::Local } else { Route::Disabled });
        Ok(())
    }

    #[inline(never)]
    fn install_thread(runtime: &Runtime, slot: usize, state: local::ThreadSnapshot) -> Result<bool, ()> {
        let task = &runtime.managed[slot];
        let mut image = [0u8; FAULT_RECEIVER_IMAGE_BYTES];
        image[..local::ENTRY_BYTES].copy_from_slice(&CODE[..local::ENTRY_BYTES]);
        // This snapshot contains only fully initialized words, no guest pointers.
        unsafe {
            image.as_mut_ptr().add(local::THREAD_OFFSET)
                .cast::<local::ThreadSnapshot>().write_unaligned(state);
        }
        let result = if task.mode == nanami_uapi::alter::ExecutionMode::Isolated {
            nanami_runtime::request_isolated_receiver(task.pid, &image)
        } else {
            // Each live UtD thread needs its own RX page in the guest.
            // Respect even PROT_NONE reservations.
            let base = PREFERRED + slot * local::PAGE;
            if base + local::PAGE > END
                || task.mappings.any_checked_overlap(base, base + local::PAGE, |_| true)
            {
                return Ok(false);
            }
            nanami_runtime::request_process_scalar_receiver(task.pid, receiver_base(base), &image)
        }.map_err(|_| ())?;
        Ok(result == nanami_runtime::FaultReceiverState::Active)
    }

    #[inline(never)]
    fn install_snapshot(runtime: &Runtime, pid: Word, state: local::Snapshot) -> Result<bool, ()> {
        let mut image = [0u8; FAULT_RECEIVER_PRIVATE_IMAGE_BYTES];
        let page = state.required_pages();
        let mut thread = local::ThreadSnapshot::private(&state);
        // No unrelated output/input view or VM sibling can still be live.
        // Recheck the VMA. The sampling history alone carries no authority.
        if page.is_none() {
            let task = runtime.managed_process(pid).ok_or(())?;
            if let Some(va) = task.mappings.pending_single_page().filter(|&va|
                runtime.mapping_at(pid, va).is_some_and(|v| v.anonymous && v.prot == 3)
                && runtime.memory_access_allowed(pid, va, local::PAGE, 3))
            {
                thread.vm_page = va;
            } else if task.vm_writable_private_shared {
                // The receiver is exclusive until handback. Revoke cached
                // supervisor aliases over the whole possible repair cluster,
                // including any adjacent sole-owner or shared-zero leaves.
                use nanami_uapi::os::{vm_cow_interval, VM_RECEIVER_COW, VM_RECEIVER_SPAN};
                let candidate = task.mappings.iter().rev().find_map(|v| {
                    if !v.anonymous || v.prot != 3 { return None; }
                    vm_cow_interval(v.base, v.size)
                });
                if let Some(base) = candidate.filter(|&start|
                    runtime.memory_access_allowed(pid, start, VM_RECEIVER_SPAN, 3))
                {
                    super::super::guest_views::invalidate_range(runtime, pid, base, VM_RECEIVER_SPAN);
                    private_memory::invalidate_write_origin(runtime, pid);
                    thread.vm_page = base | VM_RECEIVER_COW;
                }
            }
        }
        let admitted = thread.vm_page;
        image[..CODE.len()].copy_from_slice(CODE);
        // Snapshot is repr(C), fully initialized and has no padding.
        unsafe {
            image
                .as_mut_ptr()
                .add(local::IMAGE_OFFSET)
                .cast::<local::Snapshot>()
                .write_unaligned(state);
            image.as_mut_ptr().add(local::THREAD_OFFSET)
                .cast::<local::ThreadSnapshot>().write_unaligned(thread);
        }
        if admitted != 0 {
            if install(runtime, pid, &image, page, admitted)? {
                return Ok(true);
            }
            // An explicit decline (e.g. no worker on this CPU) must not
            // permanently disable identity calls. The ordinary receiver
            // has no pager capability. Clear the matching address first.
            let offset = local::THREAD_OFFSET + core::mem::offset_of!(local::ThreadSnapshot, vm_page);
            image[offset..offset + core::mem::size_of::<Word>()].fill(0);
        }
        install(runtime, pid, &image, page, 0)
    }
}

// A burst callback borrows part of the task. Settle the CPU clocks only
// after that borrow ends, and only when we actually asked for placement.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn burst_placement(pid: Word, local: bool, cpu: &mut Option<Word>) -> Option<bool> {
    let (active, assigned) = nanami_runtime::supervised::burst_placement(pid, local).ok()?;
    *cpu = assigned;
    Some(active)
}

/// The UtD supervisor has completed the memory fault. Only a blocked,
/// known task may move. A busy sibling keeps its own CPU. Do not revoke
/// a local receiver or call Alpha for a solitary fault or private VM.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn place_repaired_write(runtime: &mut Runtime, slot: usize, pid: Word, code: Word) {
    let task = &runtime.managed[slot];
    if task.pid != pid || task.exited || task.burst.unavailable() || task.burst.starting()
        || runtime.current_fault_pid != pid || runtime.fault_routes[slot].get() == Route::Local
    {
        return;
    }
    let private = task.vm_members.confirms_private(slot, runtime.managed.len());
    if private && !task.burst.fault_local() { return; }
    let mut burst = task.burst;
    let stamp = if !private && matches!(code, 2 | 6) {
        nanami_runtime::diagnostics::local_stamp()
    } else {
        None
    };
    let mut cpu = None;
    burst.observe_fault(stamp, |local| {
        // Check for a competing lease only on the admission edge. Use
        // the maintained membership mask, never a second global lock.
        if local && runtime.vm_member_indices(pid).any(|index| {
            let peer = &runtime.managed[index];
            index != slot && !peer.exited && peer.vm_group == task.vm_group && peer.burst.fault_local()
        }) {
            return None;
        }
        burst_placement(pid, local, &mut cpu)
    });
    runtime.managed[slot].burst = burst;
    if cpu.is_some() { runtime.note_guest_cpu(pid, cpu); }
}

/// Repeated in-memory I/O and short mapping calls return straight to the
/// same supervisor. Only move a fault-blocked guest, before a local receiver
/// is armed. A parked call or a long gap ends the placement window.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn place(
    runtime: &mut Runtime, slot: usize, pid: Word, number: Word, args: [Word; 6],
    action: &super::EmulationAction,
) {
    use super::{EmulationAction, LinuxFileKind, LINUX_MAP_ANONYMOUS, LINUX_PAGE_SIZE};
    let table_len = runtime.managed.len();
    let task = &mut runtime.managed[slot];
    if task.pid != pid || task.exited || task.burst.unavailable() {
        return;
    }
    // Peers may interleave between a reservation and its release. Remember
    // one deferred large leaf per task for placement only. Even a matching
    // address says nothing about backing or ownership in a shared VM.
    let previous_leaf = core::mem::take(&mut task.deferred_leaf);
    let mut cpu = None;
    if task.burst.starting() {
        // exec has just released the vfork parent. It cannot have issued
        // wait4 until the next turn through the event loop.
        if number == SYS_EXECVE && matches!(action, EmulationAction::Resume)
            && task.burst.awaiting_parent()
        {
            return;
        }
        let parent = task.parent_pid;
        let pending = task.burst.awaiting_parent();
        // Follow synchronous loader requests only. The final unmap, a
        // blocking operation, a new worker or a long gap ends
        // this hint. A negative lookup (e.g. /etc/ld.so.preload) is common.
        let loading = matches!(action, EmulationAction::Return(_)) && matches!(number,
            SYS_BRK | SYS_MMAP | SYS_MPROTECT | SYS_FSTAT | SYS_NEWFSTATAT | SYS_PREAD64
            | SYS_ACCESS | SYS_OPENAT | SYS_CLOSE | SYS_READ | SYS_ARCH_PRCTL
            | SYS_SET_TID_ADDRESS | SYS_SET_ROBUST_LIST | SYS_RSEQ | SYS_PRLIMIT64);
        let stamp = if loading { nanami_runtime::diagnostics::local_stamp() } else { None };
        let waiting = stamp.is_some() && parent != 0 && runtime.managed_process(parent).is_some_and(|p|
            p.signal_waiting && p.signal_context.number == SYS_WAIT4
                && (p.signal_wait_target == pid || p.signal_wait_target == Word::MAX))
            && (!pending || !runtime.managed.iter().any(|p|
                p.pid != 0 && !p.exited && p.pid != parent && p.pid != pid
                    && (p.tgid == parent || p.parent_pid == parent)));
        runtime.managed[slot].burst.startup_reply(stamp, waiting, |local|
            {
                let reply = burst_placement(pid, local, &mut cpu);
                #[cfg(feature = "syscall-scope")]
                runtime.syscall_scope.placement(number, true, local, reply);
                reply
            });
        if cpu.is_some() { runtime.note_guest_cpu(pid, cpu); }
        return;
    }
    let short = match *action {
        // Keep file setup, path lookups, seeks and small reads together.
        // Parked I/O, process creation and long gaps still end the burst.
        EmulationAction::Return(value) if runtime.online_cores > 1
            && (file_burst::setup_reply(number, value, args[3] & LINUX_MAP_ANONYMOUS != 0)
                || file_burst::short_file_reply(number, value, || task.files.get(args[0])
                    .is_some_and(|f| f.kind == LinuxFileKind::Posix))) => true,
        // Path walks often probe several components in succession. A missing
        // entry or readlink on a non-link is still a completed lookup. Use
        // only the reply to guide placement. Never reuse a pathname result.
        EmulationAction::Return(value) if runtime.online_cores > 1 && matches!(number,
            SYS_READLINK | SYS_READLINKAT | SYS_ACCESS | SYS_FACCESSAT | SYS_FACCESSAT2
            | SYS_STAT | SYS_LSTAT | SYS_NEWFSTATAT | SYS_STATX) =>
                value >= 0 || value == -(super::ENOENT as isize)
                    || value == -(super::ENOTDIR as isize)
                    || (matches!(number, SYS_READLINK | SYS_READLINKAT)
                        && value == -(super::EINVAL as isize)),
        EmulationAction::Return(value) if value >= 0 => match number {
            // Local replies should stay on the guest CPU. Retain the
            // placement hint when no receiver is available.
            SYS_GETPPID | SYS_GETPGRP => runtime.fault_routes[slot].get() == Route::Disabled,
            SYS_GETSID | SYS_GETPGID | SYS_GETPRIORITY => true,
            // Count deferred reservations at any size. A recent one-leaf pair
            // can also benefit from placement when Alpha must handle release.
            SYS_MMAP => {
                if args[1] == super::large_fault::LARGE_PAGE && runtime.reservation.cheap() {
                    task.deferred_leaf = value as Word;
                }
                args[3] & LINUX_MAP_ANONYMOUS != 0
                    && (args[1] <= 16 * LINUX_PAGE_SIZE || runtime.reservation.cheap())
            }
            SYS_MUNMAP => args[1] <= 16 * LINUX_PAGE_SIZE || runtime.reservation.cheap()
                || (previous_leaf != 0 && args[0] == previous_leaf
                    && args[1] == super::large_fault::LARGE_PAGE),
            SYS_READ | SYS_WRITE | SYS_READV | SYS_WRITEV | SYS_SENDMSG | SYS_RECVMSG
            | SYS_SENDTO | SYS_RECVFROM => value > 0 && value as Word <= LINUX_PAGE_SIZE
                && task.files.get(args[0]).is_some_and(|f| f.kind == LinuxFileKind::SocketUnix),
            _ => false,
        },
        _ => false,
    };
    if !short && runtime.online_cores > 1 && task.burst.retain_local(|| {
        // This only defers an affinity request. Do not change admission
        // for a shared VM, a new image or a task handing off execution.
        if !matches!(action, EmulationAction::Return(_))
            || matches!(number, SYS_FORK | SYS_VFORK | SYS_CLONE | SYS_CLONE3
                | SYS_EXECVE | SYS_SCHED_YIELD | SYS_WAIT4 | SYS_RT_SIGRETURN)
            || !task.vm_members.confirms_private(slot, table_len)
        {
            return None;
        }
        nanami_runtime::diagnostics::local_stamp()
    }) {
        return;
    }
    let stamp = if short { nanami_runtime::diagnostics::local_stamp() } else { None };
    // Only a completed lookup or segment setup can shorten an existing
    // sample. Keep the usual delay for shared VMs, local identity replies,
    // anonymous reservations, blocking calls and cursor traffic.
    let private_setup = runtime.online_cores > 1 && stamp.is_some()
        && matches!(number, SYS_OPEN | SYS_OPENAT | SYS_FSTAT | SYS_STAT | SYS_LSTAT
            | SYS_STATX | SYS_NEWFSTATAT | SYS_READLINK | SYS_READLINKAT | SYS_MPROTECT
            | SYS_ACCESS | SYS_FACCESSAT | SYS_FACCESSAT2 | SYS_MMAP)
        && (number != SYS_MMAP || args[3] & LINUX_MAP_ANONYMOUS == 0)
        && task.vm_members.confirms_private(slot, table_len);
    task.burst.observe_syscall(stamp, private_setup, || {
        if task.vm_members.confirms_private(slot, table_len) {
            return None;
        }
        stamp.or_else(nanami_runtime::diagnostics::local_stamp)
    }, |local| {
        let reply = burst_placement(pid, local, &mut cpu);
        #[cfg(feature = "syscall-scope")]
        runtime.syscall_scope.placement(number, false, local, reply);
        reply
    });
    if cpu.is_some() { runtime.note_guest_cpu(pid, cpu); }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::observe;

// Placement hints only. Keep the normal mmap reservation cursor intact.
const PREFERRED: Word = 0x0000_7fff_fe80_0000;
const END: Word = 0x0000_7fff_ff00_0000;

// Only the embedded receiver is built with the soft-float ABI. Keep the
// flag out of address arithmetic and out of the all-zero detach request.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn receiver_base(base: Word) -> Word {
    base | nanami_uapi::os::FAULT_RECEIVER_NO_FPU
}

/// The sole guest thread is blocked at installation. Every VM edit, fork,
/// external effect or signal frame first detaches the reservation.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn install(runtime: &Runtime, pid: Word,
    code: &[u8; nanami_uapi::os::FAULT_RECEIVER_PRIVATE_IMAGE_BYTES], access: Option<(Word, bool, Word)>, admitted: Word,
) -> Result<bool, ()> {
    use super::{address_gap, LINUX_PAGE_SIZE as PAGE};
    use nanami_runtime::FaultReceiverState;
    use nanami_uapi::os::FAULT_RECEIVER_PRIVATE_WINDOW_BYTES as WINDOW;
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
                Some((page, writable, pages)) => nanami_runtime::request_process_fault_receiver_with_pages(
                    pid, receiver_base(base), code, page, writable, pages,
                ),
                None if admitted != 0 => nanami_runtime::request_private_vm_receiver(
                    pid, receiver_base(base), code, admitted,
                ),
                None => nanami_runtime::request_process_fault_receiver(pid, Some((receiver_base(base), code))),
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

pub fn suspend(runtime: &Runtime, pid: Word, pcb: Word) -> Result<(), ()> {
    if let Some(index) = runtime.managed_slot(pid) {
        if runtime.fault_routes[index].get() == Route::Local {
            nanami_runtime::request_process_fault_receiver(pid, None).map_err(|_| ())?;
            runtime.fault_routes[index].set(Route::Central);
            return Ok(());
        }
    }
    a9n_abi::arch::process_control_block::suspend(pcb).map_err(|_| ())
}

impl Runtime {
    /// A parent can change a child's process group or exit while the
    /// child runs entirely on a local receiver. Return that task to Alter
    /// before publishing a new value. Alter serializes the next fault with
    /// this update, even if the resumed task immediately retries its call.
    pub(crate) fn detach_local_receiver(&self, pid: Word) -> Result<(), ()> {
        let index = self.managed_slot(pid).ok_or(())?;
        let task = &self.managed[index];
        if task.exited || self.fault_routes[index].get() != Route::Local {
            return Ok(());
        }
        suspend(self, pid, task.pcb)?;
        a9n_abi::arch::process_control_block::resume(task.pcb).map_err(|_| {
            let _ = nanami_runtime::request_process_kill(pid, 11);
        })
    }
}

/// Local code is outside ordinary VMAs. Revoke shared responders before
/// allowing a sibling to claim their addresses or synchronize task policy.
/// The controller serializes faults. A resumed task's next request must
/// pass through it, including a previously unhandled syscall.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(super) fn detach_peers(runtime: &Runtime, pid: Word) -> Result<(), i32> {
    let group = runtime.vm_group(pid);
    for index in runtime.vm_member_indices(pid) {
        let peer = &runtime.managed[index];
        if peer.pid == 0 || peer.pid == pid || peer.exited || peer.vm_group != group
            || runtime.fault_routes[index].get() != Route::Local
        {
            continue;
        }
        runtime.detach_local_receiver(peer.pid).map_err(|_| super::EIO)?;
    }
    Ok(())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub(super) fn touches_window(number: Word, args: [Word; 6]) -> bool {
    let overlaps = |start: Word, len: Word| start < END && start.saturating_add(len) > PREFERRED;
    match number {
        SYS_MMAP | SYS_MUNMAP | SYS_MPROTECT => overlaps(args[0], args[1]),
        SYS_MREMAP => overlaps(args[0], args[1].max(args[2])) || overlaps(args[4], args[2]),
        SYS_BRK => args[0] > PREFERRED,
        _ => false,
    }
}

pub fn request(runtime: &mut Runtime, request: ServiceRequest) -> Option<ReplyAction> {
    use nanami_uapi::os::FAULT_RECEIVER_BADGE;
    if request.code != nanami_uapi::os::FAULT_RECEIVER_HAND_BACK
        || request.identifier & FAULT_RECEIVER_BADGE == 0
    {
        return None;
    }
    let pid = request.identifier ^ FAULT_RECEIVER_BADGE;
    let index = runtime.managed_slot(pid)?;
    let task = &runtime.managed[index];
    if runtime.fault_routes[index].get() != Route::Local || task.exited {
        return None;
    }
    let pcb = task.pcb;
    #[cfg(feature = "syscall-scope")]
    runtime.syscall_scope.receiver_handback(request.arg0 as u64);
    // A9N cancels the guest's unresolved fault and the peer's callback.
    // Only an unhandled invalid kernel call is rewound by suspend. Re-execute
    // it under the original resolver; memory faults already point at the IP.
    if suspend(runtime, pid, pcb).is_err()
        || a9n_abi::arch::process_control_block::resume(pcb).is_err()
    {
        super::signals_runtime::terminate(runtime, pid, 11);
    } else {
        runtime.fault_routes[index].set(Route::handed_back(request.arg0));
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
