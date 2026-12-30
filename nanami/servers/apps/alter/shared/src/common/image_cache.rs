//! File snapshots with optional parsed ELF metadata, keyed by open-file identity.
extern crate alloc;
use self::alloc::boxed::Box;
use crate::elf::ElfMetadata;
use nanami_runtime::Word;

pub const LARGE_READONLY_WORKING_SET: bool = match option_env!("NANAMI_CACHE_LARGE_READONLY") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => cfg!(feature = "large-readonly-cache"),
};
// The ordinary snapshot budget includes completed large libraries. On
// machines with enough free RAM one large main ELF can be held separately,
// in an existing owner slot, up to this same limit.
pub const MAX_RETAINED_BYTES: Word = if LARGE_READONLY_WORKING_SET && IMMUTABLE_STORAGE { 512 * 1024 * 1024 } else { 64 * 1024 * 1024 };
// Retention is not permission to turn a larger mmap into a synchronous fill.
pub const MAX_MAPPING_BYTES: Word = 64 * 1024 * 1024;
// Keep the same 112 slots available to large owners. Under the larger
// byte budget, use the extra slots for frequently remapped small DSOs.
pub const ENTRIES: usize = if LARGE_READONLY_WORKING_SET && IMMUTABLE_STORAGE { 256 } else { 128 };
const SMALL_READONLY_BYTES: Word = 256 * 1024;
pub(crate) const SMALL_READONLY_OWNERS: usize = ENTRIES - 112;
const _: () = assert!(ENTRIES % 64 == 0);
const _: () = assert!(MAX_MAPPING_BYTES <= MAX_RETAINED_BYTES);
// Ordinary fills, including interpreters and writable mappings, stop here.
// Fully read, versioned main executables can use the sealed source budget.
pub const MAX_IMAGE_BYTES: Word = 2 * 1024 * 1024;
const PAGE_BYTES: Word = 4096;
const KEY_BUCKETS: usize = 64;
const RANGE_BUCKETS: usize = 64;
const RANGE_SHIFT: u32 = 20;

#[cfg(test)]
std::thread_local! {
    static QUERY_COUNTS: core::cell::Cell<(usize, usize)> = const { core::cell::Cell::new((0, 0)) };
    static RETAINED_SLOT_VISITS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
pub fn take_query_counts() -> (usize, usize) {
    QUERY_COUNTS.with(|counts| counts.replace((0, 0)))
}
// Dedicated sealed backing lets readonly private mappings share file pages.
// Keep an explicit optout for the ordinary in-place heap policy.
pub const IMMUTABLE_STORAGE: bool = match option_env!("NANAMI_IMMUTABLE_SNAPSHOTS") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => cfg!(target_arch = "x86_64"),
};
pub const UNMAPPED_SOURCES: bool = match option_env!("NANAMI_UNMAPPED_IMAGE_SOURCES") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => cfg!(target_arch = "x86_64"),
};

/// Reuse the negotiated source builder when a readonly mapping spans
/// multiple I/O windows. Keep the admission and dispatch budgets unchanged.
pub const STREAMED_SOURCES: bool = IMMUTABLE_STORAGE && UNMAPPED_SOURCES
    && match option_env!("NANAMI_STREAMED_SOURCES") {
        Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
        None => cfg!(target_arch = "x86_64"),
    };

/// A loader may map all LOAD bytes while leaving nonloaded file metadata out.
/// Keep the leading readonly LOAD resident: the dynamic loader reads its hash,
/// symbol/version and relocation tables before remapping executable LOADs.
const EXACT_ELF_PREFIX: bool = match option_env!("NANAMI_EXACT_ELF_PREFIX") {
    Some(value) => value.len() != 1 || value.as_bytes()[0] != b'0',
    None => true,
};
const ELF_DEFER_MIN_BYTES: Word = if EXACT_ELF_PREFIX { 2 * PAGE_BYTES } else { 256 * 1024 };

pub fn deferred_elf_prefix(metadata: &ElfMetadata, bytes: Word) -> Option<Word> {
    const PREFIX: Word = 64 * 1024;
    if bytes < ELF_DEFER_MIN_BYTES || metadata.elf_type != 3 { return None; }
    let headers = metadata.program_header_count.checked_mul(metadata.program_header_entry_size)?
        .checked_add(metadata.program_header_offset)?;
    let backed = bytes.checked_add(PAGE_BYTES - 1)? & !(PAGE_BYTES - 1);
    let segments = metadata.segments.get(..metadata.load_segment_count)?;
    if headers > PREFIX || headers > backed
        || !segments.iter().any(|segment| segment.flags & 1 != 0 && segment.file_size != 0)
        || !segments.iter().all(|segment| segment.offset.checked_add(segment.file_size)
            .is_some_and(|end| end <= backed)) { return None; }
    // Initial R reservations are followed by segment remaps. Publishing an
    // arbitrary 64-KiB prefix needlessly installs PTEs which those remaps will
    // immediately replace, especially for small DSOs. Headers and complete
    // leading R-only LOADs are the actual eager working set. Other accesses
    // retain the ordinary initialized-snapshot fault/population path.
    let mut prefix = if EXACT_ELF_PREFIX {
        headers.checked_add(PAGE_BYTES - 1)?.max(PAGE_BYTES) & !(PAGE_BYTES - 1)
    } else { PREFIX };
    for segment in segments {
        if segment.offset == 0 && segment.flags == 4 {
            let end = segment.file_size.checked_add(PAGE_BYTES - 1)? & !(PAGE_BYTES - 1);
            prefix = prefix.max(end);
        }
    }
    Some(prefix)
}

/// One bit per owner. Iterate in slot order for both lookup ties and
/// retirement. Iteration consumes a copy, leaving the indexes intact.
#[derive(Clone, Copy)]
pub struct Slots([u64; ENTRIES / 64]);

impl Slots {
    const EMPTY: Self = Self([0; ENTRIES / 64]);

    fn insert(&mut self, index: usize) {
        self.0[index / 64] |= 1 << (index % 64);
    }

    fn remove(&mut self, index: usize) {
        self.0[index / 64] &= !(1 << (index % 64));
    }

    pub fn contains(&self, index: usize) -> bool {
        self.0[index / 64] & (1 << (index % 64)) != 0
    }

    pub fn indices(self) -> impl Iterator<Item = usize> {
        self.0.into_iter().enumerate().flat_map(|(word, mut bits)| {
            core::iter::from_fn(move || {
                if bits == 0 { return None; }
                let index = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                Some(index)
            })
        })
    }
}

#[derive(Clone, Copy)]
pub struct MappingReplacement {
    pub slot: usize,
    pub victims: Slots,
}

