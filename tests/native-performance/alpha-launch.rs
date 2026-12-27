//! Production launcher with checked capability spaces, Generic cursors and page
//! contents. No host addresses are dereferenced by the injected PageWriter.
#![allow(dead_code)]
extern crate self as nun;
pub use a9n_abi::{
    capability_call, CapabilityDescriptor, CapabilityError, CapabilityType, Word, BYTE_BITS,
    TLS_BASE_OFFSET, WORD_BITS,
};
use nanami_uapi::alpha::*;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

thread_local! {
    static LAUNCH_TRACE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[macro_export]
macro_rules! info {
    ($($argument:tt)*) => {{
        $crate::LAUNCH_TRACE.with(|trace| trace.borrow_mut().push(format!($($argument)*)));
    }};
}
#[path = "../../nanami/src/nanami_utils/descriptor.rs"]
pub mod descriptor;
pub mod nanami_utils {
    pub use crate::descriptor;
}
#[path = "../../nanami/src/nanami_core/elf_loader.rs"]
pub mod elf_loader;

#[test]
fn bounded_symbol_comparison_matches_complete_cstring_decoding() {
    let mut seed = 0x194785u64;
    for len in 0usize..1025 {
        let mut data: Vec<u8> = (0..len).map(|_| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as u8
        }).collect();
        for nul in [None, Some(0), Some(len / 2), len.checked_sub(1)] {
            let original = data.clone();
            if let Some(index) = nul.filter(|i| *i < data.len()) { data[index] = 0; }
            let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
            for target_len in [0, 1, 18, len / 2, len, len + 1] {
                let mut target = vec![0x71; target_len];
                let copied = data.len().min(target_len);
                target[..copied].copy_from_slice(&data[..copied]);
                assert_eq!(elf_loader::symbol_name_matches_for_test(&data, &target), data[..end] == target);
                target.push(0);
                assert_eq!(elf_loader::symbol_name_matches_for_test(&data, &target), data[..end] == target);
            }
            data = original;
        }
    }
}

#[test]
fn elf_symbol_lookup_skips_long_names_and_preserves_unterminated_tail_and_bias() {
    let target = b"__ipc_buffer_start";
    let count = 2049usize;
    let sym_offset = 64 + 2 * 64;
    let str_offset = sym_offset + count * 24;
    let mut image = vec![0; str_offset];
    image[16..18].copy_from_slice(&3u16.to_le_bytes());
    image[40..48].copy_from_slice(&64u64.to_le_bytes());
    image[58..60].copy_from_slice(&64u16.to_le_bytes());
    image[60..62].copy_from_slice(&2u16.to_le_bytes());
    image[68..72].copy_from_slice(&11u32.to_le_bytes());
    image[88..96].copy_from_slice(&(sym_offset as u64).to_le_bytes());
    image[96..104].copy_from_slice(&((count * 24) as u64).to_le_bytes());
    image[104..108].copy_from_slice(&1u32.to_le_bytes());
    image[120..128].copy_from_slice(&24u64.to_le_bytes());
    image[152..160].copy_from_slice(&(str_offset as u64).to_le_bytes());
    for index in 0..count {
        let offset = image.len() - str_offset;
        image[sym_offset + index * 24..sym_offset + index * 24 + 4].copy_from_slice(&(offset as u32).to_le_bytes());
        image[sym_offset + index * 24 + 8..sym_offset + index * 24 + 16].copy_from_slice(&(index as u64).to_le_bytes());
        image.extend_from_slice(target);
        if index + 1 != count {
            image.extend(std::iter::repeat_n(b'x', 400));
            image.push(0);
        }
    }
    let strings = image.len() - str_offset;
    image[160..168].copy_from_slice(&(strings as u64).to_le_bytes());
    assert_eq!(elf_loader::symbol_value(&image, target).unwrap(), Some(0x400000 + count - 1));
    image.push(0);
    image[160..168].copy_from_slice(&((strings + 1) as u64).to_le_bytes());
    assert_eq!(elf_loader::symbol_value(&image, target).unwrap(), Some(0x400000 + count - 1));
    assert_eq!(elf_loader::symbol_value(&image, b"missing").unwrap(), None);
}
#[path = "../../nanami/src/nanami_core/kernel_object.rs"]
pub mod kernel_object;
pub mod nanami_core {
    pub use crate::{elf_loader, kernel_object};
}
#[path = "../../nanami/src/nanami_core/alpha_launch.rs"]
mod launch;
use descriptor::{make_child_slot_descriptor as child, make_root_slot_descriptor as slot};

