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
    // The engine was reset and all its DMA stopped. This producer's
    // saved image and completion points cannot be used again.
    Reset(RequestError),
    Uncertain(RequestError),
}

pub trait Engine {
    const CLIENT_USAGE: bool = false;
    fn usage(&self, _owner: &Rc<()>) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        None
    }

    /// A multiplexed hardware engine must select the owner's address
    /// space before binding any objects. A dedicated engine has one VM.
    fn select(&mut self, _owner: &Rc<()>) -> Result<(), RequestError> {
        Ok(())
    }
    fn tables(&mut self) -> &mut PageTables;
    fn post(&mut self, batch: Word, owner: &Rc<()>) -> Retirement;
}

// A CPU mapping pins the original allocation even across handle reuse.
// Never hand a raw CPU pointer to the client or use one after unmap.
pub struct Mapping(Rc<GpuBuffer>, Rc<()>);

impl Mapping {
    // Keep the pin and the exact BO extent together for the whole loan.
    pub(super) fn dma_ranges(
        &self, local: Word, bytes: Word,
    ) -> Result<impl ExactSizeIterator<Item = (Word, Word)> + '_, RequestError> {
        self.0.dma_ranges(local, bytes)
    }

    #[cfg(test)]
    pub fn local(&self) -> Word {
        self.0.local()
    }
}

// Only the trusted, in-process driver can retain this mapping while
// submitting work. It is deliberately neither Send nor Sync. Retain the
// BO itself so that closing and reusing a GEM handle cannot redirect it.
pub struct DriverMapping(Rc<DriverPin>, Rc<()>);

// All imports pin the BO. Only a CPU-visible grant also holds a
// cache-coherency lease and permits mappings in the receiving producer.
pub(super) struct DriverPin {
    buffer: Rc<GpuBuffer>,
    cpu_shared: bool,
}

impl Drop for DriverPin {
    fn drop(&mut self) {
        if self.cpu_shared {
            self.buffer.unshare();
        }
    }
}

pub struct Context<E> {
    id: u32,
    pub(super) engine: E,
    // Field order matters. Drop this before any quarantined handles.
    pool: Rc<BufferPool>,
    pub(super) handles: Handles,
    lost: bool,
}

/// Server-private identity. A guest cannot supply a slot, GGTT address
/// or a numeric handle that selects another producer's namespace.
#[derive(Default)]
pub(super) struct Handles {
    pub(super) aborted: bool,
    owner: Rc<()>,
    buffers: BTreeMap<u32, Rc<GpuBuffer>>,
    imports: BTreeMap<u32, Rc<DriverPin>>,
    syncs: BTreeMap<u32, Completion>,
}

impl Handles {
    pub(super) fn empty(&self) -> bool {
        self.buffers.is_empty() && self.syncs.is_empty() && self.imports.is_empty()
    }
}

impl<E: Engine> Context<E> {
    pub fn new(id: u32, budget: Word, engine: E) -> Self {
        Self {
            id,
            engine,
            pool: BufferPool::new(budget),
            handles: Handles::default(),
            lost: false,
        }
    }

    pub fn allocate(&mut self, handle: u32, bytes: Word) -> Result<(), RequestError> {
        if self.lost || handle == 0 || self.handles.buffers.contains_key(&handle) {
            return Err(RequestError::InvalidArgument);
        }
        let buffer = self.pool.allocate_for(bytes, self.engine.tables())?;
        self.handles.buffers.insert(handle, buffer);
        Ok(())
    }

    pub(super) fn usage(&self, handles: &Handles) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        if self.lost { return None; }
        self.engine.usage(&handles.owner)
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn empty(&self) -> bool {
        self.handles.empty()
    }

    pub fn buffer_memory(&self) -> Option<nanami_uapi::gpu::renderer::BufferMemory> {
        self.pool.memory()
    }

    pub fn idle_pages(&self) -> (Word, Word) {
        self.pool.idle_pages()
    }

    pub fn lost(&self) -> bool {
        self.lost
    }

    pub(super) fn quarantine(&mut self) {
        self.lost = true;
    }

    pub fn buffer_bytes(&self, handle: u32) -> Result<Word, RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        self.handles.buffers
            .get(&handle)
            .map(|bo| bo.len())
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn map(&self, handle: u32) -> Result<Mapping, RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        if self.handles.imports.get(&handle).is_some_and(|pin| !pin.cpu_shared) {
            return Err(RequestError::InvalidArgument);
        }
        self.handles.buffers
            .get(&handle)
            .cloned()
            .map(|buffer| Mapping(buffer, self.handles.owner.clone()))
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn map_driver(&self, handle: u32) -> Result<DriverMapping, RequestError> {
        let mapping = self.map(handle)?;
        if let Some(pin) = self.handles.imports.get(&handle) {
            return Ok(DriverMapping(pin.clone(), mapping.1));
        }
        mapping.0.share(&self.pool)?;
        Ok(DriverMapping(Rc::new(DriverPin { buffer: mapping.0, cpu_shared: true }), mapping.1))
    }

