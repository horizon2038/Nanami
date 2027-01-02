#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
extern crate self as nanami_uapi;

use std::cell::RefCell;
pub type Word = usize;
const SLOT_PCI_SERVICE: Word = 16;
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
pub const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 3;
#[derive(Debug, PartialEq)]
pub enum RequestError {
    InvalidArgument,
    Unsupported,
    Protocol,
    Transport,
    Status(Word),
}
pub mod device {
    pub use crate::device_uapi::{IrqRoute, PC99_DEVICE_VECTOR_FIRST, PC99_DEVICE_VECTOR_END};
    #[derive(Debug)]
    pub struct UsbControllerResource {
        pub physical: usize,
        pub bytes: usize,
        pub irq: Option<IrqRoute>,
    }
}
#[path = "../../../nanami/servers/uapi/src/device.rs"]
mod device_uapi;
#[macro_export]
macro_rules! println { ($($arg:tt)*) => { { let _ = format_args!($($arg)*); } }; }
pub mod ipc {
    pub fn process_slot_descriptor(slot: usize) -> usize {
        slot
    }
}
pub fn connect_service_by_name(_: &str, _: Word) -> Result<(), RequestError> {
    Ok(())
}
pub fn yield_now() {}
pub mod registry {
    pub fn connect_boot_service(_: &str, _: usize) -> Result<(), crate::RequestError> {
        Ok(())
    }
}
#[path = "../../../nanami/servers/libs/nanami-client/src/pci.rs"]
mod pci_client;
#[path = "../../../nanami/servers/uapi/src/pci.rs"]
mod pci_uapi;
pub mod pci {
    pub use crate::pci_client::{disable_message_interrupts, prepare_message_routes, probe_bar, read, remapping, write, DisabledMsi};
    pub use crate::pci_uapi::*;
}
#[path = "../../../nanami/servers/core-services/pci-server/src/config.rs"]
mod config;

struct Backend;
impl config::Access for Backend {
    fn read(
        &mut self,
        address: pci::Address,
        offset: Word,
        width: Word,
    ) -> Result<u32, RequestError> {
        io::io_write(
            16,
            0xcf8,
            4,
            0x80000000 | ((address.device as Word) << 11) | (offset & !3),
        )?;
        let value = io::io_read(16, 0xcfc, 4)? as u32;
        let mask = u32::MAX >> ((4 - width) * 8);
        Ok((value >> ((offset & 3) * 8)) & mask)
    }
    fn write(
        &mut self,
        address: pci::Address,
        offset: Word,
        width: Word,
        value: u32,
    ) -> Result<(), RequestError> {
        io::io_write(
            16,
            0xcf8,
            4,
            0x80000000 | ((address.device as Word) << 11) | (offset & !3),
        )?;
        io::io_write(16, 0xcfc + (offset & 3), width, value as Word)
    }
}
pub fn call_port(
    _: Word,
    code: Word,
    a: Word,
    b: Word,
    c: Word,
    _: Word,
    words: u8,
) -> Result<(Word, Word, Word), RequestError> {
    use config::Access;
    let address = pci::Address::from_packed(a).ok_or(RequestError::InvalidArgument)?;
    let mut backend = Backend;
    match code {
        pci::PCI_REQUEST_REMAPPING => {
            assert_eq!(words, 2);
            Ok((0, PCI.with_borrow(|state| state.remapping), 0))
        }
        pci::PCI_REQUEST_READ => {
            assert_eq!(words, 4);
            Ok((0, backend.read(address, b, c)? as Word, 0))
        }
        pci::PCI_REQUEST_WRITE => {
            assert_eq!(words, 4);
            backend.write(address, b & 0xffff, b >> 16, c as u32)?;
            Ok((0, 0, 0))
        }
        pci::PCI_REQUEST_PROBE_BAR => {
            assert_eq!(words, 3);
            let device = pci::Device {
                address,
                vendor_id: 0,
                device_id: 0,
                class: 0x0c0330,
                header: 0,
            };
            let bar = config::probe_bar(&mut backend, device, b)?;
            Ok((
                0,
                bar.physical,
                bar.bytes | if bar.io { pci::PCI_BAR_IO } else { 0 },
            ))
        }
        _ => Err(RequestError::Unsupported),
    }
}