#[derive(Clone)]
enum Object {
    Node(usize, BTreeMap<usize, usize>),
    Generic {
        address: usize,
        cursor: usize,
        end: usize,
        device: bool,
    },
    Frame(usize, usize),
    Table(usize),
    Other(CapabilityType),
}
#[derive(Default)]
struct Kernel {
    objects: Vec<Object>,
    maps: BTreeMap<(usize, usize), usize>,
    tables: BTreeSet<(usize, usize, usize)>,
    ram: BTreeMap<usize, Box<[u8; 4096]>>,
    configured: Vec<(usize, usize, usize, usize, usize)>,
    originals: Vec<usize>,
    operations: usize,
    fail_at: Option<usize>,
    allocations: usize,
    unsupported_large: bool,
    partial_large_failure: bool,
    fail_revoke: bool,
    fail_large_map: bool,
    fail_large_target_map: bool,
    fail_temp_frame_map: bool,
    fail_large_unmap: bool,
    fatal_large_conversion: bool,
    revoked: usize,
    large_attempts: usize,
}
impl Kernel {
    fn operation(&mut self) -> Result<(), CapabilityError> {
        let index = self.operations;
        self.operations += 1;
        if self.fail_at == Some(index) {
            return Err(CapabilityError::Fatal);
        }
        Ok(())
    }
    fn add(&mut self, object: Object) -> usize {
        self.objects.push(object);
        self.objects.len() - 1
    }
    fn lookup(&self, descriptor: usize) -> (usize, usize) {
        self.lookup_from(0, descriptor)
    }
    fn lookup_from(&self, root: usize, descriptor: usize) -> (usize, usize) {
        let depth = descriptor_depth(descriptor);
        let mut consumed = 8;
        let mut node = root;
        loop {
            let Object::Node(radix, slots) = &self.objects[node] else {
                panic!("not a node");
            };
            consumed += radix;
            assert!(consumed <= depth);
            let index = descriptor >> (64 - consumed) & ((1 << radix) - 1);
            if consumed == depth {
                return (node, index);
            }
            node = *slots.get(&index).expect("missing node slot");
        }
    }
    fn resolve(&self, descriptor: usize) -> usize {
        self.resolve_from(0, descriptor)
    }
    fn resolve_from(&self, root: usize, descriptor: usize) -> usize {
        let (node, index) = self.lookup_from(root, descriptor);
        let Object::Node(_, slots) = &self.objects[node] else {
            unreachable!()
        };
        *slots.get(&index).expect("missing capability")
    }
    fn install(&mut self, node: usize, index: usize, object: usize) {
        let Object::Node(radix, slots) = &mut self.objects[node] else {
            panic!("not a node");
        };
        assert!(index < 1 << *radix);
        assert!(
            slots.insert(index, object).is_none(),
            "occupied capability slot"
        );
    }
    fn bytes(&self, address_space: usize, address: usize, size: usize) -> Vec<u8> {
        (0..size)
            .map(|i| {
                let va = address + i;
                let physical = self.physical(address_space, va);
                self.ram[&(physical & !4095)][physical & 4095]
            })
            .collect()
    }
    fn write(&mut self, address: usize, data: &[u8]) {
        let mut offset = 0;
        while offset < data.len() {
            let physical = self.physical(2, address + offset);
            let in_page = physical & 4095;
            let count = (4096 - in_page).min(data.len() - offset);
            self.ram.get_mut(&(physical & !4095)).unwrap()[in_page..in_page + count]
                .copy_from_slice(&data[offset..offset + count]);
            offset += count;
        }
    }
    fn physical(&self, space: usize, address: usize) -> usize {
        let (&(owner, va), &frame) = self.maps.range(..=(space, address)).next_back().unwrap();
        assert_eq!(owner, space);
        let Object::Frame(physical, bits) = self.objects[frame] else { panic!("not a frame"); };
        assert!(address - va < 1 << bits);
        physical + address - va
    }
}
fn descriptor_depth(descriptor: usize) -> usize {
    (descriptor >> 56) + 8
}
thread_local! { static KERNEL: RefCell<Kernel> = RefCell::new(Kernel::default()); }

