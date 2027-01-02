#[cfg(target_arch = "x86_64")]
pub mod message;
pub use nanami_uapi::device::*;

use a9n_abi::CapabilityDescriptor;

use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

pub fn isa_irq_route(service: CapabilityDescriptor, irq: Word) -> Result<IrqRoute, RequestError> {
    let (status, number, flags) = call_port(service, DEVICE_MANAGER_REQUEST_ISA_IRQ_ROUTE, irq, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK { return Err(RequestError::Status(status)); }
    IrqRoute::from_parts(number, flags).ok_or(RequestError::Protocol)
}

pub fn report_display_probe(
    service: CapabilityDescriptor,
    ready: bool,
) -> Result<(), RequestError> {
    send_display_probe(service, ready, 0)
}

pub fn decline_display_probe(
    service: CapabilityDescriptor,
    failure: DisplayFailure,
) -> Result<(), RequestError> {
    send_display_probe(service, false, failure.encode())
}

fn send_display_probe(
    service: CapabilityDescriptor,
    ready: bool,
    failure: Word,
) -> Result<(), RequestError> {
    let (status, _, _) = call_port(
        service,
        DEVICE_MANAGER_REQUEST_DISPLAY_PROBE,
        ready as Word,
        failure,
        0,
        0,
        if failure == 0 { 2 } else { 3 },
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

pub fn display_failure(service: CapabilityDescriptor) -> Result<Option<DisplayFailure>, RequestError> {
    let (status, value, reserved) =
        call_port(service, DEVICE_MANAGER_REQUEST_DISPLAY_FAILURE, 0, 0, 0, 0, 1)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if reserved != 0 {
        return Err(RequestError::Protocol);
    }
    if value == 0 {
        return Ok(None);
    }
    DisplayFailure::decode(value).map(Some).ok_or(RequestError::Protocol)
}

/// None means ACPI resolution is still in progress; Some(None) means no route.
pub fn usb_irq(
    service: CapabilityDescriptor,
    index: Word,
) -> Result<Option<Option<IrqRoute>>, RequestError> {
    let (status, ready, irq) =
        call_port(service, DEVICE_MANAGER_REQUEST_USB_IRQ, index, 0, 0, 0, 2)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if ready > 1 || (irq != 0 && IrqRoute::decode(irq).is_none()) {
        return Err(RequestError::Protocol);
    }
    Ok((ready != 0).then_some(IrqRoute::decode(irq)))
}

/// The USB owner sets up message delivery on its assigned PCI function.
pub fn usb_pci_function(
    service: CapabilityDescriptor,
    index: Word,
) -> Result<crate::pci::Address, RequestError> {
    let (status, address, _) = call_port(
        service, DEVICE_MANAGER_REQUEST_USB_FUNCTION, index, 0, 0, 0, 2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    crate::pci::Address::from_packed(address).ok_or(RequestError::Protocol)
}

/// Only acpi-server can inspect unresolved boot-selected USB PCI functions.
pub fn usb_pci_route(
    service: CapabilityDescriptor,
    index: Word,
) -> Result<Option<(Word, u8)>, RequestError> {
    let (status, address, pin) = call_port(
        service,
        DEVICE_MANAGER_REQUEST_USB_PCI_ROUTE,
        index,
        0,
        0,
        0,
        2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if pin == 0 {
        return Ok(None);
    }
    if address & !0x00ff_1f07 != 0 || pin > 4 {
        return Err(RequestError::Protocol);
    }
    Ok(Some((address, pin as u8)))
}

pub fn report_usb_irq(
    service: CapabilityDescriptor,
    index: Word,
    irq: Option<IrqRoute>,
) -> Result<(), RequestError> {
    let (status, _, _) = call_port(
        service,
        DEVICE_MANAGER_REQUEST_USB_IRQ_REPORT,
        index,
        irq.map_or(0, IrqRoute::encode),
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

/// RSDP is delegated only to the boot-selected ACPI server.
pub fn acpi_rsdp(service_port: CapabilityDescriptor) -> Result<Word, RequestError> {
    let (status, rsdp, _) = call_port(
        service_port,
        DEVICE_MANAGER_REQUEST_ACPI_RSDP,
        0,
        0,
        0,
        0,
        1,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if rsdp == 0 {
        return Err(RequestError::Unsupported);
    }
    Ok(rsdp)
}

mod storage;
pub use storage::{select_storage_root, select_storage_root_on_port};

#[derive(Clone, Copy)]
pub struct UsbControllerResource {
    pub physical: Word,
    pub bytes: Word,
    pub irq: Option<IrqRoute>,
}

/// Controller resources are visible only to the boot-selected USB driver.
pub fn usb_controller(
    service_port: CapabilityDescriptor,
    index: Word,
) -> Result<Option<UsbControllerResource>, RequestError> {
    let (status, physical, details) = call_port(
        service_port,
        DEVICE_MANAGER_REQUEST_USB_CONTROLLER,
        index,
        0,
        0,
        0,
        2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if physical == 0 {
        return Ok(None);
    }
    let exponent = details & 31;
    let irq = details >> 5;
    if physical & 4095 != 0 || !(12..=20).contains(&exponent) || (irq != 0 && IrqRoute::decode(irq).is_none()) {
        return Err(RequestError::Protocol);
    }
    let bytes = 1usize << exponent;
    Ok(Some(UsbControllerResource {
        physical,
        bytes,
        irq: IrqRoute::decode(irq),
    }))
}

pub fn hpet_mmio_base(service_port: CapabilityDescriptor) -> Result<Word, RequestError> {
    let (status, base, _) = call_port(
        service_port,
        DEVICE_MANAGER_REQUEST_HPET_MMIO_BASE,
        0,
        0,
        0,
        0,
        1,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if base == 0 {
        return Err(RequestError::Protocol);
    }
    Ok(base)
}

/// Only the boot-selected USB driver may request this counter view. It must
/// never write HPET registers: hpet-server remains the sole timer owner.
pub fn hpet_counter_base(service_port: CapabilityDescriptor) -> Result<Word, RequestError> {
    let (status, base, _) = call_port(
        service_port,
        DEVICE_MANAGER_REQUEST_HPET_COUNTER_BASE,
        0,
        0,
        0,
        0,
        1,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if base == 0 {
        return Err(RequestError::Unsupported);
    }
    Ok(base)
}
