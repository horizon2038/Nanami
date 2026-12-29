//! VirtGPU render device backed by the supervisor's GPU service. Device
//! discovery does not acquire DRM master, open a context or create a window.
use super::*;
use crate::abi::{SLOT_GPU_RING_WAKE, SLOT_GPU_SERVICE};
use alloc::{collections::BTreeMap, rc::Weak};
use core::cell::RefCell;
use crate::state::poll_objects::MemoryFile;
use nanami_client::gpu::{render as service, GPU_SERVICE};

pub(super) fn adapter(r: &Runtime) -> Result<&Adapter, i32> {
    let objects = &r.poll_objects;
    if let Some(adapter) = objects.render_adapter.get() {
        return Ok(adapter);
    }
    // The registry may become ready after Alter. Cache only a successful
    // discovery. A display endpoint alone does not imply Venus support.
    if objects.render_port.get().0 == 0 {
        let name = if option_env!("NANAMI_INTEL_TEST_OBSERVER") == Some("1") {
            "intel-icd-test"
        } else {
            GPU_SERVICE
        };
        let owner = nanami_runtime::connect_service_by_name_with_pid(name, SLOT_GPU_SERVICE).map_err(|_| ENODEV)?;
        objects.render_port.set((nanami_runtime::ipc::process_slot_descriptor(SLOT_GPU_SERVICE), owner));
    }
    let (port, owner) = objects.render_port.get();
    // SAFETY: the registry supplies the trusted port. Only this supervisor
    // reads the temporary grant. No guest can provide an address or capset.
    let caps = unsafe { service::caps(port) }.map_err(|_| ENODEV)?;
    if caps.is_empty() || caps.len() > MAX_CAPS {
        return Err(ENODEV);
    }
    use nanami_uapi::gpu::venus::render::{RING_EVENT, RING_NOTIFICATIONS};
    let mut features = service::features(port);
    if features & RING_NOTIFICATIONS != 0 && (owner == 0 ||
        nanami_runtime::request_notification_port_copy(
            owner, nanami_runtime::PROCESS_SLOT_NOTIFICATION, SLOT_GPU_RING_WAKE, RING_EVENT,
        ).is_err())
    {
        features &= !RING_NOTIFICATIONS;
    }
    Ok(objects.render_adapter.get_or_init(|| Adapter {
        caps: caps.into(),
        features,
        release_badge: (features & nanami_uapi::gpu::venus::render::UNREF_EVENTS != 0)
            .then(Rc::default),
    }))
}

pub(super) fn provider(r: &Runtime, session: Word) -> Result<Rc<Broker>, i32> {
    let device = adapter(r)?;
    let features = device.features;
    use nanami_uapi::gpu::venus::render::{SHARED_BLOBS, CONTEXT_FENCES};
    nanami_runtime::println!(
        "[alter.gpu] Venus service bound session={} capset={} sharing={} timelines={}",
        session, device.caps.len(), features & SHARED_BLOBS != 0, features & CONTEXT_FENCES != 0
    );
    Ok(Rc::new(Broker {
        caps: device.caps.clone(),
        abi: DRIVER_ABI,
        version: 0,
        features,
        queue: Default::default(),
    }))
}

struct Context {
    client: Rc<service::Context>,
    notification: Cell<Option<Word>>,
    draining: Option<Cell<bool>>,
    // GEM_CLOSE followed by a second import can race a queued job that
    // still pins the previous handle. Do not issue a second ATTACH.
    imports: RefCell<BTreeMap<u32, Weak<dyn Lease>>>,
}

impl Lease for service::Blob {
    fn resource(&self) -> u32 { self.resource() }
    fn mappable(&self) -> bool { self.mappable() }
    fn origin(&self) -> Option<Word> { self.origin() }
}

struct Attachment {
    // Field drop order releases the destination before the source.
    target: service::Blob,
    source: Rc<dyn Lease>,
}

impl Lease for Attachment {
    fn resource(&self) -> u32 { self.target.resource() }
    fn mappable(&self) -> bool { self.source.mappable() }
}

impl Renderer for Context {
    fn usage(&self) -> Result<nanami_uapi::gpu::renderer::ClientUsage, i32> {
        self.client.usage().map_err(|_| EIO)
    }