#[derive(Clone, Copy)]
pub struct CachedImage {
    pub identity: Word,
    pub address: Word,
    pub size: Word,
    pub capacity: Word,
    // Alpha can use backing without native PTEs. CPU consumers must first
    // finish a read-only mapping and clear this bit after its acknowledgement.
    pub source_only: bool,
    retirement: Retirement,
    used: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Retirement { Live, Retry, Uncertain }

impl CachedImage {
    pub fn retiring(&self) -> bool { self.retirement != Retirement::Live }
    pub fn can_retire(&self) -> bool { self.retirement != Retirement::Uncertain }
    fn superseded_by(&self, identity: Word) -> bool {
        identity >> 32 != 0 && self.identity >> 32 != 0
            && self.identity != identity && self.identity as u32 == identity as u32
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    #[test]
    fn extra_main_requires_both_memory_limits_and_a_versioned_exec_miss() {
        let cache = ImageCache::new();
        let key = 1 << 32 | 7;
        let size = MAX_MAPPING_BYTES + 1;
        for (id, bytes) in [(7, size), (key, MAX_MAPPING_BYTES), (key, MAX_RETAINED_BYTES + 1)] {
            assert_eq!(cache.separate_main_slot(id, bytes, || panic!("unexpected probe")), None);
        }
        if MAX_RETAINED_BYTES == MAX_MAPPING_BYTES { return; }
        let required = MAX_RETAINED_BYTES + size.next_multiple_of(PAGE_BYTES);
        for memory in [None, Some((required * 4 - 1, required * 2)), Some((required * 4, required * 2 - 1))] {
            assert_eq!(cache.separate_main_slot(key, size, || memory), None);
        }
        assert_eq!(cache.separate_main_slot(key, size, || Some((4 * required, 2 * required))), Some(0));
    }

    #[test]
    fn separate_main_accounting_follows_ownership_even_on_uncertain_release() {
        if MAX_RETAINED_BYTES == MAX_MAPPING_BYTES { return; }
        let mut cache = ImageCache::new();
        let key = 1 << 32 | 7;
        let probe = || Some((4 << 30, 2 << 30));
        let size = 2 * MAX_MAPPING_BYTES;
        let slot = cache.separate_main_slot(key, size, probe).unwrap();
        cache.account_main(slot); // failed before acquiring any RAM
        assert_eq!(cache.separate_main, None);
        cache.insert(slot, key, 0x1000, size, size, None);
        cache.account_main(slot);
        cache.note_executable(key, size, 0x1000);
        assert_eq!(cache.separate_main_slot(key + 1, size - 1, probe), None);
        assert_eq!(cache.separate_main_slot(key + 1, size + 1, probe), Some(slot));
        assert_eq!(cache.separate_main_slot(key + (1 << 32), size - 1, probe), Some(slot));
        assert!(cache.begin_retirement(slot));
        assert!(!cache.contains(key, size));
        assert_eq!(cache.separate_main_slot(key + 1, size, probe), Some(slot));
        cache.quarantine_retirement(slot);
        assert_eq!(cache.retained_bytes(), size);
        assert_eq!(cache.separate_main_slot(key + 1, size, probe), None);
        let plan = cache.completed_mapping_replacement(MAX_RETAINED_BYTES, key + 1).unwrap();
        assert_ne!(plan.slot, slot);
        assert_eq!(plan.victims.indices().count(), 0);
    }

    #[test]
    fn releasing_an_extra_owner_never_transfers_its_allowance_to_a_library() {
        if MAX_RETAINED_BYTES == MAX_MAPPING_BYTES { return; }
        let mut cache = ImageCache::new();
        let key = 1 << 32 | 7;
        let size = 2 * MAX_MAPPING_BYTES;
        cache.insert(0, 0, 0x1000, 0, size, None); // failed after allocation
        cache.account_main(0);
        assert_eq!(cache.ordinary_bytes(), 0);
        assert!(cache.begin_retirement(0));
        cache.remove(0);
        assert_eq!(cache.separate_main, None);
        cache.insert(0, key, 0x1000, size, size, None);
        assert_eq!(cache.ordinary_bytes(), size);
        let plan = cache.completed_mapping_replacement(MAX_RETAINED_BYTES, key + 1).unwrap();
        assert_eq!(plan.victims.indices().collect::<Vec<_>>(), [0]);
    }

    #[test]
    fn source_mapping_acknowledgement_requires_the_exact_live_key_and_does_not_promote_lru() {
        let mut cache = ImageCache::new();
        let identity = 1 << 32 | 7;
        let address = 0x100000;
        let size = 8193;
        cache.insert(0, identity, address, size, 12288, None);
        cache.mark_source_only(0);
        assert!(cache.begin_retirement(0));
        cache.quarantine_retirement(0);
        cache.insert(ENTRIES - 1, identity, address, size, 12288, None);
        cache.mark_source_only(ENTRIES - 1);
        cache.clock = u64::MAX;
        let used = cache.entry(ENTRIES - 1).unwrap().used;
        for (key, bytes, va) in [(7, size, address), (identity + (1 << 32), size, address),
            (identity, size + 1, address), (identity, size, address + 4096)] {
            cache.mark_source_mapped(key, bytes, va);
            assert!(cache.entry(ENTRIES - 1).unwrap().source_only);
        }
        cache.mark_source_mapped(identity, size, address);
        assert!(cache.entry(0).unwrap().source_only);
        assert!(!cache.entry(ENTRIES - 1).unwrap().source_only);
        assert_eq!(cache.clock, u64::MAX);
        assert_eq!(cache.entry(ENTRIES - 1).unwrap().used, used);
        cache.mark_source_only(ENTRIES - 1);
        assert!(cache.begin_retirement(ENTRIES - 1));
        cache.mark_source_mapped(identity, size, address);
        assert!(cache.entry(ENTRIES - 1).unwrap().source_only);
    }

    #[test]
    fn small_mapping_admission_accounts_for_retiring_owned_slots_and_never_blocks_large_files() {
        let mut cache = ImageCache::new();
        assert!(cache.admit_readonly_mapping(SMALL_READONLY_BYTES - 1));
        for slot in 0..SMALL_READONLY_OWNERS {
            cache.insert(slot, 1 << 32 | slot, 0x100000 + slot * PAGE_BYTES,
                PAGE_BYTES, PAGE_BYTES, None);
            assert!(cache.begin_retirement(slot));
            if slot != 0 { cache.quarantine_retirement(slot); }
        }
        assert_eq!(cache.admit_readonly_mapping(SMALL_READONLY_BYTES - 1),
            !LARGE_READONLY_WORKING_SET || !IMMUTABLE_STORAGE);
        assert!(cache.admit_readonly_mapping(SMALL_READONLY_BYTES));
        assert!(cache.admit_readonly_mapping(MAX_MAPPING_BYTES));
        // Model successful retry of the known-negative owner, never a replay
        // of the quarantined addresses. One acknowledged slot becomes free.
        cache.remove(0);
        assert!(cache.admit_readonly_mapping(PAGE_BYTES));
    }

    #[test]
    fn hot_ownership_record_fits_one_cache_line_without_changing_total_capacity() {
        assert!(core::mem::size_of::<CachedImage>() <= 64);
        assert_eq!(core::mem::size_of_val(&*ImageCache::new().metadata),
            ENTRIES * core::mem::size_of::<Option<ElfMetadata>>());
    }

    fn linear_prefix(cache: &ImageCache, address: Word, bytes: Word) -> Option<Word> {
        if !IMMUTABLE_STORAGE || bytes < ELF_DEFER_MIN_BYTES { return None; }
        cache.entries.iter().enumerate().find_map(|(index, entry)| {
            let image = entry.as_ref()?;
            if image.retiring() || image.identity >> 32 == 0 || image.address != address || bytes > image.size { return None; }
            deferred_elf_prefix(cache.metadata[index].as_ref()?, bytes)
        })
    }

    #[test]
    fn indexed_cold_metadata_matches_linear_prefixes_through_collisions_and_retirement() {
        let mut bytes = [0; 120];
        bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
        for (start, value, count) in [(16,3u64,2), (18,crate::arch::ELF_MACHINE as u64,2),
            (32,64,8), (54,56,2), (56,1,2), (64,1,4), (68,5,4),
            (96,524288,8), (104,524288,8)] {
            bytes[start..start + count].copy_from_slice(&value.to_le_bytes()[..count]);
        }
        let template = crate::elf::parse_elf64_header(&bytes).unwrap();
        let mut cache = ImageCache::new();
        let mut rng = 0xd973_97a1u32;
        for step in 0..5000 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let slot = (rng as usize >> 4) % ENTRIES;
            // Few addresses and aliased coarse regions force duplicate owners
            // and collisions. A missing first metadata table must not hide a
            // later valid candidate at the same address.
            let address = 0x100000 + (rng as usize % 4) * 0x4000000;
            let identity = ((step % 5) << 32) | slot;
            let mut metadata = template;
            metadata.entry_point = step;
            metadata.elf_type = if step % 3 == 0 { 2 } else { 3 };
            match step % 11 {
                0 => cache.invalidate(slot),
                1 => cache.remove(slot),
                2 => { cache.begin_retirement(slot); }
                3 => cache.quarantine_retirement(slot),
                _ => cache.insert(slot, identity, address, 524288, 524288,
                    (step % 4 != 0).then_some(metadata)),
            }
            for base in [0, 0x100000, 0x4100000, 0x8100000, 0xc100000, usize::MAX - 1] {
                for size in [0, 1, 131072, 262144, 524288, 524289, usize::MAX] {
                    assert_eq!(cache.elf_snapshot_prefix(base, size), linear_prefix(&cache, base, size),
                        "step={step} base={base} size={size}");
                }
            }
            let expected = cache.entries.iter().enumerate().find_map(|(index, entry)| {
                entry.as_ref().filter(|image| !image.retiring() && image.identity == identity
                    && identity >> 32 != 0 && image.size == 524288).map(|image|
                    (image.address, cache.metadata[index].as_ref().map(|metadata| metadata.entry_point)))
            });
            assert_eq!(cache.get_snapshot(identity, 524288).map(|(image, metadata)|
                (image.address, metadata.map(|metadata| metadata.entry_point))), expected);
        }
    }

