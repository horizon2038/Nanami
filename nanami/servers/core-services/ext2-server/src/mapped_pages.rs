//! VFS-owned file pages. The same inode/offset shares one physical page
//! across aliases, independent of directory entries or changes to their names.
use super::*;
use alloc::vec::Vec;

pub(super) const PAGE_BYTES: usize = 4096;
const PAGE_BUCKETS: usize = 256;
const LEASE_BUCKETS: usize = 256;

#[cfg(test)]
static LAST_LEASE_CHECKS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
static PAGE_KEY_CHECKS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
static LEASE_KEY_CHECKS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
static UPDATE_PAGE_CHECKS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

fn lease_matches(lease: &Lease, owner: Word, handle: Word, inode: u32, offset: usize) -> bool {
    #[cfg(test)]
    LEASE_KEY_CHECKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    lease.owner == owner && lease.handle == handle
        && lease.inode == inode && lease.offset as usize == offset
}

fn page_matches(page: &Page, inode: u32, offset: usize) -> bool {
    #[cfg(test)]
    PAGE_KEY_CHECKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    page.inode == inode && page.offset as usize == offset
}

struct Page {
    inode: u32,
    lease_count: u32,
    next_in_bucket: u32,
    offset: u32,
    address: Word,
}

// An admitted offset is strictly below the provider's u32 inode size.
// Use the saved space for wider links and counts without growing records.
const _: () = assert!(core::mem::size_of::<Page>()
    == core::mem::size_of::<(u32, u32, usize, Word)>());

struct Lease {
    owner: Word,
    handle: Word,
    inode: u32,
    previous_in_bucket: u32,
    next_in_bucket: u32,
    offset: u32,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<Lease>()
    == core::mem::size_of::<(Word, Word, u32, u32, u32, u32)>());

pub(super) struct Pages {
    pages: Vec<Page>,
    // At most one entry per resident page. An unmap carries no access
    // flags, so retain writeback responsibility until the last alias dies.
    scratch: Vec<(u32, usize)>,
    leases: Vec<Lease>,
    heads: [u32; PAGE_BUCKETS],
    lease_heads: [u32; LEASE_BUCKETS],
}

