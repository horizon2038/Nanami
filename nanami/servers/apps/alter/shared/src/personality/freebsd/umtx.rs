//! libthr normal mutex and sleep queues. Wait registration, timer service
//! and shared-object identity are common to both Alter personalities.
use super::{linux::{self, futex, EmulationAction}, LinuxSyscallContext, Runtime, Word};
use crate::state::task_sync::{FutexKey, FutexWait, WaitQueue};

const WAIT: Word = 2;
const WAKE: Word = 3;
const MUTEX_UNLOCK: Word = 6;
const CV_WAIT: Word = 8;
const CV_SIGNAL: Word = 9;
const CV_BROADCAST: Word = 10;
const CVWAIT_ABSTIME: Word = 2;
const CVWAIT_CLOCKID: Word = 4;
const WAIT_UINT: Word = 11;
const WAIT_UINT_PRIVATE: Word = 15;
const WAKE_PRIVATE: Word = 16;
const MUTEX_WAIT: Word = 17;
const NWAKE_PRIVATE: Word = 21;
const MUTEX_WAKE2: Word = 22;
const CONTESTED: u32 = 1 << 31;
const PROCESS_SHARED: u32 = 1;
const EPERM: i32 = 1;
const EINVAL: i32 = 22;
const EFAULT: i32 = 14;
const ENOSYS: i32 = 38;
const ETIMEDOUT: i32 = 110;
const FREEBSD_ETIMEDOUT: i32 = 60;

