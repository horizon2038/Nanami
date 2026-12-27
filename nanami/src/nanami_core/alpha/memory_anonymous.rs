//! Fresh supervised zero mappings: share cold small-page backing under COW.
use super::*;

impl Alpha {
    /// The supervisor stopped all VM users and checked both VMA bounds and
    /// access. Prove absence again here, including retained RAM after failed
    /// cleanup and earlier copyout into any page of this interval.
    pub(super) fn try_large_anonymous_fault(&mut self, request: OsRequestEvent)
        -> Result<bool, CapabilityError> {
        use super::memory_large::LARGE_PAGE_COUNT;
        let pid = request.arg0;
        let page = request.arg1;
        let tail = request.arg3 == nanami_uapi::os::OS_PRIVATE_WRITE_ZERO_TAIL;
        let prefix = request.arg3 == nanami_uapi::os::OS_PRIVATE_WRITE_ZERO_PREFIX;
        let large = LARGE_PAGE_COUNT * PAGE_SIZE;
        let aligned = page & !(large - 1);
        let limit = aligned.checked_add(large).ok_or(CapabilityError::InvalidArgument)?;
        if aligned == 0 || page & (PAGE_SIZE - 1) != 0 || !matches!(request.arg2, 1 | 2)
            || ((tail || prefix) && request.arg2 != 1)
        { return Err(CapabilityError::InvalidArgument); }
        let base = if tail { page } else { aligned };
        let end = if prefix { page + PAGE_SIZE } else { limit };
        let bytes = end - base;
        let pages = bytes / PAGE_SIZE;
        self.processes.authorize_memory_inspection(request.identifier, pid, true)?;
        if !self.processes.vm_users_sealed(pid) { return Ok(false); }
        if request.arg2 == 2 {
            // Avoid touching 2 MiB of cold physical RAM on a one-byte write.
            // Only speculate on a whole leaf when a recently unmapped one
            // is available. Its ownership is still revalidated on transfer.
            let owner = self.processes.memory_owner_pid(pid);
            let warm = self.processes.deferred_physical_allocations_for_pid(owner).next()
                .is_some_and(|p| self.memory.reusable_private_large_frame(p.base_page).is_some());
            if !warm || self.memory.physical_memory_info()?.free_pages / 2 < LARGE_PAGE_COUNT {
                return self.try_populate_fresh_anonymous_page(request.identifier, pid, page);
            }
            if !self.fresh_memory_range(pid, base, end)? { return Ok(false); }
            self.invalidate_process_copy_mappings(pid)?;
            self.map_process_initialized_pages_protected(pid, Some(base), LARGE_PAGE_COUNT, None, 3)?;
            return Ok(true);
        }
        if !self.fresh_memory_range(pid, base, end)? { return Ok(false); }
        // Restrict the PTE walk too, even on builds with wide snapshot population.
        let window = if tail || prefix {
            let width = nanami_uapi::os::OS_PRIVATE_WRITE_POPULATE_WINDOW;
            let low = page & !(width - 1);
            let high = low.checked_add(width).ok_or(CapabilityError::InvalidArgument)?;
            nanami_uapi::os::snapshot_window(page, low.max(base), high.min(end))
                .ok_or(CapabilityError::InvalidArgument)?
        } else { 0 };
        // A cold read needs one zero Frame. Record logical write access
        // under COW before any read-only PTE can be installed. The normal
        // fault path detaches on guest writes and supervisor copyout.
        self.invalidate_process_copy_mappings(pid)?;
        let (root, space, slot) = self.reserve_private_range(pid, base, pages, PROCESS_FRAME_TOTAL_PAGES)?;
        let result = (|| {
            self.process_root_slot(root)?;
            self.populate_shared_zero_pages(super::memory_pages::ProcessPageRange {
                pid, root, space, slot, base, pages, permissions: 1,
                pool: true, deferred_from: Some(base),
            })?;
            let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
            // Either edge can be inside a permission word. Never include
            // the preceding or following private page in a bulk update.
            let width = crate::nanami_core::vm_space::FRAME_WORD_BYTES;
            let first = base.next_multiple_of(width);
            let last = end & !(width - 1);
            for va in (base..end).step_by(PAGE_SIZE) {
                vm.mark_private_page_cow_write(va, true);
                if va < first || va >= last { vm.set_permissions(va, 3); }
            }
            if first < last { vm.set_permission_words(first, last, 3); }
            if self.handle_populate_snapshot(OsRequestEvent { arg3: window, ..request })? != 1 {
                return Err(CapabilityError::Fatal);
            }
            Ok(true)
        })();
        if result.is_err() {
            self.handle_mapping_release_request(OsRequestEvent {
                identifier: pid, code: nanami_uapi::os::OS_REQUEST_MAPPING_RELEASE,
                arg0: base, arg1: bytes, arg2: pid,
                arg3: nanami_uapi::os::OS_MAPPING_RELEASE_ALLOW_HOLES,
            })?;
        }
        result
    }

