//! Private, synchronous, in-process ABI for the trusted Mesa backend.
//! See mesa/nanami_intel.h. No address crosses an IPC.
use super::*;
use crate::{
    exec::{Binding, Point},
    topology::{Identity, Platform, Topology},
};
use core::{ffi::c_void, mem, ptr, slice};
use nanami_uapi::pci::Address;

/// Immutable inventory of the bound engine. No client may supply these
/// fields. The topology carries the enabled masks, including fused holes.
#[repr(C)]
pub struct Physical {
    budget: u64,
    address: u64,
    context: u32,
    device: u16,
    revision: u8,
    pub(crate) generation: u8,
    topology: [u8; 32],
    timestamp_hz: u32,
    reserved: u32,
}

#[repr(C)]
pub struct Api {
    pub version: u32,
    pub bytes: u32,
    pub state: *mut c_void,
    pub create: unsafe extern "C" fn(*mut c_void, *mut u64, *mut u32) -> i32,
    pub close: unsafe extern "C" fn(*mut c_void, u32) -> i32,
    pub map: unsafe extern "C" fn(*mut c_void, u32, u64, u64) -> *mut u8,
    pub unmap: unsafe extern "C" fn(*mut c_void, *mut u8, u64) -> i32,
    pub sync: unsafe extern "C" fn(*mut c_void, *mut SyncOp) -> i32,
    pub execute: unsafe extern "C" fn(*mut c_void, *const Packet) -> i32,
    pub wait: unsafe extern "C" fn(*mut c_void, u32) -> i32,
    pub resource: unsafe extern "C" fn(*mut c_void, *mut Resource) -> i32,
}

#[repr(C)]
#[derive(Default)]
pub struct Resource {
    pub id: u32,
    pub op: u32,
    pub bytes: u64,
    pub memory_type: u32,
    pub handle: u32,
}

#[repr(C)]
pub struct SyncOp {
    pub op: u32,
    pub handle: u32,
    pub timeline: u32,
    pub reserved: u32,
    pub value: u64,
}

#[repr(C)]
pub struct Packet {
    pub context: u32,
    pub object_count: u32,
    pub flags: u64,
    pub batch_start: u32,
    pub batch_length: u32,
    pub objects: *const Binding,
    pub points: *const Point,
    pub point_count: u32,
    pub reserved: u32,
}

const _: () = {
    assert!(mem::size_of::<Physical>() == 64);
    assert!(mem::offset_of!(Physical, timestamp_hz) == 56);
    assert!(mem::size_of::<Api>() == 80);
    assert!(mem::size_of::<Resource>() == 24);
    assert!(mem::size_of::<SyncOp>() == 24);
    assert!(mem::size_of::<Packet>() == 48);
    assert!(mem::size_of::<Binding>() == 56);
    assert!(mem::size_of::<Point>() == 16);
};

fn status(result: Result<(), RequestError>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(RequestError::InvalidArgument) => -1,
        Err(RequestError::Unsupported) => -2,
        Err(_) => -3,
    }
}

fn valid<T>(address: *const T) -> bool {
    !address.is_null() && address.is_aligned()
}

unsafe fn array<'a, T>(
    address: *const T,
    count: u32,
    limit: Word,
) -> Result<&'a [T], RequestError> {
    let n = count as Word;
    if n == 0 {
        return Ok(&[]);
    }
    if !valid(address)
        || n > limit
        || n > isize::MAX as Word / mem::size_of::<T>()
        || (address as Word)
            .checked_add(n * mem::size_of::<T>())
            .is_none()
    {
        return Err(RequestError::InvalidArgument);
    }
    // SAFETY: the ICD lends the initialized array for this callback only.
    Ok(unsafe { slice::from_raw_parts(address, n) })
}

impl<E: Engine> Resident<E> {
    pub fn physical(
        &self,
        address: Address,
        id: Identity,
        topology: &Topology,
    ) -> Result<Physical, RequestError> {
        let generation = match id.platform {
            Platform::Broadwell => 8,
            Platform::Gen9(_) => 9,
        };
        let bytes = topology.bytes();
        if Address::from_packed(address.packed()) != Some(address)
            || id.revision == u8::MAX
            || id.revision != topology.revision || id.platform != topology.platform
            || self.context.lost()
            || self.context.id() == 0
            || bytes.len() != if generation == 8 { 29 } else { 32 }
        {
            return Err(RequestError::InvalidArgument);
        }
        let mut packet = [0; 32];
        packet[..bytes.len()].copy_from_slice(bytes);
        Ok(Physical {
            budget: (self.limit * PAGE_BYTES) as u64,
            address: address.packed() as u64,
            context: self.context.id(),
            device: id.device,
            revision: id.revision,
            generation,
            topology: packet,
            timestamp_hz: topology.timestamp_hz,
            reserved: 0,
        })
    }

    /// # Safety
    /// Only pass this table to the trusted resident producer. All callbacks
    /// must use the supplied state, be serial, on this thread, non-reentrant
    /// and finish before `invoke` returns. Arguments must be initialized
    /// live storage, exclusively borrowed for output, disjoint from state.
    /// CPU accesses through map follow the rules on Resident::map.
    pub unsafe fn with_api<T>(&mut self, invoke: impl FnOnce(&Api) -> T) -> T {
        invoke(&Api {
            version: 3,
            bytes: mem::size_of::<Api>() as u32,
            state: ptr::from_mut(self).cast(),
            create: Self::abi_create,
            close: Self::abi_close,
            map: Self::abi_map,
            unmap: Self::abi_unmap,
            sync: Self::abi_sync,
            execute: Self::abi_execute,
            wait: Self::abi_wait,
            resource: Self::abi_resource,
        })
    }