    fn blob(&self, blob: u64, bytes: Word, flags: u32) -> Result<BlobGrant, i32> {
        // SAFETY: memfd collection retains the lease until every
        // description, export, mapping and pending reference is gone.
        let (lease, pages) = unsafe { self.client.blob(blob, bytes, flags) }.map_err(|e| {
            nanami_runtime::println!("[alter.gpu] blob bytes={} flags={} error={}", bytes, flags, e);
            EIO
        })?;
        Ok((Box::new(lease), pages))
    }

    fn queue_blob(&self, blob: u64, bytes: Word, flags: u32) -> Result<Option<Word>, i32> {
        self.client.queue_blob(blob, bytes, flags).map_err(|_| EIO)
    }

    fn take_blob(&self) -> Result<BlobGrant, i32> {
        // SAFETY: same ownership and page lifetime as synchronous blob().
        let (lease, pages) = unsafe { self.client.take_blob() }.map_err(|error| {
            nanami_runtime::println!("[alter.gpu] queued blob error={}", error);
            EIO
        })?;
        Ok((Box::new(lease), pages))
    }

    fn submit(&self, control: &[u8], ring: Option<u32>) -> Result<(), i32> {
        self.client.submit(control, ring).map_err(|e| {
            nanami_runtime::println!("[alter.gpu] submit bytes={} ring={:?} error={}", control.len(), ring, e);
            EIO
        })
    }

    fn submit_unfenced(&self, control: &[u8]) -> Result<(), i32> {
        use nanami_runtime::ipc;
        self.client.submit_unfenced(control, || {
            ipc::notification_notify(ipc::process_slot_descriptor(SLOT_GPU_RING_WAKE))
        }).map_err(|e| {
            nanami_runtime::println!("[alter.gpu] submit bytes={} ring=None error={}", control.len(), e);
            EIO
        })
    }

    fn defer(&self, control: &[u8], ring: u32) -> Result<u32, i32> {
        self.client.defer(control, ring).map_err(|e| {
            nanami_runtime::println!("[alter.gpu] defer bytes={} ring={} error={}", control.len(), ring, e);
            EIO
        })
    }

    fn poll(&self) -> Result<(u32, u32), i32> {
        if self.draining.as_ref().is_some_and(Cell::get) {
            self.client.drain()
        } else {
            self.client.poll()
        }.map_err(|_| EIO)
    }

    fn finish_submissions(&self) {
        // Fold DRAIN into the next query, with no IPC on an idle context.
        if let Some(draining) = &self.draining {
            draining.set(true);
        }
    }

    fn notification(&self) -> Word {
        // Subscribe only when a guest actually exports a queue fence.
        // An older provider or unavailable notification uses timer polls.
        if let Some(badge) = self.notification.get() {
            return badge;
        }
        let badge = self.client.watch().unwrap_or(0);
        self.notification.set(Some(badge));
        badge
    }

    fn attach(&self, lease: Rc<dyn Lease>) -> Result<Rc<dyn Lease>, i32> {
        let origin = lease.origin().ok_or(EACCES)?;
        let id = lease.resource();
        let mut imports = self.imports.borrow_mut();
        if let Some(live) = imports.get(&id).and_then(Weak::upgrade) {
            return Ok(live);
        }
        if imports.len() >= MAX_RESOURCES {
            imports.retain(|_, weak| weak.strong_count() != 0);
            if imports.len() == MAX_RESOURCES { return Err(ENOSPC); }
        }
        let Some(target) = self.client.attach(origin, id).map_err(|_| EIO)? else {
            return Ok(lease);
        };
        let guard: Rc<dyn Lease> = Rc::new(Attachment { target, source: lease });
        imports.insert(id, Rc::downgrade(&guard));
        Ok(guard)
    }
}

fn renderer(r: &Runtime, header: Header, broker: &Rc<Broker>) -> Result<Rc<dyn Renderer>, i32> {
    let render = card(r, header.context as Word)?.render.as_ref().ok_or(ENODEV)?;
    if !render.broker.ptr_eq(&Rc::downgrade(broker)) || render.lost.get() { return Err(EIO); }
    render.driver.clone().ok_or(ENODEV)
}

fn import_source(r: &Runtime, view: DmaBuf) -> Result<&Rc<dyn Lease>, i32> {
    if !view.writable || view.offset != 0 || !matches!(r.poll_objects.get(view.memory),
        Some(Object::Memory(file)) if file.size == view.bytes)
    {
        return Err(EACCES);
    }
    r.poll_objects.render_leases.get(&view.memory)
        .filter(|lease| lease.origin().is_some()).ok_or(EACCES)
}

