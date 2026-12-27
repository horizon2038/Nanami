//! Native launcher-side Venus client. Vulkan objects, encoding and decoding
//! run in this process. Select a GPU service or a Linux renderer worker.
#![no_std]

pub use nanami_client::uapi::gpu::renderer as device;
mod driver;
mod surface;
pub use driver::{with_driver, with_service, DriverSession};
pub mod probe;
use nanami_client::gpu::venus as service;
pub mod webgpu;

pub use self::surface::Surface;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use nanami_client::{
    gpu::{
        channel,
        transport::{Sender, Submission},
    },
    timer,
    uapi::alter::venus as wire,
};
use nanami_runtime::{self as rt, ipc, RequestError, Word};

/// Launch control mapping already consumed by SPAWN_LINUX.
pub struct Launcher {
    pub port: Word,
    pub shm: Word,
    pub shm_size: Word,
}

struct Venus<'a, 'b> {
    connection: &'a mut Connection<'b>,
    sender: Sender<'a>,
    extensions: [u32; wire::EXTENSION_WORDS],
}

#[derive(Clone, Copy)]
enum Route {
    Worker(Word),
    Driver(Word),
}

struct Connection<'a> {
    launcher: &'a Launcher,
    route: Route,
    token: Word,
    profile: driver::Profile,
    timer: Word,
    clock: timer::MonotonicReader,
    reply: &'a [AtomicU32],
    pages: [Word; wire::MAX_EXPORT_PAGES],
    surface: &'a mut Option<Surface>,
}

fn request(
    launcher: &Launcher,
    pid: Word,
    op: Word,
    bytes: Word,
    token: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, a, b) =
        rt::call_service_port(launcher.port, wire::REQUEST, pid, op, bytes, token, 5)?;
    if status != rt::OS_RESPONSE_OK {
        rt::println!("[native.venus] op={:#x} status={} errno={}", op, status, a);
        return Err(RequestError::Status(status));
    }
    Ok((a, b))
}

fn worker_status(launcher: &Launcher, pid: Word) -> Result<Option<Word>, RequestError> {
    match rt::call_service_port(
        launcher.port,
        nanami_client::uapi::alter::ALTER_REQUEST_STATUS,
        pid,
        0,
        0,
        0,
        2,
    )? {
        (rt::OS_RESPONSE_OK, 0, _) => Ok(None),
        (rt::OS_RESPONSE_OK, 1, code) => Ok(Some(code)),
        _ => Err(RequestError::Protocol),
    }
}

fn wake() -> Result<(), RequestError> {
    let badge = ipc::notification_wait(ipc::process_slot_descriptor(wire::NOTIFICATION_SLOT))?;
    if badge & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0 || badge & wire::EVENT == 0 {
        return Err(RequestError::Transport);
    }
    Ok(())
}

impl Connection<'_> {
    fn control(&mut self, commands: &[u32]) -> Result<(), RequestError> {
        let bytes = core::mem::size_of_val(commands);
        if bytes == 0
            || bytes > wire::MAX_CONTROL
            || bytes + wire::CONTROL_OFFSET > self.launcher.shm_size
        {
            return Err(RequestError::InvalidArgument);
        }
        if let Route::Driver(handle) = self.route {
            let dst = (self.launcher.shm + service::CONTROL) as *const AtomicU32;
            for (i, &word) in commands.iter().enumerate() {
                unsafe { &*dst.add(i) }.store(word, Ordering::Relaxed);
            }
            self.token = self.token.checked_add(1).ok_or(RequestError::Protocol)?;
            return driver::call(self.launcher.port, service::SUBMIT, handle, 0, bytes).map(|_| ());
        }
        // This launcher's argument block has already been consumed.
        let base = self.launcher.shm;
        unsafe {
            core::ptr::copy_nonoverlapping(
                commands.as_ptr(),
                (base + wire::CONTROL_OFFSET) as *mut u32,
                commands.len(),
            );
        }
        self.submit(wire::SUBMIT, bytes)
    }

    fn submit(&mut self, operation: Word, bytes: Word) -> Result<(), RequestError> {
        let Route::Worker(pid) = self.route else {
            return Err(RequestError::Unsupported);
        };
        self.token = self.token.checked_add(1).ok_or(RequestError::Protocol)?;
        let status = unsafe { &*(self.launcher.shm as *const AtomicU64) };
        status.store(0, Ordering::Release);
        request(self.launcher, pid, operation, bytes, self.token)?;
        loop {
            wake()?;
            let done = status.load(Ordering::Acquire);
            if done == 0 {
                if worker_status(self.launcher, pid)?.is_some() {
                    return Err(RequestError::Transport);
                }
                continue;
            }
            if done != (self.token as u64) << 1 {
                return Err(RequestError::Protocol);
            }
            return Ok(());
        }
    }
}