    /// The supervisor holds every VM peer stopped and has revoked its views.
    /// This flag never applies to native callers or initialized file payloads.
    pub(super) fn map_process_anonymous_zero_cow(
        &mut self, pid: usize, base: Option<usize>, pages: usize, permissions: usize,
    ) -> Result<usize, CapabilityError> {
        if !matches!(permissions, 3 | 7) || self.processes.find_entry_by_pid(pid)
            .is_none_or(|entry| !entry.capabilities_sealed || entry.exited || entry.resource_quarantined)
        { return Err(CapabilityError::PermissionDenied); }
        if !cfg!(any(target_arch = "x86_64", test)) || pages < 128
            || option_env!("NANAMI_SHARED_WRITABLE_ZERO") == Some("0")
            || option_env!("NANAMI_SHARED_FILE_ZERO_TAIL") == Some("0")
            || option_env!("NANAMI_EAGER_FILE_ZERO_TAIL") == Some("1")
        {
            return self.map_process_initialized_pages_protected(pid, base, pages, None, permissions);
        }
        // The ordinary constructor tries genuine huge leaves first. Its small
        // readonly fallback already owns and initializes every zero alias.
        let base = self.map_process_initialized_pages_protected(pid, base, pages, None, 1)?;
        let bytes = pages.checked_mul(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
        let result = (|| {
            let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
            let shared = vm.shared_private_pages(base, base + bytes);
            for &va in &shared { vm.mark_private_page_cow_write(va, true); }
            // Allocator headers and early payload stay immediately writable.
            // Cold aliases retain logical WRITE without hardware leaves.
            // Existing faults and checked copyout perform the detach.
            const PREFIX: usize = 16;
            self.handle_process_private_write(OsRequestEvent {
                identifier: self.processes.find_entry_by_pid(pid).ok_or(CapabilityError::Fatal)?.reaper_pid,
                code: 0, arg0: pid, arg1: base, arg2: pages.min(PREFIX) * PAGE_SIZE,
                arg3: nanami_uapi::os::OS_PRIVATE_WRITE_DETACH_DEFERRED,
            })?;
            let cold = self.processes.vm_space(pid).ok_or(CapabilityError::Fatal)?
                .shared_private_pages(base, base + bytes);
            let mut cursor = base;
            for run in cold.chunk_by(|a, b| a.checked_add(PAGE_SIZE) == Some(*b)) {
                if cursor < run[0] {
                    self.handle_mapping_protect_request(OsRequestEvent {
                        identifier: self.processes.find_entry_by_pid(pid).ok_or(CapabilityError::Fatal)?.reaper_pid,
                        code: 0, arg0: pid, arg1: cursor, arg2: run[0] - cursor, arg3: permissions,
                    })?;
                }
                let vm = self.processes.vm_space_mut(pid).ok_or(CapabilityError::Fatal)?;
                for &va in run {
                    if !vm.mapping_deferred(va) || vm.mapping_is_uncertain(va)
                        || !vm.private_page_cow_write(va) { return Err(CapabilityError::Fatal); }
                    vm.set_permissions(va, permissions);
                }
                cursor = run[run.len() - 1] + PAGE_SIZE;
            }
            if cursor < base + bytes {
                // Includes whole genuine huge leaves. Never split a huge
                // interval just to prepare the small hot allocator prefix.
                self.handle_mapping_protect_request(OsRequestEvent {
                    identifier: self.processes.find_entry_by_pid(pid).ok_or(CapabilityError::Fatal)?.reaper_pid,
                    code: 0, arg0: pid, arg1: cursor, arg2: base + bytes - cursor, arg3: permissions,
                })?;
            }
            #[cfg(not(test))]
            if option_env!("NANAMI_WRITABLE_ZERO_DIAG") == Some("1") {
                crate::force_info!("[anon.zero-cow] pid={} base={:#x} pages={} shared-before-prefix={} prefix={} cold={}",
                    pid, base, pages, shared.len(), pages.min(PREFIX), cold.len());
            }
            Ok(base)
        })();
        if result.is_err() {
            // All aliases, including an unpopulated suffix or failed leaf,
            // remain owned until this normal release/ACK path can retire them.
            self.handle_mapping_release_request(OsRequestEvent {
                identifier: pid, code: nanami_uapi::os::OS_REQUEST_MAPPING_RELEASE,
                arg0: base, arg1: bytes, arg2: pid,
                arg3: nanami_uapi::os::OS_MAPPING_RELEASE_ALLOW_HOLES,
            })?;
        }
        result
    }
}
