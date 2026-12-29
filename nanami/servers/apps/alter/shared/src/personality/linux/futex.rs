//! Serialized compare/register and wake at the Linux personality boundary.
//! Memfd aliases use backing identity plus byte offset. Anonymous waits
//! keep the private and unflagged queues distinct even at the same VA.
use super::*;
use crate::state::task_sync::{FutexDomain, FutexKey, FutexWait, WaitQueue};

const PRIVATE: Word = 128;
const CLOCK_REALTIME: Word = 256;
const WAIT: Word = 0;
const WAKE: Word = 1;
const WAIT_BITSET: Word = 9;
const WAKE_BITSET: Word = 10;

pub(crate) fn key(runtime: &Runtime, pid: Word, address: Word, private: bool) -> Result<FutexKey, i32> {
    if address & 3 != 0 {
        return Err(EINVAL);
    }
    if !private {
        if let Some((id, mapping)) = super::memfd::mapping_at(runtime, pid, address) {
            if mapping.shared {
                return Ok(FutexKey {
                    queue: WaitQueue::Address,
                    scope: id,
                    address: mapping.offset + address - mapping.base,
                    domain: FutexDomain::SharedMemfd,
                });
            }
        }
    }
    Ok(FutexKey {
        queue: WaitQueue::Address,
        scope: runtime.vm_group(pid),
        address,
        domain: if private { FutexDomain::Private } else { FutexDomain::SharedAnonymous },
    })
}

pub(super) fn set_tid(runtime: &mut Runtime, pid: Word, address: Word) -> Result<Word, i32> {
    runtime.managed_process(pid).ok_or(ESRCH)?;
    runtime.tasks.ensure(pid).ok_or(ENOMEM)?.clear_tid = address;
    Ok(pid)
}

pub(super) fn set_robust(
    runtime: &mut Runtime,
    pid: Word,
    head: Word,
    bytes: Word,
) -> Result<Word, i32> {
    if bytes != 24 {
        return Err(EINVAL);
    }
    runtime.tasks.ensure(pid).ok_or(ENOMEM)?.robust_list = head;
    Ok(0)
}

pub(super) fn get_robust(
    runtime: &mut Runtime,
    pid: Word,
    target: Word,
    head: Word,
    bytes: Word,
) -> Result<Word, i32> {
    let target = if target == 0 { pid } else { target };
    runtime
        .managed_process(target)
        .filter(|process| !process.exited)
        .ok_or(ESRCH)?;
    let pointer = runtime.tasks.get(target).map_or(0, |task| task.robust_list);
    write_guest_u64(runtime, pid, head, pointer)?;
    write_guest_u64(runtime, pid, bytes, 24)?;
    Ok(0)
}

fn abandon_lock(runtime: &mut Runtime, pid: Word, node: Word, offset: isize) {
    const TID_MASK: u32 = 0x3fff_ffff;
    const OWNER_DIED: u32 = 1 << 30;
    const WAITERS: u32 = 1 << 31;
    // PI robust mutexes require priority inheritance, not ordinary futex wake.
    if node & 1 != 0 {
        return;
    }
    let Some(address) = node
        .checked_add_signed(offset)
        .filter(|address| *address != 0 && *address & 3 == 0)
    else {
        return;
    };
    let Ok(mut observed) = read_guest_u32(runtime, pid, address) else { return; };
    let Some(owner) = runtime.managed_process(pid)
        .map(|task| task.rootfs.pid_namespace.local(pid) as u32) else { return; };
    for _ in 0..8 {
        if observed & TID_MASK != owner {
            return;
        }
        let desired = (observed & WAITERS) | OWNER_DIED;
        let Ok(previous) = compare_exchange(runtime, pid, address, observed, desired) else {
            return;
        };
        if previous == observed {
            if observed & WAITERS != 0 {
                if let Ok(key) = key(runtime, pid, address, false) {
                    let _ = wake(runtime, key, 1, u32::MAX, None);
                }
            }
            return;
        }
        observed = previous;
    }
}