impl Connection<'_> {
    fn export(&mut self, id: u64, bytes: Word) -> Result<(), RequestError> {
        let count = bytes / wire::PAGE;
        if id == 0
            || count == 0
            || count > self.pages.len()
            || bytes % wire::PAGE != 0
            || self.pages[0] != 0
            || wire::CONTROL_OFFSET + count * 8 > self.launcher.shm_size
        {
            return Err(RequestError::Protocol);
        }
        let offset = match self.route {
            Route::Driver(handle) => {
                driver::call(
                    self.launcher.port,
                    service::EXPORT,
                    handle,
                    id as Word,
                    bytes,
                )?;
                service::CONTROL
            }
            Route::Worker(_) => {
                let base = (self.launcher.shm + wire::CONTROL_OFFSET) as *const AtomicU64;
                unsafe { &*base }.store(id, Ordering::Release);
                self.submit(wire::EXPORT, bytes)?;
                wire::CONTROL_OFFSET
            }
        };
        let base = (self.launcher.shm + offset) as *const AtomicU64;
        for (i, slot) in self.pages[..count].iter_mut().enumerate() {
            let address = unsafe { &*base.add(i) }.load(Ordering::Relaxed) as Word;
            if address == 0 || address % wire::PAGE != 0 {
                return Err(RequestError::Protocol);
            }
            *slot = address;
        }
        Ok(())
    }
}

#[no_mangle]
extern "C" fn nn_venus_window(c: &mut Venus<'_, '_>, width: Word, height: Word) -> i32 {
    if c.connection.surface.is_none() {
        match Surface::open(width, height, b"Nanami Vulkan") {
            Ok(window) => *c.connection.surface = Some(window),
            Err(_) => return -1,
        }
    }
    0
}

#[no_mangle]
extern "C" fn nn_venus_present(c: &mut Venus<'_, '_>, width: Word, height: Word) -> i32 {
    let Some(window) = c.connection.surface.as_mut() else {
        return -1;
    };
    match window.present(&c.connection.pages, width, height) {
        Ok(()) => 0,
        Err(e) => {
            rt::println!("[native.venus] present failed={}", e);
            -1
        }
    }
}

// Host-coherent Vulkan memory can be scattered. Retain only the page
// aliases issued by the supervisor for this allocation.
#[no_mangle]
extern "C" fn nn_venus_map(c: &mut Venus<'_, '_>, id: u64, bytes: Word) -> i32 {
    match c.connection.export(id, bytes) {
        Ok(()) => 0,
        Err(_) => -1,
    }
}

#[no_mangle]
extern "C" fn nn_venus_page(c: &Venus<'_, '_>, index: Word) -> *mut u32 {
    c.connection.pages.get(index).copied().unwrap_or(0) as *mut u32
}

#[no_mangle]
extern "C" fn nn_venus_clock_ns(c: &mut Venus<'_, '_>) -> u64 {
    match c.connection.clock.sample(c.connection.timer) {
        Ok((ticks, hz)) if hz != 0 => ((ticks as u128 * 1_000_000_000) / hz as u128) as u64,
        _ => 0,
    }
}

// These C entry points are called synchronously by the trusted linked codec.
// Buffers are its aligned local command and reply arrays.
#[no_mangle]
unsafe extern "C" fn nn_venus_control(c: &mut Venus<'_, '_>, data: *const u32, bytes: Word) -> i32 {
    if bytes > wire::MAX_CONTROL || bytes & 3 != 0 {
        return -1;
    }
    match c
        .connection
        .control(core::slice::from_raw_parts(data, bytes / 4))
    {
        Ok(()) => 0,
        Err(e) => {
            rt::println!(
                "[native.venus] context token={} failed={}",
                c.connection.token,
                e
            );
            -1
        }
    }
}

#[no_mangle]
extern "C" fn nn_venus_protocol_extension(c: &Venus<'_, '_>, number: u32) -> i32 {
    i32::from(
        number != 0
            && c.extensions
                .get(number as usize / 32)
                .is_some_and(|word| word & (1 << (number % 32)) != 0),
    )
}