pub mod arch {
    pub mod generic {
        use super::super::*;
        pub fn convert(
            source: Word,
            kind: CapabilityType,
            bits: Word,
            count: Word,
            node: Word,
            index: Word,
        ) -> Result<(), CapabilityError> {
            assert_eq!(count, 1);
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                let source = k.resolve(source);
                let destination = k.resolve(node);
                let Object::Generic {
                    cursor,
                    end,
                    device,
                    ..
                } = k.objects[source].clone()
                else {
                    panic!("not Generic");
                };
                assert!(!device, "device authority used for launch allocation");
                let radix = match kind {
                    CapabilityType::Node => kernel_object::node_memory_size_bits(bits),
                    CapabilityType::ProcessControlBlock => 12,
                    CapabilityType::AddressSpace | CapabilityType::PageTable => 12,
                    CapabilityType::Frame => bits,
                    CapabilityType::Generic => bits,
                    _ => panic!("unexpected object"),
                };
                let bytes = 1 << radix;
                let address = (cursor + bytes - 1) & !(bytes - 1);
                if matches!(kind, CapabilityType::Frame) && bits == 21 {
                    k.large_attempts += 1;
                    if k.unsupported_large && !k.partial_large_failure {
                        return Err(CapabilityError::InvalidArgument);
                    }
                }
                assert!(
                    address + bytes <= end,
                    "allocation exceeded actual Generic authority"
                );
                let object = match kind {
                    CapabilityType::Node => Object::Node(bits, BTreeMap::new()),
                    CapabilityType::Generic => Object::Generic {
                        address,
                        cursor: address,
                        end: address + bytes,
                        device,
                    },
                    CapabilityType::PageTable => Object::Table(bits),
                    CapabilityType::Frame => {
                        for page in (address..address + bytes).step_by(4096) {
                            // Retyping a revoked Frame preserves its RAM.
                            k.ram.entry(page).or_insert_with(|| Box::new([0xa5; 4096]));
                        }
                        Object::Frame(address, bits)
                    }
                    _ => Object::Other(kind),
                };
                let id = k.add(object);
                k.install(destination, index, id);
                if let Object::Generic { cursor, .. } = &mut k.objects[source] {
                    *cursor = address + bytes;
                }
                k.allocations += 1;
                if matches!(kind, CapabilityType::Frame) && bits == 21 && k.fatal_large_conversion {
                    return Err(CapabilityError::Fatal);
                }
                if matches!(kind, CapabilityType::Frame) && bits == 21 && k.unsupported_large {
                    return Err(CapabilityError::IllegalOperation);
                }
                Ok(())
            })
        }
    }
    pub mod node {
        use super::super::*;
        pub fn revoke(node: Word, index: Word) -> Result<(), CapabilityError> {
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                if k.fail_revoke { return Err(CapabilityError::Fatal); }
                let node = k.resolve(node);
                let Object::Node(_, slots) = &k.objects[node] else { unreachable!() };
                let owner = slots[&index];
                let Object::Generic { address, end, .. } = k.objects[owner] else { unreachable!() };
                let remove: BTreeSet<usize> = k.objects.iter().enumerate()
                    .filter_map(|(i, object)| match object {
                        Object::Frame(p, _) if (address..end).contains(p) => Some(i),
                        _ => None,
                    }).collect();
                assert!(k.maps.values().all(|id| !remove.contains(id)), "revoke after publication");
                for object in &mut k.objects {
                    if let Object::Node(_, slots) = object { slots.retain(|_, id| !remove.contains(id)); }
                }
                if let Object::Generic { cursor, .. } = &mut k.objects[owner] { *cursor = address; }
                k.revoked += 1;
                Ok(())
            })
        }
        pub fn mint(
            destination: Word,
            index: Word,
            source: Word,
            rights: Word,
        ) -> Result<(), CapabilityError> {
            assert_eq!(rights, 0b110);
            copy(destination, index, source)
        }
        pub fn copy(destination: Word, index: Word, source: Word) -> Result<(), CapabilityError> {
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                let destination = k.resolve(destination);
                let object = k.resolve(source);
                assert!(
                    !matches!(k.objects[object], Object::Generic { .. }),
                    "Generic COPY is forbidden"
                );
                k.install(destination, index, object);
                Ok(())
            })
        }
        pub fn movec(destination: Word, index: Word, source: Word) -> Result<(), CapabilityError> {
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                let destination = k.resolve(destination);
                let (origin, origin_index) = k.lookup(source);
                let Object::Node(_, slots) = &mut k.objects[origin] else {
                    unreachable!()
                };
                let object = slots.remove(&origin_index).expect("MOVE source is empty");
                k.install(destination, index, object);
                Ok(())
            })
        }
    }
    pub mod address_space {
        use super::super::*;
        fn table_key(address_space: usize, address: usize, depth: usize) -> (usize, usize, usize) {
            (address_space, address >> (12 + 9 * depth), depth)
        }
        pub fn get_unset_depth(
            address_space: Word,
            address: Word,
            bits: Word,
        ) -> Result<usize, CapabilityError> {
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                let space = k.resolve(address_space);
                assert!(matches!(bits, 12 | 21));
                Ok((1 + (bits - 12) / 9..=3)
                    .rev()
                    .find(|&depth| !k.tables.contains(&table_key(space, address, depth)))
                    .unwrap_or(0))
            })
        }
        pub fn map_range(space: Word, base: Word, attr: capability_call::address_space::Attribute,
            node: Word, slot: Word, count: Word) -> (Result<(), CapabilityError>, Word) {
            assert!((3..=64).contains(&count));
            assert_eq!(base >> 21, (base + count * 4096 - 1) >> 21);
            for i in 0..count {
                let frame = crate::nanami_utils::descriptor::make_child_slot_descriptor(node, 14, slot + i);
                if let Err(e) = map(space, frame, base + i * 4096, attr) { return (Err(e), i); }
            }
            (Ok(()), count)
        }
        pub fn map(
            address_space: Word,
            frame: Word,
            address: Word,
            _: capability_call::address_space::Attribute,
        ) -> Result<(), CapabilityError> {
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                let space = k.resolve(address_space);
                let object = k.resolve(frame);
                if let Object::Table(depth) = k.objects[object] {
                    assert!(!k.maps.iter().any(|(&(owner, va), &id)| {
                        matches!(k.objects[id], Object::Frame(_, 21)) && owner == space
                            && va >> 21 == address >> 21 && depth == 1
                    }), "4K table conflicts with large leaf");
                    assert!(k.tables.insert(table_key(space, address, depth)));
                } else {
                    let Object::Frame(_, bits) = k.objects[object] else { unreachable!() };
                    if k.fail_temp_frame_map && space == 2 && address == launch::TEMP {
                        return Err(CapabilityError::Fatal);
                    }
                    assert_eq!(address & ((1 << bits) - 1), 0);
                    for depth in 1 + (bits - 12) / 9..=3 {
                        assert!(k.tables.contains(&table_key(space, address, depth)), "missing table");
                    }
                    if bits == 21 {
                        if k.fail_large_map && k.fail_large_target_map == (space != 2) {
                            return Err(CapabilityError::Fatal);
                        }
                        assert!(!k.tables.contains(&table_key(space, address, 1)), "large leaf conflicts with 4K table");
                    }
                    assert!(!k.maps.iter().any(|(&(owner, va), &id)| {
                        let Object::Frame(_, previous_bits) = k.objects[id] else { unreachable!() };
                        owner == space && va < address + (1 << bits) && address < va + (1 << previous_bits)
                    }), "overlapping leaf");
                    assert!(
                        k.maps.insert((space, address), object).is_none(),
                        "mapping overwritten"
                    );
                }
                Ok(())
            })
        }
        pub fn unmap(
            address_space: Word,
            frame: Word,
            address: Word,
        ) -> Result<(), CapabilityError> {
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                let space = k.resolve(address_space);
                let object = k.resolve(frame);
                if matches!(k.objects[object], Object::Frame(_, 21)) && k.fail_large_unmap {
                    return Err(CapabilityError::Fatal);
                }
                assert_eq!(k.maps.remove(&(space, address)), Some(object));
                Ok(())
            })
        }
    }
    pub mod process_control_block {
        use super::super::*;
        pub fn configure(
            pcb: Word,
            config: capability_call::process_control_block::ConfigurationInfo,
            address_space: Word,
            root: Word,
            ipc: Word,
            _: Word,
            _: Word,
            entry: Word,
            stack: Word,
            _: Word,
            priority: Word,
            core: Word,
            use_fpu: bool,
        ) -> Result<(), CapabilityError> {
            assert!(config.is_use_fpu() && use_fpu);
            KERNEL.with(|kernel| {
                let mut k = kernel.borrow_mut();
                k.operation()?;
                assert_eq!((priority, core), (31, 0));
                let pcb = k.resolve(pcb);
                let space = k.resolve(address_space);
                let root = k.resolve(root);
                assert_ne!(space, 2, "source address space reused");
                assert_ne!(root, 0, "source capability space reused");
                let _ = k.resolve(ipc);
                k.configured.push((pcb, space, root, entry, stack));
                Ok(())
            })
        }
    }
}
struct Writer;
impl launch::PageWriter for Writer {
    fn zero(&mut self, address: usize, bytes: usize) {
        for offset in (0..bytes).step_by(4096) {
            KERNEL.with(|kernel| kernel.borrow_mut().write(address + offset, &[0; 4096]));
        }
    }
    fn copy(&mut self, address: usize, bytes: &[u8]) {
        KERNEL.with(|kernel| kernel.borrow_mut().write(address, bytes));
    }
}

