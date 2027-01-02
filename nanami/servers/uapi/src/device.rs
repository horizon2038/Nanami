use crate::Word;

/// User-level allocation request only; never passed to InterruptRegion.
pub const IRQ_MESSAGE_REQUEST: Word = Word::MAX;
pub const IRQ_CPU_COUNT_MAX: usize = 64;
/// PC99 logical resource -> vector convention, not an MSI message format.
pub const PC99_MSI_IRQ_BASE: Word = 1usize << 32;
pub const PC99_DEVICE_VECTOR_FIRST: Word = 0x30;
pub const PC99_DEVICE_VECTOR_END: Word = 0xf0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrqReceiver {
    pub receive_id: Word,
    pub target_id: Word,
}

/// Firmware input attributes, independent of a receiving CPU/vector or badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IrqRoute {
    pub number: Word,
    pub level: bool,
    pub low: bool,
}
impl IrqRoute {
    pub const fn flags(self) -> Word { 4 | self.level as Word | ((self.low as Word) << 1) }
    pub fn from_parts(number: Word, flags: Word) -> Option<Self> {
        if number > u32::MAX as Word || flags & !7 != 0 || flags & 4 == 0 { return None; }
        Some(Self { number, level: flags & 1 != 0, low: flags & 2 != 0 })
    }
    pub fn encode(self) -> Word { self.number | (self.flags() << 32) }
    pub fn decode(value: Word) -> Option<Self> { Self::from_parts(value & u32::MAX as Word, value >> 32) }
    pub const fn pci(number: Word) -> Self {
        Self { number, level: true, low: cfg!(target_arch = "x86_64") }
    }
}

pub const DEVICE_MANAGER_SERVICE: &str = "device-manager";

pub const DEVICE_MANAGER_REQUEST_HPET_MMIO_BASE: Word = 0xd001;

pub const DEVICE_MANAGER_REQUEST_USB_CONTROLLER: Word = 0xd002;
/// PCI function for one controller assigned to the requesting USB driver.
pub const DEVICE_MANAGER_REQUEST_USB_FUNCTION: Word = 0xd00c;

pub const DEVICE_MANAGER_REQUEST_STORAGE_PROBE: Word = 0xd003;

pub const DEVICE_MANAGER_REQUEST_ACPI_RSDP: Word = 0xd004;

pub const DEVICE_MANAGER_REQUEST_USB_IRQ: Word = 0xd005;

pub const DEVICE_MANAGER_REQUEST_USB_PCI_ROUTE: Word = 0xd006;

pub const DEVICE_MANAGER_REQUEST_USB_IRQ_REPORT: Word = 0xd007;

/// Counter reads for the boot-selected USB driver; does not delegate timer IRQs
/// or ownership of HPET configuration/comparators.
pub const DEVICE_MANAGER_REQUEST_HPET_COUNTER_BASE: Word = 0xd008;
/// ISA input -> firmware GSI/attributes, available before timer-service/AML.
pub const DEVICE_MANAGER_REQUEST_ISA_IRQ_ROUTE: Word = 0xd00a;
/// Only the manager-selected graphics driver may report initial success/failure.
pub const DEVICE_MANAGER_REQUEST_DISPLAY_PROBE: Word = 0xd009;
/// Read-only. The optional reason for declining the native display survives
/// the probing process. Zero means there is no diagnostic.
pub const DEVICE_MANAGER_REQUEST_DISPLAY_FAILURE: Word = 0xd00b;

/// Boot phases shared by display discovery and local rendering. No MMIO
/// values, physical addresses or per-client state cross the interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DisplayStage {
    Spawn = 1,
    Discovery = 2,
    PciLayout = 3,
    Mapping = 4,
    Firmware = 5,
    Scanout = 6,
    Forcewake = 7,
    Inventory = 8,
    EngineIdle = 9,
    Reset = 10,
    ClockPolicy = 11,
    DisplayResume = 12,
    Registration = 13,
    Transport = 14,
    Dma = 15,
}

impl DisplayStage {
    pub fn decode(value: Word) -> Option<Self> {
        use DisplayStage::*;
        Some(match value {
            1 => Spawn,
            2 => Discovery,
            3 => PciLayout,
            4 => Mapping,
            5 => Firmware,
            6 => Scanout,
            7 => Forcewake,
            8 => Inventory,
            9 => EngineIdle,
            10 => Reset,
            11 => ClockPolicy,
            12 => DisplayResume,
            13 => Registration,
            14 => Transport,
            15 => Dma,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayFailure {
    pub stage: DisplayStage,
    pub vendor: u16,
    pub device: u16,
}

impl DisplayFailure {
    pub const fn encode(self) -> Word {
        (self.stage as Word) << 32 | (self.vendor as Word) << 16 | self.device as Word
    }

    pub fn decode(word: Word) -> Option<Self> {
        let stage = DisplayStage::decode(word >> 32)?;
        let vendor = (word >> 16) as u16;
        let device = word as u16;
        if matches!(stage, DisplayStage::Spawn | DisplayStage::Discovery) {
            if vendor != 0 || device != 0 {
                return None;
            }
        } else if vendor == 0 || vendor == u16::MAX {
            return None;
        }
        Some(Self { stage, vendor, device })
    }
}

pub const ACPI_ROUTE_NOTIFICATION: Word = 1;

pub const STORAGE_PENDING: Word = 0;

pub const STORAGE_SELECTED: Word = 1;

pub const STORAGE_NOT_SELECTED: Word = 2;

pub const STORAGE_AMBIGUOUS: Word = 3;
