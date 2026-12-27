//! Allocation-free exact Frame metadata; bootstrap never needs ordered keys.
//! Occupancy is separate from keys/values so every usize, including zero, is valid.

/// Alpha's permanent 4 KiB leaves arrive in consecutive capability slots.
/// Accept a page only after checking the descriptor supplied by the mapper.
/// A run never implies ownership of the next, as yet unrecorded, slot.
#[derive(Clone, Copy)]
pub(super) struct PermanentRun {
    start: usize,
    pages: usize,
    first: usize,
    stride: usize,
}

impl PermanentRun {
    pub(super) const EMPTY: Self = Self { start: 0, pages: 0, first: 0, stride: 0 };

    pub(super) fn is_empty(&self) -> bool { self.pages == 0 }

    pub(super) fn find(&self, address: usize) -> Option<usize> {
        let offset = address.checked_sub(self.start)?;
        let index = offset >> 12;
        if index >= self.pages || offset & 4095 != 0 { return None; }
        // Each accepted descriptor was checked on insertion.
        Some(self.first + index * self.stride)
    }

    pub(super) fn append(&mut self, address: usize, frame: usize) -> bool {
        if address & 4095 != 0 { return false; }
        if self.is_empty() {
            *self = Self { start: address, pages: 1, first: frame, stride: 0 };
            return true;
        }
        if (address >> 12).checked_sub(self.start >> 12) != Some(self.pages) {
            return false;
        }
        let Some(delta) = frame.checked_sub(self.first) else { return false; };
        if self.pages == 1 {
            if !delta.is_power_of_two() { return false; }
            self.stride = delta;
        } else if self.pages.checked_mul(self.stride) != Some(delta) {
            return false;
        }
        self.pages += 1;
        true
    }
}

#[derive(Clone, Copy)]
struct Entry {
    key: usize,
    value: usize,
    occupied: bool,
}

impl Entry {
    const EMPTY: Self = Self { key: 0, value: 0, occupied: false };
}

#[derive(Clone, Copy)]
pub(super) struct BootstrapFrames<const N: usize> {
    entries: [Entry; N],
}

impl<const N: usize> BootstrapFrames<N> {
    pub(super) const fn new() -> Self { Self { entries: [Entry::EMPTY; N] } }

