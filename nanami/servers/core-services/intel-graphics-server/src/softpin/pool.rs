//! DMA frame capabilities outlive a GEM handle. Keep a size index for
//! best fit and a VA index for adjacent idle pages.
//! Both indexes are local to the render service's allocation budget.
extern crate alloc;

use super::{GpuBuffer, RequestError, Word, PAGE};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    vec::Vec,
};
use core::cell::{Cell, RefCell};

#[derive(Clone, Copy)]
pub(super) struct Extent {
    pub local: Word,
    pub physical: Word,
    pub bytes: Word,
    // Start VA of an extent checked by Alpha for independent page loans.
    // Only pieces of the same verified extent can rejoin without another check.
    pub partition: Option<Word>,
}

// CPU access, including persistent ANV mappings, needs one consecutive VA
// range. Each element here is an independent, contiguous DMA grant. Only
// the pressure path needs storage for a list of grants.
pub(super) enum Backing {
    Linear(Extent),
    Scatter(Vec<Extent>),
}

impl Backing {
    pub fn runs(&self) -> &[Extent] {
        match self {
            Self::Linear(run) => core::slice::from_ref(run),
            Self::Scatter(runs) => runs,
        }
    }
}

impl Extent {
    fn adjacent(self, right: Self) -> bool {
        self.local.checked_add(self.bytes) == Some(right.local)
            && self.physical.checked_add(self.bytes) == Some(right.physical)
    }

