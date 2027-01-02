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
struct Runtime { mappings: Vec<Mapping>, posix_scratch: Word, posix_scratch_size: Word, scratch: Box<[u8]> }
impl Runtime {
    fn new(pages: usize) -> Self {
        EFFECTS.with_borrow_mut(|effects| *effects = Effects {
            data: vec![0x5a; pages * LINUX_PAGE_SIZE], resident: vec![true; pages],
            ..Effects::default()
        });
        let mut scratch = vec![0xcc; 65536].into_boxed_slice();
        Self { mappings: vec![Mapping {base: BASE, size: pages * LINUX_PAGE_SIZE, anonymous: true, prot: 3}],
            posix_scratch: scratch.as_mut_ptr() as Word, posix_scratch_size: scratch.len(), scratch }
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
    data: Vec<u8>, resident: Vec<bool>, guarded: bool, preparation_error: bool,
    queries: Vec<(Word, usize)>, writes: Vec<(Word, usize)>, fail_write: Option<usize>,
}
thread_local! { static EFFECTS: RefCell<Effects> = RefCell::new(Effects::default()); }
fn map_request_error(error: i32) -> i32 { error }
mod private_memory {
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
fn mempolicy_reports_node_zero_only_in_the_allowed_set() {
    let runtime = Runtime::new(1);
    let mut mode = -1i32;
    let mut mask = [Word::MAX; 3];
    let policy = (&mut mode as *mut i32) as Word;
    let nodes = mask.as_mut_ptr() as Word;
    for (flags, addr, expected) in [(0, 0, 0), (2, BASE, 0), (3, BASE + 5, 0), (4, 0, 1)] {
        mode = -1;
        mask.fill(Word::MAX);
        assert_eq!(
            production::get_mempolicy(&runtime, 7, [policy, nodes, 128, addr, flags, 0]),
            Ok(0)
        );
        assert_eq!(mode, 0);
        assert_eq!(mask, [expected, 0, Word::MAX]);
    }
    mask.fill(Word::MAX);
    assert_eq!(production::get_mempolicy(&runtime, 7, [0, nodes, 65, 0, 4, 0]), Ok(0));
    assert_eq!(mask, [1, Word::MAX, Word::MAX]);
    assert_eq!(production::get_mempolicy(&runtime, 7, [0, 0, 0, 0, 0, 0]), Ok(0));
}

#[test]
fn mempolicy_checks_flags_mapping_permissions_and_copyout_bounds() {
    let mut runtime = Runtime::new(1);
    runtime.mappings[0].prot = 0;
    let query = |mode, mask, bits, addr, flags| {
        production::get_mempolicy(&runtime, 7, [mode, mask, bits, addr, flags, 0])
    };
    for flags in [0, 1, 5, 6, 7, 8, Word::MAX] {
        assert_eq!(query(0, 0, 0, BASE, flags), Err(EINVAL));
    }
    assert_eq!(query(0, 0, 0, 0, 1), Err(EINVAL));
    assert_eq!(query(0, 0, 0, BASE, 2), Ok(0));
    assert_eq!(query(0, 0, 0, BASE, 3), Err(EFAULT));
    assert_eq!(query(0, 0, 0, BASE - 1, 2), Err(EFAULT));
    assert_eq!(query(0, 1, 0, 0, 4), Err(EINVAL));
    assert_eq!(query(0, 1, Word::MAX, 0, 4), Err(EINVAL));
    assert_eq!(query(0, 1, 64, 0, 4), Err(EFAULT));
    assert_eq!(query(1, 0, 0, 0, 0), Err(EFAULT));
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
