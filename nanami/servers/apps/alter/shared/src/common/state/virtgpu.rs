//! An opted-in Linux graphics session owns one renderer connection. Only
//! the Alter supervisor manipulates these queues. The Vulkan command and
//! reply rings themselves live in shared renderer blobs.
use super::Word;
use alloc::{
    collections::{BTreeMap, VecDeque},
    rc::{Rc, Weak},
    vec::Vec,
};
use core::cell::{Cell, RefCell};

const EIO: i32 = 5;

pub const OPEN: u32 = 1;
pub const BLOB: u32 = 2;
pub const SUBMIT: u32 = 3;
pub const UNREF: u32 = 4;
pub const CLOSE: u32 = 5;
// Operation 6 belongs to native WebGPU DISPATCH.
pub const IMPORT: u32 = 7;
pub const IMPORT_ABI: u32 = 5;
pub const LINEAR_ABI: u32 = 6;
pub const EXCHANGE_ABI: u32 = 7;
pub const LINEAR: u32 = 8;
pub const TO_HOST: u32 = 9;
pub const FROM_HOST: u32 = 10;
pub const MAX_COMMAND: usize = 65536;
pub const MAX_CAPS: usize = 4096;
pub const MAX_JOBS: usize = 256;
pub const MAX_RESOURCES: usize = 256;
// Internal only. Never accepted as a worker registration ABI.
pub const DRIVER_ABI: u32 = 0;

/// Poll objects retain the backing across GEM_CLOSE, fork, mremap and
/// dma-buf export. Dropping the last lease releases it at the GPU service.
pub trait Lease {
    fn resource(&self) -> u32;
    /// Only CPU-visible leases grant pages to the supervisor.
    fn mappable(&self) -> bool { true }
    // Only a shareable, provider-created memory allocation has an origin.
    fn origin(&self) -> Option<Word> { None }

    /// Only legacy linear resources have separate renderer and GEM stores.
    fn transfer(&self, _header: Header) -> Result<(), i32> { Err(EIO) }
}

pub type BlobGrant = (alloc::boxed::Box<dyn Lease>, Vec<Word>);

pub trait Renderer {
    fn usage(&self) -> Result<nanami_uapi::gpu::renderer::ClientUsage, i32>;
    fn blob(&self, blob: u64, bytes: Word, flags: u32) -> Result<BlobGrant, i32>;
    fn queue_blob(&self, blob: u64, bytes: Word, flags: u32) -> Result<Option<Word>, i32>;
    fn take_blob(&self) -> Result<BlobGrant, i32>;
    fn submit(&self, control: &[u8], ring: Option<u32>) -> Result<(), i32>;
    fn submit_unfenced(&self, control: &[u8]) -> Result<(), i32> {
        self.submit(control, None)
    }
    fn defer(&self, control: &[u8], ring: u32) -> Result<u32, i32>;
    fn notification(&self) -> Word { 0 }
    fn poll(&self) -> Result<(u32, u32), i32>;
    /// No more submissions can arrive through this open file description.
    fn finish_submissions(&self);
    fn attach(&self, lease: Rc<dyn Lease>) -> Result<Rc<dyn Lease>, i32>;
}

// Keep the renderer and the actual BO list alive even after the issuing
// process exits. One service request retires all ready bits of a context.
pub struct Timeline {
    pub renderer: Rc<dyn Renderer>,
    pub notification: Word,
    pub deadline: Word,
    pub delay_ms: u8,
    pub flights: Vec<Flight>,
}

// Retain the actual producer independently of guest descriptor reuse.
pub struct BlobFlight {
    pub renderer: Rc<dyn Renderer>,
    pub broker: Rc<Broker>,
    pub token: u64,
    pub notification: Word,
}

pub struct Flight {
    pub bit: u32,
    pub submitted: Word,
    pub completion: Completion,
    pub pins: Vec<Rc<dyn Lease>>,
}

pub struct FenceProfile {
    pub queries: Word,
    pub wakes: Word,
    pub ns: Vec<Word>,
}

#[derive(Clone, Copy, Default)]
pub struct Header {
    pub token: u64,
    pub blob: u64,
    pub bytes: u64,
    pub op: u32,
    pub context: u32,
    pub resource: u32,
    pub flags: u32,
    pub ring: u32,
    pub length: u32,
}

