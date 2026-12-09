//! PCI OperationRegion bases must participate in actual AML native accesses.
use super::tests::{setup_interpreter, Mock, S5};
use acpi::aml::{
    namespace::{AmlName, NamespaceLevelKind},
    object::{FieldFlags, FieldUnit, FieldUnitKind, MethodFlags, Object},
    op_region::{OpRegion, RegionSpace},
    AmlError, Interpreter,
};
use std::{str::FromStr, sync::Arc};

fn name(path: &str) -> AmlName {
    AmlName::from_str(path).unwrap()
}

fn setup(
    base: u64,
    bytes: u64,
    bit_index: usize,
    bits: usize,
    flags: u8,
) -> (Arc<Interpreter<Mock>>, Mock) {
    let (_, host, interpreter) = setup_interpreter(S5, false);
    // Distinct vendor and routing data reproduce a false GSI 0 if base 0x60 is
    // lost: the third byte at configuration offset zero is not PIRQ C at 0x62.
    host.set_pci_bytes(0, &[0x86, 0x80, 0, 0x70]);
    host.set_pci_bytes(0x60, &[11, 11, 10, 10]);
    let device = name("\\_SB_.PCI0");
    let mut namespace = interpreter.namespace.lock();
    namespace
        .add_level(device.clone(), NamespaceLevelKind::Device)
        .unwrap();
    namespace
        .insert(device.clone(), Object::Device.wrap())
        .unwrap();
    namespace
        .insert(name("\\_SB_.PCI0._ADR"), Object::Integer(1 << 16).wrap())
        .unwrap();
    namespace
        .insert(
            name("\\FLD0"),
            Object::FieldUnit(FieldUnit {
                kind: FieldUnitKind::Normal {
                    region: Object::OpRegion(OpRegion {
                        space: RegionSpace::PciConfig,
                        base,
                        length: bytes,
                        parent_device_path: device,
                    })
                    .wrap(),
                },
                bit_index,
                bit_length: bits,
                flags: FieldFlags(flags),
            })
            .wrap(),
        )
        .unwrap();
    for (method, body, arguments) in [
        ("\\READ", &b"\xa4FLD0"[..], 0),
        ("\\WRIT", &b"\x70\x68FLD0\xa4\x00"[..], 1),
    ] {
        namespace
            .insert(
                name(method),
                Object::Method {
                    code: body.to_vec(),
                    flags: MethodFlags(arguments),
                }
                .wrap(),
            )
            .unwrap();
    }
    drop(namespace);
    (interpreter, host)
}

#[test]
fn nonzero_pci_region_base_and_field_offset_reach_the_routing_register() {
    for (flags, bits, bit_index, offset, expected) in [
        (1, 8, 16, 0x62, 10),
        (2, 16, 16, 0x62, 0x0a0a),
        (3, 32, 0, 0x60, 0x0a0a0b0b),
    ] {
        let (interpreter, host) = setup(0x60, 4, bit_index, bits, flags);
        let value = interpreter.evaluate(name("\\READ"), vec![]).unwrap();
        assert_eq!(value.as_integer().unwrap(), expected);
        assert_eq!(host.pci_accesses(), vec![(false, offset, bits / 8)]);
    }
}

#[test]
fn parsed_aml_pci_operation_region_returns_pirq_c_not_device_id() {
    let (_, host, interpreter) = setup_interpreter(S5, false);
    host.set_pci_bytes(0, &[0x86, 0x80, 0, 0x70]);
    host.set_pci_bytes(0x60, &[11, 11, 10, 10]);
    // Device (LPCB) { Name (_ADR, 0x10000)
    // OperationRegion (PCFG, PCI_Config, 0x60, 4)
    // Field (PCFG, ByteAcc, NoLock, Preserve) { Offset (2), PRQC, 8 }
    // Method (RDCR) { Return (PRQC) } }
    interpreter.load_table(
        b"\x5b\x82\x35LPCB\x08_ADR\x0c\x00\x00\x01\x00\x5b\x80PCFG\x02\x0a\x60\x0a\x04\x5b\x81\x0dPCFG\x01\x00\x10PRQC\x08\x14\x0bRDCR\x00\xa4PRQC",
    ).unwrap();
    assert_eq!(
        interpreter
            .evaluate(name("\\LPCB.RDCR"), vec![])
            .unwrap()
            .as_integer()
            .unwrap(),
        10
    );
    assert_eq!(host.pci_accesses(), vec![(false, 0x62, 1)]);
}