#[no_mangle]
extern "C" fn nn_venus_ring_bytes() -> Word {
    wire::RING_BYTES
}

/// No in-flight ring work may still read the previous stream. The next
/// ring publish releases these stores to the renderer in the same domain.
#[no_mangle]
unsafe extern "C" fn nn_venus_indirect(
    c: &mut Venus<'_, '_>,
    data: *const u32,
    bytes: Word,
    reply: Word,
    offset: &mut Word,
) -> i32 {
    let Some(start) = wire::indirect_offset(reply, bytes) else {
        return -1;
    };
    if c.sender.retired() != Ok(true) {
        return -1;
    }
    let dst = &c.connection.reply[start / 4..(start + bytes) / 4];
    for (word, value) in dst.iter().zip(core::slice::from_raw_parts(data, bytes / 4)) {
        word.store(*value, Ordering::Relaxed);
    }
    *offset = start;
    0
}

#[no_mangle]
unsafe extern "C" fn nn_venus_publish(
    c: &mut Venus<'_, '_>,
    data: *const u32,
    bytes: Word,
    seq: &mut u32,
) -> i32 {
    if bytes > wire::RING_BYTES || bytes & 3 != 0 {
        return -1;
    }
    let profile = driver::Profile::enabled() && matches!(c.connection.route, Route::Driver(_));
    let start = if profile { nn_venus_clock_ns(c) } else { 0 };
    match c
        .sender
        .submit(core::slice::from_raw_parts(data, bytes / 4))
    {
        Ok(Submission::Published { notify }) => {
            if profile {
                c.connection.profile.begin(start, notify, notify);
            }
            *seq = c.sender.sequence();
            // ring_action in the companion freestanding client.
            match c.connection.route {
                Route::Worker(_) => 0,
                Route::Driver(_) if notify => 1,
                Route::Driver(_) => 2,
            }
        }
        _ => -1,
    }
}

#[no_mangle]
unsafe extern "C" fn nn_venus_read(
    c: &mut Venus<'_, '_>,
    seq: u32,
    dst: *mut u32,
    bytes: Word,
) -> i32 {
    if let Route::Driver(handle) = c.connection.route {
        let submitted = if driver::Profile::enabled() {
            nn_venus_clock_ns(c)
        } else {
            0
        };
        let parks = match driver::wait(&c.sender, &mut c.connection.clock, c.connection.timer) {
            Ok(parks) => parks,
            Err(error) => {
                rt::println!("[native.venus] ring wait failed {}", error);
                return -1;
            }
        };
        if driver::Profile::enabled() {
            let finished = nn_venus_clock_ns(c);
            c.connection
                .profile
                .record(handle, submitted, finished, parks);
        }
    }
    if bytes > wire::PAGE
        || bytes & 3 != 0
        || c.sender.sequence() != seq
        || c.sender.retired() != Ok(true)
    {
        return -1;
    }
    for (i, word) in c.connection.reply[..bytes / 4].iter().enumerate() {
        dst.add(i).write(word.load(Ordering::Relaxed));
    }
    0
}

