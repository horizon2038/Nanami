use super::*;
use super::mapping_table::{MappingMask, MappingTable};

impl Runtime {
    pub fn inherit_mappings(&mut self, parent_pid: Word, child_pid: Word) -> bool {
        let Some(source) = self
            .managed_process(parent_pid)
            .map(|parent| parent.mappings)
        else {
            return false;
        };
        let Some(child) = self.managed_process_mut(child_pid) else {
            return false;
        };
        child.mappings.initialize_from(source)
    }

    // Privileged Alpha copies may inspect retained PROT_NONE backing, but a
    // Linux copyin/copyout must obey guest permissions. Untracked ELF pages are
    // still validated by Alpha's frame lookup.
    pub fn memory_access_allowed(
        &self,
        pid: Word,
        base: Word,
        bytes: Word,
        permission: Word,
    ) -> bool {
        let Some(end) = base.checked_add(bytes) else {
            return false;
        };
        if bytes == 0 {
            return true;
        }
        let Some(process) = self.managed_process(pid) else {
            return false;
        };
        process.mappings.access_allowed(base, end, permission)
    }

    pub fn reset_stack_mapping(&mut self, pid: Word, base: Word, size: Word, prot: Word) -> bool {
        let Some(process) = self.managed_process_mut(pid) else {
            return false;
        };
        let mut invalid = false;
        process.mappings.retain(|mapping| {
            if invalid { return true; }
            if mapping.base != 0 {
                let Some(mapping_end) = mapping.base.checked_add(mapping.size) else {
                    invalid = true;
                    return true;
                };
                let Some(end) = base.checked_add(size) else {
                    invalid = true;
                    return true;
                };
                if ranges_touch_or_overlap(base, end, mapping.base, mapping_end) {
                    return false;
                }
            }
            true
        });
        if invalid { return false; }
        self.add_mapping_kind(pid, ProcessMapping { base, size, prot, anonymous: true, data_exempt: true })
    }

    pub fn add_mapping(&mut self, pid: Word, base: Word, size: Word, prot: Word) -> bool {
        self.add_file_mapping(pid, base, size, prot, false)
    }

    pub fn add_file_mapping(&mut self, pid: Word, base: Word, size: Word, prot: Word, shared: bool) -> bool {
        self.add_mapping_kind(pid, ProcessMapping { base, size, prot, anonymous: false, data_exempt: shared })
    }

    pub fn add_anonymous_mapping(&mut self, pid: Word, base: Word, size: Word, prot: Word) -> bool {
        self.add_mapping_kind(pid, ProcessMapping { base, size, prot, anonymous: true, data_exempt: false })
    }

    fn add_mapping_kind(&mut self, pid: Word, entry: ProcessMapping) -> bool {
        let ProcessMapping { base, size, prot, anonymous, data_exempt } = entry;
        if base == 0 || size == 0 {
            return false;
        }
        let Some(process) = self.managed_process_mut(pid) else {
            return false;
        };
        if !process.mappings.ensure() {
            return false;
        }
        let mut new_base = base;
        let Some(mut new_end) = base.checked_add(size) else {
            return false;
        };
        let old_layout = process.mappings.layout_generation();
        let edit_end = new_end;
        let sample = process.mappings.disjoint_sample(base, edit_end);
        if process.mappings.indexed_merge_needed(base, new_end, entry) == Some(false) {
            // No original same-kind range can start a merge, so retain would
            // remove nothing and cannot expand this extent. Preserve push's
            // ordinary capacity, index and generation publication behavior.
            if !process.mappings.push(entry) {
                return false;
            }
            process.mappings.restore_hints(sample, old_layout, base, edit_end);
            let new_layout = process.mappings.layout_generation();
            self.file_io_mapping_changed(old_layout, new_layout, base, edit_end);
            return true;
        }
        if process.mappings.len() == process.mappings.capacity() {
            let merges = process.mappings.iter().any(|mapping| {
                mapping.prot == prot && mapping.anonymous == anonymous && mapping.data_exempt == data_exempt
                    && ranges_touch_or_overlap(base, new_end, mapping.base, mapping.base.saturating_add(mapping.size))
            });
            if !merges && !process.mappings.reserve(process.mappings.len() + 1) {
                return false;
            }
        }
        let mut invalid = false;
        process.mappings.retain(|mapping| {
            // An overflowing entry used to stop the walk after any earlier
            // removals. Keep that entry and all later entries unchanged.
            if invalid { return true; }
            if mapping.base != 0 && mapping.prot == prot && mapping.anonymous == anonymous && mapping.data_exempt == data_exempt {
                let Some(mapping_end) = mapping.base.checked_add(mapping.size) else {
                    invalid = true;
                    return true;
                };
                if ranges_touch_or_overlap(new_base, new_end, mapping.base, mapping_end) {
                    new_base = ::core::cmp::min(new_base, mapping.base);
                    new_end = ::core::cmp::max(new_end, mapping_end);
                    return false;
                }
            }
            true
        });
        if invalid { return false; }
        if !process.mappings.push(ProcessMapping {
            base: new_base,
            size: new_end - new_base,
            ..entry
        }) {
            return false;
        }
        // Coalescing an adjacent VMA does not replace its backing.
        process.mappings.restore_hints(sample, old_layout, base, edit_end);
        let new_layout = process.mappings.layout_generation();
        self.file_io_mapping_changed(old_layout, new_layout, base, edit_end);
        true
    }

