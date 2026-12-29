//! Fixed-width, pointer-free copy of the selected Vulkan renderer's
//! capabilities. Driver features do not grant transport rights.
pub const EXTERNAL_MEMORY: u32 = 1 << 0;
pub const EXTERNAL_SEMAPHORE: u32 = 1 << 1;
pub const TIMELINE_SEMAPHORE: u32 = 1 << 2;
pub const HOST_VISIBLE: u32 = 1 << 3;
pub const IMAGE_MODIFIERS: u32 = 1 << 4;

/// Device-wide private render buffers, in 4 KiB pages. Reserved includes
/// idle and quarantined extents. Imports and CPU aliases do not add pages.
/// Display surfaces, PPGTTs, control queues and CPU-only storage are excluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferMemory {
    pub live: u32,
    pub peak: u32,
    pub reserved: u32,
    pub budget: u32,
}

impl BufferMemory {
    pub fn encode(self) -> (usize, usize) {
        (self.live as usize | (self.peak as usize) << 32,
         self.reserved as usize | (self.budget as usize) << 32)
    }

    pub fn decode(usage: usize, capacity: usize) -> Option<Self> {
        let live = usage as u32;
        let peak = (usage >> 32) as u32;
        let reserved = capacity as u32;
        let budget = (capacity >> 32) as u32;
        (budget != 0 && live <= peak && peak <= reserved && reserved <= budget)
            .then_some(Self { live, peak, reserved, budget })
    }
}

/// Per producer. Only a driver which can confirm local hardware
/// retirement may answer this query. A missing timestamp contributes
/// a completion but no sample. CPU time and host forwarding are excluded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientUsage {
    pub completed: u32,
    pub samples: u32,
    pub engine_ns: u64,
}

impl ClientUsage {
    pub fn encode(self) -> (usize, usize) {
        (self.completed as usize | (self.samples as usize) << 32, self.engine_ns as usize)
    }

    pub fn decode(counts: usize, ns: usize) -> Option<Self> {
        let completed = counts as u32;
        let samples = (counts >> 32) as u32;
        if samples > completed || (samples == 0) != (ns == 0) {
            return None;
        }
        Some(Self { completed, samples, engine_ns: ns as u64 })
    }
}

/// Device-wide counters for the local hardware render engine. One job is
/// one actual batch posting. These include the boot probes and saturate.
/// Forwarding a command or rendering a frame on the CPU cannot count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub submitted: u32,
    pub completed: u32,
    pub interrupts: u32,
    pub interrupt_mode: bool,
    pub fault: QueueFault,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum QueueFault {
    #[default]
    None = 0,
    InterruptSetup = 1,
    InterruptArm = 2,
    InterruptDelivery = 3,
    EngineReset = 4,
    RetirementUnknown = 5,
}

impl Activity {
    pub fn encode(self) -> (usize, usize) {
        (
            self.submitted as usize | (self.completed as usize) << 32,
            self.interrupts as usize | (self.interrupt_mode as usize) << 32
                | (self.fault as usize) << 40,
        )
    }

    pub fn decode(counts: usize, details: usize) -> Option<Self> {
        let submitted = counts as u32;
        let completed = (counts >> 32) as u32;
        let interrupts = details as u32;
        let interrupt_mode = (details >> 32) & 1 != 0;
        let fault = match details >> 40 {
            0 => QueueFault::None,
            1 => QueueFault::InterruptSetup,
            2 => QueueFault::InterruptArm,
            3 => QueueFault::InterruptDelivery,
            4 => QueueFault::EngineReset,
            5 => QueueFault::RetirementUnknown,
            _ => return None,
        };
        if details & (0xfe << 32) != 0 || interrupts > completed || completed > submitted
            || (!interrupt_mode && (interrupts != 0 || matches!(fault, QueueFault::InterruptSetup
                | QueueFault::InterruptArm | QueueFault::InterruptDelivery)))
        {
            return None;
        }
        Some(Self { submitted, completed, interrupts, interrupt_mode, fault })
    }
}

/// Why the driver stopped waiting for a submitted batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StallReason {
    Timeout = 1,
    TimerFailed = 2,
    InvalidCompletion = 3,
}

/// Final observations before resetting a queue. The bits indicate
/// positive observations only. No queue addresses, raw register values,
/// process identity or command contents cross the service boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueStall {
    pub reason: StallReason,
    pub sleeps: u32,
    pub fence: bool,
    pub context_saved: bool,
    pub idle: bool,
    pub address_fault: bool,
    pub engine_error: bool,
    pub unreadable: bool,
}

impl QueueStall {
    pub fn encode(self) -> (usize, usize) {
        let flags = self.fence as usize | (self.context_saved as usize) << 1
            | (self.idle as usize) << 2 | (self.address_fault as usize) << 3
            | (self.engine_error as usize) << 4 | (self.unreadable as usize) << 5;
        (self.reason as usize | (flags << 8), self.sleeps as usize)
    }

