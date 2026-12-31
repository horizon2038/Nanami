//! Private Intel render bindings, following Mesa's i915 softpin layout.
//! The last object contains the batch. Only the driver can construct
//! a buffer. Neither physical addresses nor commands come from an IPC.
extern crate alloc;
use crate::{gen9::PAGE_BYTES as PAGE, ppgtt};
use alloc::{
    rc::{Rc, Weak},
    vec::Vec,
};
use core::cell::Cell;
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

#[path = "softpin/pool.rs"]
mod pool;
pub use pool::BufferPool;
use pool::{Backing, Extent};

pub struct GpuBuffer {
    pool: Weak<BufferPool>,
    // Retain at most one valid CPU span and one dirty span. A scattered
    // update writes back the previous span, never the gap between them.
    valid: Cell<(Word, Word)>,
    dirty: Cell<(Word, Word)>,
    // A resident ICD alias can dirty any CPU cache line between submissions.
    // It excludes ordinary Rust slice views but does not pin other BOs.
    shared: Cell<bool>,
    local: Word,
    bytes: Word,
    first_dma: Word,
    backing: Backing,
}

impl GpuBuffer {
    pub fn len(&self) -> Word {
        self.bytes
    }

    fn fresh_extent(bytes: Word) -> Result<Extent, RequestError> {
        if bytes == 0 || bytes % PAGE != 0 {
            return Err(RequestError::InvalidArgument);
        }
        let (physical, local) = ppgtt::dma(bytes)?;
        Ok(Extent { local, physical, bytes, partition: None })
    }

    #[cfg(test)]
    pub fn allocate(bytes: Word) -> Result<Self, RequestError> {
        Self::fresh_extent(bytes).map(|run| Self::cleared(Backing::Linear(run), bytes, false))
    }

