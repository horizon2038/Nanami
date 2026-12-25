use super::{close_process_files, fault_peer, Runtime, Word};

/// exit_group(139) and death by SIGSEGV have different Linux wait statuses.
pub(crate) enum GroupExit {
    Code(Word),
    Signal(Word),
}

impl GroupExit {
    pub(crate) fn exit_peers(self, runtime: &mut Runtime, pid: Word) {
        let group = runtime.thread_group(pid);
        let (status, signal) = match self {
            Self::Code(code) => (code, 0),
            Self::Signal(signal) => (128 + signal, signal),
        };
        // remove_process clears the slot in place. Do not allocate a list of
        // peers on the fatal path or keep borrows across descriptor teardown.
        for index in 0..runtime.managed.len() {
            let peer = &runtime.managed[index];
            if peer.pid == 0 || peer.pid == pid || peer.tgid != group {
                continue;
            }
            let tid = peer.pid;
            let exited = peer.exited;
            if !exited && fault_peer::suspend(runtime, tid, peer.pcb).is_err() {
                continue;
            }
            // Only the leader is waitable. It may already be a zombie if
            // the main thread called pthread_exit before this worker died.
            if tid == group {
                let leader = &mut runtime.managed[index];
                leader.exit_status = status;
                if signal != 0 || leader.signal_state != 0 {
                    leader.signals_mut().exit_signal = signal;
                }
            }
            if exited {
                continue;
            }
            runtime.mark_process_exited(tid, status);
            close_process_files(runtime, tid);
            let _ = nanami_runtime::request_process_kill(tid, status);
            if tid != group && nanami_runtime::request_process_reap(tid).is_ok() {
                runtime.remove_process(tid);
            }
        }
    }
}