    pub fn remove_mapping(&mut self, pid: Word, base: Word, size: Word) -> bool {
        if base == 0 || size == 0 {
            return false;
        }
        let Some(end) = base.checked_add(size) else {
            return false;
        };
        // Recheck the live table after any IPC. An isolated whole entry
        // needs neither a second coverage walk nor space for fragments.
        let Some(process) = self.managed_process_mut(pid) else {
            return false;
        };
        let old_layout = process.mappings.layout_generation();
        let sample = process.mappings.disjoint_sample(base, end);
        if let Some(slot) = whole_mapping_slot(&process.mappings, base, end) {
            process.mappings.remove(slot);
            process.mappings.restore_hints(sample, old_layout, base, end);
            process.mappings.set_page_lock(base, end, false);
            let new_layout = process.mappings.layout_generation();
            self.file_io_mapping_changed(old_layout, new_layout, base, end);
            return true;
        }
        if !self.has_mapping(pid, base, size) || !self.can_remove_mapping(pid, base, size) {
            return false;
        }
        if !self.remove_mapping_validated(pid, base, end) { return false; }
        // Only a real unmap retires locks. Protection edits also use the
        // internal fragment remover, and must preserve them.
        if let Some(process) = self.managed_process_mut(pid) {
            process.mappings.restore_hints(sample, old_layout, base, end);
            process.mappings.set_page_lock(base, end, false);
        }
        true
    }

    // The caller has proved coverage and sufficient fragment capacity. Keep
    // this private: no dispatch or metadata mutation may separate that proof
    // from removal.
    fn remove_mapping_validated(&mut self, pid: Word, base: Word, end: Word) -> bool {
        let Some(process) = self.managed_process_mut(pid) else {
            return false;
        };

        let old_layout = process.mappings.layout_generation();
        let mut cursor = base;
        while cursor < end {
            let Some((i, mapping, mapping_end)) = first_covering_mapping(&process.mappings, cursor) else {
                return false;
            };
            if cursor == base && mapping.base == base && mapping_end < end
                && remove_whole_entries(process, base, end)
            {
                break;
            }
            let chunk_end = ::core::cmp::min(mapping_end, end);
            if !remove_mapping_fragment(process, i, cursor, chunk_end) {
                return false;
            }
            cursor = chunk_end;
        }
        let new_layout = process.mappings.layout_generation();
        self.file_io_mapping_changed(old_layout, new_layout, base, end);
        true
    }

    pub fn mapping_at(&self, pid: Word, address: Word) -> Option<ProcessMapping> {
        self.managed_process(pid)?.mappings.lookup_address(address)
    }

    pub fn next_mapping(&self, pid: Word, address: Word, end: Word) -> Option<ProcessMapping> {
        self.managed_process(pid)?.mappings.next_address(address, end)
    }

    pub fn mapping_prot(&self, pid: Word, base: Word, size: Word) -> Option<Word> {
        if base == 0 || size == 0 {
            return None;
        }
        let end = base.checked_add(size)?;
        let process = self.managed_process(pid)?;
        let mut cursor = CoverageCursor::new(&process.mappings, base, end);
        let mut out = None;
        while let Some((_, mapping)) = cursor.next_chunk().ok()? {
            if let Some(prot) = out {
                if prot != mapping.prot {
                    return None;
                }
            } else {
                out = Some(mapping.prot);
            }
        }
        out
    }

