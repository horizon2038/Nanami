//! Exact per-PFN counts grouped by 64 adjacent pages. Never a sharing proof:
//! callers still validate live ownership, Frames and VM permissions normally.
use super::{Index, Key, REFERENCE_PARTITION_BITS, REFERENCE_PARTITIONS};
use alloc::vec::Vec;
use core::cell::Cell;

const PAGES: usize = 64;
const CHUNK_WORDS: usize = 32;

struct Word {
    // A live word has a PFN key. After removal from the index this slot
    // stores the next free slot instead, with usize::MAX ending the list.
    key_or_next: usize,
    present: u64,
    // Faulted pages of live snapshots. A hint for choosing when to install
    // already approved mappings, never an ownership or permissions check.
    touched: u64,
    repeated: u64,
    counts: [usize; PAGES],
}

impl Word {
    fn next_free(&self) -> Option<usize> {
        debug_assert_eq!(self.present, 0);
        (self.key_or_next != usize::MAX).then_some(self.key_or_next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    #[test]
    fn fault_hints_cover_exact_words_and_retire_with_the_last_reference() {
        let mut counts = PageCounts::default();
        for page in 0..192 { counts.increment(page); }
        for page in [0, 63, 64, 65, 127, 191] {
            counts.increment(page);
            counts.note_fault(page);
            let (slot, offset, n) = counts.entry(page);
            counts.retire(slot, offset, n);
            for start in 0..=128 {
                assert_eq!(counts.touched_word(start), (start..start + PAGES).contains(&page));
            }
            counts.remove(page);
            counts.increment(page);
            for start in 0..=128 { assert!(!counts.touched_word(start)); }
        }
        counts.note_fault(256);
        counts.increment(256);
        assert!(!counts.touched_word(256));
        counts.note_fault(256);
        counts.remove(256);
        counts.increment(320);
        assert!(!counts.touched_word(320));
    }

    #[test]
    fn repeated_faults_track_individual_pages_and_forget_recycled_words() {
        let mut counts = PageCounts::default();
        for page in 0..192 {
            counts.increment(page);
            counts.note_fault(page);
        }
        for page in [0, 63, 64, 65, 127, 191] {
            counts.increment(page);
            counts.note_fault(page);
            let (slot, offset, n) = counts.entry(page);
            counts.retire(slot, offset, n);
            for start in 0..=128 {
                assert_eq!(counts.repeated_word(start), (start..start + PAGES).contains(&page));
            }
            counts.remove(page);
            counts.note_fault(page);
            counts.increment(page);
            counts.note_fault(page);
            for start in 0..=128 { assert!(!counts.repeated_word(start)); }
        }
        for page in 0..192 { counts.remove(page); }
        counts.note_fault(usize::MAX);
        counts.increment(usize::MAX);
        counts.note_fault(usize::MAX);
        assert!(!counts.repeated_word(usize::MAX));
        counts.note_fault(usize::MAX);
        assert!(counts.repeated_word(usize::MAX));
        counts.remove(usize::MAX);
        counts.increment(64);
        assert!(!counts.repeated_word(64));
    }

    fn check(counts: &PageCounts, model: &BTreeMap<usize, usize>) {
        let actual: BTreeMap<_, _> = counts.entries().collect();
        assert_eq!(&actual, model);
        assert_eq!(counts.indexed_words(), counts.len - counts.free_len);
        let mut free = counts.free;
        let mut slots = alloc::collections::BTreeSet::new();
        while let Some(slot) = free {
            assert!(slots.insert(slot));
            let word = counts.word(slot);
            assert_eq!(word.present, 0);
            assert!(word.counts.iter().all(|value| *value == 0));
            assert_eq!(word.touched | word.repeated, 0);
            free = word.next_free();
        }
        assert_eq!(slots.len(), counts.free_len);
        for &(key, slot) in counts.indices.iter().flat_map(|index| index.slots.iter().flatten()) {
            let word = counts.word(slot);
            assert_eq!(word.key_or_next, key);
            assert_ne!(word.present, 0);
            assert!(!slots.contains(&slot));
        }
    }

    #[test]
    fn zero_full_width_counts_and_extreme_pfns_remain_distinct_from_absence() {
        let mut counts = PageCounts::default();
        for page in [0, 1, 63, 64, 65, usize::MAX - 1, usize::MAX] {
            assert_eq!(counts.get(page), None);
            counts.insert(page, 0);
            assert_eq!(counts.get(page), Some(0));
            counts.insert(page, usize::MAX);
            assert_eq!(counts.get(page), Some(usize::MAX));
            let (word, offset, value) = counts.entry(page);
            counts.retire(word, offset, value);
            assert_eq!(counts.get(page), Some(usize::MAX - 1));
            assert_eq!(counts.remove(page), Some(usize::MAX - 1));
            assert_eq!(counts.remove(page), None);
        }
        check(&counts, &BTreeMap::new());
    }

    #[test]
    fn dense_sparse_colliding_and_recycled_words_match_an_independent_page_model() {
        let mut counts = PageCounts::default();
        let mut model = BTreeMap::new();
        let mut random = 0xa145_76c9_017f_92d3u64;
        for step in 0..30000 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let page = match step % 4 {
                0 => (random as usize >> 17) & 1023,
                1 => ((random as usize >> 21) & 127) * 65536 + (step & 63),
                2 => usize::MAX - (random as usize & 511),
                _ => step % 4096,
            };
            match random as usize & 7 {
                0..=3 => {
                    counts.increment(page);
                    *model.entry(page).or_insert(0) += 1;
                }
                4..=5 => assert_eq!(counts.remove(page), model.remove(&page)),
                6 => {
                    let value = (random as usize >> 32) & 0x1ffff;
                    counts.insert(page, value);
                    model.insert(page, value);
                }
                _ => {
                    assert_eq!(counts.get(page), model.get(&page).copied());
                    if let Some(&value) = model.get(&page).filter(|value| **value != 0) {
                        let (word, offset, actual) = counts.entry(page);
                        assert_eq!(actual, value);
                        counts.retire(word, offset, actual);
                        if value == 1 { model.remove(&page); }
                        else { model.insert(page, value - 1); }
                    }
                }
            }
            if step % 211 == 0 { check(&counts, &model); }
        }
        check(&counts, &model);
        for (&page, &count) in &model { assert_eq!(counts.remove(page), Some(count)); }
        check(&counts, &BTreeMap::new());
        let allocated = counts.len;
        for page in 0..allocated {
            counts.increment(page * PAGES);
        }
        assert_eq!(counts.len, allocated);
    }

    #[test]
    fn warm_word_hints_never_hide_slot_reuse_or_follow_stale_keys() {
        let mut counts = PageCounts::default();
        for round in 0..1000 {
            let page = round * PAGES;
            counts.insert(page, round);
            assert_eq!(counts.get(page), Some(round));
            assert_eq!(counts.remove(page), Some(round));
            counts.insert(page + PAGES, round + 1);
            assert_eq!(counts.get(page), None);
            assert_eq!(counts.get(page + PAGES), Some(round + 1));
            assert_eq!(counts.remove(page + PAGES), Some(round + 1));
            assert_eq!(counts.len, 1);
        }
    }

    #[test]
    fn colliding_word_index_deletion_and_reuse_keep_every_other_page_live() {
        let keys: Vec<_> = (0..usize::MAX).filter(|key|
            PageCounts::partition(*key) == 0 && key.hash() & 63 == 15).take(24).collect();
        let mut counts = PageCounts::default();
        for round in 0..16 {
            for &key in &keys {
                counts.insert(key * PAGES, round);
                counts.insert(key * PAGES + 63, round + 1);
            }
            let mut model: BTreeMap<_, _> = counts.entries().collect();
            for &key in &keys {
                for offset in [0, 63] {
                    let page = key * PAGES + offset;
                    assert_eq!(counts.remove(page), model.remove(&page));
                    check(&counts, &model);
                    for (&page, &value) in &model { assert_eq!(counts.get(page), Some(value)); }
                }
            }
            assert_eq!(counts.len, keys.len());
        }
    }

    #[test]
    fn range_reservation_publishes_nothing_and_dense_counts_use_sub_mib_metadata() {
        // The real allocator-failure harness targets this LP64 chunk size.
        assert_eq!(core::mem::size_of::<Word>(), (PAGES + 4) * core::mem::size_of::<usize>());
        let mut counts = PageCounts::default();
        assert!(counts.reserve_range(0, 0).is_err());
        assert!(counts.reserve_range(usize::MAX, 2).is_err());
        counts.reserve_range(usize::MAX, 1).unwrap();
        assert_eq!(counts.get(usize::MAX), None);
        counts.reserve_range(1, 65537).unwrap();
        assert_eq!(counts.entries().count(), 0);
        assert_eq!(counts.len, 0);
        for page in 1..=65537 { counts.increment(page); }
        assert_eq!(counts.entries().count(), 65537);
        assert_eq!(counts.indexed_words(), 1025);
        assert!(counts.bytes() < 1024 * 1024, "bytes={}", counts.bytes());
        let mut legacy: [Index<(usize, usize)>; REFERENCE_PARTITIONS] = Default::default();
        for page in 1..=65537 {
            let key = (page, 1usize);
            let partition = key.hash() >> (usize::BITS - REFERENCE_PARTITION_BITS);
            legacy[partition].insert(key, 1);
            assert_eq!(counts.get(page), legacy[partition].get(key));
        }
        let legacy_bytes = core::mem::size_of_val(&legacy) + legacy.iter().map(|index|
            index.slots.capacity() * core::mem::size_of::<Option<((usize, usize), usize)>>()).sum::<usize>();
        assert!(counts.bytes() * 4 < legacy_bytes);
        println!("PFN-COUNT-METADATA pages=65537 legacy-bytes={legacy_bytes} word-bytes={} largest-allocation={}",
            counts.bytes(), counts.largest_allocation());
        for page in (1..=65537).rev() {
            let (word, offset, count) = counts.entry(page);
            assert_eq!(count, 1);
            counts.retire(word, offset, count);
        }
        check(&counts, &BTreeMap::new());
    }
}

#[derive(Default)]
pub(super) struct PageCounts {
    indices: [Index<usize>; REFERENCE_PARTITIONS],
    chunks: Vec<Vec<Word>>,
    len: usize,
    free: Option<usize>,
    free_len: usize,
    hints: [Cell<Option<usize>>; 2],
}

impl PageCounts {
    fn partition(key: usize) -> usize {
        key.hash() >> (usize::BITS - REFERENCE_PARTITION_BITS)
    }

