use super::*;
use crate::common::random::Error;

const GRND_NONBLOCK: Word = 1;
const GRND_RANDOM: Word = 2;
const GRND_INSECURE: Word = 4;
const FLAGS: Word = GRND_NONBLOCK | GRND_RANDOM | GRND_INSECURE;
const SMALL_READ_BYTES: usize = 256;

pub(super) fn read_device(runtime: &mut Runtime, pid: Word, buffer: Word, len: Word, nonblock: bool)
    -> Result<Word, i32>
{
    let flags = if nonblock { GRND_NONBLOCK } else { 0 };
    // A character-device read must not report an unsupported syscall. Neither
    // interface substitutes timestamps or placeholder bytes for hardware seed.
    getrandom(runtime, pid, buffer, len, flags).map_err(|error| {
        if error == ENOSYS { EIO } else { error }
    })
}

pub(super) fn getrandom(runtime: &mut Runtime, pid: Word, buffer: Word, len: Word, flags: Word)
    -> Result<Word, i32>
{
    if flags & !FLAGS != 0 || flags & (GRND_RANDOM | GRND_INSECURE) == (GRND_RANDOM | GRND_INSECURE) {
        return Err(EINVAL);
    }
    let bytes = len.min(SMALL_READ_BYTES);
    if bytes == 0 {
        return Ok(0);
    }
    if !runtime.memory_access_allowed(pid, buffer, bytes, LINUX_PROT_WRITE) {
        return Err(EFAULT);
    }
    let mut output = zeroize::Zeroizing::new([0u8; SMALL_READ_BYTES]);
    runtime.random.fill(&mut output[..bytes]).map_err(|error| match error {
        Error::Unsupported => ENOSYS,
        Error::Unavailable if flags & GRND_NONBLOCK != 0 => EAGAIN,
        // Exhausted hardware retries are an I/O failure, not a seeded pool.
        // Never block the entire supervisor or supply clock-derived bytes.
        Error::Unavailable => EIO,
    })?;
    copyout_owned(runtime, pid, buffer, &output[..bytes])?;
    Ok(bytes)
}
