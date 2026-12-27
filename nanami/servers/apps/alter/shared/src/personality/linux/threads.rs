//! CLONE_VM uses a real shared A9N AddressSpace; no page copying or mirrored PTEs.
use super::*;

const CLONE_FS: Word = 0x200;
const CLONE_FILES: Word = 0x400;
const CLONE_SIGHAND: Word = 0x800;
const CLONE_THREAD: Word = 0x10000;
const CLONE_SYSVSEM: Word = 0x40000;
const CLONE_CHILD_CLEARTID: Word = 0x200000;
const CLONE_DETACHED: Word = 0x400000;
use super::clone3::{CLONE_CLEAR_SIGHAND, CLONE_VFORK};

/// A new user entry point shares the VM and file table with its parent.
/// Unlike clone(), the caller supplies an initial argument and full-width
/// thread ID pointers rather than resuming after the syscall instruction.
#[derive(Clone, Copy)]
pub(crate) struct ThreadEntry {
    pub function: Word,
    pub argument: Word,
    pub stack: Word,
    pub tls: Word,
    pub tid: [Word; 2],
}

pub(crate) fn start_thread(
    runtime: &mut Runtime, parent: Word, entry: ThreadEntry,
) -> Result<Word, i32> {
    let flags = LINUX_CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD;
    create(runtime, parent, LinuxSyscallContext::EMPTY, flags, Some(entry))
}

pub(super) fn clone_vm(
    runtime: &mut Runtime,
    parent_pid: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    create(runtime, parent_pid, context, context.args[0], None)
}

