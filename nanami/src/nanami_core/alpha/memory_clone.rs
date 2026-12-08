//! Private VM copies, preserving sparse backing and per-page protection.
use super::*;

impl Alpha {
    pub(super) fn clone_process_vm(
        &mut self,
        source_pid: usize,
        destination_pid: usize,
    ) -> Result<(), CapabilityError> {
        self.split_private_large_mappings(source_pid, 0, usize::MAX, false)?;
        let vm = self
            .processes
            .vm_space_mut(source_pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_uncertain_mappings(0, usize::MAX) {
            return Err(CapabilityError::Fatal);
        }
        let pages = vm.backed_pages(0, usize::MAX);
        let devices = vm.device_page_snapshot(0, usize::MAX);
        if devices.iter().any(|(va, page)| vm.find_frame(*va) != Some(page.frame)
            || vm.mapping_deferred(*va)) { return Err(CapabilityError::Fatal); }
        let fresh = self
            .processes
            .vm_space_mut(destination_pid)
            .is_some_and(|vm| !vm.has_backed_pages(0, usize::MAX) && !vm.has_device_pages(0, usize::MAX));
        if !fresh {
            return self.clone_backed_pages(source_pid, 0, destination_pid, 0, pages);
        }
        let destination = self
            .processes
            .memory_context(destination_pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        // A raw private child is suspended and initially empty. Reserve each
        // backed run once, but copy every page into independent storage. Never
        // include sparse holes, including unbacked PROT_NONE reservations.
        let mut begin = 0;
        let mut device_cursor = 0;
        while begin < pages.len() {
            if let Some(&(va, page)) = devices.get(device_cursor).filter(|(va, _)| *va == pages[begin].0) {
                self.clone_device_view(source_pid, va, destination_pid, va, page, pages[begin].1)?;
                device_cursor += 1;
                begin += 1;
                continue;
            }
            let mut end = begin + 1;
            while end < pages.len() && pages[end - 1].0.checked_add(PAGE_SIZE) == Some(pages[end].0)
                && pages[end - 1].1 == pages[end].1
                && devices.get(device_cursor).is_none_or(|(va, _)| *va != pages[end].0) { end += 1; }
            let run = &pages[begin..end];
            begin = end;
            let base = run[0].0;
            let permissions = run[0].1;
            self.map_process_initialized_pages_protected(
                destination_pid,
                Some(base),
                run.len(),
                Some(PageSource {
                    pid: source_pid,
                    address: base,
                    bytes: run.len() * PAGE_SIZE,
                }),
                if permissions == 0 { 7 } else { permissions },
            )?;
            // Nonzero rights were published by the initialized constructor.
            // PROT_NONE retains copied backing but needs its leaf removed.
            if permissions != 0 { continue; }
            // Publish no runnable child until all final permissions succeed.
            // Failed construction/protection remains owned by spawn rollback.
            for &(va, permissions) in run {
                let frame = self.process_frame_for_page(destination_pid, va)?;
                self.protect_process_page(
                    destination_pid,
                    destination.address_space,
                    va,
                    frame,
                    permissions,
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn clone_backed_memory(
        &mut self,
        source_pid: usize,
        base_va: usize,
        destination_pid: usize,
        target_va: usize,
        size_bytes: usize,
    ) -> Result<(), CapabilityError> {
        let end = base_va
            .checked_add(size_bytes)
            .ok_or(CapabilityError::InvalidArgument)?;
        let target_end = target_va
            .checked_add(size_bytes)
            .ok_or(CapabilityError::InvalidArgument)?;
        if (base_va | target_va | size_bytes) & (PAGE_SIZE - 1) != 0 {
            return Err(CapabilityError::InvalidArgument);
        }
        // mremap constructs the destination before copying. Splitting that
        // fresh huge backing only to reapply identical rights destroys its
        // benefit. Prove current coverage and rights without changing either
        // VM, then use the existing private-write-checked transfer. It resolves
        // every Frame live and preserves huge aliases and overlapping memmove.
        // Different PIDs sharing one VM retain the page path's owner-aware
        // ordering: the transfer's overlap contract is expressed in PIDs.
        if size_bytes >= 1 << 21
            && (source_pid == destination_pid
                || self.processes.memory_owner_pid(source_pid)
                    != self.processes.memory_owner_pid(destination_pid))
        {
            let source = self.processes.vm_space(source_pid)
                .ok_or(CapabilityError::InvalidArgument)?;
            let permissions = source.permissions(base_va);
            if !source.has_uncertain_mappings(base_va, end)
                && !source.has_device_pages(base_va, end)
                && !source.has_deferred_mappings(base_va, end)
                && source.backed_range_with_permissions(base_va, end, permissions)
                && self.processes.vm_space(destination_pid).is_some_and(|target|
                    !target.has_uncertain_mappings(target_va, target_end)
                    && !target.has_deferred_mappings(target_va, target_end)
                    && !target.private_range_shared(target_va, target_end)
                    && target.backed_range_with_permissions(target_va, target_end, permissions))
            {
                self.copy_process_memory(source_pid, base_va,
                    destination_pid, target_va, size_bytes)?;
                #[cfg(not(test))]
                if option_env!("NANAMI_COPY_RETAIN_DIAG") == Some("1") {
                    use core::sync::atomic::{AtomicUsize, Ordering};
                    static REPORTS: AtomicUsize = AtomicUsize::new(0);
                    if REPORTS.fetch_add(1, Ordering::Relaxed) < 8 {
                        crate::force_info!("[copy.shape-kept] source-pid={} target-pid={} source={:#x} target={:#x} bytes={}",
                            source_pid, destination_pid, base_va, target_va, size_bytes);
                    }
                }
                return Ok(());
            }
        }
        self.split_private_large_mappings(destination_pid, target_va, target_va + size_bytes, false)?;
        let vm = self
            .processes
            .vm_space_mut(source_pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        if vm.has_uncertain_mappings(base_va, end) {
            return Err(CapabilityError::Fatal);
        }
        let mut pages = vm.backed_pages(base_va, end);
        if self.processes.memory_owner_pid(source_pid)
            == self.processes.memory_owner_pid(destination_pid)
            && target_va > base_va
        {
            pages.reverse();
        }
        self.clone_backed_pages(source_pid, base_va, destination_pid, target_va, pages)
    }

    fn clone_backed_pages(
        &mut self,
        source_pid: usize,
        base_va: usize,
        destination_pid: usize,
        target_va: usize,
        pages: Vec<(usize, usize)>,
    ) -> Result<(), CapabilityError> {
        let destination = self
            .processes
            .memory_context(destination_pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        // Sparse reservations stay sparse, including PROT_NONE. Work scales with
        // populated pages, not the size of a reserved virtual address range.
        for (va, permissions) in pages {
            let target = target_va + va - base_va;
            if let Some(page) = self.processes.vm_space(source_pid).and_then(|vm| vm.device_page(va)) {
                self.clone_device_view(source_pid, va, destination_pid, target, page, permissions)?;
                continue;
            }
            if self
                .processes
                .vm_space_mut(destination_pid)
                .and_then(|vm| vm.find_frame(target))
                .is_none()
            {
                self.map_process_initialized_pages(
                    destination_pid,
                    Some(target),
                    1,
                    Some(PageSource {
                        pid: source_pid,
                        address: va,
                        bytes: PAGE_SIZE,
                    }),
                )?;
            } else {
                self.copy_process_memory(source_pid, va, destination_pid, target, PAGE_SIZE)?;
            }
            let frame = self.process_frame_for_page(destination_pid, target)?;
            self.protect_process_page(
                destination_pid,
                destination.address_space,
                target,
                frame,
                permissions,
            )?;
        }
        Ok(())
    }
}