    pub fn decode(status: usize, sleeps: usize) -> Option<Self> {
        if status >> 14 != 0 {
            return None;
        }
        let reason = match status & 0xff {
            1 => StallReason::Timeout,
            2 => StallReason::TimerFailed,
            3 => StallReason::InvalidCompletion,
            _ => return None,
        };
        Some(Self {
            reason,
            sleeps: u32::try_from(sleeps).ok()?,
            fence: status & (1 << 8) != 0,
            context_saved: status & (1 << 9) != 0,
            idle: status & (1 << 10) != 0,
            address_fault: status & (1 << 11) != 0,
            engine_error: status & (1 << 12) != 0,
            unreadable: status & (1 << 13) != 0,
        })
    }
}

/// Device-wide clock readings at queue retirement in MHz. The requested
/// rate is the last sampled software request (zero if unset). The rated
/// maximum is a hardware capability, not a limit on individual readings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueFrequency {
    pub samples: u32,
    pub last: u16,
    pub requested: u16,
    pub minimum: u16,
    pub rated: u16,
    pub peak: u16,
    pub mean: u16,
}

impl QueueFrequency {
    pub fn encode(self) -> (usize, usize) {
        (
            self.samples as usize | (self.last as usize) << 32 | (self.requested as usize) << 48,
            self.minimum as usize | (self.rated as usize) << 16
                | (self.peak as usize) << 32 | (self.mean as usize) << 48,
        )
    }

    pub fn decode(status: usize, rates: usize) -> Option<Self> {
        let value = Self {
            samples: status as u32,
            last: (status >> 32) as u16,
            requested: (status >> 48) as u16,
            minimum: rates as u16,
            rated: (rates >> 16) as u16,
            peak: (rates >> 32) as u16,
            mean: (rates >> 48) as u16,
        };
        if value.samples == 0 || value.minimum == 0 || value.minimum > value.rated
            || value.last == 0 || value.last > value.peak || value.mean == 0 || value.mean > value.peak
            || (value.samples == 1 && (value.mean != value.peak || value.last != value.peak))
        {
            return None;
        }
        Some(value)
    }
}

/// Lifetime totals for successfully timed retirements. A delayed job
/// needed a timer sleep while waiting for the context, fence or idle.
/// This includes CPU scheduling and interrupt delivery, not just GPU work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueTiming {
    pub samples: u32,
    pub delayed: u32,
    pub total_ns: u64,
}

impl QueueTiming {
    pub fn encode(self) -> (usize, usize) {
        (self.samples as usize | (self.delayed as usize) << 32, self.total_ns as usize)
    }

    pub fn decode(counts: usize, total_ns: usize) -> Option<Self> {
        let samples = counts as u32;
        let delayed = (counts >> 32) as u32;
        if delayed > samples || (samples == 0 && total_ns != 0) {
            return None;
        }
        Some(Self { samples, delayed, total_ns: total_ns as u64 })
    }
}

/// Diagnostic for a local renderer that failed before accepting work.
/// Only the trusted startup workload can supply a Vulkan phase and
/// result. Neither this diagnostic nor a successful phase certifies a GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupFailure {
    Firmware,
    AddressSpace,
    Ownership,
    Topology,
    BusMaster,
    CachePolicy,
    Engine,
    Blitter,
    Submission,
    /// One-based trusted probe index and comparison results only.
    Memory {
        batch: u32,
        first_ok: bool,
        last_ok: bool,
        neighbors_ok: bool,
        interior_ok: bool,
    },
    Driver,
    Vulkan { phase: u32, result: i32, checked: u32 },
    Endpoint,
    Device(crate::device::DisplayStage),
    // Local engine setup before the first descriptor. Keep MMIO and
    // DMA addresses, as well as raw register values, in the driver.
    Workarounds,
    BatchRegisters,
    ObjectPolicy,
    ContextMemory,
    ContextMapping,
    StatusPage,
    StatusPointer,
    ExecutionLists,
    CommandParser,
}

impl StartupFailure {
    pub fn encode(self) -> (usize, usize) {
        use StartupFailure::*;
        let tag = match self {
            Firmware => 1,
            AddressSpace => 2,
            Ownership => 3,
            Topology => 4,
            BusMaster => 5,
            CachePolicy => 6,
            Engine => 7,
            Blitter => 8,
            Submission => 9,
            Driver => 10,
            Vulkan { phase, result, checked } => {
                return (11 | (phase as usize) << 32, result as u32 as usize | (checked as usize) << 32);
            }
            Endpoint => 12,
            Workarounds => 15,
            BatchRegisters => 16,
            ObjectPolicy => 17,
            ContextMemory => 18,
            ContextMapping => 19,
            StatusPage => 20,
            StatusPointer => 21,
            ExecutionLists => 22,
            CommandParser => 23,
            Device(stage) => return (13, stage as usize),
            Memory { batch, first_ok, last_ok, neighbors_ok, interior_ok } => {
                let checks = first_ok as usize | (last_ok as usize) << 1
                    | (neighbors_ok as usize) << 2 | (interior_ok as usize) << 3;
                return (14, (batch as usize) << 32 | checks);
            }
        };
        (tag, 0)
    }