fn abandon_robust_list(runtime: &mut Runtime, pid: Word, head: Word) {
    if head == 0 { return; }
    let Ok([mut node, offset, pending]) = read_guest_words(runtime, pid, head) else { return; };
    let offset = offset as isize;
    // Linux bounds malicious/cyclic lists too. Save next before overwriting a lock.
    for _ in 0..2048 {
        if node & !1 == head || node & !1 == 0 {
            break;
        }
        let Ok([next]) = read_guest_words(runtime, pid, node & !1) else { break; };
        if node != pending {
            abandon_lock(runtime, pid, node, offset);
        }
        node = next;
    }
    if pending != 0 {
        abandon_lock(runtime, pid, pending, offset);
    }
}

fn waiting(runtime: &Runtime, pid: Word) -> bool {
    runtime.managed_process(pid).is_some_and(|process| {
        !process.exited && process.signal_waiting && process.signal_context.number == SYS_FUTEX
    })
}

pub(super) fn next_deadline(runtime: &Runtime) -> Option<Word> {
    runtime
        .tasks
        .waiters()
        .filter_map(|(pid, wait)| {
            if wait.result.is_some() {
                return None;
            }
            // An untimed wait cannot contribute to the alarm. Avoid the
            // managed-process lookup until a deadline actually exists.
            let deadline = wait.deadline?;
            waiting(runtime, pid).then_some(deadline)
        })
        .min()
}

fn complete(
    runtime: &mut Runtime, pid: Word, value: isize, task_index: usize, waker: Option<Word>,
) {
    let Some(process) = runtime.managed_process_mut(pid) else {
        return;
    };
    let (pcb, context, personality) = (process.pcb, process.signal_context, process.personality);
    process.signal_waiting = false;
    if let Some(task) = runtime.tasks.ensure_at(task_index, pid) {
        task.wait = None;
    }
    record_syscall_result(runtime, pid, context.number, value);
    if crate::process::write_personality_syscall_return(pcb, context, value, personality).is_ok() {
        let _ = runtime.resume_guest_by(pid, pcb, waker);
    }
}

pub(super) fn pump(runtime: &mut Runtime) {
    pump_from(runtime, 0, None, true);
}

// A targeted wake only needs pending completions and waits which
// could be due or change the active alarm. Leave covered stale rows
// for the next full sweep, replacement at park, or task removal.
fn needs_completion_check(runtime: &Runtime, wait: &FutexWait) -> bool {
    wait.result.is_some() || poll_wait::can_change_alarm(runtime, wait.deadline)
}

/// Report when removing a wait could change the active alarm, including
/// a timeout unrelated to the address that triggered this pass.
fn pump_from(
    runtime: &mut Runtime, mut cursor: usize, handoff: Option<(Word, Word)>, sweep: bool,
) -> bool {
    let now = runtime.monotonic_ticks;
    let mut rearm = false;
    // This walk only updates existing Task.wait fields. No helper inserts or
    // removes task rows, so slot order stays stable without a snapshot Vec.
    while let Some((pid, wait)) = runtime.tasks.next_waiter(&mut cursor) {
        // A targeted wake has marked every selected row.
        if !sweep && !needs_completion_check(runtime, &wait) {
            continue;
        }
        if !waiting(runtime, pid) {
            rearm |= poll_wait::can_change_alarm(runtime, wait.deadline);
            if let Some(task) = runtime.tasks.ensure_at(cursor - 1, pid) {
                task.wait = None;
            }
            continue;
        }
        let value = wait.result.or_else(|| {
            wait.deadline
                .filter(|deadline| *deadline <= now)
                .map(|_| -(wait.timeout_errno as isize))
        });
        if let Some(value) = value {
            rearm |= poll_wait::can_change_alarm(runtime, wait.deadline);
            // A condition variable exposes the presence of kernel waiters
            // in its first word. Signals clear it on wake. A timeout also
            // removes a waiter, even if its thread is currently stopped.
            if wait.key.queue == WaitQueue::Condition && wait.result.is_none()
                && waiter_count(runtime, wait.key) == 1
            {
                if let Some(process) = runtime.managed_process(pid) {
                    let address = process.signal_context.args[0];
                    let _ = write_guest_u32(runtime, pid, address, 0);
                }
            }
            if runtime.is_signal_stopped(pid) {
                if let Some(wait) = runtime
                    .tasks
                    .ensure_at(cursor - 1, pid)
                    .and_then(|task| task.wait.as_mut())
                {
                    wait.result = Some(value);
                }
            } else {
                // This pass also drains unrelated timeouts and previously
                // stopped tasks. Only the selected waiter has a known waker.
                let by = handoff.filter(|&(_, target)| target == pid).map(|(by, _)| by);
                complete(runtime, pid, value, cursor - 1, by);
            }
        }
    }
    rearm
}