    pub(super) fn export_device(&self, handle: u32, bytes: Word) -> Result<Rc<DriverPin>, RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        let buffer = self.handles.buffers.get(&handle).ok_or(RequestError::InvalidArgument)?;
        if self.handles.imports.contains_key(&handle) || buffer.len() != bytes {
            return Err(RequestError::InvalidArgument);
        }
        Ok(Rc::new(DriverPin { buffer: buffer.clone(), cpu_shared: false }))
    }

    pub(super) fn export(&self, mapping: &DriverMapping) -> Result<Rc<DriverPin>, RequestError> {
        if self.lost || !Rc::ptr_eq(&mapping.1, &self.handles.owner) {
            return Err(RequestError::InvalidArgument);
        }
        Ok(mapping.0.clone())
    }

    pub(super) fn import(
        &mut self, next: u32, pin: &Rc<DriverPin>, bytes: Word,
    ) -> Result<u32, RequestError> {
        if self.lost || next == 0 || pin.buffer.len() != bytes || !pin.buffer.belongs_to(&self.pool)
            || self.handles.buffers.contains_key(&next)
        {
            return Err(RequestError::InvalidArgument);
        }
        // Mesa's per-device BO cache requires a stable handle for repeated
        // imports, including an export imported by its own producer.
        if let Some((&handle, _)) = self.handles.buffers.iter()
            .find(|(_, bo)| Rc::ptr_eq(bo, &pin.buffer))
        {
            return Ok(handle);
        }
        self.handles.imports.insert(next, pin.clone());
        self.handles.buffers.insert(next, pin.buffer.clone());
        Ok(next)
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
        if !Rc::ptr_eq(&mapping.1, &self.handles.owner) {
            return Err(RequestError::InvalidArgument);
        }
        mapping.0.buffer.shared_address(&self.pool)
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
        if !Rc::ptr_eq(&mapping.1, &self.handles.owner) {
            return Err(RequestError::InvalidArgument);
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
        self.handles.imports.remove(&handle);
        self.handles.buffers
            .remove(&handle)
            .map(drop)
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn destroy_sync(&mut self, handle: u32) -> Result<(), RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        self.handles.syncs
            .remove(&handle)
            .map(drop)
            .ok_or(RequestError::InvalidArgument)
    }

    pub fn add_sync(&mut self, handle: u32, initial: Completion) -> Result<(), RequestError> {
        if self.lost || handle == 0 || self.handles.syncs.contains_key(&handle) {
            return Err(RequestError::InvalidArgument);
        }
        self.handles.syncs.insert(handle, initial);
        Ok(())
    }

    pub fn completion(&self, handle: u32) -> Option<Completion> {
        self.handles.syncs.get(&handle).copied()
    }

    /// The trusted ICD may signal/reset a binary object, or advance
    /// a timeline on the CPU. Never retype a live synchronization object.
    pub fn set_sync(&mut self, handle: u32, value: Completion) -> Result<(), RequestError> {
        if self.lost {
            return Err(RequestError::Transport);
        }
        let current = self.handles
            .syncs
            .get_mut(&handle)
            .ok_or(RequestError::InvalidArgument)?;
        match (*current, value) {
            (Completion::Binary(_), Completion::Binary(_)) => {}
            (Completion::Timeline(a), Completion::Timeline(b)) if b > a => {}
            _ => return Err(RequestError::InvalidArgument),
        }
        *current = value;
        Ok(())
    }

    fn ready(&self, exec: &ExecBuffer) -> Result<bool, RequestError> {
        if self.lost || self.handles.aborted {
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
            let buffer = self.handles
                .buffers
                .get(&binding.handle)
                .ok_or(RequestError::InvalidArgument)?;
            objects.push(Object {
                buffer,
                offset: binding.offset,
                flags: binding.flags,
            });
        }
        self.engine.select(&self.handles.owner)?;
        let work = Submission::bind(
            self.engine.tables(),
            &objects,
            exec.batch_start as Word,
            exec.batch_length as Word,
        )?;
        let status = self.engine.post(work.batch, &self.handles.owner);
        if let Retirement::Uncertain(error) = status {
            self.lost = true;
            return Err(error);
        }
        if let Err(error) = work.retire(self.engine.tables()) {
            self.lost = true;
            return Err(error);
        }
        if let Retirement::Reset(error) = status {
            self.handles.aborted = true;
            return Err(error);
        }
        if let Retirement::Rejected(error) = status {
            return Err(error);
        }
        // Signal only after engine idle, context save, and the matching
        // breadcrumb. Submission and retirement use the same private table.
        for point in exec.points.iter().filter(|p| p.flags == SIGNAL) {
            let slot = self.handles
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
