//! Under the Desk. The sealed task and the Linux controller use the same
//! user page tables. Only the latter sees the supervisor's private mappings.
//! This cache contains *proofs*, never independent PTEs or frame pins.
//! The single controller owns VM mutation, retirement and all dereferences.
//! It invalidates MappingTable::generation before editing backing, including
//! fork/COW. An actor may not hold or use a supervisor address.
use super::Word;
use core::cell::Cell;

const PAGE: Word = 4096;
// One tag per VM keeps the common ownership and generation checks bounded.
// Collisions only evict proofs. They never move, free or replace a mapping.
const GROUPS: usize = 32;
const SLOTS: usize = 32;
#[derive(Clone, Copy)]
struct Range {
    page: Word,
    pages: u8,
    rights: u8,
}

struct Group {
    owner: Cell<Word>,
    generation: Cell<Word>,
    base: Cell<Word>,
    entries: [Cell<Range>; SLOTS],
}

impl Group {
    const EMPTY: Range = Range {
        page: 0,
        pages: 0,
        rights: 0,
    };

    fn matches(&self, owner: Word, generation: Word) -> bool {
        generation != 0 && self.generation.get() == generation && self.owner.get() == owner
    }

    fn bind(&self, owner: Word, generation: Word, base: Word) {
        if self.matches(owner, generation) && self.base.get() == base {
            return;
        }
        for entry in &self.entries {
            entry.set(Self::EMPTY);
        }
        self.base.set(base);
        self.owner.set(owner);
        self.generation.set(generation);
    }
}

/// Never expose mapped guest memory as a Rust reference.
pub struct SupervisorView {
    groups: [Group; GROUPS],
}

impl SupervisorView {
    pub const fn new() -> Self {
        Self {
            groups: [const {
                Group {
                    owner: Cell::new(0),
                    generation: Cell::new(0),
                    base: Cell::new(0),
                    entries: [const { Cell::new(Group::EMPTY) }; SLOTS],
                }
            }; GROUPS],
        }
    }

    pub fn has_owner(&self, owner: Word, generation: Word) -> bool {
        self.groups[owner % GROUPS].matches(owner, generation)
    }

    /// A full invalidation also cancels any outstanding rebase attempt.
    pub fn invalidate(&self, owner: Word) {
        let group = &self.groups[owner % GROUPS];
        if group.owner.get() == owner {
            group.generation.set(0);
        }
    }

    /// Called after the existing range-confined mmap/protect commit. Every
    /// page of a multi-page proof must be disjoint from the edit.
    pub fn preserve_disjoint(
        &self,
        owner: Word,
        before: Word,
        after: Word,
        start: Word,
        bytes: Word,
    ) {
        let group = &self.groups[owner % GROUPS];
        if !group.matches(owner, before) || before == after || after == 0 || bytes == 0 {
            return;
        }
        let Some(end) = start.checked_add(bytes) else {
            return;
        };
        let mut kept = false;
        for entry in &group.entries {
            let range = entry.get();
            if range.pages == 0 {
                continue;
            }
            if range.page < end && start < range.page + range.pages as Word * PAGE {
                entry.set(Group::EMPTY);
            } else {
                kept = true;
            }
        }
        group.generation.set(if kept { after } else { 0 });
    }

    /// Cached-only writes must miss before any IPC if COW preparation is
    /// pending. A cross-page span is checked completely before the first store.
    pub fn resolve<const WRITE: bool, const CACHED: bool>(
        &self,
        owner: Word,
        generation: Word,
        pid: Word,
        address: Word,
        len: Word,
    ) -> Option<Word> {
        if owner == 0 || generation == 0 || len == 0 {
            return None;
        }
        let last = address.checked_add(len - 1)?;
        let page = address & !(PAGE - 1);
        let pages = (last - page) / PAGE + 1;
        let rights = if WRITE { 3 } else { 1 };
        if !nanami_uapi::os::valid_supervisor_range(page, pages, rights) {
            return None;
        }
        let group = &self.groups[owner % GROUPS];
        let entry = &group.entries[((page >> 12) ^ (page >> 20)) % SLOTS];
        if group.matches(owner, generation) {
            let range = entry.get();
            if range.page == page
                && range.pages as Word >= pages
                && range.rights as Word & rights == rights
            {
                #[cfg(target_os = "none")]
                diagnostics::count::<WRITE>(0);
                return group.base.get().checked_add(address);
            }
        }
        if CACHED {
            return None;
        }
        let result = nanami_runtime::request_process_supervisor_view(pid, page, pages, rights);
        #[cfg(target_os = "none")]
        diagnostics::count::<WRITE>(if result.is_ok() { 1 } else { 2 });
        let base = result.ok()?;
        group.bind(owner, generation, base);
        entry.set(Range {
            page,
            pages: pages as u8,
            rights: rights as u8,
        });
        base.checked_add(address)
    }
}

/// Controller-wide resolution counts for diagnostic builds only. Cached-only
/// probes that miss do not count as denied IPC requests.
#[cfg(target_os = "none")]
pub(super) mod diagnostics {
    use super::Word;
    use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    static COUNTS: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];

    #[inline(always)]
    pub(super) fn count<const WRITE: bool>(event: usize) {
        if option_env!("NANAMI_UTD_DIAG") == Some("1") {
            COUNTS[usize::from(WRITE) * 3 + event].fetch_add(1, Relaxed);
        }
    }

    #[inline(always)]
    pub(crate) fn report(pid: Word) {
        if option_env!("NANAMI_UTD_DIAG") == Some("1") {
            let [rh, ra, rd, wh, wa, wd] = COUNTS.each_ref().map(|v| v.load(Relaxed));
            nanami_runtime::println!(
                "[alter.utd] exit={} read-hit={} read-checked={} read-denied={} write-hit={} write-checked={} write-denied={}",
                pid, rh, ra, rd, wh, wa, wd
            );
        }
    }
}