    fn bucket(key: usize) -> usize {
        // Page-aligned and high-half addresses must not all start at bucket0.
        let mut hash = key as u64;
        hash = (hash ^ (hash >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        hash = (hash ^ (hash >> 27)).wrapping_mul(0x94d049bb133111eb);
        ((hash ^ (hash >> 31)) as usize) % N
    }

    fn next(index: usize) -> usize {
        if index + 1 == N { 0 } else { index + 1 }
    }

    // Return the exact key or its first empty bucket. A full miss is bounded
    // and changes nothing; a full table still permits replacement of any key.
    fn position(&self, key: usize) -> Option<usize> {
        if N == 0 { return None; }
        let mut index = Self::bucket(key);
        for _ in 0..N {
            let entry = &self.entries[index];
            if !entry.occupied || entry.key == key { return Some(index); }
            index = Self::next(index);
        }
        None
    }

    pub(super) fn insert(&mut self, key: usize, value: usize) -> Result<(), ()> {
        let index = self.position(key).ok_or(())?;
        self.entries[index] = Entry { key, value, occupied: true };
        Ok(())
    }

    pub(super) fn find(&self, key: usize) -> Option<usize> {
        let entry = &self.entries[self.position(key)?];
        entry.occupied.then_some(entry.value)
    }

    #[inline]
    pub(super) fn remove(&mut self, key: usize) -> Option<usize> {
        let mut hole = self.position(key)?;
        if !self.entries[hole].occupied { return None; }
        let value = self.entries[hole].value;
        let mut index = Self::next(hole);
        // Backward-shift deletion restores probe reachability without tombstones.
        // Scan at most the other N-1 buckets, including when initially full.
        for _ in 1..N {
            let entry = self.entries[index];
            if !entry.occupied { break; }
            let home = Self::bucket(entry.key);
            let distance = |slot: usize| {
                if slot >= home { slot - home } else { N - home + slot }
            };
            if distance(hole) < distance(index) {
                self.entries[hole] = entry;
                hole = index;
            }
            index = Self::next(index);
        }
        self.entries[hole] = Entry::EMPTY;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::BootstrapFrames;
    use alloc::collections::BTreeMap;

    #[test]
    fn empty_singleton_and_full_replacement_keep_every_usize() {
        let mut empty = BootstrapFrames::<0>::new();
        assert_eq!(empty.insert(0, 0), Err(()));
        assert_eq!(empty.find(usize::MAX), None);
        assert_eq!(empty.remove(0), None);
        let mut one = BootstrapFrames::<1>::new();
        assert_eq!(one.insert(usize::MAX, 0), Ok(()));
        assert_eq!(one.insert(0, 1), Err(()));
        assert_eq!(one.insert(usize::MAX, usize::MAX), Ok(()));
        assert_eq!(one.find(usize::MAX), Some(usize::MAX));
        assert_eq!(one.remove(usize::MAX), Some(usize::MAX));
        assert_eq!(one.insert(0, 0), Ok(()));
        assert_eq!(one.find(0), Some(0));
    }

    #[test]
    fn wrapped_collision_chain_survives_deletion_at_every_position() {
        let keys: alloc::vec::Vec<_> = (0..).filter(|key| BootstrapFrames::<8>::bucket(*key) == 7)
            .take(8).collect();
        for removed in 0..8 {
            let mut map = BootstrapFrames::<8>::new();
            for (index, &key) in keys.iter().enumerate() { map.insert(key, index).unwrap(); }
            assert_eq!(map.insert(usize::MAX, 99), Err(()));
            assert_eq!(map.remove(keys[removed]), Some(removed));
            for (index, &key) in keys.iter().enumerate() {
                assert_eq!(map.find(key), if index == removed { None } else { Some(index) });
            }
            map.insert(usize::MAX, 99).unwrap();
            assert_eq!(map.find(usize::MAX), Some(99));
            for (index, &key) in keys.iter().enumerate().rev() {
                assert_eq!(map.remove(key), if index == removed { None } else { Some(index) });
            }
            assert_eq!(map.remove(usize::MAX), Some(99));
        }
    }

    #[test]
    fn full_table_mixed_home_buckets_survive_every_deletion_order() {
        fn permutations(keys: &mut [usize], start: usize, check: &mut impl FnMut(&[usize])) {
            if start == keys.len() { check(keys); return; }
            for index in start..keys.len() {
                keys.swap(start, index);
                permutations(keys, start + 1, check);
                keys.swap(start, index);
            }
        }
        permutations(&mut [0, 1, 2, 3, usize::MAX], 0, &mut |inserted| {
            permutations(&mut [0, 1, 2, 3, usize::MAX], 0, &mut |removed| {
                let mut map = BootstrapFrames::<5>::new();
                let mut model = BTreeMap::new();
                for &key in inserted { map.insert(key, key).unwrap(); model.insert(key, key); }
                for &key in removed {
                    assert_eq!(map.remove(key), model.remove(&key));
                    for &key in inserted { assert_eq!(map.find(key), model.get(&key).copied()); }
                }
            });
        });
    }

    #[test]
    fn churn_matches_independent_model_with_capacity_failures_and_reuse() {
        for capacity_keys in [31, 63, 127] {
            let mut map = BootstrapFrames::<63>::new();
            let mut model = BTreeMap::new();
            let mut random = 91u64;
            for step in 0..30_000 {
                random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                let slot = (random >> 32) as usize % capacity_keys;
                let key = match slot % 4 {
                    0 => slot,
                    1 => usize::MAX - slot,
                    _ => 0x2000_0000_0000usize + slot * 4096,
                };
                if step % 3 == 0 { assert_eq!(map.remove(key), model.remove(&key)); }
                else {
                    let value = if step % 7 == 0 { 0 } else { usize::MAX - step };
                    if model.len() < 63 || model.contains_key(&key) {
                        assert_eq!(map.insert(key, value), Ok(()));
                        model.insert(key, value);
                    } else { assert_eq!(map.insert(key, value), Err(())); }
                }
                assert_eq!(map.find(key), model.get(&key).copied());
                if step % 37 == 0 {
                    for (&key, &value) in &model { assert_eq!(map.find(key), Some(value)); }
                    let copy = map;
                    for (&key, &value) in &model { assert_eq!(copy.find(key), Some(value)); }
                }
            }
            for (&key, &value) in &model { assert_eq!(map.remove(key), Some(value)); }
            assert!(map.entries.iter().all(|entry| !entry.occupied));
        }
    }
}
