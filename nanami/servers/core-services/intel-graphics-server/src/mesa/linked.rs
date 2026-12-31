//! Native ICD lifecycle, shared by the real engine and the negative
//! execution test. Only the selected backend may certify the results.
use crate::{
    exec::Engine,
    mesa::{
        abi::{Api, Physical},
        system::{Report, System},
        Resident,
    },
    TIMER_SLOT,
};
use core::{ffi::c_void, ptr, slice, str};
use nanami_client::timer::MonotonicReader;
use nanami_runtime::{RequestError, Word};

type Consumer = unsafe extern "C" fn(*mut c_void) -> i32;

pub fn render_budget() -> Result<Word, RequestError> {
    let capacity = nanami_runtime::request_dma_capacity()?;
    let bytes = crate::mesa::render_budget(capacity.heap_bytes, capacity.free_bytes)?;
    nanami_runtime::println!(
        "[intel-graphics] render memory bytes budget={} heap={} free={}",
        bytes, capacity.heap_bytes, capacity.free_bytes
    );
    Ok(bytes)
}

/// Both ICDs and their encoders use unique symbol prefixes. Keeping
/// these together prevents an ANV object from entering a HasVK callback.
/// The choice is made once from the private PCI and fuse inventory.
macro_rules! backends {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) $(-> $result:ty)?;)+) => {
        pub struct Functions {
            $(pub $name: unsafe extern "C" fn($($ty),*) $(-> $result)?,)+
        }
        mod anv {
            use super::*;
            extern "C" {
                $(#[link_name = concat!("anv_", stringify!($name))]
                fn $name($($arg: $ty),*) $(-> $result)?;)+
            }
            pub(super) static OPS: Functions = Functions { $($name,)+ };
        }
        mod hasvk {
            use super::*;
            extern "C" {
                $(#[link_name = concat!("hasvk_", stringify!($name))]
                fn $name($($arg: $ty),*) $(-> $result)?;)+
            }
            pub(super) static OPS: Functions = Functions { $($name,)+ };
        }
    };
}

backends! {
    fn nanami_intel_init(system: *const System) -> i32;
    fn nanami_intel_run(api: *const Api, physical: *const Physical, consumer: Consumer, arg: *mut c_void) -> i32;
    fn nanami_intel_probe(report: *mut c_void) -> i32;
    fn nanami_intel_step(api: *const Api, physical: *const Physical, state: *mut DeviceState,
                         consumer: Consumer, arg: *mut c_void) -> i32;
    fn nn_vkr_caps(dst: *mut u8, bytes: usize) -> usize;
    fn nn_vkr_create(id: u32, retire: extern "C" fn(u32, u32, u64)) -> *mut c_void;
    fn nn_vkr_destroy(context: *mut c_void);
    fn nn_vkr_attach(context: *mut c_void, resource: u32, data: *mut u8, bytes: usize) -> bool;
    fn nn_vkr_submit(context: *mut c_void, data: *const u32, bytes: usize) -> bool;
    fn nn_vkr_map(context: *mut c_void, blob: u64, bytes: usize,
                  release: unsafe extern "C" fn(*mut c_void, *mut u8, usize), cookie: *mut c_void) -> *mut u8;
    fn nn_vkr_detach(context: *mut c_void, id: u32) -> bool;
    fn nn_vkr_unmap(context: *mut c_void, blob: u64) -> bool;
    fn nn_vkr_share_types(context: *mut c_void, blob: u64) -> u32;
    fn nn_vkr_export_bo(context: *mut c_void, blob: u64, bytes: usize, memory_types: *mut u32) -> u32;
    fn nn_vkr_fence(context: *mut c_void, ring: u32, cookie: u64) -> bool;
    fn nn_vkr_defer(context: *mut c_void, ring: u32) -> u32;
    fn nn_vkr_poll(context: *mut c_void, take: bool, closing: bool) -> u64;
}

#[derive(Clone, Copy)]
pub struct Driver<'a> {
    pub ops: &'static Functions,
    physical: &'a Physical,
}

pub fn timer() -> Word {
    nanami_runtime::ipc::process_slot_descriptor(TIMER_SLOT)
}

extern "C" fn now_ns() -> u64 {
    // The private ICD never creates a second thread or reenters the clock.
    // Use the local hardware counter when available without an IPC per call.
    static mut CLOCK: MonotonicReader = MonotonicReader::new();
    let clock = unsafe { &mut *ptr::addr_of_mut!(CLOCK) };
    clock
        .sample(timer())
        .ok()
        .and_then(|(ticks, hz)| {
            let ns = (ticks as u128 * 1_000_000_000).checked_div(hz as u128)?;
            u64::try_from(ns).ok()
        })
        .unwrap_or(u64::MAX)
}

unsafe extern "C" fn write(p: *const u8, size: usize) {
    // The bytes are borrowed only for this diagnostic callback.
    if let Ok(text) = str::from_utf8(unsafe { slice::from_raw_parts(p, size) }) {
        nanami_runtime::print!("{}", text);
    }
}

extern "C" fn fatal(reason: isize) -> ! {
    nanami_runtime::println!(
        "[intel-graphics] fatal Mesa error {}; retaining DMA",
        reason
    );
    crate::retain_scanout()
}

