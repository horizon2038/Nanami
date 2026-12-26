//! Native launcher-side Venus client. Vulkan objects, encoding and decoding
//! run in this process. Only virglrenderer and its ICD use the Linux ABI.
mod surface;

use self::surface::Surface;
use super::{connect_timer_service, AlterClient};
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

#[repr(C)]
struct Report {
    version: u32,
    api: u32,
    vendor: u32,
    device: u32,
    kind: u32,
    name: [u8; 256],
    samples: u32,
    single_ns: u64,
    batched_ns: u64,
    family: u32,
    verified: u32,
    map_ns: u64,
    submit_ns: u64,
    frames: u32,
    checked: u32,
    render_ns: u64,
    presented: u32,
    images: u32,
    present_ns: u64,
}

extern "C" {
    fn nn_venus_probe(
        connection: *mut core::ffi::c_void,
        resource: u32,
        report: *mut Report,
    ) -> i32;
}

struct Connection<'a> {
    launcher: &'a AlterClient,
    pid: Word,
    token: Word,
    timer: Word,
    sender: Sender<'a>,
    reply: &'a [AtomicU32],
    pages: [Word; wire::MAX_EXPORT_PAGES],
    surface: &'a mut Option<Surface>,
}

fn request(
    launcher: &AlterClient,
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

fn worker_status(launcher: &AlterClient, pid: Word) -> Result<Option<Word>, RequestError> {
    match rt::call_service_port(launcher.port, super::ALTER_REQUEST_STATUS, pid, 0, 0, 0, 2)? {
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
        self.token = self.token.checked_add(1).ok_or(RequestError::Protocol)?;
        let status = unsafe { &*(self.launcher.shm as *const AtomicU64) };
        status.store(0, Ordering::Release);
        request(self.launcher, self.pid, operation, bytes, self.token)?;
        loop {
            wake()?;
            let done = status.load(Ordering::Acquire);
            if done == 0 {
                if worker_status(self.launcher, self.pid)?.is_some() {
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

#[no_mangle]
extern "C" fn nn_venus_window(c: &mut Connection<'_>, width: Word, height: Word) -> i32 {
    if c.surface.is_none() {
        match Surface::open(width, height) {
            Ok(window) => *c.surface = Some(window),
            Err(_) => return -1,
        }
    }
    0
}

#[no_mangle]
extern "C" fn nn_venus_present(c: &Connection<'_>, width: Word, height: Word) -> i32 {
    let Some(window) = c.surface.as_ref() else {
        return -1;
    };
    match window.present(&c.pages, width, height) {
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
extern "C" fn nn_venus_map(c: &mut Connection<'_>, id: u64, bytes: Word) -> i32 {
    let count = bytes / wire::PAGE;
    if id == 0
        || count == 0
        || count > c.pages.len()
        || bytes % wire::PAGE != 0
        || c.pages[0] != 0
        || wire::CONTROL_OFFSET + count * 8 > c.launcher.shm_size
    {
        return -1;
    }
    let base = (c.launcher.shm + wire::CONTROL_OFFSET) as *const AtomicU64;
    unsafe { &*base }.store(id, Ordering::Release);
    if c.submit(wire::EXPORT, bytes).is_err() {
        return -1;
    }
    for (i, slot) in c.pages[..count].iter_mut().enumerate() {
        let address = unsafe { &*base.add(i) }.load(Ordering::Relaxed) as Word;
        if address == 0 || address % wire::PAGE != 0 {
            return -1;
        }
        *slot = address;
    }
    0
}

#[no_mangle]
extern "C" fn nn_venus_page(c: &Connection<'_>, index: Word) -> *mut u32 {
    c.pages.get(index).copied().unwrap_or(0) as *mut u32
}

#[no_mangle]
extern "C" fn nn_venus_clock_ns(c: &Connection<'_>) -> u64 {
    match timer::timer_service_monotonic_ticks(c.timer) {
        Ok((ticks, hz)) if hz != 0 => ((ticks as u128 * 1_000_000_000) / hz as u128) as u64,
        _ => 0,
    }
}

// These C entry points are called synchronously by the trusted linked codec.
// Buffers are its aligned local command and reply arrays.
#[no_mangle]
unsafe extern "C" fn nn_venus_control(
    c: &mut Connection<'_>,
    data: *const u32,
    bytes: Word,
) -> i32 {
    if bytes > wire::MAX_CONTROL || bytes & 3 != 0 {
        return -1;
    }
    match c.control(core::slice::from_raw_parts(data, bytes / 4)) {
        Ok(()) => 0,
        Err(e) => {
            rt::println!("[native.venus] context token={} failed={}", c.token, e);
            -1
        }
    }
}

#[no_mangle]
unsafe extern "C" fn nn_venus_publish(
    c: &mut Connection<'_>,
    data: *const u32,
    bytes: Word,
    seq: &mut u32,
) -> i32 {
    if bytes > wire::RING_BYTES || bytes & 3 != 0 {
        return -1;
    }
    match c
        .sender
        .submit(core::slice::from_raw_parts(data, bytes / 4))
    {
        Ok(Submission::Published { .. }) => {
            *seq = c.sender.sequence();
            0
        }
        _ => -1,
    }
}

#[no_mangle]
unsafe extern "C" fn nn_venus_read(
    c: &mut Connection<'_>,
    seq: u32,
    dst: *mut u32,
    bytes: Word,
) -> i32 {
    if bytes > wire::PAGE
        || bytes & 3 != 0
        || c.sender.sequence() != seq
        || c.sender.retired() != Ok(true)
    {
        return -1;
    }
    for (i, word) in c.reply[..bytes / 4].iter().enumerate() {
        dst.add(i).write(word.load(Ordering::Relaxed));
    }
    0
}

fn run(
    launcher: &AlterClient,
    pid: Word,
    ring: Word,
    reply: Word,
    timer: Word,
    surface: &mut Option<Surface>,
) -> Result<Report, RequestError> {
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
        pid,
        token: 0,
        sender: Sender::attach(words(ring, channel::DATA + wire::RING_BYTES))?,
        reply: words(reply, wire::PAGE),
        pages: [0; wire::MAX_EXPORT_PAGES],
        surface,
    };
    let mut report = Report {
        version: 0,
        api: 0,
        vendor: 0,
        device: 0,
        kind: 0,
        name: [0; 256],
        samples: 0,
        single_ns: 0,
        batched_ns: 0,
        family: 0,
        verified: 0,
        map_ns: 0,
        submit_ns: 0,
        frames: 0,
        checked: 0,
        render_ns: 0,
        presented: 0,
        images: 0,
        present_ns: 0,
    };
    let stage =
        unsafe { nn_venus_probe((&raw mut connection).cast(), wire::RESOURCE, &mut report) };
    let mut release_error = None;
    for &address in connection.pages.iter().take_while(|&&a| a != 0) {
        if let Err(error) = rt::request_mapping_release(address, wire::PAGE) {
            release_error = Some(error);
        }
    }
    if let Some(error) = release_error {
        return Err(error);
    }
    if stage != 0 {
        rt::println!(
            "[native.venus] codec stage={} token={} tail={}",
            stage,
            connection.token,
            connection.sender.sequence()
        );
        return Err(RequestError::Protocol);
    }
    Ok(report)
}

pub(super) fn probe(launcher: &AlterClient, pid: Word) -> Result<(), RequestError> {
    let timer = connect_timer_service().ok_or(RequestError::Transport)?;
    let slot = wire::NOTIFICATION_SLOT;
    rt::request_notification_port_create(slot, timer::TIMER_NOTIFICATION_IDENTIFIER_BIT)?;
    let (now, hz) = timer::timer_service_monotonic_ticks(timer)?;
    let end = now
        .checked_add(hz.saturating_mul(30))
        .ok_or(RequestError::Protocol)?;
    timer::timer_service_set_alarm_ticks(timer, slot, Some(end))?;
    let (ring, reply) = loop {
        let pages = request(launcher, pid, wire::ATTACH, 0, 0)?;
        if pages != (0, 0) {
            break pages;
        }
        wake()?;
    };
    let mut surface = None;
    let result = run(launcher, pid, ring, reply, timer, &mut surface);
    let release_command = rt::request_mapping_release(ring, wire::PAGE);
    let release_reply = rt::request_mapping_release(reply, wire::PAGE);
    let close = request(launcher, pid, wire::CLOSE, 0, 0);
    let report = result?;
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
    timer::timer_service_set_alarm_ticks(timer, slot, None)?;
    // Keep the test window visible for the independent display capture.
    let mut surface = surface.ok_or(RequestError::Protocol)?;
    rt::println!("[native.venus] window ready");
    timer::timer_service_sleep_on_notification_milliseconds(timer, 1500, slot)?;
    surface.close()?;
    let end = report
        .name
        .iter()
        .position(|&b| b == 0)
        .ok_or(RequestError::Protocol)?;
    let name = core::str::from_utf8(&report.name[..end]).map_err(|_| RequestError::Protocol)?;
    rt::println!(
        "[native.venus] properties={} single-ns={} batch4-ns={}",
        report.samples,
        report.single_ns,
        report.batched_ns
    );
    rt::println!(
        "[native.venus] family={} verified={} map-ns={} submit-wait-ns={}",
        report.family,
        report.verified,
        report.map_ns,
        report.submit_ns
    );
    rt::println!(
        "[native.venus] frames={} checked={} render-ns={}",
        report.frames,
        report.checked,
        report.render_ns
    );
    rt::println!(
        "[native.venus] images={} presented={} present-ns={}",
        report.images,
        report.presented,
        report.present_ns
    );
    rt::println!("[native.venus] PASS renderer={} version={:#x} api={:#x} vendor={:#x} device={:#x} type={} name={}",
        pid,report.version,report.api,report.vendor,report.device,report.kind,name);
    Ok(())
}
