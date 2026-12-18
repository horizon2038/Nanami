//! Alpha's mapped heap. Growth is supplied by Alpha between requests, never
//! recursively from GlobalAlloc while its memory manager is being mutated.
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::{self, NonNull};
use core::sync::atomic::{AtomicBool, Ordering};
use rlsf::{Tlsf, GRANULARITY};

const SECOND_LEVEL_CLASSES: usize = 32;

struct HeapState {
    allocator: Tlsf<'static, u32, u32, 32, SECOND_LEVEL_CLASSES>,
    initialized: bool,
    mapped: usize,
    charged: usize,
    largest: usize,
}

/// A warm-up step does not make a partial pool visible to TLSF.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeapGrowth {
    pub map: usize,
    pub publish: bool,
}

pub struct LockedHeapAllocator {
    lock: AtomicBool,
    state: UnsafeCell<HeapState>,
}

// All TLSF metadata access is serialized; the mapped region stays owned by Alpha.
unsafe impl Sync for LockedHeapAllocator {}

impl LockedHeapAllocator {
    pub const fn new() -> Self {
        Self {
            lock: AtomicBool::new(false),
            state: UnsafeCell::new(HeapState {
                allocator: Tlsf::new(),
                initialized: false,
                mapped: 0,
                charged: 0,
                largest: 0,
            }),
        }
    }

    fn with_state<R>(&self, operation: impl FnOnce(&mut HeapState) -> R) -> R {
        while self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.lock.load(Ordering::Relaxed) {
                core::hint::spin_loop();
            }
        }
        let _guard = Unlock(&self.lock);
        operation(unsafe { &mut *self.state.get() })
    }

    /// Initialize once, before allocation. The caller exclusively owns writable
    /// `start..start+size`, mapped for the allocator's entire lifetime.
    pub unsafe fn init(&self, start: usize, size: usize) {
        let end = start.checked_add(size).expect("Alpha heap range overflow") & !(GRANULARITY - 1);
        let aligned = start
            .checked_add(GRANULARITY - 1)
            .expect("Alpha heap alignment overflow")
            & !(GRANULARITY - 1);
        assert!(
            start != 0
                && size <= isize::MAX as usize
                && end.saturating_sub(aligned) >= GRANULARITY * 2
        );
        self.with_state(|state| {
            assert!(!state.initialized, "Alpha heap already initialized");
            let region = NonNull::new_unchecked(ptr::slice_from_raw_parts_mut(
                aligned as *mut u8,
                end - aligned,
            ));
            assert!(
                state.allocator.insert_free_block_ptr(region).is_some(),
                "Alpha heap region rejected"
            );
            state.initialized = true;
            state.mapped = end - aligned;
        });
    }

    /// Add disjoint writable backing owned permanently by Alpha. This method
    /// allocates nothing and never calls the physical memory manager.
    pub unsafe fn extend(&self, start: usize, size: usize) -> bool {
        if start == 0 || start % GRANULARITY != 0 || size < GRANULARITY * 2
            || size % GRANULARITY != 0 || start.checked_add(size).is_none()
        {
            return false;
        }
        self.with_state(|state| {
            if !state.initialized || state.mapped.checked_add(size).is_none() {
                return false;
            }
            let region = NonNull::new_unchecked(ptr::slice_from_raw_parts_mut(start as *mut u8, size));
            if state.allocator.insert_free_block_ptr(region).is_none() {
                return false;
            }
            state.mapped += size;
            true
        })
    }

    /// Between messages, prepare the next contiguous TLSF pool a piece at a
    /// time. The existing low-water mark still forces immediate completion
    /// after an unusually large allocation. A piece is not an allocation limit.
    pub fn plan_growth(&self, prepared: usize) -> HeapGrowth {
        const STEP: usize = 512 * 1024;
        self.with_state(|state| {
            let realloc = state.largest.saturating_mul(2);
            let reserve = state.charged.max(realloc);
            let free = state.mapped.saturating_sub(state.charged);
            let publish = free < reserve;
            // Keep the same low-water mark. Replenish its shortfall, not a
            // second copy of every live allocation. A doubling realloc must
            // still fit in a single new TLSF pool even if old pools fragment.
            let pool = realloc.max(8 * 1024 * 1024);
            let target = if publish {
                let bytes = pool.max(reserve - free);
                // Round past the size class and both TLSF headers.
                bytes.saturating_add(bytes / SECOND_LEVEL_CLASSES)
                    .saturating_add(GRANULARITY * 2)
            } else {
                // Approach the watermark gradually. Do not map speculative
                // RAM once the next pool is covered or demand subsides.
                let ahead = pool.saturating_sub((free - reserve).saturating_mul(2));
                ahead / STEP * STEP
            };
            let remaining = target.saturating_sub(prepared);
            HeapGrowth { map: if publish { remaining } else { remaining.min(STEP) }, publish }
        })
    }

    #[cfg(test)]
    pub fn growth_bytes(&self) -> usize {
        let step = self.plan_growth(0);
        if step.publish { step.map } else { 0 }
    }

    fn charge(layout: Layout) -> usize {
        layout.size().saturating_add(layout.align()).saturating_add(GRANULARITY * 2)
    }

    pub fn is_initialized(&self) -> bool {
        self.with_state(|state| state.initialized)
    }
}

unsafe impl GlobalAlloc for LockedHeapAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        self.with_state(|state| {
            if !state.initialized {
                return ptr::null_mut();
            }
            let pointer = state
                .allocator
                .allocate(layout)
                .map_or(ptr::null_mut(), NonNull::as_ptr);
            if !pointer.is_null() {
                state.charged += Self::charge(layout);
                state.largest = state.largest.max(Self::charge(layout));
            }
            pointer
        })
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if layout.size() != 0 {
            if let Some(pointer) = NonNull::new(pointer) {
                self.with_state(|state| {
                    state.allocator.deallocate(pointer, layout.align());
                    state.charged -= Self::charge(layout);
                });
            }
        }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size == 0 {
            self.dealloc(pointer, layout);
            return ptr::null_mut();
        }
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return ptr::null_mut();
        };
        let Some(pointer) = NonNull::new(pointer).filter(|_| layout.size() != 0) else {
            return self.alloc(new_layout);
        };
        self.with_state(|state| {
            let pointer = state
                .allocator
                .reallocate(pointer, new_layout)
                .map_or(ptr::null_mut(), NonNull::as_ptr);
            if !pointer.is_null() {
                state.charged = state.charged - Self::charge(layout) + Self::charge(new_layout);
                state.largest = state.largest.max(Self::charge(new_layout));
            }
            pointer
        })
    }
}

struct Unlock<'a>(&'a AtomicBool);
impl Drop for Unlock<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg_attr(not(test), global_allocator)]
pub static GLOBAL_ALLOCATOR: LockedHeapAllocator = LockedHeapAllocator::new();

pub unsafe fn init_global_heap(heap_start: usize, heap_size: usize) {
    GLOBAL_ALLOCATOR.init(heap_start, heap_size);
}