fn create(
    runtime: &mut Runtime,
    parent_pid: Word,
    context: LinuxSyscallContext,
    flags: Word,
    entry: Option<ThreadEntry>,
) -> Result<Word, i32> {
    let allowed = 0xff
        | LINUX_CLONE_VM
        | CLONE_FS
        | CLONE_FILES
        | CLONE_SIGHAND
        | CLONE_THREAD
        | CLONE_SYSVSEM
        | CLONE_CHILD_CLEARTID
        | CLONE_DETACHED
        | CLONE_VFORK
        | CLONE_CLEAR_SIGHAND
        | LINUX_CLONE_SETTLS
        | LINUX_CLONE_PARENT_SETTID
        | LINUX_CLONE_CHILD_SETTID;
    if flags & !allowed != 0 {
        return Err(ENOSYS);
    }
    let thread = flags & CLONE_THREAD != 0;
    let vfork = flags & CLONE_VFORK != 0;
    if flags & CLONE_CLEAR_SIGHAND != 0 && flags & CLONE_SIGHAND != 0 {
        return Err(EINVAL);
    }
    // posix_spawn needs independent file/signal tables. Other parent threads
    // may keep running: exec detaches only this child's address-space alias.
    if vfork && flags & (CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD) != 0 {
        return Err(ENOSYS);
    }
    if (thread && (flags & CLONE_SIGHAND == 0 || flags & 0xff != 0))
        || (entry.is_none() && context.args[1] == 0 && !vfork)
    {
        return Err(EINVAL);
    }
    if !thread && flags & 0xff != LINUX_SIGCHLD {
        return Err(EINVAL);
    }
    let options = clone_options(context);
    // Allocate shared dispositions even if the parent has not used a signal syscall.
    let mut parent_signals = runtime
        .managed_process_mut(parent_pid)
        .ok_or(ESRCH)?
        .signals_mut()
        .clone_task(flags & CLONE_SIGHAND != 0, thread);
    if vfork {
        if let Some(state) = runtime.managed_process(parent_pid).and_then(|p| p.signals()) {
            parent_signals.altstack = state.altstack;
        }
    }
    if flags & CLONE_CLEAR_SIGHAND != 0 {
        parent_signals.clear_caught_handlers();
    }
    // Snapshot only fields used below, before creating or installing the task.
    // Keep owned cwd/image bytes across operations that can mutate process slots.
    let parent_tgid = runtime.thread_group(parent_pid);
    let (parent_pcb, owner_pid, terminal_id, image_name, image_name_len,
        cwd, cwd_len, trace_enabled, diagnostics_enabled, personality,
        graphics_enabled, render_only, graphics_session, framebuffer_size) = {
        let parent = runtime.managed_process(parent_pid).ok_or(ESRCH)?;
        (parent.pcb, parent.owner_pid, parent.terminal_id,
         parent.image_name, parent.image_name_len, parent.cwd, parent.cwd_len,
         parent.trace_enabled, parent.diagnostics_enabled, parent.personality,
         parent.graphics_enabled, parent.render_only, parent.graphics_session, parent.framebuffer_size)
    };
    let slot = runtime.next_pcb_slot().ok_or(ENOMEM)?;
    let parent_registers = if entry.is_none() {
        Some(crate::process::read_hardware_context(parent_pcb).map_err(|_| EIO)?)
    } else {
        None
    };
    let priority = super::priority::native(runtime.managed_process(parent_pid).ok_or(ESRCH)?.job.nice);
    let (pid, placement) = nanami_runtime::supervised::thread_create(parent_pid, slot, priority)
        .map_err(map_request_error)?;
    runtime.note_guest_cpu(parent_pid, placement.source_cpu);
    // Alpha may have distributed the parent, including a vfork parent
    // that parks until exec or exit. Reconsider a previously refused hint.
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    if let Some(parent) = runtime.managed_process_mut(parent_pid) {
        parent.burst.peer_created();
    }
    let pcb = nanami_runtime::ipc::process_slot_descriptor(slot);
    let result = (|| {
        let fs_base = if let Some(start) = entry {
            crate::process::write_exec_registers(
                pcb, start.function, start.stack, start.tls, 0, start.argument, 0, 0,
            ).map_err(|_| EIO)?;
            start.tls
        } else {
            let regs = parent_registers.as_ref().ok_or(EIO)?;
            let tls = if options.set_tls { options.tls } else { regs[REG_FS_BASE as usize] };
            crate::process::clone_registers_from_context(regs, pcb, context, options.child_stack, tls)
                .map_err(|_| EIO)?;
            tls
        };
        if !runtime.install_managed_child_task(
            pid,
            parent_pid,
            owner_pid,
            pcb,
            terminal_id,
            &image_name[..image_name_len],
            flags & CLONE_FILES != 0,
        ) {
            return Err(ENOMEM);
        }
        // Quiescence must preserve the new task's not-yet-started state.
        runtime
            .managed_process_mut(pid)
            .ok_or(ESRCH)?
            .rootfs
            .prepared = true;
        if flags & CLONE_FILES == 0 {
            inherit_linux_files(runtime, parent_pid, pid)?;
        }
        if !runtime.share_task_resources(
            parent_pid,
            pid,
            flags & CLONE_FILES != 0,
            flags & CLONE_FS != 0,
            thread,
        ) {
            return Err(ENOMEM);
        }
        let _ = runtime.set_cwd(pid, &cwd[..cwd_len]);
        let child = runtime.managed_process_mut(pid).ok_or(ESRCH)?;
        if !thread {
            // A child belongs to the creating process, not its calling thread.
            // Other threads in that process may wait for and reap it.
            child.parent_pid = parent_tgid;
        }
        child.install_signals(parent_signals);
        child.fs_base = fs_base;
        child.trace_enabled = trace_enabled;
        child.diagnostics_enabled = diagnostics_enabled;
        child.personality = personality;
        child.graphics_enabled = graphics_enabled;
        child.render_only = render_only;
        child.graphics_session = graphics_session;
        child.framebuffer_size = framebuffer_size;
        if let Some(start) = entry {
            // The child must not run until both TID locations are visible.
            for (i, pointer) in start.tid.into_iter().enumerate() {
                if pointer != 0 && (i == 0 || pointer != start.tid[0]) {
                    write_guest_u64(runtime, parent_pid, pointer, pid)?;
                }
            }
        } else {
            write_clone_tid_pointers(
                runtime,
                parent_pid,
                pid,
                options.parent_tid,
                options.child_tid,
                options.write_parent_tid,
                options.write_child_tid,
            )?;
        }
        if flags & CLONE_CHILD_CLEARTID != 0 {
            runtime.tasks.ensure(pid).ok_or(ENOMEM)?.clear_tid = options.child_tid;
        }
        runtime.note_guest_cpu(pid, placement.cpu);
        runtime.resume_guest(pid, pcb).map_err(|_| EIO)?;
        runtime
            .managed_process_mut(pid)
            .ok_or(ESRCH)?
            .rootfs
            .prepared = false;
        Ok(pid)
    })();
    if result.is_err() {
        // Suspend before touching shared robust/clear-tid state or releasing resources.
        let _ = a9n_abi::arch::process_control_block::suspend(pcb);
        close_process_files(runtime, pid);
        discard_spawned_child(pid);
        runtime.remove_process(pid);
    }
    result
}