// The file's buffer table holds the original grant alive just as it does
// after a normal import. No renderer can submit it until OPEN attaches it.
pub(super) fn import_without_context(
    r: &mut Runtime, pid: Word, id: Word, address: Word, view: DmaBuf,
) -> Result<(), i32> {
    import_source(r, view)?;
    let device = card(r, id)?;
    if device.buffers.len() >= MAX_RESOURCES {
        return Err(ENOSPC);
    }
    let handle = device.next_handle;
    let next = handle.checked_add(1).ok_or(ENOSPC)?;
    copyout_owned(r, pid, address, &handle.to_le_bytes())?;
    let device = r.poll_objects.drm_mut(id).ok_or(EBADF)?;
    device.next_handle = next;
    device.buffers.insert(handle, Buffer { view, open: true });
    Ok(())
}

pub(super) fn control(r: &mut Runtime, broker: &Rc<Broker>, mut header: Header, pending: &Pending)
    -> Result<(), i32> {
    if header.op == OPEN {
        let port = r.poll_objects.render_port.get().0;
        let signal = release_badge(r).cloned();
        let device = card(r, header.context as Word)?;
        let render = device.render.as_ref().ok_or(ENODEV)?;
        if render.driver.is_some() || !render.broker.ptr_eq(&Rc::downgrade(broker)) || port == 0 {
            return Err(EACCES);
        }
        let queued = broker.features & nanami_uapi::gpu::venus::render::RING_NOTIFICATIONS != 0;
        // SAFETY: adapter discovery established the service port, optional
        // notification alias and supported features for this supervisor.
        let client = unsafe { service::Context::open_supervised(port, signal, queued) }.map_err(|e| {
            if let Some(count) = broker.queue.borrow_mut().record_open_error(e) {
                nanami_runtime::println!("[alter.gpu] context failed {} consecutive={}", e, count);
            }
            EIO
        })?;
        broker.queue.borrow_mut().open_errors = None;
        let events = broker.features & nanami_uapi::gpu::venus::render::FENCE_EVENTS != 0;
        let drain = broker.features & nanami_uapi::gpu::venus::render::DRAIN_UNPOSTED != 0;
        let driver = Rc::new(Context {
            client, notification: Cell::new((!events).then_some(0)), draining: drain.then(|| Cell::new(false)),
            imports: Default::default(),
        });
        // Reuse the original handles. On error the temporary attachments
        // drop before the new context and the GEM table remains unchanged.
        let mut resources = BTreeMap::new();
        for (&handle, buffer) in &device.buffers {
            let guard = driver.attach(Rc::clone(import_source(r, buffer.view)?))?;
            resources.insert(handle, Resource {
                id: guard.resource(), linear: None, attachment: Some(guard),
            });
        }
        let render = r.poll_objects.drm_mut(header.context as Word).ok_or(EBADF)?
            .render.as_mut().ok_or(ENODEV)?;
        render.resources = resources;
        render.driver = Some(driver);
        render.context = header.context;
        render.rings = header.flags;
        return Ok(());
    }
    if header.op == IMPORT {
        let view = pending.import.ok_or(EINVAL)?;
        if !broker.imports() || view.bytes as u64 != header.bytes {
            return Err(EACCES);
        }
        let guard = renderer(r, header, broker)?.attach(Rc::clone(import_source(r, view)?))?;
        header.resource = guard.resource();
        return install(r, broker, header, Backing::Attachment(guard), pending);
    }
    if !matches!(header.op, BLOB | LINEAR) { return Err(EINVAL); }
    let bytes = header.bytes as Word;
    let driver = renderer(r, header, broker)?;
    let grant = if header.op == LINEAR {
        linear::allocate(r, &*driver, bytes)?
    } else {
        driver.blob(header.blob, bytes, header.flags)?
    };
    install_blob(r, broker, header, pending, grant)
}