struct FakePci {
    config: [u32; 64],
    selected: usize,
    masks: [u32; 2],
    writes: Vec<(usize, usize, u32)>,
    fail_probe: bool,
    remapping: usize,
    fail_unmask: bool,
}
impl Default for FakePci {
    fn default() -> Self {
        let mut config = [0; 64];
        config[1] = 0x10_0406; // Capabilities list; memory/master and INTx-disable.
        config[2] = 0x0c033000;
        config[4] = 0xc1000004; // 64-bit BAR below 4 GiB.
        config[0x34 / 4] = 0x40;
        config[0x40 / 4] = 0x0081_4811; // MSI-X enabled, next = 0x48.
        config[0x40 / 4] |= 1 << 31;
        config[0x48 / 4] = 0x0001_0005; // MSI enabled, end of list.
        config[0x3c / 4] = 0x10b; // INTA, line 11.
        Self {
            config,
            selected: 0,
            masks: [0xffffc004, u32::MAX],
            writes: Vec::new(),
            fail_probe: false,
            remapping: 0,
            fail_unmask: false,
        }
    }
}
thread_local! { static PCI: RefCell<FakePci> = RefCell::new(FakePci::default()); }
pub mod io {
    use super::*;
    pub fn io_read(_: Word, address: Word, width: Word) -> Result<Word, RequestError> {
        assert_eq!((address, width), (0xcfc, 4));
        PCI.with(|state| {
            let mut pci = state.borrow_mut();
            let index = pci.selected / 4;
            if matches!(index, 4 | 5) && pci.config[index] == u32::MAX {
                if pci.fail_probe {
                    pci.fail_probe = false;
                    return Err(RequestError::Transport);
                }
                return Ok(pci.masks[index - 4] as Word);
            }
            Ok(pci.config[index] as Word)
        })
    }
    pub fn io_write(_: Word, address: Word, width: Word, value: Word) -> Result<(), RequestError> {
        PCI.with(|state| {
            let mut pci = state.borrow_mut();
            if address == 0xcf8 {
                assert_eq!(width, 4);
                assert_eq!(value & !0xff, 0x8000_3000); // BDF 00:06.0 only.
                pci.selected = value & 0xfc;
            } else {
                let offset = pci.selected + address - 0xcfc;
                pci.writes.push((offset, width, value as u32));
                if pci.fail_unmask && offset == 0x42 && value & 0xc000 == 0x8000 {
                    return Err(RequestError::Transport);
                }
                if width == 4 {
                    pci.config[offset / 4] = value as u32;
                } else {
                    assert_eq!(width, 2);
                    let shift = (offset & 2) * 8;
                    pci.config[offset / 4] =
                        (pci.config[offset / 4] & !(0xffff << shift)) | ((value as u32) << shift);
                }
            }
            Ok(())
        })
    }
}

#[path = "../../../nanami/servers/core-services/driver-manager/src/arch/x86_64/usb.rs"]
mod usb;

#[test]
fn bar_probe_restores_address_and_disables_message_interrupts() {
    PCI.with(|pci| *pci.borrow_mut() = FakePci::default());
    let (resource, pin) = usb::prepare(0x600).unwrap();
    assert_eq!(pin, 1);
    assert_eq!(
        (resource.physical, resource.bytes, resource.irq),
        (0xc1000000, 0x4000, Some(device::IrqRoute::pci(11)))
    );
    PCI.with(|pci| {
        let pci = pci.borrow();
        assert_eq!(pci.config[4], 0xc1000004);
        assert_eq!(pci.config[5], 0);
        assert_eq!(pci.config[1], 0x10_0006); // RW1C status untouched.
        assert_eq!(pci.config[0x40 / 4] & (1 << 31), 0);
        assert_ne!(pci.config[0x40 / 4] & (1 << 30), 0);
        assert_eq!(pci.config[0x48 / 4] & (1 << 16), 0);
        assert!(pci
            .writes
            .iter()
            .filter(|(offset, _, _)| *offset == 4)
            .all(|(_, width, _)| *width == 2));
    });
}

#[test]
fn high_mmio_preserves_the_firmware_assigned_64_bit_bar() {
    PCI.with(|pci| {
        *pci.borrow_mut() = FakePci::default();
        pci.borrow_mut().config[5] = 8;
    });
    let (resource, _) = usb::prepare(0x600).unwrap();
    assert_eq!((resource.physical, resource.bytes), (0x8c1000000, 0x4000));
    PCI.with(|pci| {
        let pci = pci.borrow();
        assert_eq!(pci.config[4], 0xc1000004);
        assert_eq!(pci.config[5], 8);
    });
}