fn wake(
    runtime: &mut Runtime, key: FutexKey, count: Word, bitset: u32, caller: Option<Word>,
) -> Result<Word, i32> {
    let waker = caller.filter(|_| count == 1 && key.domain == FutexDomain::Private);
    wake_matching(runtime, count, waker, |wait| wait.key == key && wait.bitset & bitset != 0)
}

fn wake_matching(
    runtime: &mut Runtime, count: Word, waker: Option<Word>, matches: impl Fn(&FutexWait) -> bool,
) -> Result<Word, i32> {
    let mut handoff = None;
    let mut cursor = 0;
    let mut woken = 0;
    let mut first = None;
    while woken < count {
        let Some((pid, wait)) = runtime.tasks.next_waiter(&mut cursor) else { break; };
        let matched = wait.result.is_none() && matches(&wait);
        // Skip the same unrelated prefix in the completion pass.
        if !matched && !needs_completion_check(runtime, &wait) { continue; }
        first.get_or_insert(cursor - 1);
        if !matched || !waiting(runtime, pid) { continue; }
        // Mark every selected result before pumping completions, as before.
        // Updating this row does not change another row's eligibility/order.
        if let Some(wait) = runtime
            .tasks
            .ensure_at(cursor - 1, pid)
            .and_then(|task| task.wait.as_mut())
        {
            wait.result = Some(0);
            handoff = waker.map(|by| (by, pid));
        }
        woken += 1;
    }
    // On a complete miss the cursor is at the end. For a zero-count wake
    // it stays at zero so timeouts and pending results still get delivered.
    if pump_from(runtime, first.unwrap_or(cursor), handoff, false) {
        arm_clock_timer(runtime)?;
    }
    Ok(woken)
}

/// Both personalities serialize the value check and queue insertion
/// within one fault dispatch. Never spin in Alter waiting for another task.
pub(crate) fn park(
    runtime: &mut Runtime, pid: Word, mut context: LinuxSyscallContext, wait: FutexWait,
) -> Result<(), i32> {
    context.number = SYS_FUTEX;
    let previous = runtime.tasks.ensure(pid).ok_or(ENOMEM)?.wait.replace(wait);
    if !runtime.park_signal_waiter(pid, Word::MAX, context) {
        runtime.tasks.ensure(pid).unwrap().wait = None;
        return Err(ESRCH);
    }
    // An interrupted timed wait can leave a stale entry until the next pump.
    // A strictly earlier live alarm covers both changes. Its handler
    // revisits the remaining waits before programming the next alarm.
    if !poll_wait::can_change_alarm(runtime, wait.deadline)
        && !poll_wait::can_change_alarm(runtime, previous.and_then(|old| old.deadline))
    {
        return Ok(());
    }
    if let Err(errno) = arm_clock_timer(runtime) {
        runtime.tasks.ensure(pid).unwrap().wait = None;
        runtime.managed_process_mut(pid).unwrap().signal_waiting = false;
        return Err(errno);
    }
    Ok(())
}

pub(crate) fn wake_waiters(runtime: &mut Runtime, key: FutexKey, count: Word) -> Result<(), i32> {
    wake(runtime, key, count, u32::MAX, None).map(drop)
}

/// One task walk, completion pump and timer rearm for a libthr deferred wake.
pub(crate) fn wake_private_batch(
    runtime: &mut Runtime, pid: Word, addresses: &[u8],
) -> Result<(), i32> {
    let scope = runtime.vm_group(pid);
    wake_matching(runtime, Word::MAX, None, |wait| {
        wait.key.queue == WaitQueue::Address && wait.key.domain == FutexDomain::Private
            && wait.key.scope == scope
            && addresses.chunks_exact(size_of::<Word>())
                .any(|bytes| bytes == wait.key.address.to_ne_bytes())
    }).map(drop)
}