fn install_blob(
    r: &mut Runtime, broker: &Rc<Broker>, mut header: Header, pending: &Pending,
    (lease, pages): BlobGrant,
) -> Result<(), i32> {
    let bytes = header.bytes as Word;
    let expected = if header.op == LINEAR {
        bytes / LINUX_PAGE_SIZE
    } else {
        nanami_uapi::gpu::venus::render::blob_pages(header.blob, bytes, header.flags as Word)
            .ok_or(EINVAL)?
    };
    if pages.len() != expected || lease.mappable() != (expected != 0) || lease.resource() == 0 {
        return Err(EIO);
    }
    // Identity must match the renderer's true physical resource table.
    // This is essential when multiple clients use the same VirtIO device.
    header.resource = lease.resource();
    let memory = r.poll_objects.insert(Object::Memory(MemoryFile {
        sysv: None, anonymous: false, retirement_uncertain: false, backing: None,
        pages: core::cell::RefCell::new(pages.into_iter().enumerate().collect()),
        resident: Default::default(), size: bytes, offset: 0, status_flags: 0, seals: 0,
        maps: Vec::new(),
    })).ok_or(ENOMEM)?;
    r.poll_objects.render_leases.insert(memory, Rc::from(lease));
    let view = DmaBuf { memory, offset: 0, bytes, writable: true };
    let result = install(r, broker, header, Backing::Driver(view), pending);
    if result.is_err() { r.poll_objects.remove(memory); }
    result
}

// A mapped UNREF replies once page grants have been revoked. The provider
// still owns the port while the device acknowledges the unmap. Closing the
// next GEM handle during that interval must not block unrelated Linux tasks.
pub(in super::super) fn collect_buffer(r: &mut Runtime, id: Word, memory: Word) {
    let hold = r.poll_objects.render_leases.get(&memory)
        .filter(|lease| lease.mappable() && Rc::strong_count(lease) == 1 && releasing(r))
        .cloned();
    memfd::collect(r, memory);
    // Maps, exports and queued jobs retain their ordinary lifetimes. Only
    // a lease that would have been dropped by collect needs a queue entry.
    let Some(lease) = hold.filter(|lease| Rc::strong_count(lease) == 1) else { return; };
    let Some(render) = card(r, id).ok().and_then(|device| device.render.as_ref()) else { return; };
    let Some(broker) = render.broker.upgrade().filter(|b| b.abi == DRIVER_ABI) else { return; };
    {
        let mut queue = broker.queue.borrow_mut();
        if !queue.has_capacity() { return; }
        queue.retire_with_pins(UNREF, render.context, lease.resource(), alloc::vec![lease]);
    }
    progress(r, &broker);
}

fn release_badge(r: &Runtime) -> Option<&Rc<Cell<Word>>> {
    r.poll_objects.render_adapter.get()?.release_badge.as_ref()
}

pub(super) fn releasing(r: &Runtime) -> bool {
    r.poll_objects.render_blob.is_some() || release_badge(r).is_some_and(|b| b.get() != 0)
}

// Arm the fallback only if a job would otherwise block this supervisor
// on the next service call. A missed signal or broken timer degrades to
// ordinary synchronous dispatch, never to assuming a resource is free.
fn wait_for_release(r: &mut Runtime) -> bool {
    if !releasing(r) {
        return false;
    }
    if r.poll_objects.render_release_deadline.is_some() {
        return true;
    }
    if refresh_clock(r).is_ok() {
        const RELEASE_WATCHDOG_NS: u128 = 128_000_000;
        r.poll_objects.render_release_deadline = Some(poll_deadline(
            r.monotonic_ticks, r.monotonic_tick_hz, RELEASE_WATCHDOG_NS,
        ));
        if arm_clock_timer(r).is_ok() {
            return true;
        }
    }
    r.poll_objects.render_release_deadline = None;
    if let Some(badge) = release_badge(r) { badge.set(0); }
    false
}

fn resume_after_release(r: &mut Runtime) {
    if let Some(badge) = release_badge(r) { badge.set(0); }
    if r.poll_objects.render_blob.is_none() && r.poll_objects.render_release_deadline.take().is_some() {
        r.readiness_changes |= READY_DRM_SYNC;
    }
}

// Short control requests avoid the park/wake pair. A large mappable
// allocation can spend several frame intervals lending pages.
pub(super) fn queue_allocation(broker: &Broker, h: Header) -> bool {
    use nanami_uapi::gpu::venus::render::{BLOB_EVENTS, MAPPABLE, RING_NOTIFICATIONS};
    let required = BLOB_EVENTS | RING_NOTIFICATIONS;
    h.op == BLOB && h.bytes >= 256 * 1024 && h.flags as Word & MAPPABLE != 0
        && broker.features & required == required
}