fn source() -> AlphaEnvironment {
    LAUNCH_TRACE.with(|trace| trace.borrow_mut().clear());
    let mut source = AlphaEnvironment::default();
    source.capabilities = SelfCapabilities {
        capability_space: slot(12, 3),
        root_radix: 12,
        process_control_block: slot(12, 1),
        address_space: slot(12, 2),
        frames: slot(12, 5),
        page_tables: slot(12, 4),
        ipc_buffer: slot(12, 6),
        ..SelfCapabilities::default()
    };
    source.platform.core_count = 4;
    source.resource_count = 3;
    KERNEL.with(|kernel| {
        let mut k = Kernel::default();
        k.add(Object::Node(12, BTreeMap::new())); // root id 0
        let pcb = k.add(Object::Other(CapabilityType::ProcessControlBlock));
        let space = k.add(Object::Other(CapabilityType::AddressSpace)); // source AS id 2
        k.install(0, 1, pcb);
        k.install(0, 2, space);
        k.install(0, 3, 0);
        for index in [4, 5, 6] {
            let object = k.add(Object::Other(CapabilityType::Frame));
            k.install(0, index, object);
        }
        let resources = k.add(Object::Node(7, BTreeMap::new()));
        k.install(0, 7, resources);
        for (i, (address, bits, device)) in [
            (0x40000000, 30, false),
            (0x80000000, 26, false),
            (0xfed00000, 12, true),
        ]
        .into_iter()
        .enumerate()
        {
            let object = k.add(Object::Generic {
                address,
                cursor: address,
                end: address + (1 << bits),
                device,
            });
            k.install(resources, i, object);
            k.originals.push(object);
            source.resources[i] = MemoryResource {
                capability: child(slot(12, 7), 7, i),
                address,
                size_radix: bits,
                flags: if device { RESOURCE_DEVICE } else { 0 },
                consumed_bytes: 0,
            };
        }
        *kernel.borrow_mut() = k;
    });
    source
}
fn slots(base: usize) -> launch::LaunchSlots {
    launch::LaunchSlots {
        root: base,
        root_unit: base + 1,
        backing_unit: base + 2,
        control: base + 3,
    }
}
fn word(bytes: &mut [u8], at: usize, value: usize, size: usize) {
    bytes[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
}
fn elf() -> Vec<u8> {
    let mut bytes = vec![0; 0x1100];
    bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
    word(&mut bytes, 16, 2, 2);
    word(
        &mut bytes,
        18,
        if cfg!(target_arch = "aarch64") {
            183
        } else {
            62
        },
        2,
    );
    for (at, value, size) in [
        (24, 0x1000, 8),
        (32, 64, 8),
        (40, 0x200, 8),
        (54, 56, 2),
        (56, 1, 2),
        (58, 64, 2),
        (60, 3, 2),
        (64, 1, 4),
        (72, 0x1000, 8),
        (80, 0x1000, 8),
        (96, 64, 8),
        (104, 0x20000, 8),
    ] {
        word(&mut bytes, at, value, size);
    }
    bytes[0x1000..0x1040].fill(0x90);
    for (at, value, size) in [
        (0x244, 2, 4),
        (0x258, 0x400, 8),
        (0x260, 96, 8),
        (0x268, 2, 4),
        (0x278, 24, 8),
        (0x284, 3, 4),
        (0x298, 0x600, 8),
        (0x2a0, 256, 8),
    ] {
        word(&mut bytes, at, value, size);
    }
    let mut string = 1;
    for (index, (name, address)) in [
        ("__alpha_environment", 0x4000),
        ("__alpha_environment_end", 0x14000),
        ("__ipc_buffer_start", 0x15000),
        ("__alpha_stack_end", 0x21000),
    ]
    .into_iter()
    .enumerate()
    {
        bytes[0x600 + string..0x600 + string + name.len()].copy_from_slice(name.as_bytes());
        word(&mut bytes, 0x400 + index * 24, string, 4);
        word(&mut bytes, 0x408 + index * 24, address, 8);
        string += name.len() + 1;
    }
    bytes
}
fn prepare(
    source: &mut AlphaEnvironment,
    image: &[u8],
    retire: bool,
) -> Result<launch::PreparedAlpha, CapabilityError> {
    launch::prepare(
        source,
        slots(600),
        launch::Inputs {
            image,
            archive: b"arbitrary module bytes",
            configuration: b"a-user-chosen-role 20 /bin/example\n",
            retire_launcher: retire,
        },
        &mut Writer,
    )
}

#[test]
fn independent_spaces_receive_copied_inputs_and_final_reservations() {
    let mut source = source();
    let image = elf();
    let prepared = prepare(&mut source, &image, true).unwrap();
    assert_eq!(prepared.environment.validate(), Ok(()));
    assert_ne!(prepared.environment.retired_launcher.process, 0);
    KERNEL.with(|kernel| {
        let k = kernel.borrow();
        let (_, space, root, entry, _) = k.configured[0];
        assert_eq!(entry, 0x1000);
        assert_eq!(k.bytes(space, 0x1000, 64), vec![0x90; 64]);
        assert_eq!(k.bytes(space, 0x3000, 4096), vec![0; 4096]);
        let input = prepared.environment.boot_archive;
        assert_eq!(
            k.bytes(space, input.address, input.bytes),
            b"arbitrary module bytes"
        );
        let input = prepared.environment.boot_configuration;
        assert_eq!(
            k.bytes(space, input.address, input.bytes),
            b"a-user-chosen-role 20 /bin/example\n"
        );
        let actual = k.bytes(space, 0x4000, core::mem::size_of::<AlphaEnvironment>());
        let header =
            unsafe { core::ptr::read_unaligned(actual.as_ptr().cast::<AlphaEnvironment>()) };
        assert_eq!(header.validate(), Ok(()));
        assert_eq!(
            header.resources[1].consumed_bytes,
            source.resources[1].consumed_bytes
        );
        assert_eq!(header.retired_launcher.process, slot(12, 16));
        assert_eq!(
            k.resolve_from(root, header.capabilities.capability_space),
            root
        );
        assert_eq!(
            k.resolve_from(root, header.capabilities.address_space),
            space
        );
        assert_eq!(
            k.resolve_from(root, header.retired_launcher.capability_space),
            0
        );
        for (i, &object) in k.originals.iter().enumerate() {
            let Object::Generic {
                address, cursor, ..
            } = k.objects[object]
            else {
                unreachable!()
            };
            assert_eq!(cursor - address, source.resources[i].consumed_bytes);
            assert_eq!(k.resolve_from(root, header.resources[i].capability), object);
        }
        assert!(
            k.maps.keys().all(|&(as_id, _)| as_id != 2),
            "temporary mappings retained"
        );
        assert_eq!(k.resolve(prepared.control), k.configured[0].0);
    });
}

#[test]
fn trace_covers_construction_and_reports_the_last_attempted_leaf_operation() {
    let mut source = source();
    prepare(&mut source, &elf(), true).unwrap();
    LAUNCH_TRACE.with(|trace| {
        let trace = trace.borrow();
        let stages = [
            "validate inputs", "parse ELF", "resolve environment", "create capability root",
            "create backing", "load ELF range", "allocate leaf", "prepare temp", "map temp",
            "zero temp", "copy to temp", "unmap temp", "prepare target", "map target",
            "load archive", "load boot configuration", "install launcher", "transfer resources",
            "copy environment", "configure PCB", "construction complete",
        ];
        let mut cursor = 0;
        for stage in stages {
            let offset = trace[cursor..].iter().position(|line| line.contains(stage))
                .unwrap_or_else(|| panic!("missing or out-of-order checkpoint: {stage}"));
            cursor += offset + 1;
        }
        assert!(trace.iter().any(|line| line.contains("map temp va=0x74000000 frame=")));
        assert!(trace.iter().any(|line| line.contains("reserve resource=") && line.contains("paddr=")));
    });
}

#[test]
fn trace_stops_at_the_failed_mapping_before_zeroing_or_publishing_the_leaf() {
    let mut source = source();
    KERNEL.with(|kernel| kernel.borrow_mut().fail_temp_frame_map = true);
    assert!(matches!(prepare(&mut source, &elf(), true), Err(CapabilityError::Fatal)));
    LAUNCH_TRACE.with(|trace| {
        let trace = trace.borrow();
        assert!(trace.last().unwrap().contains("map temp va=0x74000000 frame="));
        assert!(!trace.iter().any(|line| line.contains("zero temp") || line.contains("map target")));
        assert!(!trace.iter().any(|line| line.contains("construction complete")));
    });
}

#[test]
fn parent_is_not_retired_for_an_ordinary_child_launch() {
    let mut source = source();
    let prepared = prepare(&mut source, &elf(), false).unwrap();
    assert_eq!(
        prepared.environment.retired_launcher,
        RetiredLauncher::default()
    );
    assert_eq!(prepared.environment.parent_control, 0);
}

#[test]
fn imports_are_minted_into_receiver_local_slots_and_copied_into_owned_boot_data() {
    let mut source = source();
    KERNEL.with(|kernel| {
        let mut kernel = kernel.borrow_mut();
        let port = kernel.add(Object::Other(CapabilityType::IpcPort));
        kernel.install(0, 70, port);
    });
    source.import_count = 1;
    let import = &mut source.imported_services[0];
    import.endpoint = slot(12, 70);
    import.upstream_service = 12;
    import.upstream_session = nanami_uapi::service::SESSION_IDENTIFIER_BIT | 7;
    import.interface = 99;
    import.session_limit = 3;
    import.name_len = 4;
    import.name[..4].copy_from_slice(b"echo");
    let prepared = prepare(&mut source, &elf(), false).unwrap();
    let received = prepared.environment.imports().unwrap()[0];
    assert_eq!(received.endpoint, child(slot(12, 10), 4, 0));
    assert_ne!(received.endpoint, source.imported_services[0].endpoint);
    assert_eq!(received.upstream_service, 12);
    assert_eq!(
        received.upstream_session,
        nanami_uapi::service::SESSION_IDENTIFIER_BIT | 7
    );
    KERNEL.with(|kernel| {
        let kernel = kernel.borrow();
        let root = kernel.resolve(slot(12, 600));
        assert_eq!(
            kernel.resolve_from(root, received.endpoint),
            kernel.resolve(slot(12, 70))
        );
    });
}

#[test]
fn one_provided_ram_capability_can_back_the_launch_without_other_parent_resources() {
    let mut source = source();
    source.resource_count = 1;
    source.resources[1..].fill(MemoryResource::EMPTY);
    let prepared = prepare(&mut source, &elf(), false).unwrap();
    assert_eq!(prepared.environment.resource_count, 1);
    KERNEL.with(|kernel| {
        let k = kernel.borrow();
        for &object in &k.originals[1..] {
            let Object::Generic {
                address, cursor, ..
            } = k.objects[object]
            else {
                unreachable!()
            };
            assert_eq!(address, cursor, "unprovided parent resource consumed");
        }
    });
}

#[test]
fn malformed_images_and_overlapping_slots_allocate_nothing() {
    for index in 0..3 {
        let mut source = source();
        let mut image = elf();
        match index {
            0 => image[0] = 0,
            1 => word(&mut image, 24, 0x90000000, 8),
            _ => word(&mut image, 0x408, 0x1001, 8),
        }
        assert!(prepare(&mut source, &image, true).is_err());
        KERNEL.with(|kernel| assert_eq!(kernel.borrow().allocations, 0));
    }
    let mut source = source();
    let invalid = launch::LaunchSlots {
        root: 600,
        root_unit: 600,
        backing_unit: 601,
        control: 602,
    };
    assert!(launch::prepare(
        &mut source,
        invalid,
        launch::Inputs {
            image: &elf(),
            archive: &[],
            configuration: &[],
            retire_launcher: false
        },
        &mut Writer
    )
    .is_err());
    KERNEL.with(|kernel| assert_eq!(kernel.borrow().allocations, 0));
}

#[test]
fn overflowing_elf_tables_and_ranges_fail_before_any_capability_allocation() {
    for offset in [32, 40, 72, 80, 96, 104, 0x258, 0x260, 0x298, 0x2a0] {
        let mut source = source();
        let mut image = elf();
        word(&mut image, offset, usize::MAX, 8);
        assert!(
            prepare(&mut source, &image, true).is_err(),
            "offset {offset:x}"
        );
        KERNEL.with(|kernel| assert_eq!(kernel.borrow().allocations, 0));
    }
}

#[test]
fn injected_failures_do_not_roll_back_successful_reservations_or_start_a_child() {
    let mut baseline = source();
    prepare(&mut baseline, &elf(), true).unwrap();
    let operations = KERNEL.with(|kernel| kernel.borrow().operations);
    for fail in 0..operations {
        let mut source = source();
        KERNEL.with(|kernel| kernel.borrow_mut().fail_at = Some(fail));
        assert!(prepare(&mut source, &elf(), true).is_err());
        KERNEL.with(|kernel| {
            let k = kernel.borrow();
            assert!(k.configured.len() <= 1);
            for (i, &object) in k.originals.iter().enumerate() {
                let Object::Generic {
                    address, cursor, ..
                } = k.objects[object]
                else {
                    unreachable!()
                };
                assert_eq!(cursor - address, source.resources[i].consumed_bytes);
            }
        });
    }
}

fn large_elf() -> Vec<u8> {
    let mut image = elf();
    // File bytes cross both large-leaf boundaries; the remainder is BSS.
    image.resize(0x401037, 0x69);
    word(&mut image, 96, 0x400037, 8);
    word(&mut image, 104, 0x604000, 8);
    image
}

fn assert_final_reservations(source: &AlphaEnvironment, k: &Kernel) {
    for (i, &object) in k.originals.iter().enumerate() {
        let Object::Generic { address, cursor, .. } = k.objects[object] else { unreachable!() };
        assert_eq!(cursor - address, source.resources[i].consumed_bytes);
    }
}

#[test]
fn archive_with_resident_drivers_uses_the_available_frame_window() {
    let mut source = source();
    let image = elf();
    let mut archive = vec![0; (22 << 20) + 1];
    archive[16 << 20] = 0x69;
    *archive.last_mut().unwrap() = 0x42;
    let prepared = launch::prepare(&mut source, slots(600), launch::Inputs {
        image: &image, archive: &archive, configuration: b"role\n", retire_launcher: true,
    }, &mut Writer).unwrap();
    KERNEL.with(|kernel| {
        let k = kernel.borrow();
        let (_, space, _, _, _) = k.configured[0];
        let input = prepared.environment.boot_archive;
        assert_eq!(input.bytes, archive.len());
        assert_eq!(k.bytes(space, input.address + (16 << 20), 1), [0x69]);
        assert_eq!(k.bytes(space, input.address + input.bytes - 1, 3), [0x42, 0, 0]);
        let config = prepared.environment.boot_configuration;
        assert_eq!(k.bytes(space, config.address, config.bytes), b"role\n");
    });
}

#[test]
fn overfull_combined_frame_node_fails_before_converting_any_generic() {
    let image = elf();
    for size in [(64 << 20) - 1, 64 << 20, (64 << 20) + 1] {
        let mut source = source();
        let before = source.resources;
        let archive = vec![0; size];
        let result = launch::prepare(&mut source, slots(600), launch::Inputs {
            image: &image, archive: &archive, configuration: b"a", retire_launcher: true,
        }, &mut Writer);
        assert!(matches!(result, Err(CapabilityError::InvalidArgument)));
        assert_eq!(source.resources, before);
        KERNEL.with(|kernel| assert!(kernel.borrow().configured.is_empty()));
    }
}

#[test]
fn large_image_and_archive_keep_exact_bytes_zero_tails_header_and_ipc_small() {
    let mut source = source();
    let image = large_elf();
    let archive: Vec<u8> = (0..0x201019).map(|i| (i ^ (i >> 12)) as u8).collect();
    let prepared = launch::prepare(&mut source, slots(600), launch::Inputs {
        image: &image, archive: &archive, configuration: b"role\n", retire_launcher: true,
    }, &mut Writer).unwrap();
    KERNEL.with(|kernel| {
        let k = kernel.borrow();
        let (_, space, root, _, _) = k.configured[0];
        let large: Vec<usize> = k.maps.iter().filter_map(|(&(owner, va), &id)| {
            (owner == space && matches!(k.objects[id], Object::Frame(_, 21))).then_some(va)
        }).collect();
        if cfg!(target_arch = "x86_64") {
            assert_eq!(large, vec![0x200000, 0x400000, 0x20000000]);
        } else {
            assert!(large.is_empty());
        }
        for &va in &large {
            assert!(!k.tables.contains(&(space, va >> 21, 1)));
            let slot_index = if va < 0x20000000 { (va - 0x1000) / 4096 } else { 0x604000 / 4096 };
            let frames = k.resolve_from(root, slot(12, 5));
            let Object::Node(_, slots) = &k.objects[frames] else { unreachable!() };
            assert_eq!(slots[&slot_index], k.maps[&(space, va)]);
            assert!(!slots.contains_key(&(slot_index + 1)), "large-leaf logical slot was materialized");
        }
        // The header is rewritten only after all resource reservations finish.
        let bytes = k.bytes(space, 0x4000, core::mem::size_of::<AlphaEnvironment>());
        let header = unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<AlphaEnvironment>()) };
        assert_eq!(header.validate(), Ok(()));
        assert_eq!(header.resources[1].consumed_bytes, source.resources[1].consumed_bytes);
        assert!(matches!(k.objects[k.maps[&(space, 0x4000)]], Object::Frame(_, 12)));
        let ipc = k.resolve_from(root, slot(12, 6));
        assert!(matches!(k.objects[ipc], Object::Frame(_, 12)));
        assert_eq!(ipc, k.maps[&(space, 0x15000)]);
        let tls = 0x15000 + TLS_BASE_OFFSET as usize * BYTE_BITS;
        assert_eq!(k.bytes(space, tls, 8), 0x15000usize.to_ne_bytes());
        for (va, count) in [(0x1000, 64), (0x1ffff0, 32), (0x3ffff0, 32), (0x400ff0, 71)] {
            assert_eq!(k.bytes(space, va, count), image[va..va + count]);
        }
        assert_eq!(k.bytes(space, 0x401037, 0x605000 - 0x401037), vec![0; 0x605000 - 0x401037]);
        assert_eq!(k.bytes(space, prepared.environment.boot_archive.address, archive.len()), archive);
        assert_eq!(k.bytes(space, 0x20201019, 4096 - 0x19), vec![0; 4096 - 0x19]);
        assert!(k.maps.keys().all(|&(owner, _)| owner != 2));
        assert!(!k.tables.contains(&(2, launch::LARGE_TEMP >> 21, 1)));
        assert_final_reservations(&source, &k);
        assert_eq!(k.large_attempts, if cfg!(target_arch = "x86_64") { 3 } else { 0 });
        assert_eq!(k.revoked, 0);
    });
}