impl Header {
    pub fn encode(self) -> [u8; 48] {
        let mut out = [0; 48];
        for (index, value) in [self.token, self.blob, self.bytes].iter().enumerate() {
            let start = index * 8;
            out[start..start + 8].copy_from_slice(&value.to_le_bytes());
        }
        for (index, value) in [
            self.op,
            self.context,
            self.resource,
            self.flags,
            self.ring,
            self.length,
        ]
        .iter()
        .enumerate()
        {
            let start = 24 + index * 4;
            out[start..start + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    }
}

pub struct Pending {
    pub pid: Word,
    pub output: Word,
    // A blocked import holds the exact range, independent of descriptor reuse.
    pub import: Option<super::DmaBuf>,
    pub status: Cell<Option<i32>>,
    pub broker: Weak<Broker>,
    pub token: u64,
}

impl Pending {
    // Only the supervisor touches the queue. Drop an unconsumed request
    // immediately. A dispatched one keeps its token for a late reply so
    // the worker can release any context or resource it created.
    pub fn expire(&self, error: i32) {
        let Some(broker) = self.broker.upgrade() else {
            return;
        };
        let mut queue = broker.queue.borrow_mut();
        if let Some((_, completion)) = queue.active.get(&self.token) {
            completion.finish(error);
        } else if let Some(index) = queue.jobs.iter().position(|j| j.header.token == self.token) {
            if let Some(completion) = queue.jobs.remove(index).and_then(|j| j.completion) {
                completion.finish(error);
            }
        }
    }
}

/// Timestamp the supervisor-observed signal, never the later query.
#[derive(Clone, Copy, Default)]
pub struct Signal {
    pub status: i32,
    pub time_ns: u64,
}

impl Signal {
    pub fn include(&mut self, other: Self) {
        if self.status == 0 {
            self.status = other.status;
        }
        self.time_ns = self.time_ns.max(other.time_ns);
    }
}

// Only the session supervisor can touch these cells. Keeping the count
// on the fence also handles merged snapshots and closed BO handles.
#[derive(Default)]
pub struct FenceState {
    signal: Cell<Option<Signal>>,
    pub(super) waiters: Cell<Word>,
}

impl FenceState {
    pub fn get(&self) -> Option<Signal> {
        self.signal.get()
    }

    pub fn set(&self, value: Option<Signal>) {
        self.signal.set(value);
    }

    pub fn has_waiter(&self) -> bool {
        self.waiters.get() != 0
    }
}

pub type Fence = Rc<FenceState>;

pub struct Completion {
    pub pending: Option<Weak<Pending>>,
    pub fence: Option<Fence>,
    pub lost: Rc<Cell<bool>>,
}

impl Completion {
    pub fn finish(&self, status: i32) {
        self.finish_at(status, 0);
    }

    pub fn finish_at(&self, status: i32, time_ns: u64) {
        if let Some(waiter) = self.pending.as_ref().and_then(Weak::upgrade) {
            waiter.status.set(Some(status));
        }
        if let Some(fence) = &self.fence {
            fence.set(Some(Signal { status, time_ns }));
        }
        if status != 0 {
            self.lost.set(true);
        }
    }
}

pub struct Job {
    pub header: Header,
    pub waits: Vec<super::syncobj::Snapshot>,
    pub command: Vec<u8>,
    pub completion: Option<Completion>,
    // The client can close its handles while a dependency is pending.
    pub pins: Vec<Rc<dyn Lease>>,
}

/// One private native connection per worker. No handles from this
/// context can be imported through a Linux render node.
#[derive(Default)]
pub struct Native {
    pub webgpu: bool,
    /// Only native WebGPU can opt in to a separate supervised Vulkan
    /// provider. Its dispatch queue never accepts VirtGPU commands.
    pub provider: Option<Rc<Broker>>,
    pub fd: Word,
    pub memory: Word,
    pub session: Word,
    pub owner: Word,
    pub attached: bool,
    pub submitted: Option<Header>,
    pub closed: bool,
}

#[derive(Default)]
pub struct Queue {
    pub native: Option<Native>,
    pub jobs: VecDeque<Job>,
    pub active: BTreeMap<u64, (Header, Completion)>,
    // v2 and v5. The single consumer acknowledges the last unfenced
    // submission by requesting its successor. Errors still name the token.
    pub unfenced: Option<(Header, Completion)>,
    pub next_token: u64,
    pub next_resource: u32,
    pub open_errors: Option<(nanami_uapi::RequestError, u32)>,
}

impl Queue {
    // Browsers can probe a lost device once for every new render fd.
    // Keep trying every OPEN, but bound serial output per session.
    pub fn record_open_error(&mut self, error: nanami_uapi::RequestError) -> Option<u32> {
        let count = match self.open_errors {
            Some((last, n)) if last == error => n.saturating_add(1),
            _ => 1,
        };
        self.open_errors = Some((error, count));
        (count == 1 || (count >= 16 && count.is_power_of_two())).then_some(count)
    }

    // Poll and RECEIVE must select the same work. Preserve ordering
    // within a context (including UNREF and CLOSE), while independent
    // contexts can dispatch past one awaiting an external fence.
    pub fn ready_index(&self) -> Option<usize> {
        for (index, job) in self.jobs.iter().enumerate() {
            if job.waits.iter().any(|fence| fence.get().is_none()) {
                continue;
            }
            if index == 0
                || !self
                    .jobs
                    .iter()
                    .take(index)
                    .any(|prior| prior.header.context == job.header.context)
            {
                return Some(index);
            }
        }
        None
    }

    pub fn has_capacity(&self) -> bool {
        self.jobs.len() + self.active.len() + usize::from(self.unfenced.is_some()) < MAX_JOBS
    }

    // Teardown commands have no reply. The resource and context limits
    // bound this reserve even when the renderer stops consuming requests.
    pub fn retire(&mut self, op: u32, context: u32, resource: u32) {
        self.retire_with_pins(op, context, resource, Vec::new());
    }

    pub fn retire_with_pins(&mut self, op: u32, context: u32, resource: u32, pins: Vec<Rc<dyn Lease>>) {
        self.jobs.push_back(Job {
            header: Header {
                op,
                context,
                resource,
                ..Header::default()
            },
            command: Vec::new(),
            waits: Vec::new(),
            pins,
            completion: None,
        });
    }
}

// Immutable transport capabilities belong to the supervisor. Never share
// queues, context numbers or buffer handles between graphics sessions.
pub struct Adapter {
    pub caps: Rc<[u8]>,
    pub features: Word,
    // Every session in this supervisor targets the same serial service.
    pub release_badge: Option<Rc<Cell<Word>>>,
}

// A direct provider lives with its graphics session. An optional worker
// lives only while its control file is open. Keeping a weak reference here
// preserves hangup and pending-fence error delivery on worker exit.
pub enum Provider {
    Service(Rc<Broker>),
    Worker(Weak<Broker>),
}

impl Provider {
    pub fn broker(&self) -> Option<Rc<Broker>> {
        match self {
            Self::Service(broker) => Some(broker.clone()),
            Self::Worker(worker) => worker.upgrade(),
        }
    }
}

pub struct Broker {
    pub caps: Rc<[u8]>,
    pub abi: u32,
    pub version: u32,
    pub features: Word,
    pub queue: RefCell<Queue>,
}

impl Broker {
    pub fn imports(&self) -> bool {
        self.abi >= IMPORT_ABI || (self.abi == DRIVER_ABI
            && self.features & nanami_uapi::gpu::venus::render::SHARED_BLOBS != 0)
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        let queue = self.queue.get_mut();
        for job in &queue.jobs {
            if let Some(completion) = &job.completion {
                completion.finish(EIO);
            }
        }
        if let Some((_, completion)) = &queue.unfenced {
            completion.finish(EIO);
        }
        for (_, completion) in queue.active.values() {
            completion.finish(EIO);
        }
    }
}

#[derive(Clone, Copy)]
pub struct Linear {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub cpp: u32,
}

pub struct Resource {
    pub id: u32,
    pub linear: Option<Linear>,
    pub attachment: Option<Rc<dyn Lease>>,
}

pub struct Render {
    pub broker: Weak<Broker>,
    pub driver: Option<Rc<dyn Renderer>>,
    pub context: u32,
    pub rings: u32,
    pub resources: BTreeMap<u32, Resource>,
    pub lost: Rc<Cell<bool>>,
}

impl Render {
    pub fn release(&mut self, handle: u32) {
        if let Some(resource) = self.resources.remove(&handle) {
            if self.driver.is_some() { return; }
            if let Some(broker) = self.broker.upgrade() {
                broker
                    .queue
                    .borrow_mut()
                    .retire(UNREF, self.context, resource.id);
            }
        }
    }
}

impl Drop for Render {
    fn drop(&mut self) {
        if let Some(driver) = &self.driver {
            // A pending fence can retain the renderer even after the last
            // file and broker are gone. Signal the end of submission first.
            driver.finish_submissions();
        }
        if let Some(broker) = self.broker.upgrade() {
            let mut queue = broker.queue.borrow_mut();
            if broker.abi == DRIVER_ABI {
                // The driver's resources have independent mapping leases.
                // No unrelated description may inherit these blocked jobs.
                queue.jobs.retain(|job| {
                    // A retired lease keeps its own service context alive.
                    // Let it leave the queue when the provider is available.
                    if job.header.context != self.context || job.header.op == UNREF { return true; }
                    if let Some(c) = &job.completion { c.finish(EIO); }
                    false
                });
                return;
            }
            // An exiting client may leave a live decoder on one of
            // these blobs. Stop the context and its ring threads before
            // releasing their backing stores. Explicit GEM_CLOSE while
            // the context is live still detaches its individual resource.
            if self.rings != 0 {
                queue.retire(CLOSE, self.context, 0);
            }
            for resource in self.resources.values() {
                queue.retire(UNREF, self.context, resource.id);
            }
        }
    }
}