    fn word(&self, slot: usize) -> &Word {
        &self.chunks[slot / CHUNK_WORDS][slot % CHUNK_WORDS]
    }

    fn word_mut(&mut self, slot: usize) -> &mut Word {
        &mut self.chunks[slot / CHUNK_WORDS][slot % CHUNK_WORDS]
    }

    fn find(&self, key: usize) -> Option<usize> {
        for hint in &self.hints {
            if let Some(slot) = hint.get() {
                let word = self.word(slot);
                // A retired slot can be reused for another physical word.
                // Compare its current complete key and live presence, not just
                // a cached ordinal. Zero counts remain representable/present.
                if word.present != 0 && word.key_or_next == key { return Some(slot); }
            }
        }
        let slot = self.indices[Self::partition(key)].get(key)?;
        self.hints[1].set(self.hints[0].get());
        self.hints[0].set(Some(slot));
        Some(slot)
    }

    fn reserve_storage(&mut self, additional: usize) -> Result<(), ()> {
        let required = self.len.checked_add(additional.saturating_sub(self.free_len)).ok_or(())?;
        let chunks = required.div_ceil(CHUNK_WORDS);
        self.chunks.try_reserve(chunks.saturating_sub(self.chunks.len())).map_err(|_| ())?;
        while self.chunks.len() < chunks {
            let mut chunk = Vec::new();
            chunk.try_reserve_exact(CHUNK_WORDS).map_err(|_| ())?;
            self.chunks.push(chunk);
        }
        Ok(())
    }