#[test]
fn large_leaf_candidates_covering_header_or_ipc_stay_small() {
    let mut source = source();
    let mut image = large_elf();
    word(&mut image, 0x408, 0x200000, 8);
    word(&mut image, 0x420, 0x210000, 8);
    word(&mut image, 0x438, 0x400000, 8);
    prepare(&mut source, &image, false).unwrap();
    KERNEL.with(|kernel| {
        let k = kernel.borrow();
        assert_eq!(k.large_attempts, 0);
        let (_, space, _, _, _) = k.configured[0];
        assert!(matches!(k.objects[k.maps[&(space, 0x200000)]], Object::Frame(_, 12)));
        assert!(matches!(k.objects[k.maps[&(space, 0x400000)]], Object::Frame(_, 12)));
        assert_final_reservations(&source, &k);
    });
}

#[test]
#[cfg(target_arch = "x86_64")]
fn unsupported_large_conversion_requires_revoke_ack_before_same_ram_small_fallback() {
    for partial in [false, true] {
        let mut source = source();
        KERNEL.with(|kernel| {
            let mut k = kernel.borrow_mut();
            k.unsupported_large = true;
            k.partial_large_failure = partial;
        });
        let image = large_elf();
        prepare(&mut source, &image, false).unwrap();
        KERNEL.with(|kernel| {
            let k = kernel.borrow();
            assert_eq!(k.large_attempts, 1, "unsupported conversion was retried");
            assert_eq!(k.revoked, 1);
            let (_, space, _, _, _) = k.configured[0];
            let Object::Frame(base, 12) = k.objects[k.maps[&(space, 0x200000)]] else { unreachable!() };
            assert_eq!(base & ((1 << 21) - 1), 0);
            for page in 0..512 {
                let Object::Frame(physical, 12) = k.objects[k.maps[&(space, 0x200000 + page * 4096)]] else { unreachable!() };
                assert_eq!(physical, base + page * 4096, "fallback abandoned its reserved 2M unit");
            }
            assert_eq!(k.bytes(space, 0x1ffff0, 32), image[0x1ffff0..0x200010]);
            assert_eq!(k.bytes(space, 0x401037, 4096), vec![0; 4096]);
            assert!(k.maps.keys().all(|&(owner, _)| owner != 2));
            assert_final_reservations(&source, &k);
        });
    }
}