/// Install the process-local allocator and timing callbacks once, before
/// either the draw probe or the first Venus renderer call can enter Mesa.
pub fn initialize(physical: &Physical) -> Result<Driver<'_>, RequestError> {
    let (name, ops) = match physical.generation {
        8 => ("HasVK", &hasvk::OPS),
        9 => ("ANV", &anv::OPS),
        _ => return Err(RequestError::Unsupported),
    };
    let system = System::new(now_ns, write, fatal, None);
    // SAFETY: the linked runtime copies this fixed callback table.
    if unsafe { (ops.nanami_intel_init)(&system) } != 0 {
        return Err(RequestError::Protocol);
    }
    nanami_runtime::println!("[intel-graphics] Mesa {} Gen{}", name, physical.generation);
    Ok(Driver { ops, physical })
}

pub fn check(
    vm: &mut Resident<impl Engine>,
    driver: Driver<'_>,
) -> Result<(i32, Report, Option<u64>), RequestError> {
    let mut report = Report::default();
    let start = now_ns();
    // SAFETY: fixed linked producer. No untrusted addresses or callbacks.
    // The probe creates and destroys its own objects under this borrow.
    let result = unsafe {
        vm.with_api(|api| {
            (driver.ops.nanami_intel_run)(
                api,
                driver.physical,
                driver.ops.nanami_intel_probe,
                ptr::from_mut(&mut report).cast(),
            )
        })
    };
    let end = now_ns();
    Ok((
        result,
        report,
        end.checked_sub(start).filter(|_| end != u64::MAX),
    ))
}

/// A Venus context keeps its device and handles across service calls.
/// Only the fixed-size device state crosses the C boundary.
#[derive(Default)]
pub struct Session {
    device: DeviceState,
    client: crate::mesa::Client,
}

#[derive(Default)]
#[repr(C)]
pub struct DeviceState {
    context: u32,
    lost: i32,
}



impl Session {
    pub fn usage(&self, vm: &Resident<impl Engine>) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        if self.device.lost != 0 { return None; }
        vm.usage(&self.client)
    }

    pub fn aborted(&self) -> bool {
        self.client.aborted()
    }

    pub fn idle(&self) -> bool {
        self.device.context == 0 && (self.device.lost == 0 || self.aborted()) && self.client.drained()
    }

    pub fn pin(
        &mut self, vm: &mut Resident<impl Engine>, address: Word, bytes: Word,
    ) -> Result<crate::exec::Mapping, RequestError> {
        vm.with_client(&mut self.client, |vm| vm.pin(address, bytes))?
    }

    pub fn access<E: Engine, T>(
        &mut self, vm: &mut Resident<E>, run: impl FnOnce(&mut Resident<E>) -> Result<T, RequestError>,
    ) -> Result<T, RequestError> {
        vm.with_client(&mut self.client, run)?
    }

    pub fn call<T, F: FnOnce() -> T>(
        &mut self,
        vm: &mut Resident<impl Engine>,
        driver: Driver<'_>,
        f: F,
    ) -> Result<T, RequestError> {
        if self.aborted() {
            return Err(RequestError::Transport);
        }
        self.step(vm, driver, f, false)
    }

    /// Only unmap and destroy may enter an aborted ICD. It keeps its lost
    /// flag, so no new allocations or GPU work can be issued by the ICD.
    pub fn cleanup<T>(
        &mut self, vm: &mut Resident<impl Engine>, driver: Driver<'_>, f: impl FnOnce() -> T,
    ) -> Result<T, RequestError> {
        self.step(vm, driver, f, self.aborted())
    }

    fn step<T, F: FnOnce() -> T>(
        &mut self, vm: &mut Resident<impl Engine>, driver: Driver<'_>, f: F, cleanup: bool,
    ) -> Result<T, RequestError> {
        // Revoking peer views is safe on loss. Re-entering the ICD to
        // read or free potentially live DMA is not.
        if vm.lost() {
            return Err(RequestError::Transport);
        }
        struct Call<F, T> {
            invoke: Option<F>,
            result: Option<T>,
        }
        unsafe extern "C" fn invoke<T, F: FnOnce() -> T>(arg: *mut c_void) -> i32 {
            let call = unsafe { &mut *arg.cast::<Call<F, T>>() };
            let Some(f) = call.invoke.take() else {
                return -1;
            };
            call.result = Some(f());
            0
        }
        let mut call = Call {
            invoke: Some(f),
            result: None,
        };
        // SAFETY: the linked producer executes the callback synchronously.
        // Its argument and session are independent of the borrowed VM.
        let status = vm.with_client(&mut self.client, |vm| unsafe {
            vm.with_api(|api| {
                (driver.ops.nanami_intel_step)(
                    api,
                    driver.physical,
                    &mut self.device,
                    invoke::<T, F>,
                    ptr::from_mut(&mut call).cast(),
                )
            })
        })?;
        // nanami_intel_step returns -3 even after a successful teardown
        // callback in an already lost session. Require the actual result.
        if status != 0 && !(cleanup && status == -3) {
            return Err(RequestError::Transport);
        }
        call.result.ok_or(RequestError::Protocol)
    }
}
