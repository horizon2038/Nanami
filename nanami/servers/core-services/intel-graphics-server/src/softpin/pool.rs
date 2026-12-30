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
    quarantined: Cell<Word>,
    idle: RefCell<Idle>,
}

impl BufferPool {
    pub fn new(budget: Word) -> Rc<Self> {
        Rc::new(Self {
            budget,
            remaining: Cell::new(budget),
            live: Cell::new(0),
            peak: Cell::new(0),
            quarantined: Cell::new(0),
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

    /// Total reusable pages and the largest single idle extent. A failed
    /// request must not need to walk a potentially fragmented pool.
    pub fn idle_pages(&self) -> (Word, Word) {
        let reserved = self.budget - self.remaining.get();
        let reusable = reserved - self.live.get() - self.quarantined.get();
        let largest = self.idle.borrow().sizes.last().map_or(0, |&(bytes, _)| bytes);
        debug_assert!(largest <= reusable);
        (reusable / PAGE, largest / PAGE)
    }

    /// Called on a miss. Repeated small increases would strand every old
    /// grant. If a slightly smaller target is already idle, try keeping
    /// the rest of a power-of-two block for reuse. Use at most 1/16 of
    /// the budget per rounded grant, and keep the second half exact.
    fn grant_size(&self, bytes: Word) -> Word {
        let Some(rounded) = bytes.checked_next_power_of_two() else { return bytes; };
        if rounded != bytes && rounded <= self.budget / 16
            && self.remaining.get() >= self.budget / 2 + rounded
            && self.idle.borrow().sizes.last().is_some_and(|&(last, _)| last >= bytes - bytes / 4)
        {
            rounded
        } else {
            bytes
        }
    }

    pub fn allocate(self: &Rc<Self>, bytes: Word) -> Result<Rc<GpuBuffer>, RequestError> {
        self.acquire(bytes, false)
    }

    pub fn allocate_for(
        self: &Rc<Self>, bytes: Word, tables: &crate::ppgtt::PageTables,
    ) -> Result<Rc<GpuBuffer>, RequestError> {
        self.acquire(bytes, tables.render_snoops_cpu())
    }

    fn acquire(self: &Rc<Self>, bytes: Word, snooped: bool) -> Result<Rc<GpuBuffer>, RequestError> {
        if bytes == 0 || bytes % PAGE != 0 {
            return Err(RequestError::InvalidArgument);
        }
        let spare = self.idle.borrow_mut().take(bytes);
        let mut run = if let Some(run) = spare {
            run
        } else {
            let grant = self.grant_size(bytes);
            let remaining = self.remaining.get();
            if grant > remaining {
                return Err(RequestError::Unsupported);
            }
            let new = match GpuBuffer::fresh_extent(grant) {
                // Only the extra space is speculative. An ambiguous IPC
                // failure or an unusable mapping may already own pages.
                Err(RequestError::Status(nanami_uapi::os::OS_RESPONSE_DMA_UNAVAILABLE))
                    if grant > bytes => GpuBuffer::fresh_extent(bytes)?,
                result => result?,
            };
            self.remaining.set(remaining - new.bytes);
            new
        };
        if run.bytes > bytes {
            if run.partition.is_none() {
                // No mutable borrow spans the IPC. If Alpha cannot confirm
                // uniqueness the entire grant stays charged and unavailable.
                nanami_runtime::prepare_render_dma_pages(run.local, run.bytes).inspect_err(|_| {
                    self.quarantined.set(self.quarantined.get() + run.bytes);
                })?;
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
        if spare.is_some() {
            // The last CPU mapping, external loan and submission have
            // retired. Fresh DMA has already been cleared by ppgtt::dma.
            unsafe { core::ptr::write_bytes(run.local as *mut u8, 0, bytes) };
        }
        let mut buffer = GpuBuffer::cleared(run, snooped);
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
