//! Production advice and residency loops; supervisor transport is observable.
#![allow(dead_code)]
extern crate self as nanami_runtime;
use std::cell::RefCell;
type Word = usize;
mod state { pub const LINUX_FD_MAX: usize = 512; }
pub const OS_MEMORY_RESIDENCY_PAGES: usize = Word::BITS as usize;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
use constants::*;
const BASE: Word = 0x100000;
#[derive(Clone, Copy)]
struct Mapping { base: Word, size: Word, anonymous: bool, prot: Word }
struct Runtime {
    mappings: Vec<Mapping>, posix_shm: Word, posix_shm_size: Word, scratch: Box<[u8]>,
    fresh_range_support: std::cell::Cell<Option<bool>>,
}
impl Runtime {
    fn new(pages: usize) -> Self {
        EFFECTS.with_borrow_mut(|effects| *effects = Effects {
            data: vec![0x5a; pages * LINUX_PAGE_SIZE], resident: vec![true; pages],
            ..Effects::default()
        });
        let mut scratch = vec![0xcc; 65536].into_boxed_slice();
        Self { mappings: vec![Mapping {base: BASE, size: pages * LINUX_PAGE_SIZE, anonymous: true, prot: 3}],
            posix_shm: scratch.as_mut_ptr() as Word, posix_shm_size: scratch.len(), scratch,
            fresh_range_support: std::cell::Cell::new(None) }
    }
    fn mapping_at(&self, _: Word, address: Word) -> Option<Mapping> {
        self.mappings.iter().copied().find(|mapping|
            mapping.base <= address && address - mapping.base < mapping.size)
    }
    fn has_mapping(&self, pid: Word, base: Word, bytes: Word) -> bool {
        let mut cursor = base;
        while cursor < base + bytes {
            let Some(mapping) = self.mapping_at(pid, cursor) else { return false; };
            cursor = (base + bytes).min(mapping.base + mapping.size);
        }
        true
    }
}
#[derive(Default)]
struct Effects {
    peer: bool, probes: usize, supported: bool, proof_error: bool, retained: bool,
    fresh: Vec<(Word, Word, usize)>,
    data: Vec<u8>, resident: Vec<bool>, guarded: bool, preparation_error: bool,
    queries: Vec<(Word, usize)>, writes: Vec<(Word, usize)>, fail_write: Option<usize>,
}
thread_local! { static EFFECTS: RefCell<Effects> = RefCell::new(Effects::default()); }
fn map_request_error(error: i32) -> i32 { error }
mod private_memory {
    pub(super) fn has_active_peer(_: &super::Runtime, _: usize) -> bool {
        super::EFFECTS.with_borrow(|effects| effects.peer)
    }
    pub(super) fn with_vm_quiescence<T>(runtime: &super::Runtime, pid: usize,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
        with_private_write(runtime, pid, 0, 0, operation)
    }
    pub(super) fn with_private_write<T>(_: &super::Runtime, _: usize, _: usize, _: usize,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32>
    {
        super::EFFECTS.with_borrow_mut(|effects| {
            if effects.preparation_error { return Err(super::EIO); }
            effects.guarded = true;
            Ok(())
        })?;
        let result = operation();
        super::EFFECTS.with_borrow_mut(|effects| effects.guarded = false);
        result
    }
}
mod guest_views {
    pub(super) fn invalidate_range(_: &super::Runtime, _: usize, _: usize, _: usize) {
        super::EFFECTS.with_borrow(|effects| assert!(effects.guarded));
    }
}
pub fn request_process_memory_fresh_supported() -> Result<bool, i32> {
    EFFECTS.with_borrow_mut(|effects| {
        effects.probes += 1;
        Ok(effects.supported)
    })
}
pub fn request_process_memory_fresh_range(pid: Word, base: Word, pages: usize) -> Result<bool, i32> {
    EFFECTS.with_borrow_mut(|effects| {
        assert!(!effects.guarded);
        effects.fresh.push((pid, base, pages));
        if effects.proof_error { return Err(EIO); }
        let first = (base - BASE) / LINUX_PAGE_SIZE;
        Ok(!effects.retained && !effects.resident[first..first + pages].contains(&true))
    })
}
pub fn request_process_mapping_release_sparse(_: Word, base: Word, bytes: Word) -> Result<(), i32> {
    EFFECTS.with_borrow_mut(|effects| {
        assert!(effects.guarded);
        if effects.fail_write.is_some() { return Err(EIO); }
        effects.writes.push((base, bytes));
        // Model backing retirement without allocating or walking virtual holes.
        let first = (base - BASE) / LINUX_PAGE_SIZE;
        let end = ((base - BASE + bytes) / LINUX_PAGE_SIZE).min(effects.resident.len());
        for index in first..end {
            effects.resident[index] = false;
            effects.data[index * LINUX_PAGE_SIZE..(index + 1) * LINUX_PAGE_SIZE].fill(0);
        }
        Ok(())
    })
}
pub fn request_process_memory_residency(_: Word, base: Word, pages: usize) -> Result<Word, i32> {
    EFFECTS.with_borrow_mut(|effects| {
        assert!(pages <= OS_MEMORY_RESIDENCY_PAGES);
        effects.queries.push((base, pages));
        let mut bitmap = 0;
        for index in 0..pages {
            if effects.resident[(base - BASE) / LINUX_PAGE_SIZE + index] { bitmap |= 1 << index; }
        }
        Ok(bitmap)
    })
}
pub fn request_process_memory_write(_: Word, base: Word, source: Word, bytes: Word) -> Result<(), i32> {
    EFFECTS.with_borrow_mut(|effects| {
        assert!(effects.guarded);
        if effects.fail_write == Some(effects.writes.len()) { return Err(EIO); }
        let data = unsafe { std::slice::from_raw_parts(source as *const u8, bytes) };
        assert!(data.iter().all(|&byte| byte == 0));
        effects.data[base - BASE..base - BASE + bytes].copy_from_slice(data);
        effects.writes.push((base, bytes));
        Ok(())
    })
}
fn copyout_owned(_: &Runtime, _: Word, destination: Word, bytes: &[u8]) -> Result<(), i32> {
    if destination < LINUX_PAGE_SIZE { return Err(EFAULT); }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), destination as *mut u8, bytes.len()); }
    Ok(())
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/memory_advice.rs"]
mod production;

