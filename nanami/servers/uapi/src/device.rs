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

pub const ACPI_ROUTE_NOTIFICATION: Word = 1;

pub const STORAGE_PENDING: Word = 0;

pub const STORAGE_SELECTED: Word = 1;

pub const STORAGE_NOT_SELECTED: Word = 2;

pub const STORAGE_AMBIGUOUS: Word = 3;