    /// Reserve before removing a whole-extent reference during canonicalization.
    /// No count, presence bit or key is published by this fallible preflight.
    pub(super) fn reserve_range(&mut self, first: usize, pages: usize) -> Result<(), ()> {
        let last = first.checked_add(pages.checked_sub(1).ok_or(())?).ok_or(())?;
        let mut missing = [0usize; REFERENCE_PARTITIONS];
        let mut total = 0usize;
        for key in first / PAGES..=last / PAGES {
            let partition = Self::partition(key);
            if self.indices[partition].get(key).is_none() {
                missing[partition] = missing[partition].checked_add(1).ok_or(())?;
                total = total.checked_add(1).ok_or(())?;
            }
        }
        for (index, additional) in self.indices.iter_mut().zip(missing) {
            index.try_reserve(additional)?;
        }
        self.reserve_storage(total)
    }

    fn ensure(&mut self, key: usize) -> usize {
        if let Some(slot) = self.find(key) { return slot; }
        let partition = Self::partition(key);
        self.indices[partition].try_reserve(1).expect("physical page count index exhausted");
        self.reserve_storage(1).expect("physical page count metadata exhausted");
        let slot = if let Some(slot) = self.free {
            let next = self.word(slot).next_free();
            let word = self.word_mut(slot);
            debug_assert_eq!(word.present, 0);
            debug_assert!(word.counts.iter().all(|count| *count == 0));
            debug_assert_eq!(word.touched | word.repeated, 0);
            word.key_or_next = key;
            self.free = next;
            self.free_len -= 1;
            slot
        } else {
            let slot = self.len;
            self.chunks[slot / CHUNK_WORDS].push(Word {
                key_or_next: key, present: 0, touched: 0, repeated: 0, counts: [0; PAGES],
            });
            self.len += 1;
            slot
        };
        self.indices[partition].insert(key, slot);
        self.hints[1].set(self.hints[0].get());
        self.hints[0].set(Some(slot));
        slot
    }