#[test]
fn empty_discard_with_a_peer_never_reuses_the_absence_proof() {
    let runtime = Runtime::new(65);
    let first = BASE + LINUX_PAGE_SIZE;
    let size = 63 * LINUX_PAGE_SIZE + 1;
    EFFECTS.with_borrow_mut(|effects| {
        effects.peer = true;
        effects.supported = true;
        effects.resident[1..].fill(false);
        effects.preparation_error = true;
    });
    assert_eq!(production::advise(&runtime, 7, first, size, LINUX_MADV_DONTNEED), Ok(0));
    EFFECTS.with_borrow_mut(|effects| {
        assert!(effects.writes.is_empty());
        assert_eq!(effects.fresh, [(7, first, 64)]);
        effects.resident[64] = true;
        effects.preparation_error = false;
    });
    assert_eq!(production::advise(&runtime, 7, first, size, LINUX_MADV_DONTNEED), Ok(0));
    EFFECTS.with_borrow(|effects| {
        assert_eq!(effects.probes, 1);
        assert_eq!(effects.fresh.len(), 2);
        assert_eq!(effects.writes, [(first, 64 * LINUX_PAGE_SIZE)]);
        assert!(!effects.resident[64]);
        assert!(effects.resident[0]);
    });
}

#[test]
fn uncertain_retained_or_unsupported_discard_still_requires_the_stop() {
    for (supported, proof_error, retained) in [(false, false, false), (true, true, false), (true, false, true)] {
        let runtime = Runtime::new(1);
        EFFECTS.with_borrow_mut(|effects| {
            effects.peer = true;
            effects.supported = supported;
            effects.proof_error = proof_error;
            effects.retained = retained;
            effects.resident[0] = false;
            effects.preparation_error = true;
        });
        assert_eq!(production::advise(&runtime, 7, BASE, 1, LINUX_MADV_DONTNEED), Err(EIO));
        EFFECTS.with_borrow(|effects| assert_eq!(effects.fresh.len(), usize::from(supported)));
    }
}

#[test]
fn no_extra_query_for_single_user_hints_files_gaps_or_large_ranges() {
    let mut runtime = Runtime::new(65);
    assert_eq!(production::advise(&runtime, 7, BASE, 1, LINUX_MADV_DONTNEED), Ok(0));
    EFFECTS.with_borrow_mut(|effects| { effects.peer = true; effects.supported = true; });
    assert_eq!(production::advise(&runtime, 7, BASE, 1, LINUX_MADV_FREE), Ok(0));
    assert_eq!(production::advise(&runtime, 7, BASE, 65*4096, LINUX_MADV_DONTNEED), Ok(0));
    assert_eq!(production::advise(&runtime, 7, BASE-4096, 1, LINUX_MADV_DONTNEED), Err(ENOMEM));
    runtime.mappings[0].anonymous = false;
    assert_eq!(production::advise(&runtime, 7, BASE, 1, LINUX_MADV_DONTNEED), Err(EOPNOTSUPP));
    EFFECTS.with_borrow(|effects| {
        assert_eq!(effects.probes, 0);
        assert!(effects.fresh.is_empty());
        assert_eq!(effects.writes, [(BASE, 4096), (BASE, 65*4096)]);
    });
}

#[test]
fn dontneed_zeroes_only_the_rounded_range_and_keeps_all_permissions() {
    for prot in 0..8 {
        let mut runtime = Runtime::new(8);
        runtime.mappings[0].prot = prot;
        assert_eq!(production::advise(&runtime, 7, BASE + LINUX_PAGE_SIZE, 4097, LINUX_MADV_DONTNEED), Ok(0));
        EFFECTS.with_borrow(|effects| {
            assert!(effects.data[..4096].iter().all(|&byte| byte == 0x5a));
            assert!(effects.data[4096..12288].iter().all(|&byte| byte == 0));
            assert!(effects.data[12288..].iter().all(|&byte| byte == 0x5a));
        });
        assert_eq!(runtime.mappings[0].prot, prot);
    }
}