    pub fn protect_mapping(&mut self, pid: Word, base: Word, size: Word, prot: Word) -> bool {
        let Some(needed) = self.mapping_protection_needed(pid, base, size, prot) else { return false; };
        if !needed { return true; }
        // This preflight proves coverage and reserves one more
        // slot than removal requires. Do not repeat both proofs in remove_mapping.
        let end = base + size;
        let Some(mapping) = self.mapping_at(pid, base) else {
            return false;
        };
        let first = mapping;
        let Some(process) = self.managed_process(pid) else {
            return false;
        };
        // The capacity check above rejected overflowing extents. Inspect
        // only intersecting VMAs when the disjoint address index is valid.
        let uniform = !process.mappings.any_checked_overlap(base, end, |mapping| {
            mapping.anonymous != first.anonymous || mapping.data_exempt != first.data_exempt
        });
        if uniform {
            return self.remove_mapping_validated(pid, base, end)
                && self.add_mapping_kind(pid, ProcessMapping { base, size, prot, ..first });
        }
        let mut cursor = base;
        while cursor < end {
            let Some(mapping) = self.mapping_at(pid, cursor) else {
                return false;
            };
            let next = end.min(mapping.base + mapping.size);
            if !self.remove_mapping_validated(pid, cursor, next)
                || !self.add_mapping_kind(pid, ProcessMapping { base: cursor, size: next - cursor, prot, ..mapping })
            {
                return false;
            }
            cursor = next;
        }
        true
    }

    /// One coverage walk proves existence and compares the selected rights.
    /// None rejects the range/capacity; false preserves the no-change fast path.
    /// No proof survives this call: publication validates current metadata again.
    pub fn mapping_protection_needed(&self, pid: Word, base: Word, size: Word, prot: Word) -> Option<bool> {
        if base == 0 || size == 0 { return None; }
        let end = base.checked_add(size)?;
        let process = self.managed_process(pid)?;
        let mut cursor = CoverageCursor::new(&process.mappings, base, end);
        let mut unchanged = true;
        while let Some((_, mapping)) = cursor.next_chunk().ok()? {
            unchanged &= mapping.prot == prot;
        }
        // As before, unchanged ranges need no replacement slot and do not
        // inspect unrelated metadata after the complete coverage proof.
        if unchanged { return Some(false); }
        protection_capacity(process, base, end).then_some(true)
    }

    pub fn can_remove_mapping(&self, pid: Word, base: Word, size: Word) -> bool {
        let Some(end) = base.checked_add(size) else {
            return false;
        };
        let Some(process) = self.managed_process(pid) else {
            return false;
        };
        if let Some(required) = process.mappings.indexed_edit_capacity(base, end, false) {
            return process.mappings.reserve(required);
        }
        let mut required = 0;
        for mapping in process.mappings.iter().filter(|mapping| mapping.base != 0) {
            let Some(mapping_end) = mapping.base.checked_add(mapping.size) else {
                return false;
            };
            if mapping_end <= base || mapping.base >= end {
                required += 1;
            } else {
                required += usize::from(mapping.base < base);
                required += usize::from(mapping_end > end);
            }
        }
        process.mappings.reserve(required)
    }

    /// Reserve enough metadata space before changing hardware permissions.
    pub fn can_protect_mapping(&self, pid: Word, base: Word, size: Word) -> bool {
        if !self.has_mapping(pid, base, size) {
            return false;
        }
        let Some(end) = base.checked_add(size) else {
            return false;
        };
        let Some(process) = self.managed_process(pid) else {
            return false;
        };
        protection_capacity(process, base, end)
    }

    pub fn has_mapping(&self, pid: Word, base: Word, size: Word) -> bool {
        if base == 0 || size == 0 {
            return false;
        }
        let Some(end) = base.checked_add(size) else {
            return false;
        };
        let Some(process) = self.managed_process(pid) else {
            return false;
        };
        let mut cursor = CoverageCursor::new(&process.mappings, base, end);
        loop {
            match cursor.next_chunk() {
                Ok(Some(_)) => {}
                Ok(None) => return true,
                Err(()) => return false,
            }
        }
    }
}