    pub fn decode(tag: usize, detail: usize) -> Option<Self> {
        use StartupFailure::*;
        if tag as u32 == 11 {
            return Some(Vulkan {
                phase: (tag >> 32) as u32,
                result: detail as i32,
                checked: (detail >> 32) as u32,
            });
        }
        if tag == 13 {
            return crate::device::DisplayStage::decode(detail).map(Device);
        }
        if tag == 14 {
            let batch = (detail >> 32) as u32;
            // At least one check failed. No reserved low-word bits.
            return (batch != 0 && (detail as u32) < 15).then_some(Memory {
                batch,
                first_ok: detail & 1 != 0,
                last_ok: detail & 2 != 0,
                neighbors_ok: detail & 4 != 0,
                interior_ok: detail & 8 != 0,
            });
        }
        if detail != 0 {
            return None;
        }
        Some(match tag {
            1 => Firmware,
            2 => AddressSpace,
            3 => Ownership,
            4 => Topology,
            5 => BusMaster,
            6 => CachePolicy,
            7 => Engine,
            8 => Blitter,
            9 => Submission,
            10 => Driver,
            12 => Endpoint,
            15 => Workarounds,
            16 => BatchRegisters,
            17 => ObjectPolicy,
            18 => ContextMemory,
            19 => ContextMapping,
            20 => StatusPage,
            21 => StatusPointer,
            22 => ExecutionLists,
            23 => CommandParser,
            _ => return None,
        })
    }
}

/// Discovery alone cannot certify execution. A forwarding transport
/// cannot infer the host's GPU or CPU from a Venus capset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Disabled = 0,
    QueueUnavailable = 1,
    SubmissionFailed = 2,
    DriverFailed = 3,
    ReadbackFailed = 4,
    ServiceFailed = 5,
    Verified = 6,
    Lost = 7,
    Forwarded = 8,
}

impl State {
    /// A forwarded renderer accepts clients but may run on a CPU.
    pub fn accepts_clients(self) -> bool {
        matches!(self, Self::Verified | Self::Forwarded)
    }

    pub fn startup_failed(self) -> bool {
        use State::*;
        matches!(self, QueueUnavailable | SubmissionFailed | DriverFailed | ReadbackFailed | ServiceFailed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub vendor: u16,
    pub device: u16,
    pub revision: u8,
    pub checked_pixels: u32,
}

impl Status {
    /// A functional display endpoint with no Vulkan device.
    pub const DISPLAY_ONLY: Self = Self {
        state: State::Disabled,
        vendor: 0,
        device: 0,
        revision: 0,
        checked_pixels: 0,
    };

    pub fn encode(self) -> (usize, usize) {
        let id = self.vendor as usize | (self.device as usize) << 16 | (self.revision as usize) << 32;
        (id, self.state as usize | (self.checked_pixels as usize) << 32)
    }

    pub fn decode(id: usize, result: usize) -> Option<Self> {
        use State::*;
        let state = match result as u32 {
            0 => Disabled, 1 => QueueUnavailable, 2 => SubmissionFailed, 3 => DriverFailed,
            4 => ReadbackFailed, 5 => ServiceFailed, 6 => Verified, 7 => Lost, 8 => Forwarded,
            _ => return None,
        };
        let checked_pixels = (result >> 32) as u32;
        if id >> 40 != 0 || (state == Verified) != (checked_pixels != 0)
            || (state == Verified && id as u16 == 0) || (state == Forwarded && id != 0)
        {
            return None;
        }
        Some(Self { state, vendor: id as u16, device: (id >> 16) as u16,
            revision: (id >> 32) as u8, checked_pixels })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub vendor_id: u32,
    pub device_id: u32,
    pub device_type: u32,
    pub api_version: u32,
    pub driver_version: u32,
    pub driver_id: u32,
    pub features: u32,
    pub queried: u32,
    pub device_uuid: [u8; 16],
    pub driver_uuid: [u8; 16],
}

const _: () = assert!(core::mem::size_of::<DeviceInfo>() == 64);

impl DeviceInfo {
    /// None means that at least one of the requested bits was not queried.
    pub fn supports(&self, mask: u32) -> Option<bool> {
        (mask != 0 && self.queried & mask == mask).then_some(self.features & mask == mask)
    }
}

impl core::fmt::Display for DeviceInfo {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "type={} vendor={:#x} device={:#x} driver={} revision={:#x} api={:#x} features={:#x} queried={:#x} uuid={:032x} driver-uuid={:032x}",
            self.device_type, self.vendor_id, self.device_id, self.driver_id,
            self.driver_version, self.api_version, self.features, self.queried,
            u128::from_be_bytes(self.device_uuid), u128::from_be_bytes(self.driver_uuid)
        )
    }
}
