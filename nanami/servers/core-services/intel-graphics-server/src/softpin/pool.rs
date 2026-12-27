//! DMA frame capabilities outlive a GEM handle. Keep a size index for
//! best fit and a VA index to join adjacent idle pieces of the same grant.
//! Both indexes are local to the render service's allocation budget.
extern crate alloc;

use super::{GpuBuffer, RequestError, Word, PAGE};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};
use core::cell::{Cell, RefCell};

#[derive(Clone, Copy)]
pub(super) struct Extent {
    pub local: Word,
    pub physical: Word,
    pub bytes: Word,
    // The original, nonzero grant VA after Alpha has confirmed that
    // page-sized references can be tracked and revoked independently.
    pub partition: Option<Word>,
}

impl Extent {
    fn precedes(self, right: Self) -> bool {
        self.partition.is_some()
            && self.partition == right.partition
            && self.local + self.bytes == right.local
            && self.physical + self.bytes == right.physical
    }
}

#[derive(Default)]
struct Idle {
    sizes: BTreeSet<(Word, Word)>,
    runs: BTreeMap<Word, Extent>,
}

impl Idle {
    fn remove(&mut self, local: Word) -> Extent {
        let run = self.runs.remove(&local).expect("missing idle run");
        let removed = self.sizes.remove(&(run.bytes, local));
        debug_assert!(removed);
        run
    }

    fn insert(&mut self, mut run: Extent) {
        if run.partition.is_some() {
            if let Some((_, &left)) = self.runs.range(..run.local).next_back() {
                if left.precedes(run) {
                    self.remove(left.local);
                    run = Extent { bytes: left.bytes + run.bytes, ..left };
                }
            }
            if let Some(&right) = self.runs.get(&(run.local + run.bytes)) {
                if run.precedes(right) {
                    self.remove(right.local);
                    run.bytes += right.bytes;
                }
            }
        }
        let entry = self.runs.insert(run.local, run);
        let added = self.sizes.insert((run.bytes, run.local));
        debug_assert!(entry.is_none() && added);
    }

    fn take(&mut self, bytes: Word) -> Option<Extent> {
        let &(_, local) = self.sizes.range((bytes, 0)..).next()?;
        Some(self.remove(local))
    }
}

pub struct BufferPool {
    budget: Word,
    remaining: Cell<Word>,
    live: Cell<Word>,
    peak: Cell<Word>,
    idle: RefCell<Idle>,
}

impl BufferPool {
    pub fn new(budget: Word) -> Rc<Self> {
        Rc::new(Self {
            budget,
            remaining: Cell::new(budget),
            live: Cell::new(0),
            peak: Cell::new(0),
            idle: RefCell::new(Idle::default()),
        })
    }

    pub fn memory(&self) -> Option<nanami_uapi::gpu::renderer::BufferMemory> {
        let pages = |bytes: Word| u32::try_from(bytes / PAGE).ok();
        Some(nanami_uapi::gpu::renderer::BufferMemory {
            live: pages(self.live.get())?,
            peak: pages(self.peak.get())?,
            reserved: pages(self.budget - self.remaining.get())?,
            budget: pages(self.budget)?,
        })
    }

    pub fn allocate(self: &Rc<Self>, bytes: Word) -> Result<Rc<GpuBuffer>, RequestError> {
        if bytes == 0 || bytes % PAGE != 0 {
            return Err(RequestError::InvalidArgument);
        }
        let spare = self.idle.borrow_mut().take(bytes);
        let mut buffer = if let Some(mut run) = spare {
            if run.bytes > bytes {
                if run.partition.is_none() {
                    // No mutable borrow spans the IPC. If Alpha cannot
                    // confirm uniqueness, keep the entire grant charged
                    // and out of circulation without touching its data.
                    nanami_runtime::prepare_render_dma_pages(run.local, run.bytes)?;
                    run.partition = Some(run.local);
                }
                self.idle.borrow_mut().insert(Extent {
                    local: run.local + bytes,
                    physical: run.physical + bytes,
                    bytes: run.bytes - bytes,
                    partition: run.partition,
                });
                run.bytes = bytes;
            }
            // Only idle pages can reach here. The final CPU mapping,
            // external loan and submission must all have retired.
            unsafe { core::ptr::write_bytes(run.local as *mut u8, 0, bytes) };
            GpuBuffer::cleared(run)
        } else {
            let remaining = self.remaining.get().checked_sub(bytes)
                .ok_or(RequestError::Unsupported)?;
            let new = GpuBuffer::allocate(bytes)?;
            self.remaining.set(remaining);
            new
        };
        // Count each distinct physical extent once. Mapping, sharing and
        // importing keep it live through the GpuBuffer reference count.
        let live = self.live.get() + bytes;
        debug_assert!(live <= self.budget - self.remaining.get());
        self.live.set(live);
        self.peak.set(self.peak.get().max(live));
        buffer.pool = Rc::downgrade(self);
        Ok(Rc::new(buffer))
    }

    pub(super) fn release(&self, run: Extent) {
        self.live.set(self.live.get() - run.bytes);
        self.idle.borrow_mut().insert(run);
    }
}
