//! Exercise the PCI server's actual DRHD selection and register reads.
use super::{
    client,
    dmar::Units,
    pci::{Address, Remapping},
    Bus, RequestError, Word, BAD_REPLY,
};
use std::cell::RefCell;

const UNIT: Word = 0xfed9_0000;
const OTHER: Word = 0xfeda_0000;
const GPU: Address = Address::new(0, 2, 0);

#[repr(align(4096))]
struct Page([u32; 1024]);
thread_local! {
    static PAGE: RefCell<Page> = const { RefCell::new(Page([0;1024])) };
    static MAPPED: RefCell<Vec<Word>> = const { RefCell::new(Vec::new()) };
}

pub fn request_mmio(base: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    assert_eq!(bytes, 4096);
    MAPPED.with_borrow_mut(|log| log.push(base));
    if base != UNIT {
        return Err(RequestError::Transport);
    }
    Ok((base, PAGE.with_borrow(|page| page.0.as_ptr() as Word)))
}

fn install() {
    MAPPED.with_borrow_mut(Vec::clear);
    PAGE.with_borrow_mut(|page| {
        page.0.fill(0);
        page.0[0] = 0x10;
        page.0[8 / 4] = 1 << 5;
    });
}

fn drhd(base: Word, segment: u16, all: bool, scopes: &[u8]) -> Vec<u8> {
    let mut entry = vec![0, 0, 16 + scopes.len() as u8, 0, all as u8, 0];
    entry.extend_from_slice(&segment.to_le_bytes());
    entry.extend_from_slice(&base.to_le_bytes());
    entry.extend_from_slice(scopes);
    entry
}

#[test]
fn integrated_gpu_uses_its_specific_unit_and_rechecks_status_without_changing_hardware() {
    install();
    let mut bus = Bus::default();
    let devices = [
        bus.device(0, 2, 0, 0, 0x030000),
        bus.device(0, 3, 0, 0, 0x030000),
    ];
    let mut entries = drhd(OTHER, 1, true, &[]);
    entries.extend(drhd(UNIT, 0, false, &[1, 8, 0, 0, 0, 0, 2, 0]));
    entries.extend(drhd(OTHER, 0, true, &[3, 8, 0, 0, 4, 0, 2, 0]));
    let mut units = Units::new(entries);
    for flags in 0..8 {
        let translation = flags & 1 != 0;
        let protected_memory = flags & 2 != 0;
        let interrupts = flags & 4 != 0;
        let before = PAGE.with_borrow_mut(|p| {
            p.0[0x1c / 4] = (translation as u32) << 31 | (interrupts as u32) << 25;
            p.0[0x64 / 4] = if protected_memory { 0x8000_0001 } else { 0 };
            p.0
        });
        let status = units.status(&mut bus, &devices, GPU).unwrap();
        assert_eq!(
            status,
            Remapping::Unit {
                translation,
                protected_memory,
                interrupts
            }
        );
        assert_eq!(
            status.allows_physical_dma(),
            !translation && !protected_memory
        );
        assert_eq!(status.allows_direct_msi(), !interrupts);
        assert_eq!(status.encode(), 8 | flags);
        assert_eq!(Remapping::decode(status.encode()), Some(status));
        PAGE.with_borrow(|p| assert_eq!(p.0, before));
    }
    MAPPED.with_borrow(|log| assert_eq!(&log[..], &[UNIT]));
    assert_eq!(
        units.status(&mut bus, &devices, devices[1].address),
        Err(RequestError::Transport)
    );
    assert_eq!(
        units.status(&mut bus, &devices, Address::new(0, 2, 1)),
        Err(RequestError::InvalidArgument)
    );
    assert!(bus.writes.is_empty());
}

