// Model MR2 and a failure after a PTE change, before the TLB acknowledgement.
use super::{arch, CapabilityError};
std::thread_local! {
    pub static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static RESULT: std::cell::Cell<Option<(usize, bool)>> = const { std::cell::Cell::new(None) };
}

pub fn unmap_range(
    space: usize, va: usize, node: usize, slot: usize, count: usize,
) -> (Result<(), CapabilityError>, usize) {
    assert!((3..=64).contains(&count));
    assert_eq!(va >> 18, (va + count * 4096 - 1) >> 18);
    assert!(slot + count <= 2048);
    CALLS.set(CALLS.get() + 1);
    let report = RESULT.take();
    for i in 0..count {
        if report == Some((i, false)) {
            return (Err(CapabilityError::IllegalOperation), i);
        }
        if let Err(error) = arch::address_space::unmap(space, super::range_frame(node, slot + i), va + i * 4096) {
            return (Err(error), i);
        }
    }
    match report {
        Some((done, true)) => (Ok(()), done),
        Some((done, false)) => (Err(CapabilityError::Fatal), done),
        None => (Ok(()), count),
    }
}