fn finish_control(r: &mut Runtime, h: Header, completion: Completion, result: Result<(), i32>) {
    // An allocation limit or bad output address belongs to this caller.
    // Preserve the same errors on both immediate and queued controls.
    if let Err(errno @ (EACCES | EFAULT | EINVAL | ENOMEM | ENOSPC)) = result {
        if matches!(h.op, IMPORT | BLOB | LINEAR) {
            if let Some(pending) = completion.pending.as_ref().and_then(|w| w.upgrade()) {
                pending.status.set(Some(errno));
                r.readiness_changes |= READY_DRM_SYNC;
            }
            return;
        }
    }
    finish_job(r, completion, result.err().unwrap_or(0));
}

fn start_blob(
    r: &mut Runtime, broker: &Rc<Broker>, h: Header, completion: Completion,
    renderer: Rc<dyn Renderer>, notification: Word,
) {
    use nanami_runtime::ipc;
    // A single serial provider serves all sessions. Keep the job charged
    // against queue capacity and reserve its directory until TAKE_BLOB.
    broker.queue.borrow_mut().active.insert(h.token, (h, completion));
    r.poll_objects.render_blob = Some(BlobFlight {
        renderer, broker: broker.clone(), token: h.token, notification,
    });
    if !wait_for_release(r)
        || ipc::notification_notify(ipc::process_slot_descriptor(SLOT_GPU_RING_WAKE)).is_err()
    {
        // The provider may already have started the loan. Synchronize
        // instead of resubmitting, even if the watchdog could not arm.
        finish_blob(r);
    }
}

fn finish_blob(r: &mut Runtime) {
    let Some(job) = r.poll_objects.render_blob.take() else { return; };
    resume_after_release(r);
    let result = job.renderer.take_blob();
    let Some((h, completion)) = job.broker.queue.borrow_mut().active.remove(&job.token) else {
        return;
    };
    // Expiry and cancellation retire the guest waiter independently of
    // TAKE_BLOB. Never publish a late grant to a reused task or file.
    let pending = completion.pending.as_ref().and_then(|w| w.upgrade()).filter(|p| {
        p.status.get().is_none() && r.managed_slot(p.pid)
            .and_then(|slot| r.readiness_waiters.gpu.get(&slot))
            .is_some_and(|active| Rc::ptr_eq(active, p))
    });
    let Some(pending) = pending else {
        if result.is_err() { completion.lost.set(true); }
        return;
    };
    let result = result.and_then(|grant| {
        if !Rc::ptr_eq(&renderer(r, h, &job.broker)?, &job.renderer) { return Err(ENODEV); }
        install_blob(r, &job.broker, h, &pending, grant)
    });
    finish_control(r, h, completion, result);
}

pub(super) fn progress(r: &mut Runtime, broker: &Rc<Broker>) {
    loop {
        let job = {
            let mut queue = broker.queue.borrow_mut();
            let Some(index) = queue.ready_index().filter(|_| !wait_for_release(r)) else {
                if !queue.jobs.is_empty() && !r.poll_objects.render_waiters.iter()
                    .any(|w| w.ptr_eq(&Rc::downgrade(broker))) {
                    r.poll_objects.render_waiters.push(Rc::downgrade(broker));
                }
                return;
            };
            queue.jobs.remove(index).unwrap()
        };
        // A queued UNREF has no reply. Dropping its pin here releases the
        // backing before the next job checks the shared release badge.
        let Some(completion) = job.completion else { continue; };
        let h = job.header;
        let result = if job.waits.iter().any(|w| w.get() != Some(0)) {
            Err(EIO)
        } else if h.op == SUBMIT {
            let ring = (h.flags & FENCE_OUT != 0).then_some(h.ring);
            match renderer(r, h, broker) {
                Err(error) => Err(error),
                Ok(c) if ring.is_some_and(|v| v != 0)
                    && broker.features & nanami_uapi::gpu::venus::render::CONTEXT_FENCES != 0 => {
                    defer(r, c, &job.command, h.ring, completion, job.pins);
                    continue;
                }
                // Only reply-free CPU kicks may leave this queue before
                // the provider accepts the command. No implicit BO fence,
                // reservation, input dependency or lease can retire early.
                Ok(c) if h.ring == 0 && ring.is_none() && completion.fence.is_none()
                    && job.pins.is_empty() && job.waits.is_empty() => c.submit_unfenced(&job.command),
                Ok(c) => c.submit(&job.command, ring),
            }
        } else if matches!(h.op, TO_HOST | FROM_HOST) {
            match job.pins.as_slice() {
                [lease] if lease.resource() == h.resource => lease.transfer(h),
                _ => Err(EIO),
            }
        } else if let Some(pending) = completion.pending.as_ref().and_then(|p| p.upgrade()) {
            if queue_allocation(broker, h) {
                match renderer(r, h, broker).and_then(|driver| {
                    let badge = driver.queue_blob(h.blob, h.bytes as Word, h.flags)?;
                    Ok(badge.map(|notification| (driver, notification)))
                }) {
                    Ok(Some((driver, badge))) => {
                        start_blob(r, broker, h, completion, driver, badge);
                        continue;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        finish_job(r, completion, error);
                        continue;
                    }
                }
            }
            let result = control(r, broker, h, &pending);
            finish_control(r, h, completion, result);
            continue;
        } else {
            Err(ESRCH)
        };
        finish_job(r, completion, result.err().unwrap_or(0));
    }
}