#[test]
fn fragmented_authority_without_a_free_2m_unit_keeps_the_small_page_path() {
    let mut source = source();
    source.resource_count = 18;
    source.bootstrap_resource = 17;
    source.resources[1..].fill(MemoryResource::EMPTY);
    source.resources[0].size_radix = 23;
    source.resources[0].consumed_bytes = 1 << 22;
    KERNEL.with(|kernel| {
        let mut k = kernel.borrow_mut();
        let original = k.originals[0];
        k.objects[original] = Object::Generic {
            address: 0x40000000, cursor: 0x40400000, end: 0x40800000, device: false,
        };
        k.originals.truncate(1);
        let resources = k.resolve(slot(12, 7));
        let Object::Node(_, slots) = &mut k.objects[resources] else { unreachable!() };
        slots.retain(|&index, _| index == 0);
        for i in 1..18 {
            let address = 0x80000000 + i * (1 << 20);
            let object = k.add(Object::Generic { address, cursor: address, end: address + (1 << 20), device: false });
            k.install(resources, i, object);
            k.originals.push(object);
            source.resources[i] = MemoryResource {
                capability: child(slot(12, 7), 7, i), address, size_radix: 20,
                flags: 0, consumed_bytes: 0,
            };
        }
    });
    let image = large_elf();
    prepare(&mut source, &image, false).unwrap();
    KERNEL.with(|kernel| {
        let k = kernel.borrow();
        assert_eq!(k.large_attempts, 0);
        assert_eq!(k.revoked, 0);
        let (_, space, _, _, _) = k.configured[0];
        assert_eq!(k.bytes(space, 0x1ffff0, 32), image[0x1ffff0..0x200010]);
        assert_final_reservations(&source, &k);
    });
}

