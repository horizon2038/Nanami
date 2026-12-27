//! Synchronous control path for the native GPU service. The mapped
//! command ring and VkDeviceMemory are shared directly with the renderer.
use super::*;
use nanami_client::gpu::{venus as api, GPU_SERVICE};

pub(super) fn call(
    port: Word,
    op: Word,
    handle: Word,
    value: Word,
    bytes: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, a, b) = rt::call_service_port(port, api::REQUEST, op, handle, value, bytes, 5)?;
    if status != rt::OS_RESPONSE_OK {
        rt::println!("[native.venus] GPU op={:#x} status={}", op, status);
        return Err(RequestError::Status(status));
    }
    Ok((a, b))
}

/// Only valid for the synchronous extent of with_driver.
pub struct DriverSession {
    port: Word,
    handle: Word,
}

impl DriverSession {
    /// Read the local producer's completed hardware work. A forwarding
    /// endpoint cannot account for execution on a different host.
    pub fn local_usage(&self) -> Result<Option<(
        nanami_client::gpu::renderer::Status,
        nanami_client::gpu::renderer::ClientUsage,
    )>, RequestError> {
        use nanami_client::gpu::{renderer::{ClientUsage, State}, renderer_status};
        let status = renderer_status(self.port)?;
        match status.state {
            State::Forwarded => Ok(None),
            State::Verified => {
                let (counts, ns) = call(self.port, api::USAGE, self.handle, 0, 0)?;
                let usage = ClientUsage::decode(counts, ns).ok_or(RequestError::Protocol)?;
                Ok(Some((status, usage)))
            }
            _ => Err(RequestError::Protocol),
        }
    }

    /// Give a named peer permission to import the staging allocation.
    /// The stream and the reply page remain private.
    pub fn grant(&self, peer: Word, bytes: Word) -> Result<Word, RequestError> {
        call(self.port, api::GRANT, self.handle, peer, bytes)?;
        Ok(self.handle)
    }
}

/// Run a native client without a Linux worker. Select explicitly. A
/// missing renderer or a failed invocation never starts a CPU fallback.
///
/// # Safety
/// Reserve the supplied port slot and slots 26, 27 and 31. Invoke the
/// trusted codec synchronously and discard every mapping before returning.
/// The published GPU service must be a trusted device provider.
pub unsafe fn with_driver(
    slot: Word,
    timer: Word,
    invoke: impl FnOnce(*mut core::ffi::c_void, u32, &DriverSession) -> i32,
) -> Result<(Word, Option<Surface>), RequestError> {
    with_service(GPU_SERVICE, slot, timer, invoke)
}

/// Select an explicitly named, trusted provider. Used for isolated device tests.
///
/// # Safety
/// As for with_driver. The name must be bound to the intended provider
/// before the test launches its client.
pub unsafe fn with_service(
    name: &str,
    slot: Word,
    timer: Word,
    invoke: impl FnOnce(*mut core::ffi::c_void, u32, &DriverSession) -> i32,
) -> Result<(Word, Option<Surface>), RequestError> {
    let pid = rt::connect_service_by_name_with_pid(name, slot)?;
    let port = ipc::process_slot_descriptor(slot);
    let (version, maximum) = call(port, api::QUERY, 0, 0, 0)?;
    if version != api::VERSION || maximum < wire::MAX_CONTROL {
        return Err(RequestError::Unsupported);
    }
    rt::request_notification_port_create(
        wire::NOTIFICATION_SLOT,
        timer::TIMER_NOTIFICATION_IDENTIFIER_BIT,
    )?;
    let (handle, shm) = call(port, api::OPEN, 0, 0, 0)?;
    if handle == 0 || shm == 0 || shm % wire::PAGE != 0 || shm.checked_add(wire::PAGE).is_none() {
        return Err(RequestError::Protocol);
    }
    let read = |offset| (&*((shm + offset) as *const AtomicU64)).load(Ordering::Acquire) as Word;
    let launcher = Launcher {
        port,
        shm,
        shm_size: wire::PAGE,
    };
    let mut surface = None;
    let result = run(
        &launcher,
        Route::Driver(handle),
        read(api::RING),
        read(api::REPLY),
        timer,
        &mut surface,
        |connection, ring| {
            let words = core::slice::from_raw_parts(
                ring as *const AtomicU32,
                (channel::DATA + wire::RING_BYTES) / 4,
            );
            let resource =
                u32::try_from(read(api::RESOURCE)).map_err(|_| RequestError::Protocol)?;
            let mut venus = Venus {
                connection,
                sender: Sender::attach(words)?,
                extensions: core::array::from_fn(|i| {
                    (&*((shm + api::CONTROL + i * 4) as *const AtomicU32)).load(Ordering::Acquire)
                }),
            };
            let stage = invoke(
                (&raw mut venus).cast(),
                resource,
                &DriverSession { port, handle },
            );
            if stage != 0 {
                rt::println!(
                    "[native.venus] GPU codec stage={} token={} tail={}",
                    stage,
                    venus.connection.token,
                    venus.sender.sequence()
                );
                return Err(RequestError::Protocol);
            }
            Ok(())
        },
    );
    let close = call(port, api::CLOSE, handle, 0, 0);
    let release = rt::request_mapping_release(shm, wire::PAGE);
    result?;
    close?;
    release?;
    Ok((pid, surface))
}