pub(in super::super) fn resume(r: &mut Runtime) {
    // Take the snapshot before progressing callbacks. A blocked context
    // can re-arm itself without delaying other ready sessions.
    for waiter in core::mem::take(&mut r.poll_objects.render_waiters) {
        if let Some(broker) = waiter.upgrade() { progress(r, &broker); }
    }
}


// Record a whole window without a serial write between issue and
// completion. Clock sampling is local on systems with the clock page.
fn profile_fences() -> bool {
    option_env!("NANAMI_RENDER_DIAG") == Some("timings")
}

fn record_fence(r: &mut Runtime, submitted: Word) {
    let hz = r.monotonic_tick_hz;
    if hz == 0 || submitted == 0 || refresh_clock(r).is_err() {
        return;
    }
    let ticks = r.monotonic_ticks.saturating_sub(submitted);
    let profile = &mut r.poll_objects.fence_profile;
    profile.ns.push((ticks as u128 * 1_000_000_000 / hz as u128) as Word);
    if profile.ns.len() == 32 {
        profile.ns.sort_unstable();
        let ns = &profile.ns;
        nanami_runtime::println!(
            "[alter.gpu] fence samples=32 queries={} wakes={} median-ns={} p95-ns={} max-ns={}",
            profile.queries, profile.wakes, ns[15] + (ns[16] - ns[15]) / 2, ns[30], ns[31]
        );
        profile.ns.clear();
        profile.queries = 0;
        profile.wakes = 0;
    }
}

// External fences can wait for a future call from a different process on
// this same supervisor. Never block that call in a synchronous service IPC.
fn defer(
    r: &mut Runtime,
    renderer: Rc<dyn Renderer>,
    command: &[u8],
    ring: u32,
    completion: Completion,
    pins: Vec<Rc<dyn Lease>>,
) {
    let notification = renderer.notification();
    if let Err(error) = refresh_clock(r) {
        finish_job(r, completion, error);
        return;
    }
    let submitted = r.monotonic_ticks;
    let delay_ms = if notification != 0 { WATCHDOG_MS } else { 1 };
    let deadline = poll_deadline(submitted, r.monotonic_tick_hz, delay_ms as u128 * 1_000_000);
    let timelines = &mut r.poll_objects.render_timelines;
    let index = match timelines.iter().position(|t| Rc::ptr_eq(&t.renderer, &renderer)) {
        Some(index) => index,
        None => {
            timelines.push(Timeline {
                renderer: renderer.clone(), notification, deadline, delay_ms, flights: Vec::new(),
            });
            timelines.len() - 1
        }
    };
    let t = &mut timelines[index];
    t.deadline = deadline.min(t.deadline);
    t.delay_ms = delay_ms;
    // Arm before exposing a request to the device. A timer failure
    // cannot leave a live DMA request without its owner and pins.
    match arm_clock_timer(r).and_then(|_| renderer.defer(command, ring)) {
        Ok(bit) => {
            if option_env!("NANAMI_RENDER_DIAG") == Some("1") {
                nanami_runtime::println!("[alter.gpu] deferred ring={} bit={:#x} now={} deadline={}",
                    ring, bit, r.monotonic_ticks, deadline);
            }
            r.poll_objects.render_timelines[index].flights.push(Flight { bit, submitted, completion, pins });
        }
        Err(error) => {
            if r.poll_objects.render_timelines[index].flights.is_empty() {
                r.poll_objects.render_timelines.swap_remove(index);
            }
            finish_job(r, completion, error);
        }
    }
}