#[test]
fn sparse_discard_uses_one_release_without_residency_walks_or_population() {
    let runtime = Runtime::new(130);
    EFFECTS.with_borrow_mut(|effects| {
        effects.resident.fill(false);
        effects.resident[2..40].fill(true);
        effects.resident[65] = true;
    });
    assert_eq!(production::advise(&runtime, 7, BASE, 130 * 4096, LINUX_MADV_DONTNEED), Ok(0));
    EFFECTS.with_borrow(|effects| {
        assert!(effects.queries.is_empty());
        assert!(effects.resident.iter().all(|&present| !present));
        assert_eq!(effects.writes, [(BASE, 130 * 4096)]);
    });
}

#[test]
fn files_shared_mappings_and_unmapped_gaps_fail_before_any_zeroing() {
    for hole in [false, true] {
        let mut runtime = Runtime::new(2);
        runtime.mappings[0].size = 4096;
        if !hole {
            runtime.mappings.push(Mapping { base: BASE + 4096, size: 4096, anonymous: false, prot: 3 });
        }
        assert_eq!(production::advise(&runtime, 7, BASE, 8192, LINUX_MADV_DONTNEED),
            Err(if hole { ENOMEM } else { EOPNOTSUPP }));
        EFFECTS.with_borrow(|effects| assert!(effects.queries.is_empty() && effects.writes.is_empty()));
    }
}

#[test]
fn failed_preparation_or_copy_is_not_reported_as_success() {
    let runtime = Runtime::new(32);
    EFFECTS.with_borrow_mut(|effects| effects.preparation_error = true);
    assert_eq!(production::advise(&runtime, 7, BASE, 32*4096, LINUX_MADV_DONTNEED), Err(EIO));
    EFFECTS.with_borrow_mut(|effects| {
        assert!(effects.writes.is_empty());
        effects.preparation_error = false;
        effects.fail_write = Some(1);
    });
    assert_eq!(production::advise(&runtime, 7, BASE, 32*4096, LINUX_MADV_DONTNEED), Err(EIO));
    EFFECTS.with_borrow(|effects| assert!(effects.writes.is_empty()));
}

#[test]
fn hundred_gibibyte_reservations_discard_only_backing_without_a_virtual_page_walk() {
    let mut runtime = Runtime::new(1);
    runtime.mappings[0].size = 128usize << 30;
    assert_eq!(production::advise(&runtime, 7, BASE, 128usize << 30, LINUX_MADV_DONTNEED), Ok(0));
    EFFECTS.with_borrow(|effects| {
        assert!(effects.queries.is_empty());
        assert_eq!(effects.writes, [(BASE, 128usize << 30)]);
    });
}

#[test]
fn hints_do_not_claim_prefault_or_eviction_and_validate_zero_length_advice() {
    let runtime = Runtime::new(1);
    for advice in [LINUX_MADV_NORMAL, LINUX_MADV_FREE, LINUX_MADV_COLD] {
        assert_eq!(production::advise(&runtime, 7, BASE, 4096, advice), Ok(0));
    }
    for advice in [LINUX_MADV_POPULATE_READ, LINUX_MADV_POPULATE_WRITE, LINUX_MADV_PAGEOUT] {
        assert_eq!(production::advise(&runtime, 7, BASE, 4096, advice), Err(EOPNOTSUPP));
    }
    assert_eq!(production::advise(&runtime, 7, BASE, 0, 99), Err(EINVAL));
    assert_eq!(production::advise(&runtime, 7, BASE+1, 4096, LINUX_MADV_DONTNEED), Err(EINVAL));
    assert_eq!(production::advise(&runtime, 7, BASE, Word::MAX, LINUX_MADV_DONTNEED), Err(EINVAL));
    EFFECTS.with_borrow(|effects| assert!(effects.writes.is_empty()));
}

#[test]
fn mincore_returns_backing_bits_in_batches_without_faulting_and_checks_output() {
    let runtime = Runtime::new(130);
    EFFECTS.with_borrow_mut(|effects| {
        for (index, present) in effects.resident.iter_mut().enumerate() { *present = index % 3 == 0; }
    });
    let mut output = [0xa5; 132];
    assert_eq!(production::mincore(&runtime, 7, BASE, 129*4096 + 1, output[1..].as_mut_ptr() as Word), Ok(0));
    assert_eq!((output[0], output[131]), (0xa5,0xa5));
    for index in 0..130 { assert_eq!(output[index + 1], u8::from(index % 3 == 0)); }
    assert_eq!(production::mincore(&runtime, 7, BASE, 4096, 0), Err(EFAULT));
    assert_eq!(production::mincore(&runtime, 7, BASE+1, 4096, 0), Err(EINVAL));
    assert_eq!(production::mincore(&runtime, 7, BASE, 131*4096, 0), Err(ENOMEM));
    assert_eq!(production::mincore(&runtime, 7, BASE, 0, 0), Ok(0));
    EFFECTS.with_borrow(|effects| assert!(effects.writes.is_empty()));
}