#[test]
fn failed_probe_restores_firmware_bar_and_command() {
    PCI.with(|pci| {
        *pci.borrow_mut() = FakePci::default();
        pci.borrow_mut().fail_probe = true;
    });
    assert_eq!(usb::prepare(0x600).unwrap_err(), RequestError::Transport);
    PCI.with(|pci| {
        let pci = pci.borrow();
        assert_eq!(pci.config[4], 0xc1000004);
        assert_eq!(pci.config[5], 0);
        assert_eq!(pci.config[1], 0x10_0406);
    });
}

#[test]
fn thirty_two_bit_bar_and_missing_intx_are_supported() {
    PCI.with(|pci| {
        *pci.borrow_mut() = FakePci::default();
        let mut pci = pci.borrow_mut();
        pci.config[4] &= !4;
        pci.config[0x3c / 4] = 0xff;
    });
    let (resource, pin) = usb::prepare(0x600).unwrap();
    assert_eq!(pin, 0);
    assert_eq!((resource.bytes, resource.irq), (0x4000, None));
}

#[test]
fn cyclic_pci_capability_list_is_rejected() {
    PCI.with(|pci| {
        *pci.borrow_mut() = FakePci::default();
        pci.borrow_mut().config[0x48 / 4] |= 0x4000;
    });
    assert_eq!(usb::prepare(0x600).unwrap_err(), RequestError::Protocol);
}

#[test]
fn firmware_ioapic_lines_are_not_limited_to_isa_irqs() {
    for line in 16..=254 {
        PCI.with(|pci| {
            *pci.borrow_mut() = FakePci::default();
            pci.borrow_mut().config[0x3c / 4] = 0x100 | line;
        });
        let (resource, pin) = usb::prepare(0x600).unwrap();
        assert_eq!(pin, 1);
        assert_eq!(resource.irq, Some(device::IrqRoute::pci(line as usize)));
    }
}

#[test]
fn missing_line_preserves_pin_for_acpi_routing() {
    for line in [0, 255] {
        PCI.with(|pci| {
            *pci.borrow_mut() = FakePci::default();
            pci.borrow_mut().config[0x3c / 4] = 0x100 | line;
        });
        let (resource, pin) = usb::prepare(0x600).unwrap();
        assert_eq!((resource.irq, pin), (None, 1));
    }
}

#[test]
fn invalid_interrupt_pin_never_enables_irq() {
    for pin in [0, 5, 255] {
        PCI.with(|pci| {
            *pci.borrow_mut() = FakePci::default();
            pci.borrow_mut().config[0x3c / 4] = pin << 8 | 11;
        });
        assert_eq!(usb::prepare(0x600).unwrap().0.irq, None);
    }
}

#[test]
fn d0_transition_is_bounded_and_never_acknowledges_pme_status() {
    let address = pci::Address::new(0, 6, 0);
    for power in 0..=3 {
        PCI.with_borrow_mut(|state| {
            *state = FakePci::default();
            state.config[0x34 / 4] = 0x48;
            state.config[0x48 / 4] = 0x6005;
            state.config[0x60 / 4] = 1;
            state.config[0x64 / 4] = 0xbeef_8100 | power;
        });
        let mut delay = 0;
        pci_client::power_up(16, address, |ms| { delay += ms; Ok(()) }).unwrap();
        PCI.with_borrow(|state| {
            if power == 0 {
                assert_eq!(delay, 0);
                assert!(state.writes.is_empty());
            } else {
                assert_eq!(delay, 10);
                assert_eq!(state.writes, [(0x64, 2, 0x100)]);
            }
        });
    }
    for (at, header) in [(0xfc, 1), (0x40, 0x4001), (0x40, 0x5001)] {
        PCI.with_borrow_mut(|state| {
            *state = FakePci::default();
            state.config[0x34 / 4] = at;
            state.config[at as usize / 4] = header;
            state.config[0x50 / 4] = 1;
        });
        assert_eq!(pci_client::power_up(16, address, |_| unreachable!()), Err(RequestError::Protocol));
        PCI.with_borrow(|state| assert!(state.writes.is_empty()));
    }
}

