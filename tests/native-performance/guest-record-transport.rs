//! Adapt a fixture's existing guest-memory model to the real record codec.
#![allow(dead_code, unused_imports)]
use super::{read_target_memory, write_target_memory, Runtime, Word};
use core::mem::MaybeUninit;
const EINVAL: i32 = 22;

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/guest_records.rs"]
mod records;
pub(super) use records::*;

fn copyin_owned(
    r: &mut Runtime,
    pid: Word,
    target: Word,
    out: &mut [MaybeUninit<u8>],
) -> Result<(), i32> {
    read_target_memory(r, pid, target, out.len())?;
    unsafe {
        core::ptr::copy_nonoverlapping(
            r.posix_shm as *const MaybeUninit<u8>,
            out.as_mut_ptr(),
            out.len(),
        );
    }
    Ok(())
}
fn copyout_owned(r: &mut Runtime, pid: Word, target: Word, src: &[u8]) -> Result<(), i32> {
    unsafe {
        core::ptr::copy_nonoverlapping(src.as_ptr(), r.posix_shm as *mut u8, src.len());
    }
    write_target_memory(r, pid, target, src.len())
}
