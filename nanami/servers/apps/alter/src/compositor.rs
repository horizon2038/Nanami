//! Dedicated native Vulkan client spawned by Honoka. Select either the
//! GPU service or a private Linux session. No window or display is opened.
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

type Callback = unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32;
extern "C" {
    fn nn_venus_run(
        connection: *mut c_void,
        resource: u32,
        bytes: u64,
        callback: Callback,
        data: *mut c_void,
    ) -> i32;
    fn nn_venus_device_info(device: *mut c_void) -> *const nanami_venus::device::DeviceInfo;
    fn nn_venus_with_compositor(device: *mut c_void, paint: Callback, data: *mut c_void) -> i32;
    fn nn_venus_compositor_page(compositor: *mut c_void, index: Word, offset: Word) -> *mut u8;
    fn nn_venus_blend_mapped(
        compositor: *mut c_void,
        layers: u32,
        pixels: u32,
        alpha: u32,
        stamps: *mut u64,
    ) -> i32;
}

struct Setup<'a> {
    timer: Word,
    driver: Option<&'a nanami_venus::DriverSession>,
    info: nanami_venus::device::DeviceInfo,
}

unsafe fn serve_device(connection: *mut c_void, resource: u32, mut options: Setup<'_>) -> i32 {
    nn_venus_run(
        connection,
        resource,
        wire::BYTES as u64,
        setup,
        (&raw mut options).cast(),
    )
}

pub(super) fn run_driver() -> Result<(), RequestError> {
    let timer = connect_timer_service().ok_or(RequestError::Transport)?;
    unsafe {
        nanami_venus::with_driver(
            super::SLOT_ALTER_SERVICE,
            timer,
            |connection, resource, driver| {
                serve_device(
                    connection,
                    resource,
                    Setup {
                        timer,
                        driver: Some(driver),
                        info: Default::default(),
                    },
                )
            },
        )?;
    }
    Ok(())
}

pub(super) fn run(launcher: &AlterClient, pid: Word) -> Result<(), RequestError> {
    let timer = connect_timer_service().ok_or(RequestError::Transport)?;
    let control = nanami_venus::Launcher {
        port: launcher.port,
        shm: launcher.shm,
        shm_size: launcher.shm_size,
    };
    unsafe {
        nanami_venus::with_worker(&control, pid, timer, 30_000, |connection, resource| {
            serve_device(
                connection,
                resource,
                Setup {
                    timer,
                    driver: None,
                    info: Default::default(),
                },
            )
        })?;
    }
    Ok(())
}