    fn precedes(self, right: Self) -> bool {
        self.partition.is_some() && self.partition == right.partition && self.adjacent(right)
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

    // Called only after best fit and a fresh allocation both missed.
    // Walk in VA order and stop as soon as a contiguous run fits.
    fn adjacent(&self, bytes: Word) -> Option<Extent> {
        let mut entries = self.runs.values().copied();
        let mut span = entries.next()?;
        for next in entries {
            if !span.adjacent(next) {
                span = next;
                continue;
            }
            span.bytes = span.bytes.checked_add(next.bytes)?;
            span.partition = None;
            if span.bytes >= bytes {
                return Some(span);
            }
        }
        None
    }

    // A PPGTT can stitch physical runs, but the CPU must be able to use
    // a single pointer. No live or unowned page may fall inside this span.
    fn linear_view(&self, bytes: Word) -> Option<(Word, usize)> {
        let mut start = 0;
        let mut end = 0;
        let mut count = 0;
        for run in self.runs.values() {
            if count == 0 || end != run.local {
                start = run.local;
                count = 0;
            }
            count += 1;
            end = run.local.checked_add(run.bytes)?;
            if end - start >= bytes {
                return Some((start, count));
            }
        }
        None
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
        // The command stream is lent as a single linear DMA grant.
        self.acquire(bytes, false, false)
    }

    pub fn allocate_for(
        self: &Rc<Self>, bytes: Word, tables: &crate::ppgtt::PageTables,
    ) -> Result<Rc<GpuBuffer>, RequestError> {
        self.acquire(bytes, tables.render_snoops_cpu(), true)
    }

    // An Alpha reply confirms both exclusive ownership and the page
    // references needed for a partial loan. Never hold the indexes across
    // the IPC or recycle storage after an uncertain reply.
    fn partition(&self, mut run: Extent) -> Result<Extent, RequestError> {
        if run.partition.is_none() {
            nanami_runtime::prepare_render_dma_pages(run.local, run.bytes).inspect_err(|_| {
                self.quarantined.set(self.quarantined.get() + run.bytes);
            })?;
            run.partition = Some(run.local);
        }
        Ok(run)
    }

    // Physically adjacent grants can have nonconsecutive frame slots.
    // Alpha also returns IllegalOperation for a live alias. Only positive
    // replies for *every* individual grant allow the scatter path to run.
    fn confirm_join(&self, span: Extent, allow_scatter: bool) -> Result<bool, RequestError> {
        match nanami_runtime::prepare_render_dma_pages(span.local, span.bytes) {
            Ok(()) => Ok(true),
            Err(RequestError::Status(nanami_uapi::os::OS_RESPONSE_ILLEGAL_OPERATION))
                if allow_scatter => {
                let mut at = span.local;
                while at < span.local + span.bytes {
                    let part = self.idle.borrow().runs[&at];
                    nanami_runtime::prepare_render_dma_pages(part.local, part.bytes)?;
                    at += part.bytes;
                }
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn join_idle(&self, bytes: Word, allow_scatter: bool) -> Result<Option<Extent>, RequestError> {
        let Some(span) = self.idle.borrow().adjacent(bytes) else { return Ok(None) };
        let end = span.local + span.bytes;
        // Convert whole grants first. If one fails, only that grant leaves
        // the pool. All previously prepared pieces remain usable alone.
        let mut at = span.local;
        while at < end {
            let part = self.idle.borrow().runs[&at];
            if part.partition.is_none() && part.bytes > PAGE {
                self.idle.borrow_mut().remove(at);
                let prepared = self.partition(part)?;
                self.idle.borrow_mut().insert(prepared);
            }
            at += part.bytes;
        }
        // Address adjacency alone does not imply consecutive frame slots
        // or an unchanged physical ledger. Have Alpha check the complete
        // range before scrubbing or exposing a single byte of it.
        let confirmed = self.confirm_join(span, allow_scatter);
        if matches!(confirmed, Ok(false)) {
            return Ok(None);
        }
        {
            let mut idle = self.idle.borrow_mut();
            at = span.local;
            while at < end {
                at += idle.remove(at).bytes;
            }
        }
        confirmed.inspect_err(|_| self.quarantined.set(self.quarantined.get() + span.bytes))?;
        Ok(Some(Extent { partition: Some(span.local), ..span }))
    }

    fn prefix(&self, mut run: Extent, bytes: Word) -> Extent {
        if run.bytes > bytes {
            debug_assert!(run.partition.is_some());
            self.idle.borrow_mut().insert(Extent {
                local: run.local + bytes,
                physical: run.physical + bytes,
                bytes: run.bytes - bytes,
                partition: run.partition,
            });
            run.bytes = bytes;
        }
        run
    }

    // Every piece keeps its own Alpha authorization. A gap in physical
    // memory must never be interpreted as part of a single DMA grant.
    fn scatter(&self, bytes: Word) -> Result<Option<Backing>, RequestError> {
        let Some((mut local, count)) = self.idle.borrow().linear_view(bytes) else {
            return Ok(None);
        };
        let mut runs = Vec::new();
        runs.try_reserve_exact(count).map_err(|_| RequestError::Unsupported)?;
        let mut left = bytes;
        for _ in 0..count {
            let run = self.idle.borrow_mut().remove(local);
            let run = match self.partition(run) {
                Ok(run) => run,
                Err(error) => {
                    // Only the failed grant is quarantined. Earlier runs
                    // have not been scrubbed, bound or lent to anyone.
                    for prior in runs { self.idle.borrow_mut().insert(prior); }
                    return Err(error);
                }
            };
            let part = self.prefix(run, left);
            runs.push(part);
            local += part.bytes;
            left -= part.bytes;
        }
        debug_assert_eq!(left, 0);
        Ok(Some(Backing::Scatter(runs)))
    }

    fn reserve(&self, bytes: Word, allow_scatter: bool) -> Result<(Backing, bool), RequestError> {
        if let Some(run) = self.idle.borrow_mut().take(bytes) {
            return Ok((Backing::Linear(run), true));
        }
        let grant = self.grant_size(bytes);
        let remaining = self.remaining.get();
        let exhausted = if grant > remaining {
            RequestError::Unsupported
        } else {
            let fresh = match GpuBuffer::fresh_extent(grant) {
                // Only the extra space is speculative. An ambiguous IPC
                // failure or an unusable mapping may already own pages.
                Err(RequestError::Status(nanami_uapi::os::OS_RESPONSE_DMA_UNAVAILABLE))
                    if grant > bytes => GpuBuffer::fresh_extent(bytes),
                result => result,
            };
            match fresh {
                Ok(run) => {
                    self.remaining.set(remaining - run.bytes);
                    return Ok((Backing::Linear(run), false));
                }
                Err(e @ RequestError::Status(nanami_uapi::os::OS_RESPONSE_DMA_UNAVAILABLE)) => e,
                Err(error) => return Err(error),
            }
        };
        // Keep the scan off normal requests and never retry a lost reply.
        if self.idle_pages().0 < bytes / PAGE {
            return Err(exhausted);
        }
        if let Some(run) = self.join_idle(bytes, allow_scatter)? {
            return Ok((Backing::Linear(run), true));
        }
        if allow_scatter {
            if let Some(backing) = self.scatter(bytes)? {
                return Ok((backing, true));
            }
        }
        Err(exhausted)
    }

    fn acquire(
        self: &Rc<Self>, bytes: Word, snooped: bool, allow_scatter: bool,
    ) -> Result<Rc<GpuBuffer>, RequestError> {
        if bytes == 0 || bytes % PAGE != 0 {
            return Err(RequestError::InvalidArgument);
        }
        let (mut backing, reused) = self.reserve(bytes, allow_scatter)?;
        if let Backing::Linear(run) = &mut backing {
            if run.bytes > bytes {
                *run = self.prefix(self.partition(*run)?, bytes);
            }
        }
        if reused {
            // The last CPU mapping, external loan and submission have
            // retired. Fresh DMA has already been cleared by ppgtt::dma.
            for run in backing.runs() {
                unsafe { core::ptr::write_bytes(run.local as *mut u8, 0, run.bytes) };
            }
        }
        let mut buffer = GpuBuffer::cleared(backing, bytes, snooped);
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