impl Pages {
    #[cfg(test)]
    pub fn take_update_page_checks(&self) -> usize {
        UPDATE_PAGE_CHECKS.swap(0, core::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn take_lease_key_checks(&self) -> usize {
        LEASE_KEY_CHECKS.swap(0, core::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn take_page_key_checks(&self) -> usize {
        PAGE_KEY_CHECKS.swap(0, core::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn take_last_lease_checks(&self) -> usize {
        LAST_LEASE_CHECKS.swap(0, core::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn page_record_bytes(&self) -> usize { core::mem::size_of::<Page>() }

    #[cfg(test)]
    pub fn lease_record_bytes(&self) -> usize { core::mem::size_of::<Lease>() }

    #[cfg(test)]
    pub fn assert_consistent(&self) {
        let mut seen_leases = alloc::vec![false; self.leases.len()];
        for (bucket, &head) in self.lease_heads.iter().enumerate() {
            let mut previous = 0;
            let mut link = head;
            while link != 0 {
                let index = link as usize - 1;
                assert!(!seen_leases[index]);
                seen_leases[index] = true;
                let lease = &self.leases[index];
                assert_eq!(lease.previous_in_bucket, previous);
                assert_eq!(Self::lease_bucket(lease.owner, lease.handle, lease.inode, lease.offset as usize), bucket);
                previous = link;
                link = lease.next_in_bucket;
            }
        }
        assert!(seen_leases.into_iter().all(|present| present));
        let mut seen = alloc::vec![false; self.pages.len()];
        for (bucket, &head) in self.heads.iter().enumerate() {
            let mut link = head;
            while link != 0 {
                let index = link as usize - 1;
                assert!(!seen[index]);
                seen[index] = true;
                let page = &self.pages[index];
                assert_eq!(Self::bucket(page.inode, page.offset as usize), bucket);
                link = page.next_in_bucket;
            }
        }
        assert!(seen.into_iter().all(|present| present));
        for page in &self.pages {
            assert_eq!(page.lease_count as usize, self.leases.iter()
                .filter(|lease| lease.inode == page.inode && lease.offset == page.offset).count());
            assert_eq!(self.pages.iter().filter(|other|
                other.inode == page.inode && other.offset == page.offset).count(), 1);
        }
        for lease in &self.leases {
            assert!(self.pages.iter().any(|page| page.inode == lease.inode && page.offset == lease.offset));
        }
    }

    pub(super) const fn new() -> Self {
        Self {
            pages: Vec::new(),
            scratch: Vec::new(),
            leases: Vec::new(),
            heads: [0; PAGE_BUCKETS],
            lease_heads: [0; LEASE_BUCKETS],
        }
    }

    fn lease_bucket(owner: Word, handle: Word, inode: u32, offset: usize) -> usize {
        let hash = owner.wrapping_mul(0x9e37_79b1) ^ handle.wrapping_mul(0x85eb_ca6b)
            ^ inode as usize ^ (offset / PAGE_BYTES);
        (hash ^ (hash >> 8) ^ (hash >> 16)) % LEASE_BUCKETS
    }

    fn find_lease(&self, owner: Word, handle: Word, inode: u32, offset: usize) -> Option<usize> {
        let mut link = self.lease_heads[Self::lease_bucket(owner, handle, inode, offset)];
        while link != 0 {
            let index = link as usize - 1;
            let lease = &self.leases[index];
            if lease_matches(lease, owner, handle, inode, offset) {
                return Some(index);
            }
            link = lease.next_in_bucket;
        }
        None
    }

    fn insert_lease(&mut self, mut lease: Lease) {
        let bucket = Self::lease_bucket(lease.owner, lease.handle, lease.inode, lease.offset as usize);
        let link = (self.leases.len() + 1) as u32;
        lease.previous_in_bucket = 0;
        lease.next_in_bucket = self.lease_heads[bucket];
        if lease.next_in_bucket != 0 {
            self.leases[lease.next_in_bucket as usize - 1].previous_in_bucket = link;
        }
        self.leases.push(lease);
        self.lease_heads[bucket] = link;
    }

    fn remove_lease(&mut self, index: usize) {
        let lease = &self.leases[index];
        let bucket = Self::lease_bucket(lease.owner, lease.handle, lease.inode, lease.offset as usize);
        let (previous, next) = (lease.previous_in_bucket, lease.next_in_bucket);
        if previous == 0 {
            self.lease_heads[bucket] = next;
        } else {
            self.leases[previous as usize - 1].next_in_bucket = next;
        }
        if next != 0 {
            self.leases[next as usize - 1].previous_in_bucket = previous;
        }
        let last = self.leases.len() - 1;
        self.leases.swap_remove(index);
        if index != last {
            let moved = &self.leases[index];
            let bucket = Self::lease_bucket(moved.owner, moved.handle, moved.inode, moved.offset as usize);
            let (previous, next) = (moved.previous_in_bucket, moved.next_in_bucket);
            let link = (index + 1) as u32;
            if previous == 0 {
                self.lease_heads[bucket] = link;
            } else {
                self.leases[previous as usize - 1].next_in_bucket = link;
            }
            if next != 0 {
                self.leases[next as usize - 1].previous_in_bucket = link;
            }
        }
    }

    fn bucket(inode: u32, offset: usize) -> usize {
        let page = offset / PAGE_BYTES;
        (page ^ (page >> 8) ^ (inode as usize).wrapping_mul(0x9e37_79b1)) % PAGE_BUCKETS
    }

    fn find_page(&self, inode: u32, offset: usize) -> Option<usize> {
        let mut link = self.heads[Self::bucket(inode, offset)];
        while link != 0 {
            let index = link as usize - 1;
            let page = &self.pages[index];
            if page_matches(page, inode, offset) {
                return Some(index);
            }
            link = page.next_in_bucket;
        }
        None
    }

    fn replace_link(&mut self, bucket: usize, old: u32, new: u32) {
        if self.heads[bucket] == old {
            self.heads[bucket] = new;
            return;
        }
        let mut link = self.heads[bucket];
        while link != 0 {
            let page = &mut self.pages[link as usize - 1];
            if page.next_in_bucket == old {
                page.next_in_bucket = new;
                return;
            }
            link = page.next_in_bucket;
        }
        panic!("mapped page missing from bucket");
    }

    fn remove_page(&mut self, index: usize) {
        let page = &self.pages[index];
        self.replace_link(Self::bucket(page.inode, page.offset as usize), (index + 1) as u32, page.next_in_bucket);
        let last = self.pages.len() - 1;
        self.pages.swap_remove(index);
        if index != last {
            let moved = &self.pages[index];
            self.replace_link(Self::bucket(moved.inode, moved.offset as usize), (last + 1) as u32, (index + 1) as u32);
        }
    }

    fn rebuild_buckets(&mut self) {
        self.heads.fill(0);
        for (index, page) in self.pages.iter_mut().enumerate() {
            let bucket = Self::bucket(page.inode, page.offset as usize);
            page.next_in_bucket = self.heads[bucket];
            self.heads[bucket] = (index + 1) as u32;
        }
    }

    pub(super) fn pins(&self, inode: u32) -> bool {
        self.pages.iter().any(|page| page.inode == inode)
    }

    /// An alias may have dirty padding past EOF. Only growth into that
    /// specific page could expose those bytes or require invalidating it.
    pub(super) fn pins_tail(&self, inode: u32, size: usize) -> bool {
        let tail = size % PAGE_BYTES;
        tail != 0 && self.find_page(inode, size - tail).is_some()
    }

    pub(super) fn has_writers(&self) -> bool {
        !self.scratch.is_empty()
    }

    /// Overlay only the part of a successful, bounds-checked read that can
    /// have been changed through shared RAM. Never expose the EOF padding.
    /// Return true if a writable alias can change any of these bytes.
    pub(super) unsafe fn overlay(&self, inode: u32, offset: usize, target: Word, bytes: usize) -> bool {
        let mut shared = false;
        for &(id, base) in &self.scratch {
            if id != inode { continue; }
            let first = base.max(offset);
            let stop = (base + PAGE_BYTES).min(offset + bytes);
            if first >= stop { continue; }
            shared = true;
            let page = &self.pages[self.find_page(id, base).unwrap()];
            ptr::copy(
                (page.address + (first - base)) as *const u8,
                (target + (first - offset)) as *mut u8,
                stop - first,
            );
        }
        shared
    }

    /// Called after each successful data write, including writes from native
    /// clients. Readers of existing aliases observe the new bytes directly.
    pub(super) unsafe fn update(&self, inode: u32, offset: usize, source: Word, bytes: usize) {
        let end = offset + bytes;
        if bytes == 0 {
            return;
        }
        // Keep large/sparse ranges on the resident page scan.
        // Candidate slots are request-local and sorted to preserve copy order,
        // even when one destination is part of a later copy's source range.
        const UPDATE_SLOTS: usize = 32;
        if end > offset {
            let first = offset / PAGE_BYTES;
            let count = (end - 1) / PAGE_BYTES - first + 1;
            if count <= UPDATE_SLOTS && count <= self.pages.len() {
                let mut slots = [0usize; UPDATE_SLOTS];
                let mut used = 0;
                for number in first..first + count {
                    if let Some(index) = self.find_page(inode, number * PAGE_BYTES) {
                        let mut position = used;
                        while position != 0 && slots[position - 1] > index {
                            slots[position] = slots[position - 1];
                            position -= 1;
                        }
                        slots[position] = index;
                        used += 1;
                    }
                }
                for &index in &slots[..used] {
                    Self::update_page(&self.pages[index], offset, end, source);
                }
                return;
            }
        }
        for page in self.pages.iter().filter(|page| {
            #[cfg(test)]
            UPDATE_PAGE_CHECKS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            page.inode == inode
        }) {
            Self::update_page(page, offset, end, source);
        }
    }

    unsafe fn update_page(page: &Page, offset: usize, end: usize, source: Word) {
        let page_offset = page.offset as usize;
        let start = offset.max(page_offset);
        let stop = end.min(page_offset + PAGE_BYTES);
        // A flush is sourced directly from this page. Never copy a
        // snapshot back over newer stores, or copy a range onto itself.
        if start < stop && source + (start - offset) != page.address + (start - page_offset) {
            ptr::copy_nonoverlapping(
                (source + start - offset) as *const u8,
                (page.address + start - page_offset) as *mut u8,
                stop - start,
            );
        }
    }
}

/// Stage one bounded pass into the ordinary block cache. The caller owns
/// the subsequent device barrier. Live aliases can dirty these pages again.
pub(super) fn submit(
    runtime: &mut Ext2Runtime, inode: Option<u32>, start: usize, end: usize,
) -> Result<(), RequestError> {
    for i in 0..runtime.mapped_pages.scratch.len() {
        let (id, offset) = runtime.mapped_pages.scratch[i];
        if inode.is_some_and(|number| number != id) || offset >= end || offset + PAGE_BYTES <= start {
            continue;
        }
        let page = runtime.mapped_pages.find_page(id, offset).ok_or(RequestError::Protocol)?;
        submit_page(runtime, page)?;
    }
    Ok(())
}

fn submit_page(runtime: &mut Ext2Runtime, index: usize) -> Result<(), RequestError> {
    writeback::check_writable(runtime)?;
    let page = &runtime.mapped_pages.pages[index];
    let (id, offset, address) = (page.inode, page.offset as usize, page.address);
    let mut inode = read_inode(runtime, id)?;
    // The live lease prevents shrink and growth into this page's EOF
    // padding, including across unlink or replacement by rename.
    if offset >= inode.size as usize {
        return Err(RequestError::Protocol);
    }
    let bytes = PAGE_BYTES.min(inode.size as usize - offset);
    let source = ClientSession { active: true, pid: 0, shm_local: address, shm_size: PAGE_BYTES };
    let done = write_file(runtime, source, &mut inode, id, offset, bytes, 0)
        .map_err(RequestError::Status)?;
    if done != bytes { return Err(RequestError::Protocol); }
    Ok(())
}

pub(super) fn handle(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    match operate(request, runtime) {
        Ok(address) => (nanami_runtime::OS_RESPONSE_OK, address, 0),
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

// Called only after Alpha confirms that no task can still use this owner.
// Reverse order keeps every unchecked entry in place across swap_remove.
pub(super) fn release_owner(runtime: &mut Ext2Runtime, owner: Word) -> Result<(), RequestError> {
    for index in (0..runtime.mapped_pages.leases.len()).rev() {
        if runtime.mapped_pages.leases[index].owner == owner {
            release_lease(runtime, index)?;
        }
    }
    Ok(())
}

fn release_lease(runtime: &mut Ext2Runtime, index: usize) -> Result<(), RequestError> {
    let lease = &runtime.mapped_pages.leases[index];
    let (inode, offset) = (lease.inode, lease.offset as usize);
    let page = runtime
        .mapped_pages
        .find_page(inode, offset)
        .ok_or(RequestError::Protocol)?;
    let count = runtime.mapped_pages.pages[page].lease_count;
    if count == 0 { return Err(RequestError::Protocol); }
    if count == 1 {
        let scratch = runtime.mapped_pages.scratch.iter()
            .position(|&key| key == (inode, offset));
        if scratch.is_some() {
            // Keep the lease, page and inode pin on either failure.
            submit_page(runtime, page)?;
        }
        nanami_runtime::request_mapping_release(
            runtime.mapped_pages.pages[page].address,
            PAGE_BYTES,
        )?;
        if let Some(index) = scratch { runtime.mapped_pages.scratch.swap_remove(index); }
        runtime.mapped_pages.remove_page(page);
    } else {
        runtime.mapped_pages.pages[page].lease_count -= 1;
    }
    runtime.mapped_pages.remove_lease(index);
    Ok(())
}

fn operate(request: ServiceRequest, runtime: &mut Ext2Runtime) -> Result<Word, RequestError> {
    let file = runtime
        .handles
        .get(request.arg0)
        .copied()
        .filter(|file| {
            file.active
                && file.owner_pid == request.identifier
                && file.mode & EXT2_S_IFMT == EXT2_S_IFREG
        })
        .ok_or(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        ))?;
    let offset = request.arg1;
    if offset & (PAGE_BYTES - 1) != 0 || request.arg2 != 0 || request.identifier == 0 {
        return Err(RequestError::InvalidArgument);
    }
    if request.code == nanami_client::vfs::VFS_REQUEST_UNMAP_READ_PAGE {
        let index = runtime
            .mapped_pages
            .find_lease(request.identifier, request.arg0, file.inode, offset)
            .ok_or(RequestError::InvalidArgument)?;
        release_lease(runtime, index)?;
        return Ok(0);
    }
    let inode = read_inode(runtime, file.inode)?;
    if offset >= inode.size as usize || runtime.frozen_by.is_some() {
        return Err(RequestError::InvalidArgument);
    }
    let scratch = request.code == nanami_client::vfs::VFS_REQUEST_MAP_SCRATCH_PAGE;
    let writable = scratch || request.code == nanami_client::vfs::VFS_REQUEST_MAP_WRITE_PAGE;
    if writable {
        // A legacy scratch grant cannot authorize named files. A lazy
        // fault may arrive after growth. The requested page must still
        // start inside the original extent and that extent must still fit.
        if (scratch && inode.links_count != 0)
            || (!scratch && (offset >= request.arg3 || request.arg3 > inode.size as Word))
        {
            return Err(RequestError::Unsupported);
        }
        writeback::check_writable(runtime)?;
    }
    let add_writer = writable && !runtime.mapped_pages.scratch.contains(&(file.inode, offset));
    // Allocate bookkeeping only for acquired pages. Check link encoding
    // and reserve all fallible metadata before publishing a capability.
    let no_memory = || RequestError::Status(nanami_client::vfs::VFS_RESPONSE_NO_MEMORY);
    if add_writer {
        runtime.mapped_pages.scratch.try_reserve(1).map_err(|_| no_memory())?;
    }
    if runtime.mapped_pages.leases.len() >= u32::MAX as usize {
        return Err(no_memory());
    }
    runtime
        .mapped_pages
        .leases
        .try_reserve(1)
        .map_err(|_| no_memory())?;
    let page = if let Some(page) = runtime
        .mapped_pages
        .find_page(file.inode, offset)
    {
        page
    } else {
        if runtime.mapped_pages.pages.len() >= u32::MAX as usize {
            return Err(no_memory());
        }
        runtime
            .mapped_pages
            .pages
            .try_reserve(1)
            .map_err(|_| no_memory())?;
        let address = nanami_runtime::request_memory_create(PAGE_BYTES)?;
        let session = ClientSession {
            active: true,
            pid: 0,
            shm_local: address,
            shm_size: PAGE_BYTES,
        };
        if let Err(status) = read_file(runtime, session, inode, offset, PAGE_BYTES, 0) {
            let _ = nanami_runtime::request_mapping_release(address, PAGE_BYTES);
            return Err(RequestError::Status(status));
        }
        let bucket = Pages::bucket(file.inode, offset);
        let next_in_bucket = runtime.mapped_pages.heads[bucket];
        runtime.mapped_pages.pages.push(Page {
            inode: file.inode,
            lease_count: 0,
            next_in_bucket,
            offset: offset as u32,
            address,
        });
        runtime.mapped_pages.heads[bucket] = runtime.mapped_pages.pages.len() as u32;
        runtime.mapped_pages.pages.len() - 1
    };
    let address = runtime.mapped_pages.pages[page].address;
    if add_writer {
        // The peer can reuse short reads without entering the dispatcher.
        // Revoke those windows before sharing, even if the share fails.
        runtime.file_versions.revoke_reads(file.inode);
    }
    let peer_address =
        match nanami_runtime::request_mapping_share(request.identifier, address, PAGE_BYTES) {
            Ok(peer) => peer,
            Err(error) => {
                if runtime.mapped_pages.pages[page].lease_count == 0 {
                    if nanami_runtime::request_mapping_release(address, PAGE_BYTES).is_ok() {
                        runtime
                            .mapped_pages
                            .pages
                            .retain(|page| page.address != address);
                        runtime.mapped_pages.rebuild_buckets();
                    }
                }
                return Err(error);
            }
        };
    runtime.mapped_pages.insert_lease(Lease {
        owner: request.identifier,
        handle: request.arg0,
        inode: file.inode,
        previous_in_bucket: 0,
        next_in_bucket: 0,
        offset: offset as u32,
    });
    // Lease capacity was reserved before sharing. Publish the count only after
    // success; a failed final release leaves both the lease and count intact.
    if add_writer {
        // DMA identities are checked by this same dispatcher, so keep the
        // old identity on failure. No new read identity while pinned.
        runtime.file_versions.invalidate(file.inode);
        runtime.mapped_pages.scratch.push((file.inode, offset));
    }
    runtime.mapped_pages.pages[page].lease_count += 1;
    Ok(peer_address)
}

#[cfg(test)]
#[test]
fn colliding_page_keys_keep_chains_valid_when_slots_move() {
    let mut pages = Pages::new();
    let mut keys = Vec::new();
    for inode in 1..=128 {
        let mut offset = 0;
        while Pages::bucket(inode, offset) != 7 {
            offset += PAGE_BYTES;
        }
        keys.push((inode, offset));
        pages.pages.push(Page { inode, offset: offset as u32, address: inode as Word, lease_count: 0, next_in_bucket: 0 });
    }
    pages.rebuild_buckets();
    for step in 0..128 {
        for &(inode, offset) in &keys {
            let expected = pages.pages.iter().position(|page| page.inode == inode && page.offset as usize == offset);
            assert_eq!(pages.find_page(inode, offset), expected);
            assert_eq!(pages.find_page(inode, offset + PAGE_BYTES), None);
        }
        pages.assert_consistent();
        let (inode, offset) = keys[step * 17 % 128];
        let index = pages.find_page(inode, offset).unwrap();
        pages.remove_page(index);
    }
    pages.assert_consistent();
}

#[cfg(test)]
#[test]
fn colliding_lease_keys_keep_both_links_valid_when_slots_move() {
    let mut pages = Pages::new();
    let mut covered = [false; LEASE_BUCKETS];
    for handle in 1..=4096 {
        covered[Pages::lease_bucket(10, handle, 7, 0)] = true;
    }
    assert!(covered.into_iter().all(|present| present));
    pages.pages.push(Page { inode: 7, offset: 0, address: 1, lease_count: 128, next_in_bucket: 0 });
    pages.rebuild_buckets();
    let mut keys = Vec::new();
    for index in 0..128 {
        let owner = 1 + index % 7;
        let mut handle = index * 65536 + 1;
        while Pages::lease_bucket(owner, handle, 7, 0) != 3 {
            handle += 1;
            assert!(handle < (index + 1) * 65536, "collision fixture must terminate");
        }
        keys.push((owner, handle));
        pages.insert_lease(Lease { owner, handle, inode: 7, offset: 0, previous_in_bucket: 0, next_in_bucket: 0 });
    }
    for step in 0..128 {
        for &(owner, handle) in &keys {
            for (owner, handle, inode, offset) in [
                (owner, handle, 7, 0),
                (owner + 1, handle, 7, 0),
                (owner, handle + 1, 7, 0),
                (owner, handle, 8, 0),
                (owner, handle, 7, PAGE_BYTES),
            ] {
                let expected = pages.leases.iter().position(|lease| lease.owner == owner
                    && lease.handle == handle && lease.inode == inode && lease.offset as usize == offset);
                assert_eq!(pages.find_lease(owner, handle, inode, offset), expected);
            }
        }
        pages.assert_consistent();
        let (owner, handle) = keys[step * 17 % 128];
        let index = pages.find_lease(owner, handle, 7, 0).unwrap();
        pages.remove_lease(index);
        pages.pages[0].lease_count -= 1;
    }
    pages.assert_consistent();
}

#[cfg(test)]
#[test]
fn indexed_updates_keep_original_slot_order_when_copies_feed_each_other() {
    let mut storage = alloc::vec![0x11u8; PAGE_BYTES * 3];
    storage[PAGE_BYTES..PAGE_BYTES * 2].fill(0x39);
    storage[PAGE_BYTES * 2..].fill(0x61);
    let source = storage.as_mut_ptr() as Word;
    let mut pages = Pages::new();
    for (offset, address) in [(PAGE_BYTES, source + PAGE_BYTES * 2), (0, source + PAGE_BYTES)] {
        pages.pages.push(Page { inode: 7, offset: offset as u32, address, lease_count: 0, next_in_bucket: 0 });
    }
    pages.rebuild_buckets();
    unsafe { pages.update(7, 0, source, PAGE_BYTES * 2); }
    assert!(storage[..PAGE_BYTES * 2].iter().all(|byte| *byte == 0x11));
    assert!(storage[PAGE_BYTES * 2..].iter().all(|byte| *byte == 0x39));
}