#[test]
fn single_msi_uses_the_declared_width_and_preserves_unrelated_bits() {
    for wide in [false, true] {
        for mask in [false, true] {
            let control = 0x0037 | (u32::from(wide) << 7) | (u32::from(mask) << 8);
            let offset: usize = 0x48;
            let data = offset + if wide { 12 } else { 8 };
            PCI.with_borrow_mut(|state| {
                *state = FakePci::default();
                state.config[1] &= !(1 << 10);
                state.config[0x34 / 4] = offset as u32;
                state.config[offset / 4] = (control << 16) | 5;
                state.config[offset / 4 + 2] = u32::MAX;
                state.config[data / 4] = 0xabc0_ffff;
                state.config[data / 4 + 1] = 0x55;
            });
            let msi = pci_client::prepare_message_interrupts(16, pci::Address::new(0, 6, 0))
                .unwrap().unwrap();
            msi.enable_single(0xfee0_3000, 0x46).unwrap();
            PCI.with_borrow(|state| {
                assert_eq!(state.config[1], 0x10_0406);
                assert_eq!(state.config[0x4c / 4], 0xfee0_3000);
                if wide {
                    assert_eq!(state.config[0x50 / 4], 0);
                }
                assert_eq!(state.config[data / 4], 0xabc0_0046);
                assert_eq!(state.config[data / 4 + 1], if mask { 0x54 } else { 0x55 });
                assert_eq!(state.writes.first(), Some(&(0x4a, 2, control & !1)));
                assert_eq!(state.writes.last(), Some(&(0x4a, 2, control & !0x70)));
            });
        }
    }
}

#[test]
fn truncated_msi_never_programs_a_message_or_masks_intx() {
    PCI.with_borrow_mut(|state| {
        *state = FakePci::default();
        state.config[0x34 / 4] = 0xf4;
        state.config[0xf4 / 4] = 0x0080_0005;
    });
    let msi = pci_client::prepare_message_interrupts(16, pci::Address::new(0, 6, 0))
        .unwrap().unwrap();
    assert_eq!(msi.enable_single(0xfee0_3000, 0x46), Err(RequestError::InvalidArgument));
    PCI.with_borrow(|state| assert!(state.writes.is_empty()));
}

#[test]
fn read_only_msi_probe_refuses_existing_delivery_and_ambiguous_routes() {
    for (cap, next) in [(0x0001_0005, 0), (0x11, 0), (0x5805, 5), (0x5805, 0x11), (0x4805, 0)] {
        PCI.with_borrow_mut(|state| {
            *state = FakePci::default();
            state.config[0x34 / 4] = 0x48;
            state.config[0x48 / 4] = cap;
            state.config[0x58 / 4] = next;
        });
        assert!(pci_client::inactive_msi(16, pci::Address::new(0, 6, 0)).is_err());
        PCI.with_borrow(|state| assert!(state.writes.is_empty()));
    }
    PCI.with_borrow_mut(|state| state.config[0x48 / 4] = 0x0080_0005);
    assert!(pci_client::inactive_msi(16, pci::Address::new(0, 6, 0)).unwrap().is_some());
    PCI.with_borrow(|state| assert!(state.writes.is_empty()));
}

#[path = "../../../nanami/servers/core-services/usb-server/src/arch/message.rs"]
mod message;

fn xhci_function() -> message::Function {
    PCI.with_borrow_mut(|state| {
        *state = FakePci::default();
        state.config[1] &= !(1 << 10);
        state.config[0x40/4] = 0x0003_0011; // MSI-X, four entries
        state.config[0x44/4] = 0x3000;
        state.config[0x48/4] = 0x3800;
    });
    message::Function { port: 16, address: pci::Address::new(0, 6, 0), physical: 0xc1000000 }
}

#[test]
fn xhci_only_unmasks_the_primary_message_after_the_table_is_ready() {
    let function = xhci_function();
    let mut mmio = vec![0x5a5a5a5au32; 0x4000/4];
    let result = function.enable(mmio.as_mut_ptr() as Word, 0x4000, 0x2700, || Ok((3, 0x47)));
    assert_eq!(result, Ok(Some("MSI-X")));
    let table = &mmio[0x3000/4..0x3040/4];
    assert_eq!(&table[0..4], &[0xfee0_3000, 0, 0x47, 0]);
    for masked in table[4..].chunks_exact(4) {
        assert_eq!(&masked[..3], &[0x5a5a5a5a; 3]);
        assert_eq!(masked[3], 1);
    }
    assert!(mmio[..0x3000/4].iter().chain(&mmio[0x3040/4..]).all(|&x| x == 0x5a5a5a5a));
    PCI.with_borrow(|state| {
        assert_ne!(state.config[1] & (1 << 10), 0);
        let control: Vec<_> = state.writes.iter()
            .filter(|w| w.0 == 0x42).map(|w| w.2).collect();
        assert_eq!(control, [0x4003, 0xc003, 0x8003]);
    });
}

