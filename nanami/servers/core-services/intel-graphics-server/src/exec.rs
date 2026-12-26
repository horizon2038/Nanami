//! Driver-private subset of Mesa's i915 softpin submission contract.
//! The trusted producer supplies typed slices and driver-owned handles.
//! This module neither follows ioctl pointers nor exposes an IPC entry.
extern crate alloc;
use crate::{
    ppgtt::PageTables,
    softpin::{GpuBuffer, Object, Submission},
};
use alloc::{collections::BTreeMap, vec::Vec};
use nanami_runtime::{RequestError, Word};

pub const NO_RELOC: u64 = 1 << 11;
pub const HANDLE_LUT: u64 = 1 << 12;
pub const FENCE_ARRAY: u64 = 1 << 19;
pub const TIMELINE_FENCES: u64 = 1 << 21;
pub const WAIT: u32 = 1;
pub const SIGNAL: u32 = 2;

pub struct Binding {
    pub handle: u32,
    pub offset: Word,
    pub flags: u64,
    pub alignment: Word,
}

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

pub struct Context<E> {
    id: u32,
    engine: E,
    buffers: BTreeMap<u32, GpuBuffer>,
    syncs: BTreeMap<u32, Completion>,
    lost: bool,
}

impl<E: Engine> Context<E> {
    pub fn new(id: u32, engine: E) -> Self {
        Self {
            id,
            engine,
            buffers: BTreeMap::new(),
            syncs: BTreeMap::new(),
            lost: false,
        }
    }

    pub fn allocate(&mut self, handle: u32, bytes: Word) -> Result<Word, RequestError> {
        if self.lost || handle == 0 || self.buffers.contains_key(&handle) {
            return Err(RequestError::InvalidArgument);
        }
        let buffer = GpuBuffer::allocate(bytes)?;
        let local = buffer.local();
        self.buffers.insert(handle, buffer);
        Ok(local)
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
        if exec.context != self.id || exec.objects.is_empty() {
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