#[test]
#[cfg(target_arch = "x86_64")]
fn failed_large_revoke_map_or_unmap_stops_without_fallback_or_ram_reuse() {
    for stage in 0..5 {
        let mut source = source();
        KERNEL.with(|kernel| {
            let mut k = kernel.borrow_mut();
            k.unsupported_large = stage == 0;
            k.partial_large_failure = stage == 0;
            k.fail_revoke = stage == 0;
            k.fail_large_map = matches!(stage, 1 | 3);
            k.fail_large_target_map = stage == 3;
            k.fail_large_unmap = stage == 2;
            k.fatal_large_conversion = stage == 4;
        });
        assert!(prepare(&mut source, &large_elf(), false).is_err());
        KERNEL.with(|kernel| {
            let k = kernel.borrow();
            assert!(k.configured.is_empty());
            assert_eq!(k.large_attempts, 1);
            assert_eq!(k.revoked, 0);
            assert_final_reservations(&source, &k);
            assert!(matches!(k.objects.last().unwrap(), Object::Frame(_, 21) | Object::Table(_)));
            let large = k.objects.iter().filter(|object| matches!(object, Object::Frame(_, 21))).count();
            assert_eq!(large, 1, "failed huge reservation was abandoned or retried");
            let mapped = k.maps.contains_key(&(2, launch::LARGE_TEMP));
            assert_eq!(mapped, stage == 2, "unacknowledged mapping must be retained");
        });
    }
}