    pub(super) fn get(&self, page: usize) -> Option<usize> {
        let word = self.word(self.find(page / PAGES)?);
        let offset = page % PAGES;
        (word.present & (1u64 << offset) != 0).then_some(word.counts[offset])
    }

    /// Prove every PFN is live and exclusive. Full 64-page groups require
    /// one index probe each, with no writes to the counts or locality hints.
    pub(super) fn exclusive_words(&self, first: usize, pages: usize) -> bool {
        if first % PAGES != 0 || pages % PAGES != 0 || pages == 0
            || first.checked_add(pages).is_none()
        { return false; }
        (first / PAGES..(first + pages) / PAGES).all(|key| {
            let Some(slot) = self.find(key) else { return false; };
            let word = self.word(slot);
            word.present == u64::MAX && word.counts == [1; PAGES]
        })
    }

    pub(super) fn note_fault(&mut self, page: usize) {
        if let Some(slot) = self.find(page / PAGES) {
            let word = self.word_mut(slot);
            let bit = word.present & (1u64 << (page % PAGES));
            word.repeated |= word.touched & bit;
            word.touched |= bit;
        }
    }

    pub(super) fn touched_word(&self, first: usize) -> bool {
        self.hinted_word(first, |word| word.touched)
    }

    pub(super) fn repeated_word(&self, first: usize) -> bool {
        self.hinted_word(first, |word| word.repeated)
    }

