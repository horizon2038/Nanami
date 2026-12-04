//! Exercise real AML DerefOf operations, including the reported GINF failure.
use super::tests::{setup_interpreter, Mock, S5};
use acpi::{
    aml::{
        namespace::AmlName,
        object::{
            FieldFlags, FieldUnit, FieldUnitKind, MethodFlags, Object, ReferenceKind, WrappedObject,
        },
        op_region::{OpRegion, RegionSpace},
        Interpreter,
    },
    AcpiError, Handler,
};
use std::str::FromStr;

const GINF: &str = "\\_SB_.GINF";

fn install(interpreter: &Interpreter<Mock>, path: &str, body: &[u8]) {
    interpreter
        .namespace
        .lock()
        .insert(
            AmlName::from_str(path).unwrap(),
            Object::Method {
                code: body.to_vec(),
                flags: MethodFlags(1),
            }
            .wrap(),
        )
        .unwrap();
}

fn reference(object: Object) -> Object {
    Object::Reference {
        kind: ReferenceKind::RefOf,
        inner: object.wrap(),
    }
}

fn evaluate(body: &[u8], source: Object) -> WrappedObject {
    let (_, _, interpreter) = setup_interpreter(S5, false);
    install(&interpreter, GINF, body);
    interpreter
        .evaluate(AmlName::from_str(GINF).unwrap(), vec![source.wrap()])
        .unwrap_or_else(|error| {
            panic!(
                "{error:?}; location={:?}",
                interpreter.last_error_location()
            )
        })
        .unwrap_transparent_reference()
}

#[test]
fn ginf_dereferences_an_indexed_package_at_the_reported_offset() {
    // Padding places DerefOf at 0x1d, as in the physical-machine trace.
    let mut body = vec![0xa3; 28];
    // Return (DerefOf (Index (Arg0, Zero, Null)))
    body.extend_from_slice(b"\xa4\x83\x88\x68\x00\x00");
    let source = Object::Package(vec![Object::Package(vec![Object::Integer(5).wrap()]).wrap()]);
    let result = evaluate(&body, source);
    let Object::Package(values) = &*result else {
        panic!("DerefOf must return the indexed Package");
    };
    assert_eq!(values[0].as_integer().unwrap(), 5);
}

#[test]
fn an_index_reference_survives_storage_in_a_local() {
    // Index (Arg0, Zero, Local0); Return (DerefOf (Local0))
    let result = evaluate(
        b"\x88\x68\x00\x60\xa4\x83\x60",
        Object::Package(vec![Object::String("not-a-namespace-path".into()).wrap()]),
    );
    assert_eq!(result.as_string().unwrap(), "not-a-namespace-path");
}

#[test]
fn buffer_and_string_index_references_yield_the_selected_byte() {
    for (source, expected) in [
        (Object::Buffer(vec![0x31, 0, 0x33]), 0),
        (Object::String("ABC".into()), u64::from(b'B')),
    ] {
        // Return (DerefOf (Index (Arg0, One, Null)))
        let result = evaluate(b"\xa4\x83\x88\x68\x01\x00", source);
        assert_eq!(result.as_integer().unwrap(), expected);
    }
}

#[test]
fn deref_consumes_one_explicit_reference_not_the_entire_chain() {
    // Return (DerefOf (Arg0))
    let result = evaluate(b"\xa4\x83\x68", reference(reference(Object::Integer(7))));
    let Object::Reference {
        kind: ReferenceKind::RefOf,
        inner,
    } = &*result
    else {
        panic!("the second explicit reference must be preserved");
    };
    assert_eq!(inner.as_integer().unwrap(), 7);
    let result = evaluate(
        b"\xa4\x83\x68",
        reference(Object::String("not-a-path".into())),
    );
    assert_eq!(result.as_string().unwrap(), "not-a-path");
}

