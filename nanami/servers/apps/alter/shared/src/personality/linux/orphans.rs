//! Linux orphan adoption lives in the personality, not in the native Kernel.
//! Alter is the implicit init/reaper when no live ancestor subreaper exists.
use super::*;

fn reaper(runtime: &Runtime, parent: Word) -> Word {
    let Some(process) = runtime.managed_process(parent) else { return 0; };
    let scope = process.rootfs.leader;
    let namespace = process.rootfs.pid_namespace;
    let mut ancestor = process.parent_pid;
    // Guest ancestry is normally acyclic. Bound defensive traversal without
    // allocating a visited set or crossing an execution-context boundary.
    for _ in 0..runtime.managed.len() {
        if ancestor == 0 || ancestor == parent { break; }
        let Some(process) = runtime.managed_process(ancestor) else { break; };
        if process.rootfs.leader != scope || process.personality != OsPersonality::Linux { break; }
        if process.rootfs.pid_namespace != namespace { break; }
        if process.pid != process.tgid {
            ancestor = process.tgid;
            continue;
        }
        if process.child_subreaper && (!process.exited || runtime.has_live_threads(process.pid)) {
            return process.pid;
        }
        ancestor = process.parent_pid;
    }
    // Never deliver an orphan to a subreaper outside its namespace.
    if namespace.init != parent && runtime.managed_process(namespace.init)
        .is_some_and(|init| !init.exited || runtime.has_live_threads(namespace.init))
    {
        return namespace.init;
    }
    0
}

pub(super) fn reparent_children(runtime: &mut Runtime, parent: Word) {
    let Some(process) = runtime.managed_process(parent) else { return; };
    if process.pid != process.tgid || !process.exited
        || runtime.has_live_threads(parent)
    { return; }
    let scope = process.rootfs.leader;
    let has_children = process.children_may_exist;
    let namespace = process.rootfs.pid_namespace;
    if namespace.init == parent {
        // No new guest may enter while the controller tears down the
        // namespace. Handle the deepest groups first so nested init exit
        // needn't recurse through the live tree. Slots are stable on reap.
        loop {
            let victim = runtime.managed.iter()
                .filter(|p| p.pid != 0 && !p.exited && p.tgid != parent
                    && p.rootfs.leader == scope
                    && namespace.contains(p.rootfs.pid_namespace, |id| {
                        runtime.managed_process(id).map(|p| p.rootfs.pid_namespace)
                    }))
                .max_by_key(|p| (p.rootfs.pid_namespace.depth, p.tgid))
                .map(|p| p.pid);
            let Some(pid) = victim else { break; };
            super::signals_runtime::terminate(runtime, pid, crate::common::signals::SIGKILL);
            if runtime.managed_process(pid).is_some_and(|p| !p.exited) { break; }
        }
    }
    if !has_children { return; }
    let adopter = reaper(runtime, parent);
    if let Some(process) = runtime.managed_process_mut(adopter) {
        process.children_may_exist = true;
    }
    // Slots remain stable during notification/reap: remove_process clears a
    // slot, never swap-removes or installs a new task. Borrow only a row's
    // changed fields, not the full cwd/rootfs/terminal buffers on every step.
    for index in 0..runtime.managed.len() {
        let process = &runtime.managed[index];
        if process.pid == 0 || process.pid == parent || process.parent_pid != parent
            || process.rootfs.leader != scope || process.personality != OsPersonality::Linux
        { continue; }
        if !process.exited && runtime.detach_local_receiver(process.pid).is_err() {
            // Adoption cannot be rolled back. Never let a stale receiver
            // continue serving the former parent's PID.
            let _ = nanami_runtime::request_process_kill(process.pid, 11);
        }
        let process = &mut runtime.managed[index];
        process.parent_pid = adopter;
        process.orphaned = adopter == 0;
        // Live child groups notify their new parent at final group exit.
        // Already-dead children must not wait for another exit notification.
        if process.pid == process.tgid && process.exited {
            let pid = process.pid;
            let signal = process.signals().map_or(0, |state| state.exit_signal);
            let (code, status) = if signal == 0 { (1, process.exit_status) } else { (2, signal) };
            super::signals_runtime::notify_child(runtime, pid, code, status);
        }
    }
}