fn protection_capacity(process: &ManagedProcess, base: Word, end: Word) -> bool {
    if let Some(required) = process.mappings.indexed_edit_capacity(base, end, true) {
        return process.mappings.reserve(required);
    }
    let mut required = 1; // The replacement protection interval.
    let mut kind = None;
    let mut mixed = false;
    let mut overlaps = 0;
    for mapping in process.mappings.iter().filter(|mapping| mapping.base != 0) {
        let Some(mapping_end) = mapping.base.checked_add(mapping.size) else { return false; };
        if mapping_end <= base || mapping.base >= end { required += 1; }
        else {
            overlaps += 1;
            let current = (mapping.anonymous, mapping.data_exempt);
            if kind.is_some_and(|previous| previous != current) {
                mixed = true;
            }
            kind = Some(current);
            required += usize::from(mapping.base < base);
            required += usize::from(mapping_end > end);
        }
    }
    if mixed {
        required += overlaps - 1;
    }
    process.mappings.reserve(required)
}

fn whole_mapping_slot(mappings: &MappingTable, base: Word, end: Word) -> Option<usize> {
    if let Some(found) = mappings.indexed_at(base) {
        let (slot, entry) = found?;
        return (entry.base == base && entry.size == end - base).then_some(slot);
    }
    // Small tables have no index. A fresh mmap is usually the last entry.
    // Prove isolation in a single pass, retaining ordered fallback for
    // overlaps and the original preflight error for any overflowing extent.
    let (last, others) = mappings.split_last()?;
    if last.base != base || last.size != end - base {
        return None;
    }
    for mapping in others {
        if mapping.base == 0 { continue; }
        let limit = mapping.base.checked_add(mapping.size)?;
        if mapping.base < end && limit > base { return None; }
    }
    Some(others.len())
}

fn first_covering_mapping(mappings: &MappingTable, address: Word) -> Option<(usize, ProcessMapping, Word)> {
    if let Some(found) = mappings.indexed_at(address) {
        let (index, mapping) = found?;
        return Some((index, mapping, mapping.base + mapping.size));
    }
    // Preserve the first-covering entry and prefix-overflow failure policy
    // when address order cannot certify the table. No temporary mask is needed
    // because each caller mutates metadata before selecting the next fragment.
    for (index, &mapping) in mappings.iter().enumerate() {
        if mapping.base == 0 {
            continue;
        }
        let end = mapping.base.checked_add(mapping.size)?;
        if mapping.base <= address && address < end {
            return Some((index, mapping, end));
        }
    }
    None
}

#[cfg(test)]
std::thread_local! {
    static COVERAGE_VISITS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
#[cfg(test)]
pub(super) fn take_coverage_visits() -> usize {
    COVERAGE_VISITS.replace(0)
}

/// Request-local elimination only: never reorder overlapping legacy entries.
/// Once an entry ends at/before cursor it cannot cover any later cursor.
struct CoverageCursor<'a> {
    mappings: &'a MappingTable,
    cursor: Word,
    end: Word,
    state: CoverageState,
}

enum CoverageState { Initial, Indexed(usize), Legacy(MappingMask) }

impl<'a> CoverageCursor<'a> {
    fn new(mappings: &'a MappingTable, cursor: Word, end: Word) -> Self {
        Self { mappings, cursor, end, state: CoverageState::Initial }
    }

