//! Fixed virtual refresh boundaries shared by modern and legacy KMS waits.
use super::*;

pub(super) const WAIT_VBLANK: u32 = 0xc018_643a;

pub(super) fn current(runtime: &Runtime) -> Word {
    (runtime.monotonic_ticks as u128 * ALTER_FB_PRESENT_HZ as u128
        / runtime.monotonic_tick_hz.max(1) as u128)
        .min(Word::MAX as u128) as Word
}

pub(super) fn time_ns(frame: Word) -> Result<Word, i32> {
    let ns = frame as u128 * 1_000_000_000 / ALTER_FB_PRESENT_HZ as u128;
    i64::try_from(ns)
        .map(|value| value as Word)
        .map_err(|_| EINVAL)
}

pub(super) fn deadline(runtime: &Runtime, target: Word) -> Result<Word, i32> {
    let tick =
        (target as u128 * runtime.monotonic_tick_hz as u128).div_ceil(ALTER_FB_PRESENT_HZ as u128);
    Word::try_from(tick).map_err(|_| EINVAL)
}

// Completion depends only on the session clock sampled by the caller.
// A concurrent close and reuse of the fd cannot redirect the reply.
pub(super) fn reply(runtime: &mut Runtime, pid: Word, address: Word) -> Result<Word, i32> {
    let frame = current(runtime);
    let micros = time_ns(frame)? / 1000;
    let mut data = [0; 24];
    data[4..8].copy_from_slice(&(frame as u32).to_le_bytes());
    data[8..16].copy_from_slice(&((micros / 1_000_000) as u64).to_le_bytes());
    data[16..24].copy_from_slice(&((micros % 1_000_000) as u64).to_le_bytes());
    copyout_owned(runtime, pid, address, &data)?;
    Ok(0)
}