fn run(
    launcher: &Launcher,
    route: Route,
    ring: Word,
    reply: Word,
    timer: Word,
    surface: &mut Option<Surface>,
    invoke: impl FnOnce(&mut Connection<'_>, Word) -> Result<(), RequestError>,
) -> Result<(), RequestError> {
    if ring == 0 || reply == 0 || ring == reply || (ring | reply | launcher.shm) & 4095 != 0 {
        return Err(RequestError::Protocol);
    }
    // ATTACH granted two separate aliases to the same sealed resource.
    // No other producer is authorized. They stay mapped until run returns.
    let words =
        |base, bytes| unsafe { core::slice::from_raw_parts(base as *const AtomicU32, bytes / 4) };
    let mut connection = Connection {
        timer,
        launcher,
        route,
        token: 0,
        profile: driver::Profile::default(),
        clock: timer::MonotonicReader::new(),
        reply: words(reply, wire::PAGE),
        pages: [0; wire::MAX_EXPORT_PAGES],
        surface,
    };
    let result = invoke(&mut connection, ring);
    // The device owner revokes a driver session's exact borrowed pages.
    if matches!(route, Route::Driver(_)) {
        return result;
    }
    let mut release_error = None;
    for &address in connection.pages.iter().take_while(|&&a| a != 0) {
        if let Err(error) = rt::request_mapping_release(address, wire::PAGE) {
            release_error = Some(error);
        }
    }
    if let Some(error) = release_error {
        return Err(error);
    }
    result
}

struct Deadline(Word);
impl Drop for Deadline {
    fn drop(&mut self) {
        let _ = timer::timer_service_set_alarm_ticks(self.0, wire::NOTIFICATION_SLOT, None);
    }
}

/// Run one native client against a freshly launched ABI 3 worker. The
/// caller owns process teardown. A successful call returns after exit 0
/// and transfers any remaining application window to the caller.
///
/// # Safety
/// The launcher must describe the exclusively owned, live control mapping
/// from the Alter service at `port`. Reserve slots 27 and 31 in this process.
/// Pass the opaque connection only to the synchronous linked client, once.
/// The callback must never retain the pointer, mappings or Vulkan handles.
pub unsafe fn with_worker(
    launcher: &Launcher,
    pid: Word,
    timer: Word,
    timeout_ms: Word,
    mut invoke: impl FnMut(*mut core::ffi::c_void, u32) -> i32,
) -> Result<Option<Surface>, RequestError> {
    with_graphics_worker(
        launcher,
        pid,
        timer,
        timeout_ms,
        wire::ATTACH,
        |connection, ring| {
            let words = core::slice::from_raw_parts(
                ring as *const AtomicU32,
                (channel::DATA + wire::RING_BYTES) / 4,
            );
            let mut venus = Venus {
                connection,
                sender: Sender::attach(words)?,
                extensions: core::array::from_fn(|i| {
                    let ptr = (launcher.shm + wire::CONTROL_OFFSET + i * 4) as *const AtomicU32;
                    (&*ptr).load(Ordering::Acquire)
                }),
            };
            let stage = invoke((&raw mut venus).cast(), wire::RESOURCE);
            if stage != 0 {
                rt::println!(
                    "[native.venus] codec stage={} token={} tail={}",
                    stage,
                    venus.connection.token,
                    venus.sender.sequence()
                );
                return Err(RequestError::Protocol);
            }
            Ok(())
        },
    )
}

unsafe fn with_graphics_worker(
    launcher: &Launcher,
    pid: Word,
    timer: Word,
    timeout_ms: Word,
    attach: Word,
    invoke: impl FnOnce(&mut Connection<'_>, Word) -> Result<(), RequestError>,
) -> Result<Option<Surface>, RequestError> {
    if launcher.shm == 0
        || launcher.shm & 7 != 0
        || launcher.shm_size < wire::CONTROL_OFFSET
        || launcher.shm.checked_add(launcher.shm_size).is_none()
        || timeout_ms == 0
        || pid == 0
    {
        return Err(RequestError::InvalidArgument);
    }
    let bytes = if attach == wire::ATTACH {
        wire::EXTENSION_BYTES
    } else {
        0
    };
    if bytes > launcher.shm_size - wire::CONTROL_OFFSET {
        return Err(RequestError::InvalidArgument);
    }
    let slot = wire::NOTIFICATION_SLOT;
    rt::request_notification_port_create(slot, timer::TIMER_NOTIFICATION_IDENTIFIER_BIT)?;
    let (now, hz) = timer::timer_service_monotonic_ticks(timer)?;
    let duration = Word::try_from((hz as u128 * timeout_ms as u128).div_ceil(1000))
        .map_err(|_| RequestError::InvalidArgument)?;
    let end = now.checked_add(duration).ok_or(RequestError::Protocol)?;
    timer::timer_service_set_alarm_ticks(timer, slot, Some(end))?;
    let _deadline = Deadline(timer);
    let (ring, reply) = loop {
        let pages = request(launcher, pid, attach, bytes, 0)?;
        if pages != (0, 0) {
            break pages;
        }
        wake()?;
    };
    let mut surface = None;
    let result = run(
        launcher,
        Route::Worker(pid),
        ring,
        reply,
        timer,
        &mut surface,
        invoke,
    );
    let release_command = rt::request_mapping_release(ring, wire::PAGE);
    let release_reply = rt::request_mapping_release(reply, wire::PAGE);
    let close = request(launcher, pid, wire::CLOSE, 0, 0);
    result?;
    release_command?;
    release_reply?;
    close?;
    // Keep the private deadline armed through worker teardown. Sleeping
    // here also lets a lower-priority renderer run on a single CPU.
    loop {
        wake()?;
        match worker_status(launcher, pid)? {
            None => continue,
            Some(0) => break,
            Some(_) => return Err(RequestError::Protocol),
        }
    }
    Ok(surface)
}
