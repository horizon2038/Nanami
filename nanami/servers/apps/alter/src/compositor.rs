//! Dedicated native Vulkan client spawned by Honoka. Its renderer is a
//! private Linux graphics session. No window or display resources are opened.
use super::{connect_timer_service, AlterClient};
use core::{ffi::c_void, sync::atomic::Ordering};
use nanami_client::{
    gfx::honoka::{composition as wire, HONOKA_REQUEST_ATTACH_COMPOSITOR},
    registry, timer,
    uapi::alter::venus,
};
use nanami_runtime::{self as rt, ipc, RequestError, Word};

const HONOKA: Word = 33;
const SEND: Word = 34;

#[repr(C)]
struct Plane {
    address: Word,
    bytes: Word,
    pitch: Word,
}

type Callback = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32;
extern "C" {
    fn nn_venus_run(
        connection: *mut c_void,
        resource: u32,
        bytes: u64,
        callback: Callback,
        data: *mut c_void,
    ) -> i32;
    fn nn_venus_compositor_device(device: *mut c_void) -> u64;
    fn nn_venus_with_compositor(device: *mut c_void, paint: Callback, data: *mut c_void) -> i32;
    fn nn_venus_blend(
        compositor: *mut c_void,
        destination: Plane,
        source: Plane,
        width: u32,
        height: u32,
        alpha: u8,
    ) -> i32;
}

pub(super) fn run(launcher: &AlterClient, pid: Word) -> Result<(), RequestError> {
    let mut timer = connect_timer_service().ok_or(RequestError::Transport)?;
    let control = nanami_venus::Launcher {
        port: launcher.port,
        shm: launcher.shm,
        shm_size: launcher.shm_size,
    };
    unsafe {
        nanami_venus::with_worker(&control, pid, timer, 30_000, |connection, resource| {
            nn_venus_run(
                connection,
                resource,
                wire::BYTES as u64,
                setup,
                (&raw mut timer).cast(),
            )
        })?;
    }
    Ok(())
}

unsafe extern "C" fn setup(device: *mut c_void, timer: *mut c_void) -> i32 {
    let id = nn_venus_compositor_device(device);
    rt::println!(
        "[honoka.venus] Vulkan type={} vendor={:#x}",
        id >> 32,
        id as u32
    );
    nn_venus_with_compositor(device, serve, timer)
}

unsafe extern "C" fn serve(compositor: *mut c_void, timer: *mut c_void) -> i32 {
    match attach(compositor, *timer.cast::<Word>()) {
        Ok(()) => 0,
        Err(error) => {
            rt::println!("[honoka.venus] service failed {}", error);
            90
        }
    }
}

fn attach(compositor: *mut c_void, timer: Word) -> Result<(), RequestError> {
    let owner = registry::connect_honoka_service_with_pid(HONOKA)?;
    rt::request_notification_port_create(
        wire::REQUEST_SLOT,
        timer::TIMER_NOTIFICATION_IDENTIFIER_BIT,
    )?;
    rt::request_notification_port_copy(owner, wire::COMPLETE_SLOT, SEND, wire::EVENT)?;
    let (status, address, size) = rt::call_service_port(
        ipc::process_slot_descriptor(HONOKA),
        HONOKA_REQUEST_ATTACH_COMPOSITOR,
        wire::VERSION,
        0,
        0,
        0,
        2,
    )?;
    if status != rt::OS_RESPONSE_OK
        || address == 0
        || address % 64 != 0
        || size != wire::BYTES
        || address.checked_add(size).is_none()
    {
        return Err(RequestError::Protocol);
    }
    let result = unsafe { process(compositor, timer, owner, address) };
    let release = rt::request_mapping_release(address, size);
    result?;
    release
}

fn alarm(timer: Word, slot: Word, seconds: Word) -> Result<(), RequestError> {
    let (now, hz) = timer::timer_service_monotonic_ticks(timer)?;
    let deadline = now
        .checked_add(hz.saturating_mul(seconds))
        .ok_or(RequestError::Protocol)?;
    timer::timer_service_set_alarm_ticks(timer, slot, Some(deadline))
}

// After attachment use separate deadlines for live submissions and the
// low-frequency owner liveness check. Never expire the session while idle.
unsafe fn process(
    compositor: *mut c_void,
    timer: Word,
    owner: Word,
    base: Word,
) -> Result<(), RequestError> {
    let header = &*(base as *const wire::Header);
    let mut last = 0u64;
    let result = loop {
        timer::timer_service_set_alarm_ticks(timer, venus::NOTIFICATION_SLOT, None)?;
        if header.stop.load(Ordering::Acquire) != 0 {
            break Ok(());
        }
        let request = header.request.load(Ordering::Acquire);
        if request == last {
            alarm(timer, wire::REQUEST_SLOT, 30)?;
            let badge = ipc::notification_wait(ipc::process_slot_descriptor(wire::REQUEST_SLOT))?;
            if badge & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0
                && !rt::request_process_alive(owner)?
            {
                break Ok(());
            }
            continue;
        }
        let count = header.count.load(Ordering::Relaxed);
        let alpha = header.opacity.load(Ordering::Relaxed);
        if last.checked_add(1) != Some(request)
            || count == 0
            || count > wire::PIXELS as u64
            || alpha > 255
        {
            break Err(RequestError::Protocol);
        }
        alarm(timer, venus::NOTIFICATION_SLOT, 5)?;
        let plane = |offset| Plane {
            address: base + wire::HEADER_BYTES + offset,
            pitch: count as Word * 4,
            bytes: count as Word * 4,
        };
        let status = nn_venus_blend(
            compositor,
            plane(0),
            plane(wire::PIXELS * 4),
            count as u32,
            1,
            alpha as u8,
        );
        header.failed.store((status != 0) as u64, Ordering::Relaxed);
        header.complete.store(request, Ordering::Release);
        ipc::notification_notify(ipc::process_slot_descriptor(SEND))?;
        if status != 0 {
            break Err(RequestError::Protocol);
        }
        last = request;
    };
    let _ = timer::timer_service_set_alarm_ticks(timer, wire::REQUEST_SLOT, None);
    alarm(timer, venus::NOTIFICATION_SLOT, 5)?;
    result
}
