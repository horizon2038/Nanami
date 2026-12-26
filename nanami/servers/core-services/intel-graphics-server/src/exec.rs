//! Driver-private subset of Mesa's i915 softpin submission contract.
//! The trusted producer supplies typed slices and driver-owned handles.
//! This module neither follows ioctl pointers nor exposes an IPC entry.
extern crate alloc;
use crate::{
    ppgtt::PageTables,
    softpin::{BufferPool, GpuBuffer, Object, Submission},
};
use alloc::{collections::BTreeMap, rc::Rc, vec::Vec};
use nanami_runtime::{RequestError, Word};

pub const NO_RELOC: u64 = 1 << 11;
pub const HANDLE_LUT: u64 = 1 << 12;
pub const FENCE_ARRAY: u64 = 1 << 19;
pub const TIMELINE_FENCES: u64 = 1 << 21;
pub const WAIT: u32 = 1;
pub const SIGNAL: u32 = 2;

// Borrow the trusted driver's drm_i915_gem_exec_object2 array in place.
// Pointer fields are never followed. No relocation or pad-to-size support.
#[repr(C)]
pub struct Binding {
    pub handle: u32,
    pub relocation_count: u32,
    pub relocs_ptr: u64,
    pub alignment: Word,
    pub offset: Word,
    pub flags: u64,
    pub reserved: [u64; 2],
}

impl Binding {
    pub const fn new(handle: u32, offset: Word, flags: u64, alignment: Word) -> Self {
        Self {
            handle,
            offset,
            flags,
            alignment,
            relocation_count: 0,
            relocs_ptr: 0,
            reserved: [0; 2],
        }
    }
}

#[repr(C)]
pub struct Point {
    pub handle: u32,
    pub flags: u32,
    pub value: u64,
}

pub struct ExecBuffer<'a> {
    pub context: u32,
    pub flags: u64,
    pub batch_start: u32,
    pub batch_length: u32,
    pub objects: &'a [Binding],
    pub points: &'a [Point],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Completion {
    Binary(bool),
    Timeline(u64),
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Blocked,
    Complete,
}

// A rejected or fully retired submission can release its mappings.
// Ambiguous retirement permanently quarantines the VM and its buffers.
pub enum Retirement {
    Retired,
    Rejected(RequestError),
    Uncertain(RequestError),
}

pub trait Engine {
    fn tables(&mut self) -> &mut PageTables;
    fn post(&mut self, batch: Word) -> Retirement;
}

// A CPU mapping pins the original allocation even across handle reuse.
// Never hand a raw CPU pointer to the client or use one after unmap.
pub struct Mapping(Rc<GpuBuffer>);

impl Mapping {
    #[cfg(test)]
    pub fn local(&self) -> Word {
        self.0.local()
    }
}

// Only the trusted, in-process driver can retain this mapping while
// submitting work. It is deliberately neither Send nor Sync. Retain the
// BO itself so that closing and reusing a GEM handle cannot redirect it.
pub struct DriverMapping(Rc<GpuBuffer>);

impl Drop for DriverMapping {
    fn drop(&mut self) {
        self.0.unshare();
    }
}

pub struct Context<E> {
    id: u32,
    engine: E,
    // Field order matters. Drop this before any quarantined handles.
    pool: Rc<BufferPool>,
    buffers: BTreeMap<u32, Rc<GpuBuffer>>,
    syncs: BTreeMap<u32, Completion>,
    lost: bool,
}

impl<E: Engine> Context<E> {
    pub fn new(id: u32, budget: Word, engine: E) -> Self {
        Self {
            id,
            engine,
            pool: BufferPool::new(budget),
            buffers: BTreeMap::new(),
            syncs: BTreeMap::new(),
            lost: false,
        }
    }

    pub fn allocate(&mut self, handle: u32, bytes: Word) -> Result<(), RequestError> {
        if self.lost || handle == 0 || self.buffers.contains_key(&handle) {
            return Err(RequestError::InvalidArgument);
        }
        self.buffers.insert(handle, self.pool.allocate(bytes)?);
        Ok(())
    }

    pub fn map(&self, handle: u32) -> Result<Mapping, RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        self.buffers
            .get(&handle)
            .cloned()
            .map(Mapping)
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn map_driver(&self, handle: u32) -> Result<DriverMapping, RequestError> {
        let mapping = self.map(handle)?;
        mapping.0.share(&self.pool)?;
        Ok(DriverMapping(mapping.0))
    }