#[test]
fn xhci_uses_single_msi_when_both_capabilities_exist() {
    let function = xhci_function();
    PCI.with_borrow_mut(|s| {
        s.config[0x40/4] |= 0x5000;
        s.config[0x50/4] = 0x0080_0005;
    });
    let mut mmio = vec![0u32; 0x4000/4];
    let result = function.enable(mmio.as_mut_ptr() as Word, 0x4000, 0x2700, || Ok((2, 0x64)));
    assert_eq!(result, Ok(Some("MSI")));
    assert!(mmio.iter().all(|&x| x == 0));
    PCI.with_borrow(|state| {
        assert_eq!(state.config[0x40/4] >> 16, 0x4003);
        assert_eq!(state.config[0x50/4] >> 16, 0x81);
        assert_eq!(&state.config[0x54/4..0x60/4], &[0xfee0_2000, 0, 0x64]);
    });
}

#[test]
fn xhci_never_maps_an_unassigned_or_overlapping_message_table() {
    for (table, pba) in [(0x3002, 0x3800), (0x3000, 0x3802), (0xfff8, 0x3800),
        (0x26f8, 0x3800), (0x3000, 0x3038), (0x3000, 0x4000), (0x3fe0, 0x3800)]
    {
        let function = xhci_function();
        PCI.with_borrow_mut(|s| {
            s.config[0x44/4] = table;
            s.config[0x48/4] = pba;
        });
        let mut mmio = vec![0u32; 0x4000/4];
        let result = function.enable(mmio.as_mut_ptr() as Word, 0x4000, 0x2700, || panic!("unexpected IRQ grant"));
        assert!(matches!(result, Ok(None) | Err(RequestError::Protocol)));
        assert!(mmio.iter().all(|&x| x == 0));
        PCI.with_borrow(|s| assert_eq!(s.config[1] & (1 << 10), 0));
    }
}

#[test]
fn xhci_refuses_remapped_or_mismatched_destinations_before_touching_the_source() {
    let mut mmio = vec![0u32; 0x4000/4];
    let base = mmio.as_mut_ptr() as Word;
    for (cpu, vector) in [(255, 0x44), (1, 0x2f), (2, 0xf0)] {
        let function = xhci_function();
        assert_eq!(function.enable(base, 0x4000, 0x2700, || Ok((cpu, vector))), Err(RequestError::Protocol));
        PCI.with_borrow(|s| assert_eq!(s.config[1] & (1 << 10), 0));
    }
    let function = xhci_function();
    PCI.with_borrow_mut(|s| s.remapping=12);
    assert_eq!(function.enable(base,0x4000,0x2700,|| unreachable!()),Ok(None));
    PCI.with_borrow_mut(|s| s.config[4] += 0x4000);
    assert_eq!(function.enable(base,0x4000,0x2700,|| unreachable!()),Err(RequestError::Protocol));
    PCI.with_borrow(|s| assert!(s.writes.is_empty()));
    assert!(mmio.iter().all(|&x| x == 0));
}

#[test]
fn xhci_denied_receiver_and_enable_failure_leave_the_message_disabled() {
    let function = xhci_function();
    let mut mmio = vec![0u32; 0x4000/4];
    let base = mmio.as_mut_ptr() as Word;
    assert_eq!(function.enable(base,0x4000,0x2700,||Err(RequestError::Unsupported)),Ok(None));
    assert!(mmio.iter().all(|&x| x == 0));
    PCI.with_borrow_mut(|s| s.fail_unmask=true);
    assert_eq!(function.enable(base,0x4000,0x2700,|| Ok((0, 0x50))),Err(RequestError::Transport));
    PCI.with_borrow(|s| {
        assert_eq!(s.config[0x40/4] >> 16, 0x4003);
        assert_eq!(s.config[1] & (1 << 10), 0);
    });
}
