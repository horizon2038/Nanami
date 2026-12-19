// Shared by Alpha's PTE models. Within one synthetic node each descriptor
// increases by one. Preserve each model's per-leaf error injection.
use super::{arch, CapabilityError, Memory};
use a9n_abi::capability_call::address_space::Attribute;

std::thread_local! {
    pub static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static RESULT: std::cell::Cell<Option<(usize, bool)>> = const { std::cell::Cell::new(None) };
}

impl Memory {
    pub(super) fn ready_ram_slots(&self, first: usize, count: usize) -> Option<(usize, usize)> {
        let frame = self.physical_frame_descriptor_from_index(first)?;
        let slot = frame % 2048;
        if slot + count > 2048 || !self.is_pool_frame_descriptor(frame) {
            return None;
        }
        (1..count)
            .all(|i| self.physical_frame_descriptor_from_index(first + i) == Some(frame + i))
            .then_some((frame - slot, slot))
    }
}

pub fn map_range(
    space: usize, va: usize, attr: Attribute, node: usize, slot: usize, count: usize,
) -> (Result<(), CapabilityError>, usize) {
    map_with(va, slot, count, |i| {
        arch::address_space::map(space, node + slot + i, va + 4096 * i, attr)
    })
}

pub(super) fn map_with(
    va: usize, slot: usize, count: usize, mut publish: impl FnMut(usize) -> Result<(), CapabilityError>,
) -> (Result<(), CapabilityError>, usize) {
    assert!((2..=64).contains(&count));
    assert_eq!(va % 4096, 0);
    assert_eq!(va >> 18, (va + count * 4096 - 1) >> 18);
    assert_eq!(va >> 21, (va + count * 4096 - 1) >> 21);
    assert!(slot + count <= 2048);
    CALLS.with(|calls| calls.set(calls.get() + 1));
    let report = RESULT.with(|result| result.take());
    for i in 0..count {
        if report == Some((i, false)) {
            return (Err(CapabilityError::IllegalOperation), i);
        }
        if let Err(error) = publish(i) {
            return (Err(error), i);
        }
    }
    match report {
        Some((done, true)) => (Ok(()), done),
        Some((done, false)) => (Err(CapabilityError::Fatal), done),
        None => (Ok(()), count),
    }
}
