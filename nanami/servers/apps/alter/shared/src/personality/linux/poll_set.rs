use super::*;
use alloc::vec::Vec;
use crate::state::readiness::{PollFd, ReadinessWait};

// Linux copies whole native words through the last descriptor, not the
// full libc fd_set. The supported Linux personalities are both LP64.
const BITS: usize = Word::BITS as usize;
const INLINE_WORDS: usize = 1024 / BITS;

// Keep the usual libc fd_sets on the stack. The raw syscall also accepts
// larger bitmaps. Allocate just the requested words, including zero padding.
fn bitmaps<'a>(
    words: usize, local: &'a mut [Word; 3 * INLINE_WORDS], large: &'a mut Vec<Word>,
) -> Result<[&'a mut [Word]; 3], i32> {
    let storage = if words <= INLINE_WORDS {
        &mut local[..3 * words]
    } else {
        large.try_reserve_exact(3 * words).map_err(|_| ENOMEM)?;
        large.resize(3 * words, 0);
        large.as_mut_slice()
    };
    let (read, rest) = storage.split_at_mut(words);
    let (write, except) = rest.split_at_mut(words);
    Ok([read, write, except])
}

const _: () = assert!(core::mem::size_of::<PollFd>() == LINUX_POLLFD_BYTES);


pub(super) fn read_poll_set(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    wide: &mut Vec<PollFd>,
) -> Result<ReadinessWait, i32> {
    if super::epoll::is_wait(context.number) {
        return super::epoll::wait_set(runtime, pid, context);
    }
    let select = matches!(context.number, SYS_SELECT | SYS_PSELECT6);
    let mut wait = ReadinessWait {
        context,
        unix_io_resource: 0,
        entries: [PollFd::EMPTY; PollFd::INLINE],
        count: 0,
        sources: 0,
        files_generation: 0,
        unix_interests: Default::default(),
        deadline: None,
        select,
    };
    if select {
        let nfds = context.args[0];
        if nfds > LINUX_FD_MAX {
            return Err(EINVAL);
        }
        // Snapshot all three sets before writing anything back (sets may alias).
        let words = nfds.div_ceil(BITS);
        let mut local = [0; 3 * INLINE_WORDS];
        let mut large = Vec::new();
        let mut sets = bitmaps(words, &mut local, &mut large)?;
        if words != 0 {
            for (set, &ptr) in sets.iter_mut().zip(&context.args[1..4]) {
                if ptr != 0 {
                    // Owned native words accept every bit pattern.
                    let bytes = unsafe {
                        core::slice::from_raw_parts_mut(set.as_mut_ptr().cast(), core::mem::size_of_val(*set))
                    };
                    super::guest_memory::copyin_owned(runtime, pid, ptr, bytes)?;
                }
            }
        }
        for word in 0..words {
            let [read, write, except] = sets.each_ref().map(|set| set[word]);
            let mut pending = read | write | except;
            while pending != 0 {
                let offset = pending.trailing_zeros() as usize;
                let fd = word * BITS + offset;
                if fd >= nfds {
                    break;
                }
                pending &= pending - 1;
                let bit = 1usize << offset;
                let events = (if read & bit != 0 { LINUX_POLLIN } else { 0 })
                    | (if write & bit != 0 { LINUX_POLLOUT } else { 0 })
                    | (if except & bit != 0 { LINUX_POLLPRI } else { 0 });
                let entry = PollFd { fd: fd as i32, events, revents: 0 };
                if wait.count < PollFd::INLINE {
                    wait.entries[wait.count] = entry;
                } else {
                    if wait.count == PollFd::INLINE {
                        wide.try_reserve(PollFd::INLINE + 1).map_err(|_| ENOMEM)?;
                        wide.extend_from_slice(&wait.entries);
                    }
                    wide.try_reserve(1).map_err(|_| ENOMEM)?;
                    wide.push(entry);
                }
                wait.count += 1;
            }
        }
    } else {
        let [ptr, count, ..] = context.args;
        if count > LINUX_POLLFD_MAX || count > runtime.nofile_limit(pid) {
            return Err(EINVAL);
        }
        if ptr == 0 && count != 0 {
            return Err(EFAULT);
        }
        if count != 0 {
            let entries = if count <= PollFd::INLINE {
                &mut wait.entries[..count]
            } else {
                wide.try_reserve_exact(count).map_err(|_| ENOMEM)?;
                wide.resize(count, PollFd::EMPTY);
                wide.as_mut_slice()
            };
            // A full set can exceed the POSIX scratch window. PollFd is a
            // repr(C) pair of shorts following an int; all bit patterns are valid.
            let bytes = unsafe {
                core::slice::from_raw_parts_mut(entries.as_mut_ptr().cast(), core::mem::size_of_val(entries))
            };
            super::guest_memory::copyin_owned(runtime, pid, ptr, bytes)?;
        }
        wait.count = count;
    }
    Ok(wait)
}

