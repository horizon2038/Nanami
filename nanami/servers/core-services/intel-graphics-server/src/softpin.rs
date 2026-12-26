//! Private Intel render bindings, following Mesa's i915 softpin layout.
//! The last object contains the batch. Only the driver can construct
//! a buffer. Neither physical addresses nor commands come from an IPC.
extern crate alloc;
use crate::{gen9::PAGE_BYTES as PAGE, ppgtt};
use alloc::vec::Vec;
use nanami_runtime::{RequestError, Word};

const VA_SIZE: Word = 1 << 48;
const MASK: Word = VA_SIZE - 1;
const HALF: Word = VA_SIZE >> 1;

// Private subset of the i915 exec object flags. WRITE is a reservation
// hint, not a grant of access to a buffer from another address space.
pub const WRITE: u64 = 1 << 2;
pub const ADDRESS_48: u64 = 1 << 3;
pub const PINNED: u64 = 1 << 4;
const ASYNC: u64 = 1 << 6;
const CAPTURE: u64 = 1 << 7;

pub struct GpuBuffer {
    physical: Word,
    local: Word,
    bytes: Word,
}

impl GpuBuffer {
    pub fn allocate(bytes: Word) -> Result<Self, RequestError> {
        if bytes == 0 || bytes % PAGE != 0 {
            return Err(RequestError::InvalidArgument);
        }
        let (physical, local) = ppgtt::dma(bytes)?;
        crate::cache::flush(local, bytes);
        Ok(Self {
            physical,
            local,
            bytes,
        })
    }

    pub fn local(&self) -> Word {
        self.local
    }
}

pub struct Object<'a> {
    pub buffer: &'a GpuBuffer,
    pub offset: Word,
    pub flags: u64,
}

fn canonical(address: Word) -> Word {
    (((address << 16) as i64) >> 16) as Word
}

impl Object<'_> {
    fn address(&self) -> Word {
        self.offset & MASK
    }

    fn validate(&self) -> Result<(), RequestError> {
        if self.flags & PINNED == 0
            || self.flags & !(WRITE | ADDRESS_48 | PINNED | ASYNC | CAPTURE) != 0
        {
            return Err(RequestError::Unsupported);
        }
        let start = self.address();
        let end = start
            .checked_add(self.buffer.bytes)
            .ok_or(RequestError::InvalidArgument)?;
        if self.offset != canonical(start)
            || start % PAGE != 0
            || end > VA_SIZE
            || (start < HALF && end > HALF)
            || (self.flags & ADDRESS_48 == 0 && end > 1 << 32)
        {
            return Err(RequestError::InvalidArgument);
        }
        Ok(())
    }
}

// A successful bind does not imply retirement. In particular, do not
// tear down GPU mappings in Drop after an ambiguous timeout or reset.
#[must_use]
pub struct Submission<'a> {
    objects: &'a [Object<'a>],
    root: Word,
    pub batch: Word,
}

impl<'a> Submission<'a> {
    pub fn bind(
        tables: &mut ppgtt::PageTables,
        objects: &'a [Object<'a>],
        batch_offset: Word,
        batch_bytes: Word,
    ) -> Result<Self, RequestError> {
        let last = objects.last().ok_or(RequestError::InvalidArgument)?;
        // ANV sets length to zero when the batch may run to the BO end.
        if (batch_offset | batch_bytes) & 7 != 0
            || batch_offset >= last.buffer.bytes
            || batch_bytes > last.buffer.bytes - batch_offset
        {
            return Err(RequestError::InvalidArgument);
        }
        let mut sorted = Vec::new();
        sorted
            .try_reserve_exact(objects.len())
            .map_err(|_| RequestError::Unsupported)?;
        for object in objects {
            object.validate()?;
            sorted.push(object);
        }
        sorted.sort_unstable_by_key(|o| o.buffer.physical);
        if sorted
            .windows(2)
            .any(|p| p[0].buffer.physical == p[1].buffer.physical)
        {
            return Err(RequestError::InvalidArgument);
        }
        sorted.sort_unstable_by_key(|o| o.address());
        if sorted
            .windows(2)
            .any(|p| p[0].address() + p[0].buffer.bytes > p[1].address())
        {
            return Err(RequestError::InvalidArgument);
        }
        let root = tables.root();
        let mut edit = tables.edit();
        for (index, obj) in sorted.iter().enumerate() {
            if let Err(e) = edit.map(obj.address(), obj.buffer.physical, obj.buffer.bytes) {
                for prior in &sorted[..index] {
                    edit.unmap(prior.address(), prior.buffer.bytes);
                }
                return Err(e);
            }
        }
        Ok(Self {
            objects,
            root,
            batch: canonical(last.address() + batch_offset),
        })
    }

    // Called only after both context save and fence completion, or
    // before posting a descriptor. Keep the PPGTT root private to the queue.
    pub fn retire(self, tables: &mut ppgtt::PageTables) -> Result<(), RequestError> {
        if tables.root() != self.root {
            return Err(RequestError::Protocol);
        }
        let mut edit = tables.edit();
        for object in self.objects {
            edit.unmap(object.address(), object.buffer.bytes);
        }
        Ok(())
    }
}