unsafe extern "C" fn setup(device: *mut c_void, options: *mut c_void) -> i32 {
    let Some(info) = nn_venus_device_info(device).as_ref() else {
        return 1;
    };
    (*options.cast::<Setup<'_>>()).info = *info;
    nn_venus_with_compositor(device, serve, options)
}

unsafe extern "C" fn serve(compositor: *mut c_void, options: *mut c_void) -> i32 {
    match attach(compositor, &*options.cast::<Setup<'_>>()) {
        Ok(()) => 0,
        Err(error) => {
            rt::println!("[honoka.venus] service failed {}", error);
            90
        }
    }
}

fn attach(compositor: *mut c_void, options: &Setup<'_>) -> Result<(), RequestError> {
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
        || size != wire::PAGE
        || address.checked_add(size).is_none()
    {
        return Err(RequestError::Protocol);
    }
    let result = unsafe {
        (&*(address as *const wire::Mailbox)).publish_renderer(options.info);
        register(compositor, owner, address, options.driver).and_then(|()| {
            process(
                compositor,
                options.timer,
                owner,
                address,
                options.driver.is_none(),
            )
        })
    };
    let release = rt::request_mapping_release(address, size);
    result?;
    release
}

// Linux workers share Alpha RAM aliases. GPU consumers import directly
// from the driver after the producer has authenticated the named peer.
unsafe fn register(
    compositor: *mut c_void,
    owner: Word,
    base: Word,
    driver: Option<&nanami_venus::DriverSession>,
) -> Result<(), RequestError> {
    let (count, handle) = if let Some(driver) = driver {
        if nn_venus_compositor_page(compositor, wire::PAGES - 1, wire::PIXEL_OFFSET).is_null() {
            return Err(RequestError::Protocol);
        }
        (wire::PAGES, driver.grant(owner, wire::BYTES)?)
    } else {
        let mailbox = &*(base as *const wire::Mailbox);
        let mut count = 0;
        for (index, slot) in mailbox.aliases.iter().enumerate() {
            let local = nn_venus_compositor_page(compositor, index, wire::PIXEL_OFFSET) as Word;
            match rt::request_mapping_share(owner, local, wire::PAGE) {
                Ok(alias) => slot.store(alias as u64, Ordering::Release),
                Err(error) => {
                    rt::println!("[honoka.venus] staging page={} failed {}", index, error);
                    break;
                }
            }
            count += 1;
        }
        (count, 0)
    };
    let (status, pages, _) = rt::call_service_port(
        ipc::process_slot_descriptor(HONOKA),
        HONOKA_REQUEST_ATTACH_COMPOSITOR,
        wire::VERSION,
        wire::REGISTER,
        count,
        handle,
        5,
    )?;
    if status != rt::OS_RESPONSE_OK || count != wire::PAGES || pages != count {
        return Err(RequestError::Protocol);
    }
    Ok(())
}

fn alarm(
    clock: &mut timer::MonotonicReader,
    timer: Word,
    slot: Word,
    seconds: Word,
) -> Result<(), RequestError> {
    let (now, hz) = clock.sample(timer)?;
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
    worker: bool,
) -> Result<(), RequestError> {
    let header = &*(base as *const wire::Header);
    let mut last = 0u64;
    let mut samples = 0;
    let mut totals = [0u64; 3];
    let profile = option_env!("NANAMI_HONOKA_VULKAN_PROFILE") == Some("1");
    let mut clock = timer::MonotonicReader::new();
    // The owner check is independent of queue work. Keep it armed across
    // requests. Cancel a submission deadline only on the transition to idle.
    alarm(&mut clock, timer, wire::REQUEST_SLOT, 30)?;
    let mut submitting = worker;
    let result = loop {
        if header.stop.load(Ordering::Acquire) != 0 {
            break Ok(());
        }
        let request = header.request.load(Ordering::Acquire);
        if request == last {
            if submitting {
                timer::timer_service_set_alarm_ticks(timer, venus::NOTIFICATION_SLOT, None)?;
                submitting = false;
            }
            let badge = ipc::notification_wait(ipc::process_slot_descriptor(wire::REQUEST_SLOT))?;
            if badge & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0 {
                if !rt::request_process_alive(owner)? {
                    break Ok(());
                }
                alarm(&mut clock, timer, wire::REQUEST_SLOT, 30)?;
            }
            continue;
        }
        let count = header.count.load(Ordering::Relaxed);
        let alpha = header.opacity.load(Ordering::Relaxed);
        let layers = header.layers.load(Ordering::Relaxed);
        if last.checked_add(1) != Some(request)
            || count == 0
            || !(1..=wire::MAX_LAYERS as u64).contains(&layers)
            || count > wire::capacity(layers as Word) as u64
            || alpha >> (layers * 8) != 0
        {
            break Err(RequestError::Protocol);
        }
        // A direct session uses this slot for its own bounded ring waits.
        if worker {
            alarm(&mut clock, timer, venus::NOTIFICATION_SLOT, 5)?;
            submitting = true;
        }
        let mut stamps = [0; 4];
        let status = nn_venus_blend_mapped(
            compositor,
            layers as u32,
            count as u32,
            alpha as u32,
            if profile {
                stamps.as_mut_ptr()
            } else {
                core::ptr::null_mut()
            },
        );
        if status == 0 && profile && stamps[0] != 0 && stamps.is_sorted() {
            for (total, pair) in totals.iter_mut().zip(stamps.windows(2)) {
                *total += pair[1] - pair[0];
            }
            samples += 1;
            if samples == 64 {
                rt::println!(
                    "[honoka.venus] seq={} mean-ns header={} submit-wait={} finish={}",
                    request,
                    totals[0] / 64,
                    totals[1] / 64,
                    totals[2] / 64
                );
                samples = 0;
                totals.fill(0);
            }
        }
        header.failed.store((status != 0) as u64, Ordering::Relaxed);
        header.complete.store(request, Ordering::Release);
        ipc::notification_notify(ipc::process_slot_descriptor(SEND))?;
        if status != 0 {
            break Err(RequestError::Protocol);
        }
        last = request;
    };
    let _ = timer::timer_service_set_alarm_ticks(timer, wire::REQUEST_SLOT, None);
    if worker {
        alarm(&mut clock, timer, venus::NOTIFICATION_SLOT, 5)?;
    }
    result
}