pub(crate) fn waiter_count(runtime: &Runtime, key: FutexKey) -> usize {
    runtime.tasks.waiters()
        .filter(|(pid, wait)| wait.key == key && wait.result.is_none() && waiting(runtime, *pid))
        .count()
}

pub(crate) fn deadline(
    runtime: &mut Runtime, pid: Word, address: Word, clock: Word, absolute: bool,
) -> Result<Word, i32> {
    Ok(clocks::sleep_deadline(runtime, pid, address, clock, absolute)?
        .unwrap_or(runtime.monotonic_ticks))
}

/// Protect copy-on-write pages just as for Linux robust list cleanup.
pub(crate) fn compare_exchange(
    runtime: &Runtime, pid: Word, address: Word, old: u32, new: u32,
) -> Result<u32, i32> {
    if !runtime.memory_access_allowed(pid, address, 4, LINUX_PROT_WRITE) {
        return Err(EFAULT);
    }
    super::private_memory::with_private_write(runtime, pid, address, 4, || {
        nanami_runtime::request_process_memory_compare_exchange_u32(pid, address, old, new)
            .map_err(|_| EFAULT)
    })
}

pub(super) fn dispatch(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    let result = (|| {
        let [address, operation, value, timeout, _, bits] = context.args;
        let command = operation & !(PRIVATE | CLOCK_REALTIME);
        if !matches!(command, WAIT | WAKE | WAIT_BITSET | WAKE_BITSET) {
            return Err(ENOSYS);
        }
        if operation & CLOCK_REALTIME != 0 && command != WAIT_BITSET {
            return Err(ENOSYS);
        }
        let key = key(runtime, pid, address, operation & PRIVATE != 0)?;
        let bitset = if matches!(command, WAIT_BITSET | WAKE_BITSET) {
            bits as u32
        } else {
            u32::MAX
        };
        if bitset == 0 {
            return Err(EINVAL);
        }
        if matches!(command, WAKE | WAKE_BITSET) {
            // The original Linux futex ABI compares the signed 32-bit limit
            // after selecting each waiter. A nonpositive limit can select one.
            let count = (value as i32).max(1) as Word;
            return wake(runtime, key, count, bitset, Some(pid)).map(Some);
        }
        // The server accepts no wake syscall between this read and queue insertion.
        // A concurrent waker blocks in Alter IPC until registration is complete.
        let deadline = if timeout == 0 {
            None
        } else {
            let absolute = command == WAIT_BITSET;
            let clock = if operation & CLOCK_REALTIME != 0 {
                0
            } else {
                1
            };
            Some(deadline(runtime, pid, timeout, clock, absolute)?)
        };
        if read_guest_u32(runtime, pid, address)? != value as u32 {
            return Err(EAGAIN);
        }
        if deadline.is_some_and(|deadline| deadline <= runtime.monotonic_ticks) {
            return Err(ETIMEDOUT);
        }
        park(runtime, pid, context, FutexWait {
            key, bitset, deadline, timeout_errno: ETIMEDOUT, result: None,
        })?;
        Ok(None)
    })();
    let action = match result {
        Ok(None) => EmulationAction::Park,
        Ok(Some(value)) => EmulationAction::Return(value as isize),
        Err(errno) => EmulationAction::Return(-(errno as isize)),
    };
    record_action_result(runtime, pid, context.number, action);
    action
}

pub(super) fn exit(runtime: &mut Runtime, pid: Word) {
    let robust = runtime.tasks.get(pid).map_or(0, |task| task.robust_list);
    abandon_robust_list(runtime, pid, robust);
    let address = runtime.tasks.get(pid).map_or(0, |task| task.clear_tid);
    runtime.tasks.remove(pid);
    if address != 0 && write_guest_u32(runtime, pid, address, 0).is_ok() {
        for private in [false, true] {
            if let Ok(key) = key(runtime, pid, address, private) {
                let _ = wake(runtime, key, 1, u32::MAX, None);
            }
        }
    }
}