    unsafe extern "C" fn abi_resource(state: *mut c_void, request: *mut Resource) -> i32 {
        if !valid(request) {
            return -1;
        }
        let vm = unsafe { &mut *state.cast::<Self>() };
        let op = unsafe { &mut *request };
        if vm.lost() || op.handle != 0 {
            return -1;
        }
        match op.op {
            0 if op.bytes == 0 && op.memory_type == 0 => {
                let Some(grant) = vm.accounts.grants.get(&op.id) else { return -1; };
                op.bytes = grant.bytes as u64;
                op.memory_type = grant.memory_types;
                0
            }
            1 => status(vm.import(op.id, op.bytes as Word, op.memory_type)
                .map(|handle| op.handle = handle)),
            _ => -1,
        }
    }

    unsafe extern "C" fn abi_create(state: *mut c_void, size: *mut u64, handle: *mut u32) -> i32 {
        if !valid(size) || !valid(handle) {
            return -1;
        }
        let vm = unsafe { &mut *state.cast::<Self>() };
        let requested = unsafe { *size } as Word;
        let allocation = vm.create(requested);
        if let Err(error) = allocation {
            let (idle, largest) = vm.context.idle_pages();
            nanami_runtime::println!(
                "[intel-graphics] BO allocation failed bytes={} error={} pages={:?} idle_pages={} largest_idle_pages={}",
                requested, error, vm.buffer_memory(), idle, largest
            );
        }
        status(allocation.map(|(id, bytes)| unsafe {
            *size = bytes as u64;
            *handle = id;
        }))
    }

    unsafe extern "C" fn abi_close(state: *mut c_void, handle: u32) -> i32 {
        status(unsafe { &mut *state.cast::<Self>() }.close(handle))
    }

    unsafe extern "C" fn abi_map(
        state: *mut c_void,
        handle: u32,
        offset: u64,
        bytes: u64,
    ) -> *mut u8 {
        let vm = unsafe { &mut *state.cast::<Self>() };
        unsafe { vm.map(handle, offset as Word, bytes as Word) }.unwrap_or(ptr::null_mut())
    }

    unsafe extern "C" fn abi_unmap(state: *mut c_void, pointer: *mut u8, bytes: u64) -> i32 {
        status(unsafe { &mut *state.cast::<Self>() }.unmap(pointer, bytes as Word))
    }

    fn apply_sync(&mut self, op: &mut SyncOp) -> Result<(), RequestError> {
        if op.reserved != 0 {
            return Err(RequestError::InvalidArgument);
        }
        let value = || match (op.timeline, op.value) {
            (0, v @ 0..=1) => Ok(Completion::Binary(v == 1)),
            (1, v) => Ok(Completion::Timeline(v)),
            _ => Err(RequestError::InvalidArgument),
        };
        match op.op {
            1 if op.handle == 0 => op.handle = self.create_sync(value()?)?,
            2 => self.destroy_sync(op.handle)?,
            3 => {
                (op.timeline, op.value) = match self.query_sync(op.handle)? {
                    Completion::Binary(v) => (0, v as u64),
                    Completion::Timeline(v) => (1, v),
                }
            }
            4 => self.set_sync(op.handle, value()?)?,
            _ => return Err(RequestError::InvalidArgument),
        }
        Ok(())
    }

    unsafe extern "C" fn abi_sync(state: *mut c_void, op: *mut SyncOp) -> i32 {
        if !valid(op) {
            return -1;
        }
        status(unsafe { &mut *state.cast::<Self>() }.apply_sync(unsafe { &mut *op }))
    }

    // Execution returns only after confirmed retirement or loss of the
    // VM. A live handle on a healthy VM therefore has no pending work.
    unsafe extern "C" fn abi_wait(state: *mut c_void, handle: u32) -> i32 {
        status(
            unsafe { &*state.cast::<Self>() }
                .context
                .buffer_bytes(handle)
                .map(drop),
        )
    }

    unsafe extern "C" fn abi_execute(state: *mut c_void, packet: *const Packet) -> i32 {
        if !valid(packet) {
            return -1;
        }
        let vm = unsafe { &mut *state.cast::<Self>() };
        let p = unsafe { &*packet };
        if p.reserved != 0 {
            return -1;
        }
        let Ok(objects) = (unsafe { array(p.objects, p.object_count, vm.limit) }) else {
            return -1;
        };
        let Ok(points) = (unsafe { array(p.points, p.point_count, vm.limit.saturating_mul(2)) })
        else {
            return -1;
        };
        match vm.execute(&ExecBuffer {
            context: p.context,
            flags: p.flags,
            batch_start: p.batch_start,
            batch_length: p.batch_length,
            objects,
            points,
        }) {
            Ok(Outcome::Complete) => 0,
            Ok(Outcome::Blocked) => 1,
            Err(error) => status(Err(error)),
        }
    }
}
