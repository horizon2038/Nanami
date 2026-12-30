//! Build immutable backing without zeroing/mapping an unwritten native tail.
use super::*;

impl Alpha {
    pub(super) fn begin_streamed_source(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        let pid = request.identifier;
        let bytes = request.arg1;
        let capacity = bytes
            .checked_add(PAGE_SIZE - 1)
            .ok_or(CapabilityError::InvalidArgument)?
            & !(PAGE_SIZE - 1);
        if bytes == 0
            || request.arg3 > bytes
            || (request.arg3 != bytes && request.arg3 % PAGE_SIZE != 0)
        {
            return Err(CapabilityError::InvalidArgument);
        }
        self.validate_owned_memory_initializer(
            PageSource {
                pid,
                address: request.arg2,
                bytes: request.arg3,
            },
            capacity,
        )?;
        let mut mapping = self.reserve_shared_mapping(pid, capacity / PAGE_SIZE, false)?;
        mapping.reservation = match self
            .processes
            .mark_immutable_memory_source(pid, mapping.reservation)
        {
            Ok(reservation) => reservation,
            Err(error) => {
                self.processes
                    .recycle_shared_memory(pid, mapping.reservation);
                return Err(error);
            }
        };
        let reservation = mapping.reservation;
        if let Err(error) = self
            .processes
            .begin_source_initialization(pid, reservation, bytes)
        {
            self.processes.recycle_shared_memory(pid, reservation);
            return Err(error);
        }
        let reservation = match self.memory.allocate_source_ram(capacity) {
            Ok(SourceRam::Extent(first)) => {
                if let Err(error) = self.processes.register_pool_allocation(
                    pid, reservation.base_va, reservation.start_slot, first, reservation.page_count,
                ) {
                    // Never recycle a reservation if RAM release was uncertain.
                    self.memory.free_physical(first * PAGE_SIZE, capacity)?;
                    self.processes.recycle_shared_memory(pid, reservation);
                    return Err(error);
                }
                reservation
            }
            Ok(SourceRam::Pages(pages)) => {
                match self.processes.register_source_pages(pid, reservation, &pages) {
                    Ok(r) => r,
                    Err(error) => {
                        for &page in pages.iter().rev() {
                            self.memory.free_physical(page * PAGE_SIZE, PAGE_SIZE)?;
                        }
                        self.processes.recycle_shared_memory(pid, reservation);
                        return Err(error);
                    }
                }
            }
            Err(error) => {
                self.processes.recycle_shared_memory(pid, reservation);
                return Err(error);
            }
        };
        let append = OsRequestEvent {
            arg0: reservation.base_va,
            arg1: 0,
            ..request
        };
        match self.append_streamed_source(append) {
            Ok(result) => Ok(result),
            Err(error) => {
                if let Err(cleanup) = self.release_shared_memory(mapping.entry, reservation) {
                    error!(
                        "[source.stream] rollback pid={} va={:#x} err={:?}",
                        pid, reservation.base_va, cleanup
                    );
                }
                Err(error)
            }
        }
    }

    pub(super) fn append_streamed_source(
        &mut self,
        request: OsRequestEvent,
    ) -> Result<(usize, usize), CapabilityError> {
        let pid = request.identifier;
        let base = request.arg0;
        let progress = self
            .processes
            .source_initialization(pid, base)
            .ok_or(CapabilityError::InvalidArgument)?;
        let copied = progress.copied.ok_or(CapabilityError::IllegalOperation)?;
        let next = copied
            .checked_add(request.arg3)
            .ok_or(CapabilityError::InvalidArgument)?;
        if base == 0
            || base % PAGE_SIZE != 0
            || request.arg1 != copied
            || request.arg3 == 0
            || next > progress.bytes
            || (next != progress.bytes && next % PAGE_SIZE != 0)
        {
            return Err(CapabilityError::InvalidArgument);
        }
        let pages = progress.bytes.div_ceil(PAGE_SIZE);
        let reservation = self
            .processes
            .shared_memory_reservation(pid, base, pages)
            .filter(|reservation| reservation.immutable_source())
            .ok_or(CapabilityError::InvalidArgument)?;
        let source = PageSource {
            pid,
            address: request.arg2,
            bytes: request.arg3,
        };
        let count = request.arg3.div_ceil(PAGE_SIZE);
        self.validate_owned_memory_initializer(source, count * PAGE_SIZE)?;
        let entry = self
            .processes
            .memory_entry(pid)
            .ok_or(CapabilityError::InvalidArgument)?;
        let offset = copied / PAGE_SIZE;
        let mut chunk = SharedMapping {
            entry,
            reservation: reservation
                .page_subrange(offset, count)
                .ok_or(CapabilityError::InvalidArgument)?,
            copied: 0,
            mapped: 0,
        };
        if reservation.has_page_references() {
            self.install_streamed_pages(base, chunk, source)?;
        } else {
            let allocation = self.processes.find_active_physical_allocation_reference(pid, base, pages)
                .filter(|a| !a.owns_frame_cap && a.start_slot == reservation.start_slot)
                .ok_or(CapabilityError::IllegalOperation)?;
            self.processes.fail_source_initialization(pid, base)?;
            self.install_shared_memory(
                core::slice::from_mut(&mut chunk),
                allocation.base_page + offset,
                Some(source),
            )?;
        }
        self.processes
            .commit_source_initialization(pid, base, next)?;
        Ok((base, next))
    }

    fn install_streamed_pages(
        &mut self, base: usize, mut chunk: SharedMapping, source: PageSource,
    ) -> Result<(), CapabilityError> {
        let r = chunk.reservation;
        let end = r.base_va.checked_add(r.page_count * PAGE_SIZE)
            .ok_or(CapabilityError::InvalidArgument)?;
        let pages = self.processes.try_physical_pages_in_range(
            source.pid, r.base_va, end, r.page_count,
        ).ok_or(CapabilityError::IllegalOperation)?;
        if pages.len() != r.page_count || pages.iter().enumerate().any(|(i, page)| {
            page.base_va != r.base_va + i * PAGE_SIZE || page.start_slot != r.start_slot + i
                || page.owns_frame_cap || page.page_count != 1
                || self.processes.physical_reference_count(*page) != 1
        }) {
            return Err(CapabilityError::IllegalOperation);
        }
        // One append can span multiple runs. Only its last page may have
        // padding. Keep even the first run private until the whole file ends.
        self.processes.fail_source_initialization(source.pid, base)?;
        let mut i = 0;
        while i < pages.len() {
            let first = pages[i].base_page;
            let mut n = 1;
            while i + n < pages.len() && pages[i + n].base_page == first + n {
                n += 1;
            }
            let offset = i * PAGE_SIZE;
            let part = PageSource {
                address: source.address.checked_add(offset).ok_or(CapabilityError::InvalidArgument)?,
                bytes: (source.bytes - offset).min(n * PAGE_SIZE),
                ..source
            };
            chunk.reservation = r.page_subrange(i, n).ok_or(CapabilityError::InvalidArgument)?;
            chunk.mapped = 0;
            self.install_shared_memory(core::slice::from_mut(&mut chunk), first, Some(part))?;
            i += n;
        }
        Ok(())
    }
}