#[test]
fn pci_region_writes_never_modify_vendor_configuration_at_offset_zero() {
    for (flags, bits, bit_index, offset) in [(1, 8, 16, 0x62), (2, 16, 16, 0x62), (3, 32, 0, 0x60)]
    {
        let (interpreter, host) = setup(0x60, 4, bit_index, bits, flags);
        interpreter
            .evaluate(name("\\WRIT"), vec![Object::Integer(0x12345678).wrap()])
            .unwrap();
        assert_eq!(host.pci_bytes(0, 4), [0x86, 0x80, 0, 0x70]);
        assert_eq!(
            host.pci_bytes(offset as usize, bits / 8),
            0x12345678u32.to_le_bytes()[..bits / 8]
        );
        assert_eq!(host.pci_accesses(), vec![(true, offset, bits / 8)]);
    }
}

#[test]
fn partial_field_preserve_reads_and_writes_the_same_based_register() {
    let (interpreter, host) = setup(0x60, 2, 4, 8, 2);
    host.set_pci_bytes(0x60, &[0x34, 0x12]);
    interpreter
        .evaluate(name("\\WRIT"), vec![Object::Integer(0xab).wrap()])
        .unwrap();
    assert_eq!(host.pci_bytes(0x60, 2), [0xb4, 0x1a]);
    assert_eq!(host.pci_bytes(0, 4), [0x86, 0x80, 0, 0x70]);
    assert_eq!(host.pci_accesses(), vec![(false, 0x60, 2), (true, 0x60, 2)]);
}

#[test]
fn zero_based_pci_regions_preserve_existing_accesses() {
    let (interpreter, host) = setup(0, 4, 0, 32, 3);
    assert_eq!(
        interpreter
            .evaluate(name("\\READ"), vec![])
            .unwrap()
            .as_integer()
            .unwrap(),
        0x70008086
    );
    assert_eq!(host.pci_accesses(), vec![(false, 0, 4)]);
}

#[test]
fn extended_configuration_and_last_valid_register_do_not_wrap() {
    for (base, bytes, bits, flags) in [(0x300, 4, 32, 3), (4095, 1, 8, 1)] {
        let (interpreter, host) = setup(base, bytes, 0, bits, flags);
        host.set_pci_bytes(base as usize, &[0x5a; 4][..bits / 8]);
        let expected = u64::from_le_bytes([0x5a; 8]) & (u64::MAX >> (64 - bits));
        assert_eq!(
            interpreter
                .evaluate(name("\\READ"), vec![])
                .unwrap()
                .as_integer()
                .unwrap(),
            expected
        );
        interpreter
            .evaluate(name("\\WRIT"), vec![Object::Integer(0xa5a5a5a5).wrap()])
            .unwrap();
        assert_eq!(
            host.pci_bytes(base as usize, bits / 8),
            vec![0xa5; bits / 8]
        );
        assert_eq!(
            host.pci_accesses(),
            vec![
                (false, base as u16, bits / 8),
                (true, base as u16, bits / 8)
            ]
        );
    }
}

#[test]
fn invalid_pci_region_accesses_fail_before_any_host_transaction() {
    for (base, bytes, bit_index, bits, flags) in [
        (0x60, 1, 8, 8, 1),     // Native access outside the declared region.
        (4095, 2, 0, 16, 2),    // Crosses the end of PCI configuration space.
        (0x10000, 4, 0, 32, 3), // Must not truncate to register zero.
        (u64::MAX, 2, 8, 8, 1), // Base plus field offset overflows.
        (0x61, 2, 0, 16, 2),    // Unsupported native alignment.
    ] {
        let (interpreter, host) = setup(base, bytes, bit_index, bits, flags);
        assert!(matches!(
            interpreter.evaluate(name("\\READ"), vec![]),
            Err(AmlError::IndexOutOfBounds)
        ));
        assert!(matches!(
            interpreter.evaluate(name("\\WRIT"), vec![Object::Integer(1).wrap()]),
            Err(AmlError::IndexOutOfBounds)
        ));
        assert!(host.pci_accesses().is_empty());
        assert_eq!(host.pci_bytes(0, 4), [0x86, 0x80, 0, 0x70]);
    }
}

#[test]
fn unsupported_pci_native_width_returns_an_aml_error_without_host_access() {
    let (interpreter, host) = setup(0x60, 8, 0, 64, 4);
    assert!(matches!(
        interpreter.evaluate(name("\\READ"), vec![]),
        Err(AmlError::LibUnimplemented)
    ));
    assert!(matches!(
        interpreter.evaluate(name("\\WRIT"), vec![Object::Integer(1).wrap()]),
        Err(AmlError::LibUnimplemented)
    ));
    assert!(host.pci_accesses().is_empty());
}