/// The host consumes VirtIO descriptors before the Venus thread has
/// necessarily retired their work. In the absence of a ring interrupt
/// use short absolute alarms with exponential backoff. No polling loop.
/// A missed deadline, fatal status or corrupt head must fail the call.
pub(super) fn wait(
    sender: &Sender<'_>,
    clock: &mut timer::MonotonicReader,
    timer: Word,
) -> Result<Word, RequestError> {
    if sender.retired()? {
        return Ok(0);
    }
    let (mut now, hz) = clock.sample(timer)?;
    if hz == 0 {
        return Err(RequestError::Protocol);
    }
    let end = now
        .checked_add(hz.saturating_mul(5))
        .ok_or(RequestError::Protocol)?;
    let mut delay = hz.div_ceil(20_000); // 50 µs or one timer tick
    let max_delay = hz.div_ceil(1000);
    let mut parks = 0;
    while !sender.retired()? {
        if now >= end {
            return Err(RequestError::Transport);
        }
        timer::timer_service_set_alarm_ticks(
            timer,
            wire::NOTIFICATION_SLOT,
            Some(now.saturating_add(delay).min(end)),
        )?;
        let badge = ipc::notification_wait(ipc::process_slot_descriptor(wire::NOTIFICATION_SLOT))?;
        if badge & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT == 0 {
            return Err(RequestError::Protocol);
        }
        parks += 1;
        if sender.retired()? {
            break;
        }
        now = clock.sample(timer)?.0;
        delay = (2 * delay).min(max_delay);
    }
    Ok(parks)
}

/// Per-connection diagnostics. The hot path compiles out unless requested.
#[derive(Default)]
pub(super) struct Profile {
    start: u64,
    samples: Word,
    idle: Word,
    controls: Word,
    pending: Word,
    parks: Word,
    submit_ns: u64,
    wait_ns: u64,
}

impl Profile {
    pub(super) fn enabled() -> bool {
        option_env!("NANAMI_VENUS_PROFILE") == Some("1")
    }

    pub(super) fn begin(&mut self, start: u64, idle: bool, control: bool) {
        self.start = start;
        self.idle += idle as Word;
        self.controls += control as Word;
    }

    pub(super) fn record(&mut self, handle: Word, submitted: u64, finished: u64, parks: Word) {
        if self.start == 0 || submitted < self.start || finished < submitted {
            return;
        }
        self.samples += 1;
        self.pending += (parks != 0) as Word;
        self.parks += parks;
        self.submit_ns += submitted - self.start;
        self.wait_ns += finished - submitted;
        if self.samples == 64 {
            rt::println!("[venus.profile] ctx={} batches={} idle={} controls={} pending={} parks={} submit-ns={} wait-ns={}",
                handle, self.samples, self.idle, self.controls, self.pending, self.parks,
                self.submit_ns, self.wait_ns);
            *self = Self::default();
        }
    }
}