#[test]
fn string_names_use_normal_namespace_search_from_the_current_scope() {
    let (_, _, interpreter) = setup_interpreter(S5, false);
    interpreter
        .namespace
        .lock()
        .insert(
            AmlName::from_str("\\_SB_.VALU").unwrap(),
            Object::Integer(42).wrap(),
        )
        .unwrap();
    install(&interpreter, GINF, b"\xa4\x83\x68");
    let result = interpreter
        .evaluate(
            AmlName::from_str(GINF).unwrap(),
            vec![Object::String("VALU".into()).wrap()],
        )
        .unwrap();
    assert_eq!(result.as_integer().unwrap(), 42);
}

#[test]
fn invalid_sources_and_uninitialized_package_elements_still_fail() {
    for source in [
        Object::Integer(1),
        Object::Package(vec![]),
        Object::Uninitialized,
        Object::Reference {
            kind: ReferenceKind::Unresolved,
            inner: Object::String("VALU".into()).wrap(),
        },
    ] {
        let (_, _, interpreter) = setup_interpreter(S5, false);
        install(&interpreter, GINF, b"\xa4\x83\x68");
        assert!(interpreter
            .evaluate(AmlName::from_str(GINF).unwrap(), vec![source.wrap()])
            .is_err());
    }
    let (_, _, interpreter) = setup_interpreter(S5, false);
    install(&interpreter, GINF, b"\xa4\x83\x88\x68\x00\x00");
    assert!(interpreter
        .evaluate(
            AmlName::from_str(GINF).unwrap(),
            vec![Object::Package(vec![Object::Uninitialized.wrap()]).wrap()]
        )
        .is_err());
    let location = interpreter.last_error_location().unwrap();
    assert_eq!(location.opcode, "DerefOf");
    assert_eq!(location.offset, 1);
}

#[test]
fn pts_can_call_ginf_extract_its_nested_package_and_reach_s5() {
    let (power, host, interpreter) = setup_interpreter(S5, false);
    host.write_io_u16(0x404, 1);
    install(&interpreter, GINF, b"\xa4\x83\x88\x68\x00\x00");
    // Store (\_SB.GINF (Package (1) { Package (1) { 5 } }), Local0)
    // Sleep (DerefOf (Index (Local0, Zero, Null)))
    install(
        &interpreter,
        "\\_PTS",
        b"\x70\\\x2e_SB_GINF\x12\x07\x01\x12\x04\x01\x0a\x05\x60\x5b\x22\x83\x88\x60\x00\x00",
    );
    power.prepare().unwrap();
    assert_eq!(host.nanos_since_boot(), 5_000_000);
    assert!(matches!(power.enter_s5(), Err(AcpiError::Timeout)));
    assert_eq!(host.read_io_u16(0x404), 1 | (5 << 10) | (1 << 13));
}

#[test]
fn dereferencing_a_wide_buffer_field_preserves_its_buffer_value() {
    let bytes = vec![1, 2, 3, 4, 5, 6, 7, 8, 9];
    let source = reference(Object::BufferField {
        buffer: Object::Buffer(bytes.clone()).wrap(),
        offset: 0,
        length: bytes.len() * 8,
    });
    let result = evaluate(b"\xa4\x83\x68", source);
    assert_eq!(result.as_buffer().unwrap(), bytes);
}

#[test]
fn dereferencing_an_operation_region_field_reads_its_value() {
    let (_, host, interpreter) = setup_interpreter(S5, false);
    host.write_io_u8(0x450, 0xab);
    let source = reference(Object::FieldUnit(FieldUnit {
        kind: FieldUnitKind::Normal {
            region: Object::OpRegion(OpRegion {
                space: RegionSpace::SystemIO,
                base: 0x450,
                length: 1,
                parent_device_path: AmlName::root(),
            })
            .wrap(),
        },
        bit_index: 0,
        bit_length: 8,
        flags: FieldFlags(1),
    }));
    install(&interpreter, GINF, b"\xa4\x83\x68");
    let result = interpreter
        .evaluate(AmlName::from_str(GINF).unwrap(), vec![source.wrap()])
        .unwrap();
    assert_eq!(result.as_integer().unwrap(), 0xab);
}
