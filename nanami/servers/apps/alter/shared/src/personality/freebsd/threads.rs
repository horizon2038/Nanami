//! FreeBSD amd64 thr_new ABI. The task and address space remain owned
//! by the same Alter and Alpha machinery as other shared-VM clients.
use super::{linux, LinuxSyscallContext, Runtime, Word};

const THR_SYSTEM_SCOPE: u32 = 2;
const THR_C_RUNTIME: u32 = 4;
const PARAM_BYTES: usize = 104;
const EINVAL: i32 = 22;
const EFAULT: i32 = 14;
const EOPNOTSUPP: i32 = 95;

fn decode(bytes: &[u8; PARAM_BYTES]) -> Result<linux::ThreadEntry, i32> {
    let word = |n: usize| Word::from_le_bytes(bytes[n * 8..n * 8 + 8].try_into().unwrap());
    let flags = word(8) as u32;
    if flags & !(THR_SYSTEM_SCOPE | THR_C_RUNTIME) != 0 || word(9) != 0 {
        // No suspended start or user-selected real-time priority.
        return Err(EOPNOTSUPP);
    }
    let base = word(2);
    let top = base.checked_add(word(3)).ok_or(EFAULT)?;
    let stack = (top & !15).checked_sub(8).filter(|sp| *sp >= base).ok_or(EFAULT)?;
    Ok(linux::ThreadEntry {
        function: word(0), argument: word(1), stack, tls: word(4), tid: [word(6), word(7)],
    })
}

pub(super) fn create(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext,
) -> Result<(), i32> {
    let [param, size, ..] = context.args;
    let mut bytes = [0; PARAM_BYTES];
    linux::read_guest_slice(runtime, pid, param, bytes.get_mut(..size).ok_or(EINVAL)?)?;
    let entry = decode(&bytes)?;
    if !runtime.memory_access_allowed(pid, entry.function, 1, 4)
        || !runtime.memory_access_allowed(pid, entry.tls, size_of::<Word>(), 1)
        || entry.tid.iter().any(|&tid| tid != 0 &&
            !runtime.memory_access_allowed(pid, tid, size_of::<Word>(), 2))
    {
        return Err(EFAULT);
    }
    // cpu_set_upcall enters with rsp % 16 == 8 and a zero return sentinel.
    linux::write_guest_bytes(runtime, pid, entry.stack, &0usize.to_ne_bytes())?;
    linux::start_thread(runtime, pid, entry)?;
    Ok(())
}

pub(super) fn exit(runtime: &mut Runtime, pid: Word, state: Word) {
    if state == 0 { return; }
    // libthr uses the long value 1 for TID_TERMINATED and waits on
    // exactly this location in pthread_join.
    if linux::write_guest_bytes(runtime, pid, state, &1usize.to_ne_bytes()).is_ok() {
        if let Ok(key) = linux::futex::key(runtime, pid, state, false) {
            let _ = linux::futex::wake_waiters(runtime, key, Word::MAX);
        }
    }
}
