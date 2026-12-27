//! Fixed-size ABI transfers. Sizes come from the syscall ABI, never guest
//! counts. Larger payloads use the existing streaming or owned-buffer paths.
//! No reference into guest memory survives the current checked transfer.
use super::{copyin_owned, copyout_owned, Runtime, Word};
use core::mem::{size_of, MaybeUninit};

// Keep the supervisor end of a scalar transfer aligned so the checked
// Alpha path can also copy a futex word in one load and one store.
#[repr(align(4))]
pub(super) struct WordBuffer<T>(pub(super) T);

pub(crate) fn read_guest_bytes<const N: usize>(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
) -> Result<[u8; N], i32> {
    let mut bytes = WordBuffer([MaybeUninit::uninit(); N]);
    copyin_owned(runtime, pid, address, &mut bytes.0)?;
    // The copy contract initializes the complete destination on success.
    Ok(bytes.0.map(|b| unsafe { b.assume_init() }))
}

pub(crate) fn read_guest_u32(runtime: &mut Runtime, pid: Word, address: Word) -> Result<u32, i32> {
    Ok(u32::from_ne_bytes(read_guest_bytes(runtime, pid, address)?))
}

pub(crate) fn read_guest_words<const N: usize>(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
) -> Result<[Word; N], i32> {
    let mut bytes = [[MaybeUninit::uninit(); size_of::<Word>()]; N];
    copyin_owned(runtime, pid, address, bytes.as_flattened_mut())?;
    // Sample all bytes before decoding. Do not repeat the load on a fault
    // after a partially observed record or after the task has parked.
    Ok(bytes.map(|word| Word::from_ne_bytes(word.map(|b| unsafe { b.assume_init() }))))
}

pub(crate) fn write_guest_words<const N: usize>(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    words: [Word; N],
) -> Result<(), i32> {
    copyout_owned(
        runtime,
        pid,
        address,
        words.map(Word::to_ne_bytes).as_flattened(),
    )
}
