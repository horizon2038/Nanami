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
        let first = match self.memory.allocate_page_aligned_ram(capacity) {
            Ok(first) => first,
            Err(error) => {
                self.processes.recycle_shared_memory(pid, reservation);
                return Err(error);
            }
        };
        if let Err(error) = self.processes.register_pool_allocation(
            pid,
            reservation.base_va,
            reservation.start_slot,
            first,
            reservation.page_count,
        ) {
            // A failed allocator release must remain reserved, never reusable.
            if self
                .memory
                .free_physical(first * PAGE_SIZE, capacity)
                .is_ok()
            {
                self.processes.recycle_shared_memory(pid, reservation);
            }
            return Err(error);
        }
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
            .filter(|reservation| {
                reservation.immutable_source() && !reservation.has_page_references()
            })
            .ok_or(CapabilityError::InvalidArgument)?;
        let allocation = self
            .processes
            .find_active_physical_allocation_reference(pid, base, pages)
            .filter(|allocation| {
                !allocation.owns_frame_cap && allocation.start_slot == reservation.start_slot
            })
            .ok_or(CapabilityError::IllegalOperation)?;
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
        self.processes.fail_source_initialization(pid, base)?;
        self.install_shared_memory(
            core::slice::from_mut(&mut chunk),
            allocation.base_page + offset,
            Some(source),
        )?;
        self.processes
            .commit_source_initialization(pid, base, next)?;
        Ok((base, next))
    }
}