fn u32_at(runtime: &Runtime, pid: Word, address: Word) -> Result<u32, i32> {
    let mut bytes = [0; 4];
    linux::read_guest_slice(runtime, pid, address, &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn word_at(runtime: &Runtime, pid: Word, address: Word) -> Result<Word, i32> {
    let mut bytes = [0; 8];
    linux::read_guest_slice(runtime, pid, address, &mut bytes)?;
    Ok(Word::from_le_bytes(bytes))
}

fn deadline(
    runtime: &mut Runtime, pid: Word, len: Word, address: Word,
) -> Result<Option<Word>, i32> {
    if address == 0 { return Ok(None); }
    // A short size selects the legacy relative timespec. The extended
    // _umtx_time has flags and clockid after the two 64-bit fields.
    let (clock, absolute) = if len >= 24 {
        let flags = u32_at(runtime, pid, address.checked_add(16).ok_or(EFAULT)?)?;
        let id = u32_at(runtime, pid, address.checked_add(20).ok_or(EFAULT)?)?;
        (super::clock(id as Word).ok_or(EINVAL)?, flags & 1 != 0)
    } else {
        (1, false)
    };
    futex::deadline(runtime, pid, address, clock, absolute).map(Some)
}

fn object_key(
    runtime: &Runtime, pid: Word, address: Word, flags: u32, queue: WaitQueue,
) -> Result<FutexKey, i32> {
    if flags & !PROCESS_SHARED != 0 { return Err(ENOSYS); }
    let mut key = futex::key(runtime, pid, address, flags & PROCESS_SHARED == 0)?;
    key.queue = queue;
    Ok(key)
}

fn object_flags(runtime: &Runtime, pid: Word, address: Word) -> Result<u32, i32> {
    u32_at(runtime, pid, address.checked_add(4).ok_or(EFAULT)?)
}

fn unlock(runtime: &mut Runtime, pid: Word, address: Word) -> Result<(), i32> {
    let flags = object_flags(runtime, pid, address)?;
    let key = object_key(runtime, pid, address, flags, WaitQueue::Mutex)?;
    let owner = u32_at(runtime, pid, address)?;
    if (owner & !CONTESTED) as Word != pid { return Err(EPERM); }
    let count = if owner & CONTESTED == 0 { 0 } else { futex::waiter_count(runtime, key) };
    let free = if count > 1 { CONTESTED } else { 0 };
    if futex::compare_exchange(runtime, pid, address, owner, free)? != owner {
        return Err(EINVAL);
    }
    if count != 0 { futex::wake_waiters(runtime, key, 1)?; }
    Ok(())
}

fn condition(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext,
) -> Result<EmulationAction, i32> {
    let [address, op, options, mutex, timeout, _] = context.args;
    let flags = object_flags(runtime, pid, address)?;
    let key = object_key(runtime, pid, address, flags, WaitQueue::Condition)?;
    let flag = |runtime: &Runtime, has_waiters: u32| {
        linux::write_guest_bytes(runtime, pid, address, &has_waiters.to_ne_bytes())
    };
    if op != CV_WAIT {
        let count = if op == CV_SIGNAL { 1 } else { Word::MAX };
        if futex::waiter_count(runtime, key) <= count { flag(runtime, 0)?; }
        futex::wake_waiters(runtime, key, count)?;
        return Ok(EmulationAction::Return(0));
    }
    let clock = if options & CVWAIT_CLOCKID != 0 {
        let id = u32_at(runtime, pid, address.checked_add(8).ok_or(EFAULT)?)?;
        super::clock(id as Word).ok_or(EINVAL)?
    } else { 0 };
    let deadline = if timeout != 0 {
        Some(futex::deadline(runtime, pid, timeout, clock, options & CVWAIT_ABSTIME != 0)?)
    } else { None };
    // A fast signal checks c_has_waiters before trapping. Publish it
    // before dropping the mutex. The dispatcher cannot handle another
    // trap between the unlock and registration. libthr reacquires it.
    if u32_at(runtime, pid, address)? == 0 { flag(runtime, 1)?; }
    let result = unlock(runtime, pid, mutex).and_then(|()| {
        park(runtime, pid, context, key, deadline)
    });
    if result.is_err() && futex::waiter_count(runtime, key) == 0 {
        flag(runtime, 0)?;
    }
    result
}

fn mutex_wake(
    runtime: &mut Runtime, pid: Word, address: Word, key: FutexKey,
) -> Result<(), i32> {
    let count = futex::waiter_count(runtime, key);
    if count == 0 { return Ok(()); }
    // The fast unlock clears the entire word. Preserve the contention
    // indication for any remaining waiters, including if a new owner won.
    let mut observed = u32_at(runtime, pid, address)?;
    for _ in 0..8 {
        if observed & CONTESTED != 0 || (observed == 0 && count == 1) {
            return futex::wake_waiters(runtime, key, 1);
        }
        let previous = futex::compare_exchange(runtime, pid, address, observed, observed | CONTESTED)?;
        if previous == observed {
            return futex::wake_waiters(runtime, key, 1);
        }
        observed = previous;
    }
    // Contending userspace owners repeatedly raced the CAS. All peers
    // retry acquisition in libthr. Do not leave an unmarked sleeper.
    futex::wake_waiters(runtime, key, Word::MAX)
}

pub(super) fn dispatch(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext,
) -> Result<EmulationAction, i32> {
    let [address, op, value, size, timeout, _] = context.args;
    let done = EmulationAction::Return(0);
    match op {
        WAKE | WAKE_PRIVATE => {
            let key = futex::key(runtime, pid, address, op == WAKE_PRIVATE)?;
            futex::wake_waiters(runtime, key, value)?;
            return Ok(done);
        }
        NWAKE_PRIVATE => {
            // kern_umtx consumes a signed count in batches of 128 pointers.
            let count = (value as i32).max(0) as usize;
            let bytes = count.checked_mul(size_of::<Word>()).ok_or(EFAULT)?;
            address.checked_add(bytes).ok_or(EFAULT)?;
            let mut batch = [0; 128 * size_of::<Word>()];
            for offset in (0..bytes).step_by(batch.len()) {
                let len = (bytes - offset).min(batch.len());
                linux::read_guest_slice(runtime, pid, address + offset, &mut batch[..len])?;
                futex::wake_private_batch(runtime, pid, &batch[..len])?;
            }
            return Ok(done);
        }
        CV_WAIT | CV_SIGNAL | CV_BROADCAST => return condition(runtime, pid, context),
        MUTEX_UNLOCK => {
            unlock(runtime, pid, address)?;
            return Ok(done);
        }
        MUTEX_WAKE2 => {
            let key = object_key(runtime, pid, address, value as u32, WaitQueue::Mutex)?;
            mutex_wake(runtime, pid, address, key)?;
            return Ok(done);
        }
        WAIT | WAIT_UINT | WAIT_UINT_PRIVATE | MUTEX_WAIT => {}
        _ => return Err(ENOSYS),
    }
    let deadline = deadline(runtime, pid, size, timeout)?;
    let key = if op == MUTEX_WAIT {
        let flags = object_flags(runtime, pid, address)?;
        let key = object_key(runtime, pid, address, flags, WaitQueue::Mutex)?;
        let owner = u32_at(runtime, pid, address)?;
        if owner & !CONTESTED == 0 { return Ok(done); }
        if owner & CONTESTED == 0
            && futex::compare_exchange(runtime, pid, address, owner, owner | CONTESTED)? != owner
        {
            return Ok(done);
        }
        key
    } else {
        let key = futex::key(runtime, pid, address, op == WAIT_UINT_PRIVATE)?;
        let matched = if op == WAIT {
            word_at(runtime, pid, address)? == value
        } else {
            u32_at(runtime, pid, address)? == value as u32
        };
        if !matched { return Ok(done); }
        key
    };
    park(runtime, pid, context, key, deadline)
}

fn park(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext,
    key: FutexKey, deadline: Option<Word>,
) -> Result<EmulationAction, i32> {
    if deadline.is_some_and(|end| end <= runtime.monotonic_ticks) {
        return Err(ETIMEDOUT);
    }
    futex::park(runtime, pid, context, FutexWait {
        key, bitset: u32::MAX, deadline, timeout_errno: FREEBSD_ETIMEDOUT, result: None,
    })?;
    Ok(EmulationAction::Park)
}
