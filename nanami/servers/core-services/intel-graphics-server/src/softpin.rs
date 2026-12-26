//! Private Intel render bindings, following Mesa's i915 softpin layout.
//! The last object contains the batch. Only the driver can construct
//! a buffer. Neither physical addresses nor commands come from an IPC.
extern crate alloc;
use crate::{gen9::PAGE_BYTES as PAGE, ppgtt};
use alloc::{
    collections::BTreeMap,
    rc::{Rc, Weak},
    vec::Vec,
};
use core::cell::{Cell, RefCell};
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

// Alpha grants contiguous DMA extents. Releasing a private mapping
// defers its owned frame capabilities, so repeated close/create must
// reuse the grant inside the VM. Budget includes idle and mapped BOs.
pub struct BufferPool {
    remaining: Cell<Word>,
    // An exact-size lookup never exposes invisible padding to a batch.
    // Only the owning context keeps this cache alive.
    free: RefCell<BTreeMap<(Word, Word), Word>>, // (bytes, local) -> physical
}

impl BufferPool {
    pub fn new(budget: Word) -> Rc<Self> {
        Rc::new(Self {
            remaining: Cell::new(budget),
            free: RefCell::new(BTreeMap::new()),
        })
    }

    pub fn allocate(self: &Rc<Self>, bytes: Word) -> Result<Rc<GpuBuffer>, RequestError> {
        let spare = {
            let mut free = self.free.borrow_mut();
            let key = free
                .range((bytes, 0)..=(bytes, Word::MAX))
                .next()
                .map(|(&key, _)| key);
            key.and_then(|key| free.remove_entry(&key))
        };
        let mut buffer = if let Some(((_, local), physical)) = spare {
            // SAFETY: the last CPU reference and the handle are gone.
            // The context only accepts new work after confirmed retirement.
            unsafe {
                core::ptr::write_bytes(local as *mut u8, 0, bytes);
            }
            crate::cache::flush(local, bytes);
            GpuBuffer {
                local,
                physical,
                bytes,
                pool: Weak::new(),
                valid: Cell::new((0, bytes)),
                dirty: Cell::new((0, 0)),
                shared: Cell::new(false),
            }
        } else {
            let remaining = self
                .remaining
                .get()
                .checked_sub(bytes)
                .ok_or(RequestError::Unsupported)?;
            let new = GpuBuffer::allocate(bytes)?;
            self.remaining.set(remaining);
            new
        };
        buffer.pool = Rc::downgrade(self);
        Ok(Rc::new(buffer))
    }
}

pub struct GpuBuffer {
    pool: Weak<BufferPool>,
    // Retain at most one valid CPU span and one dirty span. A scattered
    // update writes back the previous span, never the gap between them.
    valid: Cell<(Word, Word)>,
    dirty: Cell<(Word, Word)>,
    // A resident ICD alias can dirty any CPU cache line between submissions.
    // It excludes ordinary Rust slice views but does not pin other BOs.
    shared: Cell<bool>,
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
            pool: Weak::new(),
            valid: Cell::new((0, bytes)),
            dirty: Cell::new((0, 0)),
            shared: Cell::new(false),
            physical,
            local,
            bytes,
        })
    }

    // A mapping pins this particular allocation, even if its old handle
    // now names another BO. Only the owning VM may acquire CPU access.
    pub fn cpu_access(
        &self,
        owner: &Rc<BufferPool>,
        offset: Word,
        bytes: Word,
        write: bool,
    ) -> Result<Word, RequestError> {
        if self.shared.get()
            || !self.pool.ptr_eq(&Rc::downgrade(owner))
            || bytes == 0
            || offset >= self.bytes
            || bytes > self.bytes - offset
            || bytes > isize::MAX as Word
        {
            return Err(RequestError::InvalidArgument);
        }
        let start = self
            .local
            .checked_add(offset)
            .filter(|addr| addr.checked_add(bytes).is_some())
            .ok_or(RequestError::InvalidArgument)?;
        let end = offset + bytes;
        let (first, last) = self.valid.get();
        if first > offset || last < end {
            // CLFLUSH writes back any CPU-owned bytes in the boundary
            // lines as well as invalidating possible device-written data.
            crate::cache::flush(start, bytes);
            self.valid.set((offset, end));
        }
        if write {
            let (a, b) = self.dirty.get();
            if a == b || offset > b || end < a {
                if a != b {
                    crate::cache::flush(self.local + a, b - a);
                }
                self.dirty.set((offset, end));
            } else {
                self.dirty.set((a.min(offset), b.max(end)));
            }
        }
        Ok(start)
    }

    pub fn share(&self, owner: &Rc<BufferPool>) -> Result<(), RequestError> {
        self.cpu_access(owner, 0, self.bytes, false)?;
        self.shared.set(true);
        Ok(())
    }

    pub fn shared_address(&self, owner: &Rc<BufferPool>) -> Result<*mut u8, RequestError> {
        if !self.shared.get() || !self.pool.ptr_eq(&Rc::downgrade(owner)) {
            return Err(RequestError::InvalidArgument);
        }
        Ok(self.local as *mut u8)
    }

    pub fn unshare(&self) {
        self.shared.set(false);
        // Preserve unsubmitted ICD writes even across the last unmap.
        // No CPU memory access here, including on uncertain retirement.
        self.dirty.set((0, self.bytes));
    }

    fn publish(&self) {
        let dirty = self.dirty.replace((0, 0));
        let (a, b) = if self.shared.get() {
            (0, self.bytes)
        } else {
            dirty
        };
        if a != b {
            crate::cache::flush_lines(self.local + a, b - a);
        }
        // The i915 write flag describes dependencies. A missing flag
        // does not prove that the engine cannot write a mapping.
        self.valid.set((0, 0));
    }

    #[cfg(test)]
    pub fn local(&self) -> Word {
        self.local
    }
}

impl Drop for GpuBuffer {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade() {
            // The pool dies with the VM, before its handle table. A
            // late unmap can never recycle into a replacement context.
            pool.free
                .borrow_mut()
                .insert((self.bytes, self.local), self.physical);
        }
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
        // Each successful map has dirtied this PPGTT edit. Its final
        // barrier orders CPU writes to the BOs and page table updates
        // together before the descriptor can be posted.
        for obj in objects {
            obj.buffer.publish();
        }
        drop(edit);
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
            // Persistent aliases do not call cpu_access on each read.
            // Invalidate only after definite retirement. The table edit's
            // final barrier also orders these lines before CPU handoff.
            if object.buffer.shared.get() {
                crate::cache::flush_lines(object.buffer.local, object.buffer.bytes);
                object.buffer.valid.set((0, object.buffer.bytes));
            }
        }
        Ok(())
    }
}
