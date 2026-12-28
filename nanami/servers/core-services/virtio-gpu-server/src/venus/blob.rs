//! A slot retains its BAR window. A host blob may be replaced only after
//! every loan is revoked, the BAR is unmapped and the resource is freed.
use super::*;

#[derive(Default)]
pub(super) struct Blob {
    pub(super) resource: u32,
    attached: bool,
    mapped: bool,
    pub(super) loan: Loan,
}

pub(super) struct Region {
    pub offset: Word,
    pub span: Word,
    pub flags: u32,
}

impl Blob {
    pub(super) fn create(
        &mut self,
        queue: &mut Queue<Pci>,
        context: u32,
        resource_id: u32,
        id: u64,
        region: Region,
        bytes: Word,
        window: &mut Window,
    ) -> Result<(), RequestError> {
        self.attach(queue, context, resource_id, id, region.flags, bytes)?;
        match self.place(queue, region.offset, region.span, bytes, window)? {
            Placement::Ready => Ok(()),
            // Native stream and staging slots have fixed offsets.
            Placement::Vacated(_) => Err(RequestError::Protocol),
        }
    }

    pub(super) fn attach(
        &mut self,
        queue: &mut Queue<Pci>,
        context: u32,
        resource_id: u32,
        id: u64,
        flags: u32,
        bytes: Word,
    ) -> Result<(), RequestError> {
        if self.resource != 0 || bytes == 0 || bytes % PAGE != 0 {
            return Err(RequestError::InvalidArgument);
        }
        let mut create = packet::<56>(CREATE_BLOB, context);
        put32(&mut create, 24, resource_id);
        put32(&mut create, 28, 2); // HOST3D
        put32(&mut create, 32, flags);
        put64(&mut create, 40, id);
        put64(&mut create, 48, bytes as u64);
        send(queue, &create)?;
        self.resource = resource_id;
        resource(queue, ATTACH_RESOURCE, context, resource_id)?;
        self.attached = true;
        Ok(())
    }

    pub(super) fn place(
        &mut self,
        queue: &mut Queue<Pci>,
        offset: Word,
        span: Word,
        bytes: Word,
        window: &mut Window,
    ) -> Result<Placement, RequestError> {
        let (base, capacity) = queue.transport.aperture.ok_or(RequestError::Unsupported)?;
        if !self.attached || self.mapped || bytes > span
            || offset.checked_add(span).is_none_or(|end| end > capacity)
        {
            return Err(RequestError::InvalidArgument);
        }
        let mut map = packet::<40>(MAP_BLOB, 0);
        put32(&mut map, 24, self.resource);
        put64(&mut map, 32, offset as u64);
        let reply = queue.execute_packet(&map, 0x1106, 32, false)?;
        self.mapped = true;
        let cache = match read32(reply, 24) & 15 {
            1 => rt::Attribute::NORMAL,
            2 => rt::Attribute::UNCACHED,
            3 => rt::Attribute::BUFFERED,
            _ => return Err(RequestError::Unsupported),
        };
        // The BAR reservation is permanent, the blob is not. Reuse this
        // slot only after every client alias and host mapping is gone.
        if window.local == 0 {
            let physical = base
                .checked_add(offset)
                .ok_or(RequestError::InvalidArgument)?;
            let (_, local) = rt::request_mmio_with_mapping(physical, span, cache)?;
            window.local = local;
            window.cache = cache.bits();
        }
        if window.local == 0 {
            return Err(RequestError::Protocol);
        }
        if window.cache != cache.bits() {
            // No CPU access or loan has occurred. The lease on this offset
            // remains ours until the device acknowledges removal.
            self.unmap(queue)?;
            return Ok(Placement::Vacated(cache.bits()));
        }
        Ok(Placement::Ready)
    }

    fn unmap(&mut self, queue: &mut Queue<Pci>) -> Result<(), RequestError> {
        resource(queue, UNMAP_BLOB, 0, self.resource)?;
        self.mapped = false;
        Ok(())
    }

    pub(super) fn release(
        &mut self,
        queue: &mut Queue<Pci>,
        context: u32,
        window: &Window,
    ) -> Result<(), RequestError> {
        self.release_with(queue, context, window, |_| {})
    }

    pub(super) fn release_with(
        &mut self,
        queue: &mut Queue<Pci>,
        context: u32,
        window: &Window,
        revoked: impl FnOnce(&mut Queue<Pci>),
    ) -> Result<(), RequestError> {
        self.loan.revoke(window)?;
        revoked(queue);
        if self.mapped {
            self.unmap(queue)?;
        }
        self.detach(queue, context)
    }

    pub(super) fn detach(
        &mut self,
        queue: &mut Queue<Pci>,
        context: u32,
    ) -> Result<(), RequestError> {
        if self.mapped {
            return Err(RequestError::Protocol);
        }
        if self.attached {
            resource(queue, DETACH_RESOURCE, context, self.resource)?;
            self.attached = false;
        }
        if self.resource != 0 {
            resource(queue, UNREF, 0, self.resource)?;
            self.resource = 0;
        }
        Ok(())
    }
}