    /// A virtual word need not start on a physical word boundary.
    fn hinted_word(&self, first: usize, mask: impl Fn(&Word) -> u64) -> bool {
        let key = first / PAGES;
        let shift = first % PAGES;
        let bits = |key| self.find(key).map_or(0, |slot| mask(self.word(slot)));
        bits(key) >> shift != 0 || (shift != 0 && bits(key + 1) << (PAGES - shift) != 0)
    }

    pub(super) fn increment(&mut self, page: usize) {
        let slot = self.ensure(page / PAGES);
        let word = self.word_mut(slot);
        let offset = page % PAGES;
        word.counts[offset] += 1;
        word.present |= 1u64 << offset;
    }

    #[cfg(test)]
    pub(super) fn insert(&mut self, page: usize, count: usize) {
        let slot = self.ensure(page / PAGES);
        let word = self.word_mut(slot);
        let offset = page % PAGES;
        word.counts[offset] = count;
        word.present |= 1u64 << offset;
    }

    /// A request-local location only, invalidated by mutation of this table.
    pub(super) fn entry(&self, page: usize) -> (usize, usize, usize) {
        let slot = self.find(page / PAGES).expect("registered physical page word");
        let offset = page % PAGES;
        let word = self.word(slot);
        assert!(word.present & (1u64 << offset) != 0, "registered physical page");
        (slot, offset, word.counts[offset])
    }

    fn remove_at(&mut self, slot: usize, offset: usize) -> usize {
        let word = self.word_mut(slot);
        let count = word.counts[offset];
        word.counts[offset] = 0;
        word.present &= !(1u64 << offset);
        word.touched &= !(1u64 << offset);
        word.repeated &= !(1u64 << offset);
        if word.present == 0 {
            let key = word.key_or_next;
            assert_eq!(self.indices[Self::partition(key)].remove(key), Some(slot));
            let free = self.free;
            self.word_mut(slot).key_or_next = free.unwrap_or(usize::MAX);
            self.free = Some(slot);
            self.free_len += 1;
        }
        count
    }

    pub(super) fn remove(&mut self, page: usize) -> Option<usize> {
        let slot = self.find(page / PAGES)?;
        let offset = page % PAGES;
        if self.word(slot).present & (1u64 << offset) == 0 { return None; }
        Some(self.remove_at(slot, offset))
    }

    pub(super) fn retire(&mut self, slot: usize, offset: usize, count: usize) {
        if count == 1 { self.remove_at(slot, offset); }
        else { self.word_mut(slot).counts[offset] = count - 1; }
    }

    #[cfg(test)]
    pub(super) fn entries(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.chunks.iter().flat_map(|chunk| chunk.iter()).flat_map(|word| {
            (0..PAGES).filter_map(move |offset| {
                (word.present & (1u64 << offset) != 0)
                    .then(|| (word.key_or_next * PAGES + offset, word.counts[offset]))
            })
        })
    }

    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        core::mem::size_of::<Self>()
            + self.indices.iter().map(|index| index.slots.capacity()
                * core::mem::size_of::<Option<(usize, usize)>>()).sum::<usize>()
            + self.chunks.capacity() * core::mem::size_of::<Vec<Word>>()
            + self.chunks.iter().map(|chunk| chunk.capacity() * core::mem::size_of::<Word>()).sum::<usize>()
    }

    #[cfg(test)]
    pub(super) fn indexed_words(&self) -> usize {
        self.indices.iter().map(|index| index.len).sum()
    }

    #[cfg(test)]
    pub(super) fn largest_allocation(&self) -> usize {
        self.indices.iter().map(|index| index.slots.capacity()
            * core::mem::size_of::<Option<(usize, usize)>>())
            .chain(self.chunks.iter().map(|chunk| chunk.capacity() * core::mem::size_of::<Word>()))
            .chain(core::iter::once(self.chunks.capacity() * core::mem::size_of::<Vec<Word>>()))
            .max().unwrap_or(0)
    }
}