    fn next_chunk(&mut self) -> Result<Option<(usize, ProcessMapping)>, ()> {
        if self.cursor >= self.end { return Ok(None); }
        if let CoverageState::Indexed(position) = self.state {
            if let Some(found) = self.mappings.indexed_after(position, self.cursor) {
                #[cfg(test)]
                COVERAGE_VISITS.set(COVERAGE_VISITS.get() + 1);
                let (index, mapping) = found.ok_or(())?;
                self.cursor = self.end.min(mapping.base + mapping.size);
                self.state = CoverageState::Indexed(position + 1);
                return Ok(Some((index, mapping)));
            }
            self.state = CoverageState::Initial;
        }
        if let Some(found) = self.mappings.indexed_start(self.cursor) {
            #[cfg(test)]
            COVERAGE_VISITS.set(COVERAGE_VISITS.get() + 1);
            let (next, index, mapping) = found.ok_or(())?;
            self.cursor = self.end.min(mapping.base + mapping.size);
            self.state = CoverageState::Indexed(next);
            return Ok(Some((index, mapping)));
        }
        if matches!(self.state, CoverageState::Initial) {
            // The common one-VMA query keeps the original linear first-match
            // walk and never initializes a bitmap. Only continued coverage
            // needs request-local elimination state.
            for (index, &mapping) in self.mappings.iter().enumerate() {
                #[cfg(test)]
                COVERAGE_VISITS.set(COVERAGE_VISITS.get() + 1);
                if mapping.base == 0 { continue; }
                let end = mapping.base.checked_add(mapping.size).ok_or(())?;
                if mapping.base <= self.cursor && self.cursor < end {
                    self.cursor = end.min(self.end);
                    if self.cursor < self.end {
                        if let Some(mut candidates) = MappingMask::new(self.mappings.len(), Word::MAX) {
                            *candidates.word_mut(index / Word::BITS as usize) &= !(1usize << (index % Word::BITS as usize));
                            self.state = CoverageState::Legacy(candidates);
                        }
                    }
                    return Ok(Some((index, mapping)));
                }
            }
            return Err(());
        }
        let CoverageState::Legacy(candidates) = &mut self.state else { unreachable!(); };
        for word in 0..self.mappings.len().div_ceil(Word::BITS as usize) {
            let mut pending = candidates.word(word);
            while pending != 0 {
                let bit = pending.trailing_zeros() as usize;
                let mask = 1usize << bit;
                pending &= !mask;
                let index = word * Word::BITS as usize + bit;
                let Some(&mapping) = self.mappings.get(index) else { break; };
                #[cfg(test)]
                COVERAGE_VISITS.set(COVERAGE_VISITS.get() + 1);
                if mapping.base == 0 {
                    *candidates.word_mut(word) &= !mask;
                    continue;
                }
                let end = mapping.base.checked_add(mapping.size).ok_or(())?;
                if end <= self.cursor {
                    *candidates.word_mut(word) &= !mask;
                } else if mapping.base <= self.cursor {
                    self.cursor = end.min(self.end);
                    *candidates.word_mut(word) &= !mask;
                    return Ok(Some((index, mapping)));
                }
            }
        }
        Err(())
    }
}

fn remove_whole_entries(process: &mut ManagedProcess, base: Word, end: Word) -> bool {
    let Some(mut selected) = MappingMask::new(process.mappings.len(), 0) else {
        return false;
    };
    let mut count = 0;
    let mut cursor = CoverageCursor::new(&process.mappings, base, end);
    loop {
        let start = cursor.cursor;
        match cursor.next_chunk() {
            Ok(Some((index, mapping))) => {
                // Partial boundaries keep their original ordered split path.
                // No metadata has changed if this plan cannot be completed.
                if mapping.base != start || mapping.base + mapping.size > end {
                    return false;
                }
                *selected.word_mut(index / Word::BITS as usize) |= 1usize << (index % Word::BITS as usize);
                count += 1;
            }
            Ok(None) => break,
            Err(()) => return false,
        }
    }
    if count < 3 { return false; }
    // The coverage cursor selected only whole entries, in the same first-
    // covering order as removal. No appended boundary fragment can alter a
    // later selection. Stable retain also leaves unselected overlaps in place.
    let mut index = 0;
    process.mappings.retain(|_| {
        let keep = selected.word(index / Word::BITS as usize) & (1usize << (index % Word::BITS as usize)) == 0;
        index += 1;
        keep
    });
    true
}

fn remove_mapping_fragment(process: &mut ManagedProcess, i: usize, base: Word, end: Word) -> bool {
    // The coverage walk has just selected this exact entry and checked its end.
    // Re-scanning from entry zero used to repeat the same search for every chunk.
    let mapping = process.mappings[i];
    let mapping_end = mapping.base + mapping.size;
    let left_size = base - mapping.base;
    let right_size = mapping_end - end;
    if left_size != 0 && right_size != 0 && free_mapping_slots(process) == 0 {
        return false;
    }
    process.mappings.remove(i);

    if left_size != 0
        && !insert_mapping_fragment(
            process,
            ProcessMapping {
                base: mapping.base,
                size: left_size,
                ..mapping
            },
        )
    {
        return false;
    }
    if right_size != 0
        && !insert_mapping_fragment(
            process,
            ProcessMapping {
                base: end,
                size: right_size,
                ..mapping
            },
        )
    {
        return false;
    }
    true
}

fn free_mapping_slots(process: &ManagedProcess) -> usize {
    process.mappings.capacity() - process.mappings.len()
}

fn insert_mapping_fragment(process: &mut ManagedProcess, mapping: ProcessMapping) -> bool {
    process.mappings.push(mapping)
}

fn ranges_touch_or_overlap(a_start: Word, a_end: Word, b_start: Word, b_end: Word) -> bool {
    a_start <= b_end && b_start <= a_end
}