    pub(super) fn dma_ranges(
        &self, local: Word, bytes: Word,
    ) -> Result<impl ExactSizeIterator<Item = (Word, Word)> + '_, RequestError> {
        if local != self.local || bytes != self.bytes {
            return Err(RequestError::InvalidArgument);
        }
        Ok(self.backing.runs().iter().map(|run| (run.local, run.bytes)))
    }

    fn cleared(backing: Backing, bytes: Word, snooped: bool) -> Self {
        let local = backing.runs()[0].local;
        // Zeroing uses the same WB mapping as all later CPU writes.
        // On a shared LLC the first bind orders those writes with the
        // page-table edits. Remember the full span until publication so
        // even a first bind through a non-snooping VM flushes the zeros.
        let dirty = if snooped {
            (0, bytes)
        } else {
            crate::cache::flush(local, bytes);
            (0, 0)
        };
        Self {
            pool: Weak::new(),
            valid: Cell::new((0, bytes)),
            dirty: Cell::new(dirty),
            shared: Cell::new(false),
            local,
            bytes,
            first_dma: backing.runs()[0].physical,
            backing,
        }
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
            || !self.belongs_to(owner)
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

    pub(super) fn belongs_to(&self, owner: &Rc<BufferPool>) -> bool {
        self.pool.ptr_eq(&Rc::downgrade(owner))
    }

    pub fn shared_address(&self, owner: &Rc<BufferPool>) -> Result<*mut u8, RequestError> {
        if !self.shared.get() || !self.belongs_to(owner) {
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

    fn publish(&self, snooped: bool) {
        let dirty = self.dirty.replace((0, 0));
        // RCS reads this WB allocation through the shared LLC. Keep
        // current CPU lines and order stores with the PPGTT edit fence.
        if snooped {
            return;
        }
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
            for &run in self.backing.runs() {
                pool.release(run);
            }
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

    fn end(&self) -> Word {
        self.address() + self.buffer.bytes
    }

    fn bind(&self, edit: &mut ppgtt::Edit<'_>) -> Result<(), RequestError> {
        let Backing::Scatter(runs) = &self.buffer.backing else {
            return edit.map(self.address(), self.buffer.first_dma, self.buffer.bytes);
        };
        for (i, run) in runs.iter().enumerate() {
            let offset = run.local - self.buffer.local;
            if let Err(error) = edit.map(self.address() + offset, run.physical, run.bytes) {
                self.unbind_runs(edit, &runs[..i]);
                return Err(error);
            }
        }
        Ok(())
    }

    fn unbind(&self, edit: &mut ppgtt::Edit<'_>) {
        match &self.buffer.backing {
            Backing::Linear(_) => edit.unmap(self.address(), self.buffer.bytes),
            Backing::Scatter(runs) => self.unbind_runs(edit, runs),
        }
    }

    fn unbind_runs(&self, edit: &mut ppgtt::Edit<'_>, runs: &[Extent]) {
        for run in runs.iter().rev() {
            edit.unmap(self.address() + (run.local - self.buffer.local), run.bytes);
        }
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

// A render leaf can retain its first mapping when it is the last one
// retired. Give that position to the longest reusable run, including
// when a small suffix of a previous BO occupies the start of the leaf.
// The input is already validated, disjoint and in ascending VA order.
fn prefer_reusable_runs(objects: &mut [&Object<'_>]) {
    let mut start = 0;
    let mut i = 0;
    while i + 1 < objects.len() {
        // Only the last leaf of this object can contain a later object.
        let end = objects[i].end().next_multiple_of(ppgtt::LEAF_SIZE);
        let base = end - ppgtt::LEAF_SIZE;
        let mut first = i;
        let mut longest = (objects[i].end() - objects[i].address().max(base))
            .max(ppgtt::MIN_REUSE_BYTES - 1);
        while i + 1 < objects.len() && objects[i + 1].address() < end {
            i += 1;
            let bytes = objects[i].end().min(end) - objects[i].address();
            if bytes > longest {
                longest = bytes;
                first = i;
            }
        }
        // Only the final BO can cross into the next leaf. If it won,
        // leave the chain open so its next neighbor can precede it too.
        // Each reversal covers a disjoint slice, even for a long chain.
        if first < i {
            objects[start..=first].reverse();
            start = i;
        }
        if objects[i].end() <= end {
            objects[start..=i].reverse();
            i += 1;
            start = i;
        }
    }
    objects[start..].reverse();
}

// A successful bind does not imply retirement. In particular, do not
// tear down GPU mappings in Drop after an ambiguous timeout or reset.
#[must_use]
pub struct Submission<'a> {
    objects: Vec<&'a Object<'a>>,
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
        let snooped = tables.render_snoops_cpu();
        if sorted.len() > 1 {
            // A live BO owns all its grants. An import shares the
            // entire buffer, so its first DMA page still identifies it.
            sorted.sort_unstable_by_key(|o| o.buffer.first_dma);
            if sorted
                .windows(2)
                .any(|p| p[0].buffer.first_dma == p[1].buffer.first_dma)
            {
                return Err(RequestError::InvalidArgument);
            }
            sorted.sort_unstable_by_key(|o| o.address());
            if sorted.windows(2).any(|p| p[0].end() > p[1].address()) {
                return Err(RequestError::InvalidArgument);
            }
            if snooped {
                prefer_reusable_runs(&mut sorted);
            }
        }
        let root = tables.root();
        let mut edit = tables.edit();
        for (index, obj) in sorted.iter().enumerate() {
            if let Err(e) = obj.bind(&mut edit) {
                for prior in sorted[..index].iter().rev() {
                    prior.unbind(&mut edit);
                }
                return Err(e);
            }
        }
        // Each successful map has dirtied this PPGTT edit. Its final
        // barrier orders CPU writes to the BOs and page table updates
        // together before the descriptor can be posted.
        for obj in objects {
            obj.buffer.publish(snooped);
        }
        drop(edit);
        Ok(Self {
            objects: sorted,
            root,
            batch: canonical(last.address() + batch_offset),
        })
    }

    // Only before posting, after complete retirement, or after an
    // acknowledged engine reset has terminated DMA. A reset cannot
    // certify the contents of any output or signal a fence.
    pub fn retire(self, tables: &mut ppgtt::PageTables) -> Result<(), RequestError> {
        if tables.root() != self.root {
            return Err(RequestError::Protocol);
        }
        let snooped = tables.render_snoops_cpu();
        let mut edit = tables.edit();
        // Reverse installation order so each first run leaves last.
        // The batch still comes from the caller's final BO.
        for object in self.objects.into_iter().rev() {
            object.unbind(&mut edit);
            // Persistent aliases do not call cpu_access on each read.
            // Invalidate only after definite retirement. The table edit's
            // final barrier also orders these lines before CPU handoff.
            // A snooped RCS write already invalidates CPU lines. Its
            // PIPE_CONTROL flush, breadcrumb, context save and idle are
            // all checked before unmapping or resuming the CPU alias.
            if !snooped && object.buffer.shared.get() {
                crate::cache::flush_lines(object.buffer.local, object.buffer.bytes);
                object.buffer.valid.set((0, object.buffer.bytes));
            }
        }
        Ok(())
    }
}