#[test]
fn bridge_subtree_and_multihop_endpoint_use_live_pci_bus_numbers() {
    install();
    let mut bus = Bus::default();
    let root = bus.device(0, 1, 0, 1, 0x060400);
    let switch = bus.device(3, 4, 1, 1, 0x060400);
    let gpu = bus.device(6, 2, 0, 0, 0x030000);
    let devices = [root, switch, gpu];
    bus.words.insert((root.address.packed(), 0x18), 0x070300);
    bus.words.insert((switch.address.packed(), 0x18), 0x060603);
    for scope in [
        &[2, 8, 0, 0, 0, 0, 1, 0][..],
        &[2, 10, 0, 0, 0, 0, 1, 0, 4, 1],
        &[1, 12, 0, 0, 0, 0, 1, 0, 4, 1, 2, 0],
    ] {
        let mut units = Units::new(drhd(UNIT, 0, false, scope));
        assert_eq!(
            units
                .status(&mut bus, &devices, gpu.address)
                .unwrap()
                .encode(),
            8
        );
    }
    let scope = [1, 12, 0, 0, 0, 0, 1, 0, 4, 1, 2, 7];
    let mut units = Units::new(drhd(UNIT, 0, false, &scope));
    assert_eq!(
        units.status(&mut bus, &devices, gpu.address),
        Ok(Remapping::NotReported)
    );
    bus.words.insert((root.address.packed(), 0x18), 0x010300);
    assert_eq!(
        units.status(&mut bus, &devices, gpu.address),
        Err(RequestError::Protocol)
    );
    assert!(bus.writes.is_empty());
}

#[test]
fn malformed_or_ambiguous_dmar_never_maps_a_register_page() {
    install();
    let mut bus = Bus::default();
    let devices = [bus.device(0, 2, 0, 0, 0x030000)];
    let gpu = [1, 8, 0, 0, 0, 0, 2, 0];
    let unit = drhd(UNIT, 0, false, &gpu);
    for entries in [
        vec![0, 0, 0, 0],
        vec![0, 0, 4, 0],
        vec![0, 0, 16, 0],
        vec![1, 0, 4, 0],
        drhd(UNIT, 1, true, &[]),
        drhd(0, 0, true, &[]),
        drhd(UNIT + 1, 0, true, &[]),
        drhd(UNIT, 0, true, &gpu),
        drhd(UNIT, 0, false, &gpu[..7]),
        drhd(UNIT, 0, false, &[1, 0, 0, 0, 0, 0, 2, 0]),
        drhd(UNIT, 0, false, &[1, 8, 0, 0, 0, 0, 32, 0]),
        [unit.clone(), unit].concat(),
    ] {
        assert_eq!(
            Units::new(entries).status(&mut bus, &devices, GPU),
            Err(RequestError::Protocol)
        );
    }
    assert_eq!(
        Units::new(vec![]).status(&mut bus, &devices, GPU),
        Ok(Remapping::NotReported)
    );
    MAPPED.with_borrow(|log| assert!(log.is_empty()));
}

#[test]
fn inaccessible_and_transitioning_registers_cannot_authorize_physical_dma() {
    let mut bus = Bus::default();
    let devices = [bus.device(0, 2, 0, 0, 0x030000)];
    for (offset, value) in [
        (0, 0),
        (0, u32::MAX),
        (0x1c, u32::MAX),
        (0x64, 1),
        (0x64, 1 << 31),
        (0x64, u32::MAX),
    ] {
        install();
        PAGE.with_borrow_mut(|page| page.0[offset / 4] = value);
        let mut units = Units::new(drhd(UNIT, 0, true, &[]));
        assert_eq!(
            units.status(&mut bus, &devices, GPU),
            Err(RequestError::Protocol)
        );
    }
}

#[test]
fn remapping_client_distinguishes_malformed_replies_from_absent_units() {
    for value in [0, 8, 9, 10, 11, 12, 13, 14, 15] {
        BAD_REPLY.with(|r| r.set(Some((value, 0))));
        assert_eq!(client::remapping(1, GPU).unwrap().encode(), value);
    }
    for invalid in [(1, 0), (7, 0), (16, 0), (8, 1), (0, 1), (1 << 32, 0)] {
        BAD_REPLY.with(|r| r.set(Some(invalid)));
        assert_eq!(client::remapping(1, GPU), Err(RequestError::Protocol));
    }
    BAD_REPLY.with(|r| r.set(None));
}