    /// Local pointer for the trusted ICD only. Never export through IPC.
    ///
    /// # Safety
    /// Keep the mapping and this VM alive. Access only within the BO,
    /// outside submission and before device loss. Serialize CPU accesses
    /// to the same memory and discard the pointer before dropping the lease.
    pub unsafe fn driver_address(&self, mapping: &DriverMapping) -> Result<*mut u8, RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        mapping.0.shared_address(&self.pool)
    }

    // A CPU view borrows the entire VM exclusively for its duration.
    // This excludes submit (including its retirement wait), other views
    // and handle changes without a global lock. Never expose a DMA address.
    fn acquire(
        &mut self,
        mapping: &Mapping,
        offset: Word,
        bytes: Word,
        write: bool,
    ) -> Result<Word, RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        mapping.0.cpu_access(&self.pool, offset, bytes, write)
    }

    pub fn read<T>(
        &mut self,
        mapping: &Mapping,
        offset: Word,
        bytes: Word,
        inspect: impl FnOnce(&[u8]) -> T,
    ) -> Result<T, RequestError> {
        let start = self.acquire(mapping, offset, bytes, false)?;
        // SAFETY: the pinned allocation was zeroed before binding, and
        // this context cannot post or recycle it during the callback.
        Ok(inspect(unsafe {
            core::slice::from_raw_parts(start as *const u8, bytes)
        }))
    }

    pub fn write<T>(
        &mut self,
        mapping: &Mapping,
        offset: Word,
        bytes: Word,
        update: impl FnOnce(&mut [u8]) -> T,
    ) -> Result<T, RequestError> {
        let start = self.acquire(mapping, offset, bytes, true)?;
        // SAFETY: even a second mapping of this BO requires the same
        // mutable context to obtain a slice. Neither view may escape.
        Ok(update(unsafe {
            core::slice::from_raw_parts_mut(start as *mut u8, bytes)
        }))
    }

    pub fn close(&mut self, handle: u32) -> Result<(), RequestError> {
        // No outstanding work can be retired by a close. After an
        // uncertain post all mappings stay quarantined with the VM.
        if self.lost {
            return Err(RequestError::Transport);
        }
        self.buffers
            .remove(&handle)
            .map(drop)
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn destroy_sync(&mut self, handle: u32) -> Result<(), RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        self.syncs
            .remove(&handle)
            .map(drop)
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn add_sync(&mut self, handle: u32, initial: Completion) -> Result<(), RequestError> {
        if self.lost || handle == 0 || self.syncs.contains_key(&handle) {
            return Err(RequestError::InvalidArgument);
        }
        self.syncs.insert(handle, initial);
        Ok(())
    }

    pub fn completion(&self, handle: u32) -> Option<Completion> {
        self.syncs.get(&handle).copied()
    }

    fn ready(&self, exec: &ExecBuffer) -> Result<bool, RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        if exec.context != self.id
            || exec.objects.is_empty()
            || exec.objects.iter().any(|binding| {
                binding.relocation_count != 0
                    || binding.relocs_ptr != 0
                    || binding.reserved != [0; 2]
            })
        {
            return Err(RequestError::InvalidArgument);
        }
        // Only engine index zero on the private render context. Do not
        // accept other engines, relocation lists or unparsed extensions.
        let base = NO_RELOC | HANDLE_LUT;
        let sync = exec.flags & (FENCE_ARRAY | TIMELINE_FENCES);
        if exec.flags != (base | sync)
            || sync == (FENCE_ARRAY | TIMELINE_FENCES)
            || (sync == 0) != exec.points.is_empty()
        {
            return Err(RequestError::Unsupported);
        }
        let mut ready = true;
        let mut signals = Vec::new();
        for point in exec.points {
            if !matches!(point.flags, WAIT | SIGNAL) {
                return Err(RequestError::InvalidArgument);
            }
            let state = self
                .completion(point.handle)
                .ok_or(RequestError::InvalidArgument)?;
            let reached = match state {
                Completion::Binary(signaled) if point.value == 0 => signaled,
                Completion::Timeline(value) if point.value > 0 && sync == TIMELINE_FENCES => {
                    if point.flags == SIGNAL && value >= point.value {
                        return Err(RequestError::InvalidArgument);
                    }
                    value >= point.value
                }
                _ => return Err(RequestError::InvalidArgument),
            };
            if point.flags == WAIT {
                ready &= reached;
            } else if exec.points.len() > 1 {
                signals
                    .try_reserve(1)
                    .map_err(|_| RequestError::Unsupported)?;
                signals.push(point.handle);
            }
        }
        signals.sort_unstable();
        if signals.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(RequestError::InvalidArgument);
        }
        Ok(ready)
    }

    pub fn submit(&mut self, exec: &ExecBuffer) -> Result<Outcome, RequestError> {
        if !self.ready(exec)? {
            return Ok(Outcome::Blocked);
        }
        let mut objects = Vec::new();
        objects
            .try_reserve_exact(exec.objects.len())
            .map_err(|_| RequestError::Unsupported)?;
        for binding in exec.objects {
            if binding.alignment != 0
                && (!binding.alignment.is_power_of_two()
                    || binding.offset & (binding.alignment - 1) != 0)
            {
                return Err(RequestError::InvalidArgument);
            }
            let buffer = self
                .buffers
                .get(&binding.handle)
                .ok_or(RequestError::InvalidArgument)?;
            objects.push(Object {
                buffer,
                offset: binding.offset,
                flags: binding.flags,
            });
        }
        let work = Submission::bind(
            self.engine.tables(),
            &objects,
            exec.batch_start as Word,
            exec.batch_length as Word,
        )?;
        let status = self.engine.post(work.batch);
        if let Retirement::Uncertain(error) = status {
            self.lost = true;
            return Err(error);
        }
        if let Err(error) = work.retire(self.engine.tables()) {
            self.lost = true;
            return Err(error);
        }
        if let Retirement::Rejected(error) = status {
            return Err(error);
        }
        // Signal only after engine idle, context save, and the matching
        // breadcrumb. Submission and retirement use the same private table.
        for point in exec.points.iter().filter(|p| p.flags == SIGNAL) {
            let slot = self
                .syncs
                .get_mut(&point.handle)
                .ok_or(RequestError::Protocol)?;
            *slot = if point.value == 0 {
                Completion::Binary(true)
            } else {
                Completion::Timeline(point.value)
            };
        }
        Ok(Outcome::Complete)
    }
}