// Notification loss must not strand a pinned client. Bound the recovery
// delay to the previous maximum polling interval.
const WATCHDOG_MS: u8 = 16;

pub(in super::super) fn notify_timelines(r: &mut Runtime, badges: Word) {
    if release_badge(r).is_some_and(|b| b.get() & badges != 0) {
        resume_after_release(r);
    }
    if r.poll_objects.render_blob.as_ref().is_some_and(|job| job.notification & badges != 0) {
        finish_blob(r);
    }
    if !r.poll_objects.render_timelines.iter().any(|t| badges & t.notification != 0) {
        return;
    }
    let _ = refresh_clock(r);
    reap_timelines(r, badges);
    if let Err(error) = arm_clock_timer(r) {
        nanami_runtime::println!("[alter.gpu] timer rearm failed errno={}", error);
    }
}

pub(in super::super) fn poll_timelines(r: &mut Runtime) {
    if r.poll_objects.render_release_deadline.is_some_and(|d| d <= r.monotonic_ticks) {
        resume_after_release(r);
        finish_blob(r);
    }
    reap_timelines(r, 0)
}

fn reap_timelines(r: &mut Runtime, badges: Word) {
    // No traffic while idle. One query per due context, with capped
    // backoff for unsignalled dependencies. Do not wake unrelated jobs.
    for index in (0..r.poll_objects.render_timelines.len()).rev() {
        let timeline = &r.poll_objects.render_timelines[index];
        if (badges != 0 && badges & timeline.notification == 0) ||
            (badges == 0 && timeline.deadline > r.monotonic_ticks) {
            continue;
        }
        // POLL uses the same service port. While BAR teardown is in
        // progress keep the pins and retry at the next watchdog tick.
        if wait_for_release(r) {
            let t = &mut r.poll_objects.render_timelines[index];
            if t.deadline <= r.monotonic_ticks {
                t.deadline = poll_deadline(
                    r.monotonic_ticks, r.monotonic_tick_hz, WATCHDOG_MS as u128 * 1_000_000,
                );
            }
            continue;
        }
        let mut t = r.poll_objects.render_timelines.swap_remove(index);
        let mask = t.flights.iter().fold(0, |bits, f| bits | f.bit);
        if profile_fences() {
            r.poll_objects.fence_profile.queries += 1;
            r.poll_objects.fence_profile.wakes += Word::from(badges != 0);
        }
        let (ok, failed) = match t.renderer.poll() {
            Ok((ok, failed)) if ok & failed == 0 && (ok | failed) & !mask == 0 => (ok, failed),
            _ => (0, mask),
        };
        if option_env!("NANAMI_RENDER_DIAG") == Some("1") && (t.delay_ms == 1 || ok | failed != 0) {
            nanami_runtime::println!("[alter.gpu] timeline pending={:#x} complete={:#x} failed={:#x} now={}",
                mask, ok, failed, r.monotonic_ticks);
        }
        if ok | failed != 0 {
            t.delay_ms = if t.notification != 0 { WATCHDOG_MS } else { 1 };
            for n in (0..t.flights.len()).rev() {
                if t.flights[n].bit & (ok | failed) != 0 {
                    let flight = t.flights.swap_remove(n);
                    if profile_fences() && ok & flight.bit != 0 {
                        record_fence(r, flight.submitted);
                    }
                    finish_job(r, flight.completion, if ok & flight.bit != 0 { 0 } else { EIO });
                    drop(flight.pins);
                }
            }
        } else {
            t.delay_ms = (t.delay_ms * 2).min(WATCHDOG_MS);
        }
        if !t.flights.is_empty() {
            // A stale/coalesced badge may only advance the next check.
            // Never let it push a still-pending watchdog into the future.
            let deadline = poll_deadline(r.monotonic_ticks, r.monotonic_tick_hz, t.delay_ms as u128 * 1_000_000);
            t.deadline = if badges == 0 { deadline } else { deadline.min(t.deadline) };
            r.poll_objects.render_timelines.push(t);
        }
    }
}