pub(super) fn write_poll_set(
    runtime: &mut Runtime,
    pid: Word,
    wait: &ReadinessWait,
    wide: &[PollFd],
) -> Result<Word, i32> {
    if super::epoll::is_wait(wait.context.number) {
        return super::epoll::complete(runtime, pid, wait.context);
    }
    let entries = if wait.count <= PollFd::INLINE {
        &wait.entries[..wait.count]
    } else {
        wide
    };
    if wait.select {
        let words = wait.context.args[0].div_ceil(BITS);
        let mut local = [0; 3 * INLINE_WORDS];
        let mut large = Vec::new();
        let sets = bitmaps(words, &mut local, &mut large)?;
        for entry in entries {
            let word = entry.fd as usize / BITS;
            let bit = 1usize << (entry.fd as usize % BITS);
            if entry.events & LINUX_POLLIN != 0
                && entry.revents & (LINUX_POLLIN | LINUX_POLLHUP | LINUX_POLLERR) != 0
            {
                sets[0][word] |= bit;
            }
            if entry.events & LINUX_POLLOUT != 0
                && entry.revents & (LINUX_POLLOUT | LINUX_POLLERR) != 0
            {
                sets[1][word] |= bit;
            }
            if entry.events & LINUX_POLLPRI != 0 && entry.revents & LINUX_POLLPRI != 0 {
                sets[2][word] |= bit;
            }
        }
        if wait.context.args[0] != 0 {
            let size = wait.context.args[0].div_ceil(BITS) * core::mem::size_of::<Word>();
            let mut fields: [(Word, &[u8]); 3] = [(0, &[]); 3];
            let mut count = 0;
            for (set, ptr) in sets.iter().zip(&wait.context.args[1..4]) {
                if *ptr != 0 {
                    // Native LP64 words are initialized, with no padding.
                    fields[count] = (*ptr, unsafe {
                        core::slice::from_raw_parts(set.as_ptr().cast::<u8>(), size)
                    });
                    count += 1;
                }
            }
            // Keep read/write/except ordering, including overlapping sets and
            // the successful prefix before a later copy fault. The existing
            // owned-vector path retains leases or falls back to checked IPC.
            match count {
                0 => {},
                1 => super::copyout_owned(runtime, pid, fields[0].0, fields[0].1)?,
                2 => super::guest_memory::copyout_owned_many(runtime, pid, &[fields[0], fields[1]])?,
                _ => super::guest_memory::copyout_owned_many(runtime, pid, &fields)?,
            }
        }
        Ok(sets.iter().flat_map(|s| s.iter()).map(|set| set.count_ones() as Word).sum())
    } else {
        if !entries.is_empty() {
            let bytes = unsafe {
                core::slice::from_raw_parts(entries.as_ptr().cast::<u8>(), core::mem::size_of_val(entries))
            };
            super::copyout_owned(runtime, pid, wait.context.args[0], bytes)?;
        }
        Ok(entries.iter().filter(|entry| entry.revents != 0).count())
    }
}