    fn linear_range(cache: &ImageCache, address: Word, bytes: Word) -> bool {
        IMMUTABLE_STORAGE && bytes != 0 && cache.entries.iter().flatten().any(|image| {
            image.identity != 0 && address >= image.address
                && address.checked_add(bytes).zip(image.address.checked_add(image.capacity))
                    .is_some_and(|(end, limit)| end <= limit)
        })
    }

    #[test]
    fn range_buckets_match_linear_checks_through_overlap_replacement_and_invalidation() {
        let mut cache = ImageCache::new(); let mut rng = 0x8fd1_739bu32;
        let unit = 1usize << RANGE_SHIFT;
        let capacities = [0, 1, 4096, unit - 1, unit, unit + 1, 2 * unit, 63 * unit, 65 * unit, usize::MAX];
        for step in 0..5000 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let slot = (rng as usize >> 4) % ENTRIES;
            let address = rng as usize % (70 * unit);
            let capacity = capacities[(rng as usize >> 12) % capacities.len()];
            let identity = match step % 3 { 0 => 0, 1 => 1, _ => (1 << 32) | slot };
            match step % 7 {
                0 => cache.invalidate(slot),
                1 => cache.remove(slot),
                _ => cache.insert(slot, identity, address, capacity.min(MAX_IMAGE_BYTES), capacity, None),
            }
            for query in [0, address.saturating_sub(1), address, address | (unit - 1), 64 * unit, usize::MAX - 1, usize::MAX] {
                for bytes in [0, 1, 4096, unit, usize::MAX] {
                    assert_eq!(cache.immutable_range(query, bytes), linear_range(&cache, query, bytes),
                        "step={step} address={query} bytes={bytes}");
                }
            }
        }
    }

    #[test]
    fn region_wrap_overflow_and_adjacent_owners_never_form_a_false_complete_range() {
        let unit = 1usize << RANGE_SHIFT;
        for (address, capacity) in [(0, 1), (unit - 1, 2), (63 * unit + 17, 2 * unit),
            (unit, 65 * unit), (usize::MAX - 4096, 4095), (usize::MAX - 4096, 4097), (0, usize::MAX)] {
            let mut cache = ImageCache::new();
            cache.insert(47, 1 << 32, address, 1, capacity, None);
            for query in [0, 1, unit - 1, unit, 2 * unit - 1, 63 * unit, 64 * unit, 65 * unit, usize::MAX - 1, usize::MAX] {
                for bytes in [0, 1, 2, unit, usize::MAX] {
                    assert_eq!(cache.immutable_range(query, bytes), linear_range(&cache, query, bytes));
                }
            }
        }
        let mut cache = ImageCache::new();
        cache.insert(0, 1 << 32, unit, 4096, 4096, None);
        cache.insert(1, 2 << 32, unit + 4096, 4096, 4096, None);
        assert!(!cache.immutable_range(unit, 8192));
        assert!(!cache.immutable_range(unit + 4095, 2));
        assert_eq!(cache.immutable_range(unit, 4096), IMMUTABLE_STORAGE);
        cache.insert(2, 3 << 32, unit - 1, 8194, 8194, None);
        assert_eq!(cache.immutable_range(unit, 8192), IMMUTABLE_STORAGE);
        cache.invalidate(2);
        assert!(!cache.immutable_range(unit, 8192));
        cache.remove(0);
        assert!(!cache.immutable_range(unit, 4096));
    }

    // Original two-pass eligibility/pressure/minimum selection.
    fn original_replacement(cache: &ImageCache, size: Word, protected: Option<Word>, limit: Word, identity: Word) -> Option<usize> {
        if size == 0 || size > limit { return None; }
        let retained: Word = cache.entries.iter().flatten().map(|image| image.capacity).sum();
        let superseded = |image: &CachedImage| identity >> 32 != 0 && image.identity >> 32 != 0
            && image.identity != identity && image.identity as u32 == identity as u32;
        let candidates = cache.entries.iter().enumerate().filter(|(index, entry)| {
            if entry.is_some_and(|image| Some(image.address) == protected) { return false; }
            retained - entry.map_or(0, |image| image.capacity) + cache.allocation_capacity(*index, size) <= MAX_RETAINED_BYTES
        });
        let pressure = candidates.clone().any(|(_, entry)| entry.as_ref().is_some_and(|e| superseded(e)));
        candidates.min_by_key(|(_, entry)| match entry {
            None => (0, 0),
            Some(image) => (if superseded(image) || (pressure && image.identity == 0) { 1 } else { 2 }, image.used),
        }).map(|(index, _)| index)
    }

    #[test]
    fn single_pass_replacement_matches_original_with_rounding_pressure_and_protection() {
        let mut cache = ImageCache::new(); let mut rng = 0x29b3_175du32;
        let capacities = [4096, 8192, 131072, 524288, MAX_IMAGE_BYTES];
        for step in 0..3000 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let slot = (rng as usize >> 4) % ENTRIES;
            let identity = (((rng as Word >> 24) % 5) << 32) | ((rng as Word >> 16) % 11);
            let capacity = capacities[(rng as usize >> 12) % capacities.len()];
            match step % 7 {
                0 => cache.invalidate(slot),
                1 => cache.remove(slot),
                _ => cache.insert(slot, identity, 0x100000 + slot * 0x10000, capacity - 1, capacity, None),
            }
            let protected = cache.entry(slot).map(|e| e.address);
            for size in [0, 1, 4095, 4096, 5000, MAX_IMAGE_BYTES, MAX_IMAGE_BYTES + 1, MAX_RETAINED_BYTES, MAX_RETAINED_BYTES + 1] {
                for limit in [MAX_IMAGE_BYTES, MAX_RETAINED_BYTES] {
                    for identity in [0, 3 << 32 | 7, identity] {
                        for protected in [None, protected] {
                            assert_eq!(cache.replacement_with_limit(size, protected, limit, identity),
                                original_replacement(&cache, size, protected, limit, identity),
                                "step={step} size={size} limit={limit} identity={identity} protected={protected:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn equal_lru_ties_promote_failed_owners_only_with_an_eligible_generation_victim() {
        let mut cache = ImageCache::new();
        for slot in 0..ENTRIES {
            let identity = if slot == 47 { 1 << 32 | 7 } else { 1 << 32 | (100 + slot) };
            cache.insert(slot, identity, 0x100000 + slot * 0x10000, 4096, 4096, None);
        }
        cache.invalidate(5);
        for entry in cache.entries.iter_mut().flatten() { entry.used = 7; }
        let identity = 2 << 32 | 7;
        assert_eq!(cache.replacement(4096, None, identity), Some(5));
        assert_eq!(cache.replacement(4096, Some(0x100000 + 47 * 0x10000), identity), Some(0));
        assert_eq!(cache.replacement(4096, Some(0x100000 + 5 * 0x10000), identity), Some(47));
        assert_eq!(cache.replacement(4096, None, 0), Some(0));
        cache.remove(21);
        assert_eq!(cache.replacement(4096, None, identity), Some(21));
    }

    struct Linear { entries: [Option<CachedImage>; ENTRIES], clock: u64 }
    impl Linear {
        fn new() -> Self { Self { entries: [None; ENTRIES], clock: 0 } }
        fn tick(&mut self) -> u64 {
            if self.clock == u64::MAX {
                for entry in self.entries.iter_mut().flatten() { entry.used = 0; }
                self.clock = 0;
            }
            self.clock += 1; self.clock
        }
        fn insert(&mut self, slot: usize, identity: Word, size: Word) {
            let used = self.tick();
            self.entries[slot] = Some(CachedImage { identity, size, address: 0x100000 + slot * 0x10000,
                capacity: size.next_multiple_of(PAGE_BYTES), source_only: false,
                retirement: Retirement::Live, used });
        }
        fn get(&mut self, identity: Word, size: Word) -> Option<&CachedImage> {
            if identity >> 32 == 0 { return None; }
            let slot = self.entries.iter().position(|entry|
                entry.as_ref().is_some_and(|image| image.identity == identity && image.size == size))?;
            let used = self.tick();
            let entry = self.entries[slot].as_mut()?; entry.used = used; Some(entry)
        }
        fn invalidate(&mut self, slot: usize) {
            if let Some(entry) = self.entries[slot].as_mut() {
                entry.identity = 0; entry.size = 0;
            }
        }
    }
    fn image(entry: Option<&CachedImage>) -> Option<(Word, Word, Word, Word, u64)> {
        entry.map(|e| (e.identity, e.address, e.size, e.capacity, e.used))
    }
    fn insert(actual: &mut ImageCache, linear: &mut Linear, slot: usize, identity: Word, size: Word) {
        actual.insert(slot, identity, 0x100000 + slot * 0x10000, size,
            size.next_multiple_of(PAGE_BYTES), None);
        linear.insert(slot, identity, size);
    }
    fn same(actual: &ImageCache, linear: &Linear) {
        assert_eq!(actual.clock, linear.clock);
        for slot in 0..ENTRIES { assert_eq!(image(actual.entry(slot)), image(linear.entries[slot].as_ref())); }
        assert_eq!(actual.retained_bytes(), linear.entries.iter().flatten().map(|e| e.capacity).sum());
    }
    #[test]
    fn indexed_keys_match_linear_hits_slots_ticks_and_retained_storage_through_churn() {
        RETAINED_SLOT_VISITS.with(|count| count.set(0));
        let mut actual = ImageCache::new(); let mut linear = Linear::new();
        assert_eq!(core::mem::size_of::<ImageCache>(), core::mem::size_of::<Linear>()
            + (KEY_BUCKETS + RANGE_BUCKETS) * core::mem::size_of::<Slots>() + core::mem::size_of::<Word>()
            + core::mem::size_of::<Option<Word>>() + 2 * core::mem::size_of::<Option<usize>>()
            + core::mem::size_of::<Box<[Option<ElfMetadata>]>>());
        let mut rng = 0x87ad_119bu32;
        for step in 0..20_000 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let slot = (rng as usize >> 4) % ENTRIES;
            let identity = (((rng as Word >> 24) % 5) << 32) | ((rng as Word >> 16) % 11);
            let size = ((rng as Word >> 20) % 4) * 4096;
            match rng & 7 {
                0 | 1 => insert(&mut actual, &mut linear, slot, identity, size),
                2 => { actual.invalidate(slot); linear.invalidate(slot); }
                3 => { actual.remove(slot); linear.entries[slot] = None; }
                _ => assert_eq!(image(actual.get(identity, size)), image(linear.get(identity, size))),
            }
            if step % 127 == 0 {
                for slot in 0..ENTRIES {
                    if let Some(entry) = linear.entries[slot] {
                        assert_eq!(image(actual.get(entry.identity, entry.size)), image(linear.get(entry.identity, entry.size)));
                    }
                }
            }
            same(&actual, &linear);
        }
        println!("retained-total slot-visits={}", RETAINED_SLOT_VISITS.with(|count| count.get()));
    }
    #[test]
    fn retiring_a_small_snapshot_across_bitmap_words_preserves_its_neighbour() {
        if !IMMUTABLE_STORAGE { return; }
        let mut cache = ImageCache::new();
        let boundary = ENTRIES / 2;
        let key = 2 << 32 | 17;
        for slot in [boundary, boundary - 1] {
            cache.insert(slot, key, 0x100000 + slot * 8192, 8192, 8192, None);
        }
        let later = 0x100000 + boundary * 8192;
        assert_eq!(cache.get(key, 8192).unwrap().address, later - 8192);
        assert!(cache.begin_retirement(boundary - 1));
        assert!(!cache.immutable_range(later - 4096, 4096));
        assert_eq!(cache.get(key, 8192).unwrap().address, later);
        assert!(cache.immutable_range(later + 4096, 4096));
        cache.quarantine_retirement(boundary);
        assert!(!cache.immutable_range(later + 4096, 4096));
        assert!(!cache.contains(key, 8192));
        assert_eq!(cache.retained_bytes(), 16384);
    }

    #[test]
    fn duplicate_keys_keep_first_slot_and_clock_rollover_preserves_lru() {
        let mut actual = ImageCache::new(); let mut linear = Linear::new();
        let key = 7 << 32 | 41;
        for slot in [47, 21, 0] { insert(&mut actual, &mut linear, slot, key, 4096); }
        assert_eq!(actual.get(key, 4096).unwrap().address, 0x100000);
        linear.get(key, 4096);
        actual.invalidate(0); linear.invalidate(0);
        assert_eq!(image(actual.get(key, 4096)), image(linear.get(key, 4096)));
        actual.remove(21); linear.entries[21] = None;
        assert_eq!(image(actual.get(key, 4096)), image(linear.get(key, 4096)));
        actual.clock = u64::MAX; linear.clock = u64::MAX;
        assert_eq!(image(actual.get(key, 0)), image(linear.get(key, 0))); same(&actual, &linear);
        assert_eq!(image(actual.get(key, 4096)), image(linear.get(key, 4096))); same(&actual, &linear);
        actual.clock = u64::MAX; linear.clock = u64::MAX;
        insert(&mut actual, &mut linear, 0, 0, 4096); same(&actual, &linear);
        assert_eq!(image(actual.get(0, 4096)), image(linear.get(0, 4096))); same(&actual, &linear);
    }
    #[test]
    fn full_bucket_collisions_cannot_hide_duplicates_or_publish_invalidated_entries() {
        let keys: std::vec::Vec<_> = (0usize..).map(|n| (1 << 32) | n)
            .filter(|&key| ImageCache::key_bucket(key, 4096) == KEY_BUCKETS - 1).take(96).collect();
        let mut actual = ImageCache::new(); let mut linear = Linear::new();
        for step in 0..512 {
            let slot = step * 37 % ENTRIES;
            insert(&mut actual, &mut linear, slot, keys[step % keys.len()], 4096);
            if step % 5 == 0 { actual.invalidate(slot); linear.invalidate(slot); }
            for &key in &keys { assert_eq!(image(actual.get(key, 4096)), image(linear.get(key, 4096))); }
            same(&actual, &linear);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LargeOwner { Executable, Library }

pub struct ImageCache {
    // Identity of this Alter process, never a guest or a cached permission.
    // Cache entries may be evicted independently; the owning process stays
    // the same for this cache's lifetime. None also preserves query retries.
    pub(super) owner_pid: Option<Word>,
    entries: [Option<CachedImage>; ENTRIES],
    // Share one preference between an oversized executable and, when
    // the executable is small, a library reused by its helpers.
    preferred_large: Option<(usize, LargeOwner)>,
    // Unlike the LRU hint, this is an allocation, including a failed
    // constructor or retirement. Only release or replacement clears it.
    separate_main: Option<usize>,
    clock: u64,
    // Allocation ownership survives invalidation; only insert/remove change
    // this exact capacity sum. Like the release sum, arithmetic is modulo Word.
    retained_capacity: Word,
    // Bucket bits are slot numbers. Ascending bit iteration preserves the
    // original first-slot choice even if equal keys occur in multiple slots.
    keys: [Slots; KEY_BUCKETS],
    // Coarse address regions only select candidates; each query still checks
    // the current identity and complete, checked allocation extent.
    ranges: [Slots; RANGE_BUCKETS],
    // Cold ELF tables are not part of the ownership/LRU scan or copied during
    // retirement. Slot-indexed storage needs no per-image heap allocation.
    metadata: Box<[Option<ElfMetadata>]>,
}

impl ImageCache {
    pub fn new() -> Self {
        Self {
            owner_pid: None,
            entries: [None; ENTRIES],
            preferred_large: None,
            separate_main: None,
            clock: 0,
            retained_capacity: 0,
            keys: [Slots::EMPTY; KEY_BUCKETS],
            ranges: [Slots::EMPTY; RANGE_BUCKETS],
            // Build directly on the heap. The full table exceeds the startup stack.
            metadata: alloc::vec![None; ENTRIES].into_boxed_slice(),
        }
    }

    fn tick(&mut self) -> u64 {
        if self.clock == u64::MAX {
            for entry in self.entries.iter_mut().flatten() {
                entry.used = 0;
            }
            self.clock = 0;
        }
        self.clock += 1;
        self.clock
    }

    fn key_bucket(identity: Word, size: Word) -> usize {
        let mut hash = (identity as u64) ^ (size as u64).rotate_left(23);
        hash ^= hash >> 33;
        hash = hash.wrapping_mul(0xff51afd7ed558ccd);
        hash ^= hash >> 33;
        hash as usize & (KEY_BUCKETS - 1)
    }

    fn range_buckets(address: Word, capacity: Word) -> Option<(usize, usize)> {
        if !IMMUTABLE_STORAGE || capacity == 0 { return None; }
        let end = address.checked_add(capacity)?;
        let first = address >> RANGE_SHIFT;
        let last = (end - 1) >> RANGE_SHIFT;
        Some((first & (RANGE_BUCKETS - 1), (last - first + 1).min(RANGE_BUCKETS)))
    }

    fn detach_indexes(&mut self, index: usize) {
        if self.preferred_large.is_some_and(|(slot, _)| slot == index) { self.preferred_large = None; }
        if let Some(image) = self.entries[index].as_ref() {
            if image.identity >> 32 != 0 {
                let bucket = Self::key_bucket(image.identity, image.size);
                self.keys[bucket].remove(index);
            }
            if image.identity != 0 {
                if let Some((first, count)) = Self::range_buckets(image.address, image.capacity) {
                    for offset in 0..count {
                        self.ranges[(first + offset) & (RANGE_BUCKETS - 1)].remove(index);
                    }
                }
            }
        }
    }

    fn find_index(&self, identity: Word, size: Word) -> Option<usize> {
        if identity >> 32 == 0 {
            return None;
        }
        for index in self.keys[Self::key_bucket(identity, size)].indices() {
            if self.entries[index].as_ref()
                .is_some_and(|image| !image.retiring() && image.identity == identity && image.size == size)
            {
                return Some(index);
            }
        }
        None
    }

    fn get_index(&mut self, identity: Word, size: Word) -> Option<usize> {
        #[cfg(test)]
        QUERY_COUNTS.with(|counts| { let (lookups, selections) = counts.get(); counts.set((lookups + 1, selections)); });
        let index = self.find_index(identity, size)?;
        let used = self.tick();
        let entry = self.entries[index].as_mut()?;
        entry.used = used;
        if size > MAX_MAPPING_BYTES && entry.source_only && self.large_executable().is_none() {
            self.preferred_large = Some((index, LargeOwner::Library));
        }
        Some(index)
    }

    pub fn get(&mut self, identity: Word, size: Word) -> Option<&CachedImage> {
        let index = self.get_index(identity, size)?;
        self.entries[index].as_ref()
    }

    /// Exec needs an owned parsed header across native requests. Ordinary mmap
    /// hits need only the hot record and must not copy the cold ELF tables.
    pub fn get_snapshot(&mut self, identity: Word, size: Word) -> Option<(CachedImage, Option<ElfMetadata>)> {
        let index = self.get_index(identity, size)?;
        Some((*self.entries[index].as_ref()?, self.metadata[index]))
    }

    pub fn retained_bytes(&self) -> Word {
        self.retained_capacity
    }

    fn ordinary_bytes(&self) -> Word {
        self.retained_bytes() - self.separate_main
            .and_then(|slot| self.entry(slot)).map_or(0, |owner| owner.capacity)
    }

    fn charge(&self, index: usize, capacity: Word) -> Word {
        if self.separate_main == Some(index) { 0 } else { capacity }
    }

    /// A single large main ELF otherwise displaces libraries still mapped
    /// by the desktop. Their next users then need second copies of the RAM.
    /// Probe only on eligible exec misses. Keep both budgets together at most
    /// a quarter of RAM and at most half the current free bytes.
    pub fn separate_main_slot(&self, identity: Word, size: Word,
        memory: impl FnOnce() -> Option<(Word, Word)>) -> Option<usize> {
        if !LARGE_READONLY_WORKING_SET || !IMMUTABLE_STORAGE || identity >> 32 == 0
            || size <= MAX_MAPPING_BYTES || size > MAX_RETAINED_BYTES { return None; }
        let capacity = size.next_multiple_of(PAGE_BYTES);
        let slot = if let Some(index) = self.separate_main {
            let owner = self.entry(index)?;
            if !owner.can_retire() || (owner.size > size && !owner.superseded_by(identity)) {
                return None;
            }
            index
        } else if let Some(index) = self.entries.iter().position(Option::is_none) {
            index
        } else {
            self.entries.iter().enumerate().filter_map(|(index, entry)| {
                let owner = entry.as_ref().filter(|owner| owner.can_retire())?;
                Some((owner.identity != 0 && !owner.superseded_by(identity), owner.used, index))
            }).min()?.2
        };
        let (total, free) = memory()?;
        (MAX_RETAINED_BYTES + capacity <= (total / 4).min(free / 2)).then_some(slot)
    }

    /// Called immediately after filling the chosen vacant slot. An early
    /// failure can leave no owner, or an unpublished but owned allocation.
    pub fn account_main(&mut self, slot: usize) {
        if let Some(owner) = self.entry(slot) {
            debug_assert!(self.separate_main.is_none());
            debug_assert!(owner.capacity > MAX_MAPPING_BYTES && owner.capacity <= MAX_RETAINED_BYTES);
            self.separate_main = Some(slot);
        }
    }

    /// A miss must not spend most owner slots on tiny mmap probes while large
    /// reusable dependencies churn. Existing hits and exec admission are
    /// unchanged; bypassing optional admission uses the ordinary mmap reader.
    pub fn admit_readonly_mapping(&self, size: Word) -> bool {
        if !LARGE_READONLY_WORKING_SET || !IMMUTABLE_STORAGE || size >= SMALL_READONLY_BYTES { return true; }
        self.entries.iter().flatten().filter(|entry| entry.capacity <= SMALL_READONLY_BYTES)
            .take(SMALL_READONLY_OWNERS).count() < SMALL_READONLY_OWNERS
    }

    pub fn immutable_range(&self, address: Word, bytes: Word) -> bool {
        if !IMMUTABLE_STORAGE || bytes == 0 { return false; }
        let Some(end) = address.checked_add(bytes) else { return false; };
        for index in self.ranges[(address >> RANGE_SHIFT) & (RANGE_BUCKETS - 1)].indices() {
            if self.entries[index].as_ref().is_some_and(|image| {
                !image.retiring() && image.identity != 0 && address >= image.address
                    && image.address.checked_add(image.capacity).is_some_and(|limit| end <= limit)
            }) { return true; }
        }
        false
    }

    /// The dynamic loader first reserves a whole DSO as R, then remaps its
    /// LOAD segments. Keep its header resident and defer that temporary suffix.
    pub fn elf_snapshot_prefix(&self, address: Word, bytes: Word) -> Option<Word> {
        if !IMMUTABLE_STORAGE || bytes < ELF_DEFER_MIN_BYTES { return None; }
        for index in self.ranges[(address >> RANGE_SHIFT) & (RANGE_BUCKETS - 1)].indices() {
            if let Some(image) = self.entries[index].as_ref() {
                if image.retiring() || image.identity >> 32 == 0 || image.address != address || bytes > image.size { continue; }
                if let Some(prefix) = self.metadata[index].as_ref().and_then(|metadata| deferred_elf_prefix(metadata, bytes)) {
                    return Some(prefix);
                }
            }
        }
        None
    }

    #[cfg(target_os = "none")]
    pub fn unmapped_source_range(&self, address: Word, bytes: Word) -> bool {
        let Some(end) = address.checked_add(bytes) else { return false; };
        bytes != 0 && self.entries.iter().flatten().any(|image| !image.retiring() && image.identity != 0
            && image.source_only && image.address <= address
            && image.address.checked_add(image.capacity).is_some_and(|limit| end <= limit))
    }

    pub fn allocation_capacity(&self, index: usize, size: Word) -> Word {
        if IMMUTABLE_STORAGE {
            // A published snapshot is retired, never refilled in place. Its
            // reclaimable RAM object needs no geometric heap-growth reserve.
            return size.next_multiple_of(PAGE_BYTES);
        }
        let requested = match self.entry(index) {
            Some(previous) if previous.capacity >= size => return previous.capacity,
            Some(_) => size.next_power_of_two(),
            None => size,
        };
        requested.next_multiple_of(PAGE_BYTES)
    }

    /// Admission is optional. Keep outstanding main ELF bytes intact while
    /// loading PT_INTERP; otherwise a budget-constrained victim could be MRU.
    pub fn replacement(&self, size: Word, protected_address: Option<Word>, identity: Word) -> Option<usize> {
        self.replacement_with_limit(size, protected_address, MAX_IMAGE_BYTES, identity)
    }

    /// Whole-file mmap already requests these bytes. Larger admission is useful
    /// only with immutable backing that can be aliased rather than copied again.
    pub fn replacement_mapping(&self, size: Word, readonly_alias: bool, identity: Word) -> Option<usize> {
        let limit = if IMMUTABLE_STORAGE && readonly_alias { MAX_MAPPING_BYTES } else { MAX_IMAGE_BYTES };
        self.replacement_with_limit(size, None, limit, identity)
    }

    /// Select enough cold owners to admit a readonly mapping within the same
    /// byte budget. A single large victim need not exist. Selection is pure;
    /// callers must acknowledge every retirement before allocating the fill.
    pub fn mapping_replacement(&self, size: Word, readonly_alias: bool, identity: Word) -> Option<MappingReplacement> {
        if !IMMUTABLE_STORAGE || !readonly_alias {
            return self.replacement_mapping(size, readonly_alias, identity)
                .map(|slot| MappingReplacement { slot, victims: Slots::EMPTY });
        }
        self.readonly_replacement(size, identity, MAX_MAPPING_BYTES)
    }

    /// Already populated outside dispatch's synchronous fill path. This does
    /// not increase the per-dispatch cold-read limit or the retained budget.
    pub fn completed_mapping_replacement(&self, size: Word, identity: Word) -> Option<MappingReplacement> {
        if !IMMUTABLE_STORAGE { return None; }
        self.readonly_replacement(size, identity, MAX_RETAINED_BYTES)
    }

    /// Admission checks must not promote an entry that the caller has not used.
    pub fn contains(&self, identity: Word, size: Word) -> bool {
        self.find_index(identity, size).is_some()
    }

    /// Only the most recent oversized main ELF gets a preference. A missing
    /// snapshot, a different generation or a reused address is never a hit.
    pub fn note_executable(&mut self, identity: Word, size: Word, address: Word) {
        if size <= MAX_MAPPING_BYTES || !IMMUTABLE_STORAGE { return; }
        if let Some(index) = self.find_index(identity, size) {
            if self.entries[index].is_some_and(|image| image.address == address) {
                self.preferred_large = Some((index, LargeOwner::Executable));
            }
        }
    }

    fn large_executable(&self) -> Option<usize> {
        match self.preferred_large {
            Some((index, LargeOwner::Executable)) => Some(index),
            _ => None,
        }
    }

    // For small fills prefer the largest streamed library that fits
    // alongside an oversized main ELF. Without one, only give this
    // preference to the most recently reused library. Both paths share
    // the ordinary byte and slot limits.
    fn large_library(&self, main: Option<usize>, capacity: Word, identity: Word) -> Option<usize> {
        if capacity > MAX_MAPPING_BYTES { return None; }
        let Some(main) = main else {
            let (index, LargeOwner::Library) = self.preferred_large? else { return None; };
            let image = self.entries[index].as_ref()?;
            return (image.source_only && image.capacity <= MAX_RETAINED_BYTES - capacity
                && !image.retiring() && !image.superseded_by(identity)).then_some(index);
        };
        let executable = self.entries[main].as_ref()?;
        if executable.retiring() || executable.superseded_by(identity) { return None; }
        let room = (MAX_RETAINED_BYTES - capacity).checked_sub(self.charge(main, executable.capacity))?;
        if room <= MAX_MAPPING_BYTES { return None; }
        self.entries.iter().enumerate().filter_map(|(index, entry)| {
            let image = entry.as_ref()?;
            (image.source_only && image.size > MAX_MAPPING_BYTES && image.capacity <= room
                && image.identity >> 32 != 0 && !image.retiring() && !image.superseded_by(identity))
                .then_some((image.capacity, image.used, index))
        }).max().map(|(_, _, index)| index)
    }

    fn readonly_replacement(&self, size: Word, identity: Word, limit: Word) -> Option<MappingReplacement> {
        #[cfg(test)]
        QUERY_COUNTS.with(|counts| { let (lookups, selections) = counts.get(); counts.set((lookups, selections + 1)); });
        if size == 0 || size > limit { return None; }
        let capacity = size.checked_add(PAGE_BYTES - 1)? & !(PAGE_BYTES - 1);
        let mut retained = self.ordinary_bytes();
        if retained > MAX_RETAINED_BYTES { return None; }
        let superseded = |image: &CachedImage| image.superseded_by(identity);
        let generation = self.entries.iter().flatten().any(superseded);
        let preferred = self.large_executable().filter(|&index| {
            self.entries[index].as_ref().is_some_and(|image| size < image.size
                && !superseded(image) && self.charge(index, image.capacity) <= MAX_RETAINED_BYTES - capacity)
        });
        let mut slot = self.entries.iter().position(Option::is_none);
        let library = if slot.is_none() || retained > MAX_RETAINED_BYTES - capacity {
            self.large_library(preferred, capacity, identity)
        } else { None };
        let mut victims = Slots::EMPTY;
        loop {
            if retained.checked_add(capacity)? <= MAX_RETAINED_BYTES {
                if let Some(slot) = slot { return Some(MappingReplacement { slot, victims }); }
            }
            let (index, image) = self.entries.iter().enumerate()
                .filter(|(index, _)| !victims.contains(*index))
                .filter_map(|(index, entry)| entry.as_ref().filter(|image| image.can_retire()).map(|image| (index, image)))
                .min_by_key(|(index, image)| (
                    self.separate_main == Some(*index) && image.identity != 0 && !superseded(image),
                    Some(*index) == preferred,
                    Some(*index) == library,
                    if generation && (superseded(image) || image.identity == 0) { 0 } else { 1 },
                    image.used, *index,
                ))?;
            retained = retained.checked_sub(self.charge(index, image.capacity))?;
            victims.insert(index);
            slot.get_or_insert(index);
        }
    }

    fn replacement_with_limit(
        &self, size: Word, protected_address: Option<Word>, limit: Word, identity: Word,
    ) -> Option<usize> {
        #[cfg(test)]
        QUERY_COUNTS.with(|counts| { let (lookups, selections) = counts.get(); counts.set((lookups, selections + 1)); });
        if size == 0 || size > limit {
            return None;
        }
        let retained = self.ordinary_bytes();
        let superseded = |image: &CachedImage| image.superseded_by(identity);
        let main = self.large_executable();
        let library = self.large_library(main, size.next_multiple_of(PAGE_BYTES), identity);
        let mut oldest: Option<(u64, usize)> = None;
        let mut generation: Option<(u64, usize)> = None;
        let mut failed: Option<(u64, usize)> = None;
        for (index, entry) in self.entries.iter().enumerate() {
            let image = entry.as_ref();
            if image.is_some_and(|image| !image.can_retire() || Some(image.address) == protected_address) { continue; }
            // A small exec with no other single victim can use its ordinary
            // reusable buffer. An obsolete generation has no preference.
            if library == Some(index)
                || (main == Some(index) && image.is_some_and(|image| !superseded(image)))
            {
                continue;
            }
            let previous = image.map_or(0, |image| self.charge(index, image.capacity));
            if retained - previous + self.allocation_capacity(index, size) > MAX_RETAINED_BYTES { continue; }
            // An eligible empty slot beats every owned allocation. Iteration
            // order also makes this the original first empty slot on ties.
            let Some(image) = image else { return Some(index); };
            let candidate = (image.used, index);
            if oldest.is_none_or(|best| candidate < best) { oldest = Some(candidate); }
            if superseded(image) && generation.is_none_or(|best| candidate < best) {
                generation = Some(candidate);
            }
            if image.identity == 0 && failed.is_none_or(|best| candidate < best) {
                failed = Some(candidate);
            }
        }
        // Failed owners are promoted only when an eligible generation victim
        // exists. Keeping the slot in the tuple preserves first-slot LRU ties.
        match generation {
            Some(victim) => Some(failed.map_or(victim, |owner| victim.min(owner)).1),
            None => oldest.map(|(_, index)| index),
        }
    }

    pub fn entry(&self, index: usize) -> Option<&CachedImage> {
        self.entries[index].as_ref()
    }

    pub fn mark_source_only(&mut self, index: usize) {
        self.entries[index].as_mut().expect("owned snapshot").source_only = true;
    }

    pub fn mark_source_mapped(&mut self, identity: Word, size: Word, address: Word) {
        // An uncertain retired owner may keep the same VA as a newer object.
        // Use the exact live key, without a full owner scan or another LRU hit.
        let Some(index) = self.find_index(identity, size) else { return; };
        let image = self.entries[index].as_mut().unwrap();
        if image.address != address { return; }
        image.source_only = false;
        if self.preferred_large == Some((index, LargeOwner::Library)) {
            self.preferred_large = None;
        }
    }

    pub fn begin_retirement(&mut self, index: usize) -> bool {
        if self.entries[index].as_ref().is_none_or(|entry| !entry.can_retire()) { return false; }
        self.invalidate(index);
        if let Some(entry) = self.entries[index].as_mut() {
            entry.retirement = Retirement::Retry;
        }
        true
    }

    /// A lost/malformed ACK may follow a successful recycle. Never release or
    /// refill that VA again: a later native object may already own it.
    pub fn quarantine_retirement(&mut self, index: usize) {
        self.invalidate(index);
        if let Some(entry) = self.entries[index].as_mut() {
            entry.retirement = Retirement::Uncertain;
        }
    }

    /// Retain ownership after a failed/partial release, but never serve a hit
    /// from a mapping whose publication or retirement has not completed.
    pub fn invalidate(&mut self, index: usize) {
        self.detach_indexes(index);
        if let Some(entry) = self.entries[index].as_mut() {
            entry.identity = 0;
            entry.size = 0;
        }
        self.metadata[index] = None;
    }

    /// Only after successful release of the recorded allocation.
    pub fn remove(&mut self, index: usize) {
        if self.separate_main == Some(index) { self.separate_main = None; }
        self.detach_indexes(index);
        self.retained_capacity = self.retained_capacity
            .wrapping_sub(self.entries[index].as_ref().map_or(0, |image| image.capacity));
        self.entries[index] = None;
        self.metadata[index] = None;
    }

    pub fn insert(
        &mut self,
        index: usize,
        identity: Word,
        address: Word,
        size: Word,
        capacity: Word,
        metadata: Option<ElfMetadata>,
    ) {
        if self.separate_main == Some(index) { self.separate_main = None; }
        self.detach_indexes(index);
        self.retained_capacity = self.retained_capacity
            .wrapping_sub(self.entries[index].as_ref().map_or(0, |image| image.capacity))
            .wrapping_add(capacity);
        let used = self.tick();
        self.entries[index] = Some(CachedImage {
            identity,
            address,
            size,
            capacity,
            source_only: false,
            retirement: Retirement::Live,
            used,
        });
        self.metadata[index] = metadata;
        if identity >> 32 != 0 {
            self.keys[Self::key_bucket(identity, size)].insert(index);
        }
        if identity != 0 {
            if let Some((first, count)) = Self::range_buckets(address, capacity) {
                for offset in 0..count {
                    self.ranges[(first + offset) & (RANGE_BUCKETS - 1)].insert(index);
                }
            }
        }
    }
}
