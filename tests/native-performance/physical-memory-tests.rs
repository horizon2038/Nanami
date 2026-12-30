//! Execute the production memory manager against checked capability syscalls.
//! Frames are stored as batches so multi-TiB maps need no host-sized RAM image.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nun;
use std::{cell::RefCell, collections::BTreeMap};
pub type Word = usize;
pub type CapabilityDescriptor = usize;
pub type CapabilityResult = Result<(), CapabilityError>;
pub const WORD_BITS: usize = usize::BITS as usize;
pub const BYTE_BITS: usize = 8;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityError {
    InvalidArgument,
    InvalidDescriptor,
    InvalidDepth,
    IllegalOperation,
    PermissionDenied,
    Fatal,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityType {
    Generic,
    Node,
    Frame,
    PageTable,
}
pub use a9n_abi::capability_call;
use nanami_uapi::alpha::{AlphaEnvironment, MemoryResource, RESOURCE_DEVICE};
#[macro_export]
macro_rules! info { ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }} }
#[path = "../../nanami/src/nanami_utils/descriptor.rs"]
pub mod descriptor;
pub mod nanami_utils {
    pub use crate::descriptor;
}
#[path = "../../nanami/src/nanami_core/kernel_object.rs"]
pub mod kernel_object;
#[path = "../../nanami/src/nanami_core/physical_allocator.rs"]
pub mod physical_allocator;
pub mod nanami_core {
    pub use crate::{kernel_object, physical_allocator};
    pub mod vm_space {
        pub trait VmTracker {
            // Ordinary RAM trackers use the production trait's default policy.
            fn frame_mapping_allowed(&self, _va: usize, _frame: usize, _attributes: usize) -> bool { true }
            fn record_bootstrap_frame(&mut self, address: usize, frame: usize, leaf_bits: usize) -> Result<(), ()> {
                if leaf_bits == 12 { self.record_frame(address, frame) } else { Err(()) }
            }
            fn page_tables_ready(&self, address: usize) -> bool;
            fn record_frame(&mut self, address: usize, descriptor: usize) -> Result<(), ()>;
            fn record_page_table(&mut self, address: usize, slot: usize) -> Result<(), ()>;
        }
    }
}
#[path = "../../nanami/src/nanami_core"]
mod production {
    pub mod memory;

    pub fn pool_frame(memory: &memory::MemoryManager, frame: usize) -> bool {
        memory.is_pool_frame_descriptor(frame)
    }

    pub fn reclaim_metadata(memory: &mut memory::MemoryManager) -> Result<(), crate::CapabilityError> {
        memory.reclaim_frame_pool_for_metadata()
    }
}
use descriptor::{make_child_slot_descriptor, make_root_slot_descriptor};
use memory::MemoryManager;
use production::memory;

#[test]
#[cfg(target_arch = "aarch64")]
fn unsupported_large_frames_preserve_owned_ram_and_allocate_no_capabilities() {
    let (mut memory, _) = boot(30, true);
    let page_bytes = 4096;
    let address = 0x200400000;
    let bytes = 1 << 21;
    let before = memory.physical_memory_info().unwrap().free_pages;
    memory.allocate_physical_at(address, bytes, false).unwrap();
    let reserved = memory.physical_memory_info().unwrap().free_pages;
    let capabilities = FAKE.with_borrow(|fake| fake.caps.len());
    let mappings = FAKE.with_borrow(|fake| fake.frame_maps.len());

    assert!(memory.allocate_private_large_frame().unwrap().is_none());
    assert!(memory.prepare_reserved_large_frame(address / page_bytes).unwrap().is_none());
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, reserved);
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.caps.len(), capabilities);
        assert_eq!(fake.frame_maps.len(), mappings);
    });
    memory.free_physical(address, bytes).unwrap();
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before);
}

#[test]
#[cfg(target_arch = "x86_64")]
fn reserved_large_initialization_keeps_one_reservation_and_exports_only_small_frames_after_demotion() {
    let (mut memory, _) = boot(30, true);
    let address = 0x200400000;
    let first = address / 4096;
    let before = memory.physical_memory_info().unwrap().free_pages;
    memory.allocate_physical_at(address - 4096, (2 << 20) + 8192, false).unwrap();
    let reserved = memory.physical_memory_info().unwrap().free_pages;
    let allocation = memory.prepare_reserved_large_frame(first).unwrap().unwrap();
    assert!(allocation.large);
    assert_eq!(allocation.first, first);
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, reserved);
    memory.ensure_alpha_frames_for_allocation(first - 1, 1).unwrap();
    let key = memory.physical_frame_descriptor_from_index(first).unwrap();
    let pages = [first, first + 1, first + 511, first - 1, first + 64];
    let descriptors = pages.map(|page| memory.physical_frame_descriptor_from_index(page));
    assert_eq!(pages.map(memory.physical_frame_reader()), descriptors);
    let maps = FAKE.with_borrow(|f| f.frame_maps.len());
    assert_eq!(memory.map_private_large_alias(key, None).unwrap().unwrap().1, 512);
    FAKE.with_borrow(|f| assert_eq!(f.frame_maps[maps..].iter().map(|&(_,bits)|bits).collect::<Vec<_>>(), vec![21]));
    memory.demote_private_large_pool(first).unwrap();
    for page in first..first + 512 {
        let frame = memory.physical_frame_descriptor_from_index(page).unwrap();
        FAKE.with_borrow(|f| {
            let (&node, &(base, count)) = f.frames.iter().find(|(_, (base, count))|
                page * 4096 >= *base && page * 4096 - *base < count * 4096).unwrap();
            assert_eq!(count, 512);
            assert_eq!(frame, make_child_slot_descriptor(node, f.caps[&node].radix, page - base / 4096));
            assert!(!f.caps.contains_key(&frame)); // 4K caps are modeled as batches.
        });
        assert!(production::pool_frame(&memory, frame));
    }
    memory.free_physical(address - 4096, (2 << 20) + 8192).unwrap();
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before);
}

#[test]
#[cfg(target_arch = "x86_64")]
fn reserved_large_initialization_preserves_warm_frames_and_handles_unsupported_huge_conversion() {
    let (mut memory, _) = boot(30, true);
    let address = 0x200400000;
    let first = address / 4096;
    memory.allocate_physical_at(address, 2 << 20, false).unwrap();
    memory.ensure_alpha_frames_for_allocation(first, 512).unwrap();
    let frame = memory.physical_frame_descriptor_from_index(first).unwrap();
    let calls = FAKE.with_borrow(|f| f.calls);
    assert!(memory.prepare_reserved_large_frame(first).unwrap().is_none());
    assert_eq!(FAKE.with_borrow(|f| f.calls), calls);
    assert_eq!(memory.physical_frame_descriptor_from_index(first), Some(frame));
    memory.free_physical(address, 2 << 20).unwrap();

    let (mut memory, _) = boot(30, true);
    memory.allocate_physical_at(address, 2 << 20, false).unwrap();
    FAKE.with_borrow_mut(|f| f.huge_failure = Some((1, CapabilityError::InvalidDepth)));
    assert!(!memory.prepare_reserved_large_frame(first).unwrap().unwrap().large);
    for page in first..first + 512 {
        let frame = memory.physical_frame_descriptor_from_index(page).unwrap();
        FAKE.with_borrow(|f| {
            let (&node, &(base, count)) = f.frames.iter().find(|(_, (base, count))|
                page * 4096 >= *base && page * 4096 - *base < count * 4096).unwrap();
            assert_eq!(count, 512);
            assert_eq!(frame, make_child_slot_descriptor(node, f.caps[&node].radix, page - base / 4096));
            assert!(!f.caps.contains_key(&frame));
        });
    }
    memory.free_physical(address, 2 << 20).unwrap();
}

#[test]
#[cfg(target_arch = "x86_64")]
fn interior_large_preparation_failure_prevents_releasing_the_containing_owner() {
    for kind in [CapabilityType::Node, CapabilityType::Generic] {
        let (mut memory, _) = boot(30, true);
        let address = 0x200400000;
        memory.allocate_physical_at(address - 4096, (2 << 20) + 8192, false).unwrap();
        let free = memory.physical_memory_info().unwrap().free_pages;
        FAKE.with_borrow_mut(|f| f.fail_kind = Some((kind, 0)));
        assert!(memory.prepare_reserved_large_frame(address / 4096).is_err());
        assert_eq!(memory.free_physical(address - 4096, (2 << 20) + 8192), Err(CapabilityError::IllegalOperation));
        assert_eq!(memory.free_physical(address + 4096, 4096), Err(CapabilityError::IllegalOperation));
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
    }
}

#[test]
fn private_large_frames_reuse_the_same_ram_and_node_across_launches() {
    let (mut memory, _) = boot(28, true);
    memory.emulate_private_large_support_for_test();
    let initial = memory.allocate_private_large_frame().unwrap().unwrap();
    let first = initial.first;
    let key = memory.physical_frame_descriptor_from_index(first + 511).unwrap();
    let nodes = FAKE.with_borrow(|f| f.nodes);
    let free = memory.physical_memory_info().unwrap().free_pages;
    for _ in 0..64 {
        memory.free_physical(first * 4096, 2 << 20).unwrap();
        let small = memory.physical_frame_descriptor_from_index(first + 511).unwrap();
        assert_ne!(small, key);
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free + 512);
        let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
        assert!(allocation.large);
        assert_eq!(allocation.first, first);
        assert_eq!(memory.physical_frame_descriptor_from_index(first + 511), Some(key));
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
        assert_eq!(FAKE.with_borrow(|f| f.nodes), nodes);
    }
}

#[test]
fn private_large_reuses_working_sets_with_temporarily_busy_small_pages() {
    let (mut memory, _) = boot(28, true);
    memory.emulate_private_large_support_for_test();
    let pools: Vec<_> = (0..12).map(|_| {
        memory.allocate_private_large_frame().unwrap().unwrap().first
    }).collect();
    for &first in pools.iter().rev() {
        memory.free_physical(first * 4096, 2 << 20).unwrap();
    }
    let free = memory.physical_memory_info().unwrap().free_pages;
    let nodes = FAKE.with_borrow(|f| f.nodes);
    // A browser launch needs nine large frames while three older pools
    // are temporarily split between small allocations. Vary the busy pools.
    for round in 0..16 {
        let start = 9 - 3 * (round % 4);
        let busy = &pools[start..start + 3];
        for &first in busy {
            memory.allocate_physical_at((first + 17) * 4096, 4096, false).unwrap();
        }
        let mut used = Vec::new();
        for _ in 0..9 {
            let frame = memory.allocate_private_large_frame().unwrap().unwrap();
            assert!(frame.large);
            assert!(!busy.contains(&frame.first));
            assert!(!used.contains(&frame.first));
            assert!(pools.contains(&frame.first), "unnecessary pool in round {round}");
            used.push(frame.first);
        }
        for first in used {
            memory.free_physical(first * 4096, 2 << 20).unwrap();
        }
        for &first in busy {
            memory.free_physical((first + 17) * 4096, 4096).unwrap();
        }
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
        assert_eq!(FAKE.with_borrow(|f| f.nodes), nodes);
    }
}

#[test]
fn a_busy_page_or_temporary_alias_prevents_private_large_reuse() {
    let (mut memory, _) = boot(28, true);
    memory.emulate_private_large_support_for_test();
    let first = memory.allocate_private_large_frame().unwrap().unwrap().first;
    memory.free_physical(first * 4096, 2 << 20).unwrap();
    let frame = memory.physical_frame_descriptor_from_index(first + 201).unwrap();
    let page = (first + 511) * 4096;
    memory.allocate_physical_at(page, 4096, false).unwrap();
    assert_ne!(memory.allocate_private_large_frame().unwrap().unwrap().first, first);
    assert_eq!(memory.physical_frame_descriptor_from_index(first + 201), Some(frame));
    memory.retain_temporary_pool_alias(frame).unwrap();
    memory.retain_temporary_pool_alias(frame).unwrap();
    memory.free_physical(page, 4096).unwrap();
    for _ in 0..2 {
        assert_ne!(memory.allocate_private_large_frame().unwrap().unwrap().first, first);
        assert_eq!(memory.physical_frame_descriptor_from_index(first + 201), Some(frame));
        memory.release_temporary_pool_alias(frame);
    }
    assert_eq!(memory.allocate_private_large_frame().unwrap().unwrap().first, first);
}

#[test]
fn failed_private_pool_revoke_quarantines_all_512_pages() {
    for after in [false, true] {
        let (mut memory, _) = boot(28, true);
        memory.emulate_private_large_support_for_test();
        let first = memory.allocate_private_large_frame().unwrap().unwrap().first;
        memory.free_physical(first * 4096, 2 << 20).unwrap();
        memory.physical_frame_descriptor_from_index(first + 511).unwrap();
        let free = memory.physical_memory_info().unwrap().free_pages;
        FAKE.with_borrow_mut(|f| {
            f.fail_revoke = !after;
            f.fail_revoke_after = after;
        });
        assert!(matches!(memory.allocate_private_large_frame(), Err(CapabilityError::IllegalOperation)));
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free - 512);
        for page in [first, first + 511] {
            assert!(memory.physical_frame_descriptor_from_index(page).is_none());
            assert!(memory.ensure_alpha_frame_at_physical_index(page).is_err());
            assert!(memory.allocate_physical_at(page * 4096, 4096, false).is_err());
            assert!(memory.free_physical(page * 4096, 4096).is_err());
        }
    }
}

#[test]
fn a_private_pool_converted_to_metadata_is_no_longer_a_reuse_candidate() {
    let (mut memory, _) = boot(28, true);
    memory.emulate_private_large_support_for_test();
    let first = memory.allocate_private_large_frame().unwrap().unwrap().first;
    memory.free_physical(first * 4096, 2 << 20).unwrap();
    production::reclaim_metadata(&mut memory).unwrap();
    assert_ne!(memory.allocate_private_large_frame().unwrap().unwrap().first, first);
    assert_eq!(memory.physical_frame_descriptor_from_index(first), None);
    assert!(memory.allocate_physical_at(first * 4096, 4096, false).is_err());
}

#[test]
fn reused_large_pool_can_fall_back_to_small_frames_after_partial_conversion() {
    let (mut memory, _) = boot(28, true);
    memory.emulate_private_large_support_for_test();
    let first = memory.allocate_private_large_frame().unwrap().unwrap().first;
    let peer = memory.allocate_private_large_frame().unwrap().unwrap().first;
    memory.free_physical(first * 4096, 2 << 20).unwrap();
    memory.free_physical(peer * 4096, 2 << 20).unwrap();
    let frame = memory.physical_frame_descriptor_from_index(peer).unwrap();
    let other = memory.physical_frame_descriptor_from_index(first).unwrap();
    let free = memory.physical_memory_info().unwrap().free_pages;
    FAKE.with_borrow_mut(|f| f.huge_failure = Some((1, CapabilityError::InvalidDepth)));
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    assert!(!allocation.large);
    assert_eq!(allocation.first, peer);
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free - 512);
    assert_eq!(memory.physical_frame_descriptor_from_index(peer), Some(frame));
    assert_eq!(memory.physical_frame_descriptor_from_index(first), Some(other));
    assert!(memory.allocate_private_large_frame().unwrap().is_none());
    memory.free_physical(peer * 4096, 2 << 20).unwrap();
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
}

#[test]
fn small_physical_free_selection_skips_unrelated_private_large_records() {
    let (mut memory, _) = boot(32, true);
    // Exercise production metadata on both host architectures. Only the mock
    // capability backend supports these large Frames on an AArch64 host.
    memory.emulate_private_large_support_for_test();
    let mut large = Vec::new();
    for _ in 0..256 {
        large.push(memory.allocate_private_large_frame().unwrap().unwrap().first);
    }
    let snapshot = FAKE.with_borrow(|fake| (fake.calls, fake.heap_events.len()));
    let mut probes = 0;
    for index in 0..4096 {
        let first = large[index % large.len()];
        let address = first * 4096 + (index % 512) * 4096;
        let (matches, count) = memory.private_large_free_diagnostics(address, 4096);
        assert!(matches);
        assert_eq!(count, 1, "a page at the base of a large mapping also needs only one visit");
        probes += count;
    }
    for first in &large {
        for (offset, bytes) in [(0, 1), (1, 4095), (4095, 2), (0, (2 << 20) + 1),
                                ((2 << 20) - 1, (2 << 20) + 2)] {
            let (matches, count) = memory.private_large_free_diagnostics(first * 4096 + offset, bytes);
            assert!(matches);
            if offset + bytes <= 2 << 20 { assert_eq!(count, 1); }
        }
    }
    // Lookup is read-only: no conversion, revoke, mapping or free is issued.
    assert_eq!(FAKE.with_borrow(|fake| (fake.calls, fake.heap_events.len())), snapshot);
    println!("PRIVATE-LARGE-FREE-LOOKUP owners=256 queries=4096 candidates={probes}");
    let page = memory.allocate_physical_any(4096).unwrap();
    let address = page * 4096;
    memory.ensure_alpha_frame_at_physical_index(page).unwrap();
    let (matches, count) = memory.private_large_free_diagnostics(address, 4096);
    assert!(matches);
    assert_eq!(count, 1);
    let before = FAKE.with_borrow(|fake| fake.heap_events.len());
    memory.free_physical(address, 4096).unwrap();
    assert_eq!(FAKE.with_borrow(|fake| fake.heap_events.len()), before);

    // Hints and record membership must remain live after demotion and mapping
    // changes. A PFN range left behind by a demoted pool is not a private-large
    // record, and a large request must still choose the original minimum node.
    for (index, first) in large.iter().copied().enumerate() {
        if index % 3 == 0 {
            memory.demote_private_large_pool(first).unwrap();
        } else if index % 3 == 1 {
            memory.map_private_large_frame(first, 500, 0x40000000 + index * (2 << 20), 0).unwrap();
        }
    }
    for first in large {
        for bytes in [1, 4096, (2 << 20) + 1, 32 << 20, 512 << 20] {
            assert!(memory.private_large_free_diagnostics(first * 4096 + 17, bytes).0);
        }
    }
}

#[test]
fn indexed_private_large_free_preserves_mapping_errors_and_failed_sentinels() {
    for failure in [None, Some(CapabilityType::Node), Some(CapabilityType::Generic)] {
        let (mut memory, _) = boot(30, true);
        memory.emulate_private_large_support_for_test();
        let stable = memory.allocate_private_large_frame().unwrap().unwrap();
        memory.map_private_large_frame(stable.first, 500, 0x20000000, 3).unwrap();
        assert!(memory.private_large_free_diagnostics(stable.first * 4096 + 1, 4096).0);
        assert_eq!(memory.free_physical((stable.first + 1) * 4096, 4096),
                   Err(CapabilityError::IllegalOperation));
        let address = 0x200400000;
        memory.allocate_physical_at(address - 4096, (2 << 20) + 8192, false).unwrap();
        if let Some(kind) = failure {
            FAKE.with_borrow_mut(|fake| fake.fail_kind = Some((kind, 0)));
            assert!(memory.prepare_reserved_large_frame(address / 4096).is_err());
            let free = memory.physical_memory_info().unwrap().free_pages;
            assert_eq!(memory.free_physical(address - 4096, (2 << 20) + 8192),
                       Err(CapabilityError::IllegalOperation));
            assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
        } else {
            memory.prepare_reserved_large_frame(address / 4096).unwrap().unwrap();
            assert!(memory.private_large_free_diagnostics(address - 1, (2 << 20) + 2).0);
            memory.free_physical(address - 4096, (2 << 20) + 8192).unwrap();
        }
        assert!(memory.private_large_protection(500, 0x20000000).is_some());
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn failed_temporary_huge_unmap_retains_the_entire_owned_reservation_until_ack() {
    let (mut memory, _) = boot(30, true);
    let address = 0x200400000;
    memory.allocate_physical_at(address - 4096, (2 << 20) + 8192, false).unwrap();
    memory.prepare_reserved_large_frame(address / 4096).unwrap().unwrap();
    let key = memory.physical_frame_descriptor_from_index(address / 4096).unwrap();
    memory.map_private_large_alias(key, None).unwrap().unwrap();
    let free = memory.physical_memory_info().unwrap().free_pages;
    FAKE.with_borrow_mut(|f| f.fail_unmap = true);
    assert!(memory.free_physical(address - 4096, (2 << 20) + 8192).is_err());
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
    FAKE.with_borrow_mut(|f| f.fail_unmap = false);
    memory.free_physical(address - 4096, (2 << 20) + 8192).unwrap();
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free + 514);
}

#[test]
fn namespace_checks_use_prefix_and_depth_not_rights_or_numeric_nearness() {
    use descriptor::is_within_node_namespace as within;
    let pool = make_root_slot_descriptor(12, 1024);
    let other = make_root_slot_descriptor(12, 1025);
    for index in [0, 1, 127, 255] {
        let node = make_child_slot_descriptor(pool, 8, index);
        let frame = make_child_slot_descriptor(node, 11, 2047);
        assert!(within(node, pool));
        assert!(within(frame, pool));
        assert!(within(frame, node));
        assert!(!within(frame, other));
        assert!(!within(pool, node));
    }
    assert!(!within(pool, pool));
    assert!(!within(usize::MAX, pool));
    assert!(!within(pool, usize::MAX));
    for slot in [200, 999, 1023, 1025, 2000] {
        let root = make_root_slot_descriptor(12, slot);
        let child_frame = make_child_slot_descriptor(root, 9, 3);
        assert!(!within(child_frame, pool));
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_frame_words_match_every_scalar_key_with_one_range_probe_per_word() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    let before = memory.frame_range_probe_count();
    let expected: Vec<_> = (0..512).map(|page|
        memory.physical_frame_descriptor_from_index(allocation.first + page).unwrap()).collect();
    let scalar_probes = memory.frame_range_probe_count() - before;
    let before = memory.frame_range_probe_count();
    let mut actual = [0;512];
    for (word, frames) in actual.chunks_mut(64).enumerate() {
        memory.read_private_large_frames(allocation.first + word * 64, frames).unwrap();
    }
    let word_probes = memory.frame_range_probe_count() - before;
    assert_eq!(actual.as_slice(), expected);
    println!("HUGE-FRAME-KEYS pages=512 range_probes_before={scalar_probes} range_probes_after={word_probes}");
    assert_eq!((scalar_probes,word_probes),(512,8));
    for page in [0,1,63,64,127,511] {
        let mut key=[0];memory.read_private_large_frames(allocation.first+page,&mut key).unwrap();
        assert_eq!(key[0],expected[page]);
    }
    for (first,count) in [(allocation.first+511,2),(usize::MAX,1),(usize::MAX/4096,2)] {
        let mut output=vec![0xaa;count];
        assert!(memory.read_private_large_frames(first,&mut output).is_err());
        assert!(output.iter().all(|&key|key==0xaa));
    }
    memory.demote_private_large_pool(allocation.first).unwrap();
    let mut output=[0xaa;64];
    assert!(memory.read_private_large_frames(allocation.first,&mut output).is_err());
    assert_eq!(output,[0xaa;64]);
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_slices_cannot_be_kernel_capabilities_and_alias_exact_subpages() {
    let (mut memory, _) = boot(30, true);
    let before = memory.physical_memory_info().unwrap().free_pages;
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    assert!(allocation.large);
    assert_eq!(memory.ready_ram_slots(allocation.first, 64), None);
    assert!(!memory.dma_frames_ready(allocation.first, 512));
    assert_eq!(allocation.first & 511, 0);
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before - 512);
    let first = memory.physical_frame_descriptor_from_index(allocation.first).unwrap();
    let last = memory.physical_frame_descriptor_from_index(allocation.first + 511).unwrap();
    assert!(descriptor::descriptor_depth(first) > WORD_BITS);
    assert!(descriptor::descriptor_depth(last) > WORD_BITS);
    memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).unwrap();
    assert_eq!(memory.ensure_alpha_frame_at_physical_index(allocation.first), Err(CapabilityError::IllegalOperation));
    let mut vm = HeapVm::default();
    assert_eq!(memory.map_frame_strict(500, first, 0x20000000, &mut vm), Err(CapabilityError::InvalidArgument));
    let (low, count) = memory.map_private_large_alias(first, None).unwrap().unwrap();
    let (high, tail) = memory.map_private_large_alias(last, None).unwrap().unwrap();
    assert_eq!((count, tail, high - low), (512, 1, 511 * 4096));
    assert_eq!(FAKE.with_borrow(|f| f.frame_maps.len()), 2, "every subpage remapped the huge alias");
    let second = memory.allocate_private_large_frame().unwrap().unwrap();
    let key = memory.physical_frame_descriptor_from_index(second.first).unwrap();
    let (other, _) = memory.map_private_large_alias(key, Some(high)).unwrap().unwrap();
    assert_eq!(other - low, 1 << 21);
    assert_eq!(memory.map_private_large_alias(0x1234, None), Ok(None));
    assert!(memory.map_private_large_alias(first ^ (1 << 30), None).is_err());
}

#[test]
#[cfg(target_arch = "x86_64")]
fn retained_large_ram_requires_unmap_ack_and_demotes_on_a_small_request() {
    for small in [false, true] {
        let (mut memory, _) = boot(30, true);
        let before = memory.physical_memory_info().unwrap().free_pages;
        let first = memory.allocate_private_large_frame().unwrap().unwrap().first;
        let key = memory.physical_frame_descriptor_from_index(first).unwrap();
        memory.map_private_large_alias(key, None).unwrap();
        memory.map_private_large_frame(first, 500, 0x20000000, 3).unwrap();
        assert!(memory.detach_private_large_frame(first).is_err());
        FAKE.with_borrow_mut(|f| f.fail_unmap = true);
        assert!(memory.unmap_private_large_frame(first).is_err());
        assert!(memory.detach_private_large_frame(first).is_err());
        assert!(memory.reusable_private_large_frame(first).is_none());
        FAKE.with_borrow_mut(|f| f.fail_unmap = false);
        memory.unmap_private_large_frame(first).unwrap();
        assert!(memory.reusable_private_large_frame(first).is_none());
        assert!(memory.detach_private_large_frame(first + 1).is_err());
        memory.detach_private_large_frame(first).unwrap();
        assert_eq!(memory.reusable_private_large_frame(first).unwrap().first, first);
        assert!(memory.reusable_private_large_frame(first + 1).is_none());
        assert!(memory.private_large_mapping(500, 0, usize::MAX).is_none());
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, before - 512);
        if small {
            memory.ensure_alpha_frame_at_physical_index(first + 37).unwrap();
            assert!(memory.reusable_private_large_frame(first).is_none());
            assert!(descriptor::descriptor_depth(memory.physical_frame_descriptor_from_index(first + 37).unwrap()) <= WORD_BITS);
        } else {
            memory.map_private_large_frame(first, 500, 0x40000000, 1).unwrap();
            assert!(memory.reusable_private_large_frame(first).is_none());
            memory.unmap_private_large_frame(first).unwrap();
            memory.detach_private_large_frame(first).unwrap();
        }
        memory.free_physical(first * 4096, 2 << 20).unwrap();
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, before);
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_demotes_same_ram_only_after_guest_and_alias_unmap_ack() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    let key = memory.physical_frame_descriptor_from_index(allocation.first).unwrap();
    memory.map_private_large_alias(key, None).unwrap();
    memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).unwrap();
    assert_eq!(memory.free_physical(allocation.first * 4096, 2 << 20), Err(CapabilityError::IllegalOperation));
    assert_eq!(memory.demote_private_large_pool(allocation.first), Err(CapabilityError::IllegalOperation));
    memory.unmap_private_large_frame(allocation.first).unwrap();
    let revokes = FAKE.with_borrow(|f| f.heap_events.iter().filter(|&&x| x == "revoke").count());
    FAKE.with_borrow_mut(|f| f.fail_unmap = true);
    assert_eq!(memory.demote_private_large_pool(allocation.first), Err(CapabilityError::Fatal));
    assert_eq!(FAKE.with_borrow(|f| f.heap_events.iter().filter(|&&x| x == "revoke").count()), revokes);
    FAKE.with_borrow_mut(|f| f.fail_unmap = false);
    memory.demote_private_large_pool(allocation.first).unwrap();
    assert!(memory.private_large_mapping(500, 0x20000000, 0x20200000).unwrap().small);
    for page in 0..512 {
        let frame = memory.physical_frame_descriptor_from_index(allocation.first + page).unwrap();
        assert!(descriptor::descriptor_depth(frame) <= WORD_BITS);
        memory.ensure_alpha_frame_at_physical_index(allocation.first + page).unwrap();
    }
    memory.finish_private_large_split(allocation.first).unwrap();
    memory.free_physical(allocation.first * 4096, 2 << 20).unwrap();
}

#[test]
#[cfg(target_arch = "x86_64")]
fn whole_large_protection_keeps_the_capability_ram_and_only_maps_large_leaves() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).unwrap();
    let key = memory.physical_frame_descriptor_from_index(allocation.first + 511).unwrap();
    let free = memory.physical_memory_info().unwrap().free_pages;
    let initial = FAKE.with_borrow_mut(|f| { f.heap_events.clear(); f.frame_maps.len() });
    for rights in [1, 0, 3, 5, 2, 7, 4, 3] {
        memory.protect_private_large_frame(allocation.first, rights).unwrap();
        assert_eq!(memory.private_large_protection(500, 0x20000000).unwrap().permissions, rights);
        assert_eq!(memory.physical_frame_descriptor_from_index(allocation.first + 511), Some(key));
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
    }
    FAKE.with_borrow(|f| {
        assert_eq!(f.frame_maps.len() - initial, 7);
        assert!(f.frame_maps[initial..].iter().all(|&(_, bits)| bits == 21));
        assert_eq!(f.heap_events.iter().filter(|&&event| event == "unmap").count(), 7);
        assert!(!f.heap_events.contains(&"revoke"));
        assert!(!f.heap_events.contains(&"large-attempt"));
    });
}

#[test]
#[cfg(target_arch = "x86_64")]
fn inaccessible_large_backing_defers_all_guest_tables_until_first_visible_protection() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    let free = memory.physical_memory_info().unwrap().free_pages;
    let before = FAKE.with_borrow(|f| (f.calls, f.frame_maps.len(), f.tables.len()));
    memory.map_private_large_frame(allocation.first, 500, 0x20000000, 0).unwrap();
    assert_eq!(FAKE.with_borrow(|f| (f.calls, f.frame_maps.len(), f.tables.len())), before);
    assert_eq!(memory.private_large_protection(500, 0x20000000).unwrap().permissions, 0);
    memory.protect_private_large_frame(allocation.first, 3).unwrap();
    FAKE.with_borrow(|f| {
        assert_eq!(&f.frame_maps[before.1..], &[(0x20000000, 21)]);
        assert!(f.tables.contains_key(&(500, 0x20000000 >> 30, 2)));
        assert!(f.tables.contains_key(&(500, 0x20000000 >> 39, 3)));
        assert!(!f.tables.contains_key(&(500, 0x20000000 >> 21, 1)));
        assert!(!f.map_attributes.contains(&0));
    });
    // Page tables use their existing reserved pool; the huge RAM stays owned.
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
}

#[test]
#[cfg(target_arch = "x86_64")]
fn large_protection_map_failures_restore_prior_rights_or_absence_and_quarantine_failed_repairs() {
    for old in [0, 3] {
        let (mut memory, _) = boot(30, true);
        let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
        memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).unwrap();
        if old == 0 { memory.protect_private_large_frame(allocation.first, 0).unwrap(); }
        let free = memory.physical_memory_info().unwrap().free_pages;
        FAKE.with_borrow_mut(|f| { f.fail_frame_map_at = Some((f.frame_maps.len() + 1, true)); });
        assert!(memory.protect_private_large_frame(allocation.first, 1).is_err());
        assert_eq!(memory.private_large_protection(500, 0x20000000).unwrap().permissions, old);
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
        FAKE.with_borrow(|f| { assert!(!f.map_attributes.contains(&0)); });
    }
    for unmap in [false, true] {
        let (mut memory, _) = boot(30, true);
        let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
        memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).unwrap();
        FAKE.with_borrow_mut(|f| {
            if unmap { f.fail_unmap = true; }
            else { f.fail_frame_map_at = Some((f.frame_maps.len() + 1, false)); }
        });
        assert!(memory.protect_private_large_frame(allocation.first, 1).is_err());
        assert!(memory.private_large_protection(500, 0x20000000).is_none());
        assert!(memory.private_large_mapping(500, 0x20000000, 0x20200000).unwrap().quarantined);
        assert!(memory.free_physical(allocation.first * 4096, 1 << 21).is_err());
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn first_partial_protection_can_split_an_inaccessible_huge_frame_without_upper_tables() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    let base = 0x20000000;
    memory.map_private_large_frame(allocation.first, 500, base, 0).unwrap();
    assert_eq!(arch::address_space::get_unset_depth(500, base, 12).unwrap(), 3);
    memory.demote_private_large_pool(allocation.first).unwrap();
    memory.ensure_private_large_split_table(allocation.first, &mut HeapVm::default()).unwrap();
    assert_eq!(arch::address_space::get_unset_depth(500, base, 12).unwrap(), 0);
    memory.restore_private_large_frame(allocation.first).unwrap();
    assert_eq!(arch::address_space::get_unset_depth(500, base, 12).unwrap(), 1);
    assert_eq!(memory.private_large_protection(500, base).unwrap().permissions, 0);
    memory.protect_private_large_frame(allocation.first, 3).unwrap();
    assert_eq!(memory.private_large_protection(500, base).unwrap().permissions, 3);
}

#[test]
#[cfg(target_arch = "x86_64")]
fn restoring_a_zero_rights_large_frame_unlinks_small_table_without_mapping_zero_attributes() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).unwrap();
    memory.protect_private_large_frame(allocation.first, 0).unwrap();
    memory.demote_private_large_pool(allocation.first).unwrap();
    memory.ensure_private_large_split_table(allocation.first, &mut HeapVm::default()).unwrap();
    let before = FAKE.with_borrow(|f| f.frame_maps.len());
    memory.restore_private_large_frame(allocation.first).unwrap();
    assert_eq!(memory.private_large_protection(500, 0x20000000).unwrap().permissions, 0);
    FAKE.with_borrow(|f| {
        assert_eq!(f.frame_maps.len(), before);
        assert!(!f.map_attributes.contains(&0));
        assert!(!f.tables.contains_key(&(500, 0x20000000 >> 21, 1)));
    });
    memory.protect_private_large_frame(allocation.first, 3).unwrap();
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_unsupported_partial_conversion_reuses_the_reserved_ram_as_small() {
    let (mut memory, _) = boot(30, true);
    let before = memory.physical_memory_info().unwrap().free_pages;
    FAKE.with_borrow_mut(|f| f.huge_failure = Some((1, CapabilityError::InvalidDepth)));
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    assert!(!allocation.large);
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before - 512);
    for page in 0..512 {
        let frame = memory.physical_frame_descriptor_from_index(allocation.first + page).unwrap();
        assert!(descriptor::descriptor_depth(frame) <= WORD_BITS);
    }
    assert!(memory.allocate_private_large_frame().unwrap().is_none());
    memory.free_physical(allocation.first * 4096, 2 << 20).unwrap();
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before);
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_virtual_fallback_recognizes_retained_empty_small_leaf_table() {
    let (mut memory, _) = boot(30, true);
    assert!(memory.private_large_virtual_available(500, 0x20000000).unwrap());
    let mut vm = HeapVm::default();
    memory.ensure_page_tables(500, 0x20001000, &mut vm).unwrap();
    assert!(!memory.private_large_virtual_available(500, 0x20000000).unwrap());
    assert!(memory.private_large_virtual_available(500, 0x20200000).unwrap());
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_failed_revoke_is_not_a_ready_slice_and_can_restore_original_huge_leaf() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    memory.map_private_large_frame(allocation.first, 500, 0x20000000, 5).unwrap();
    memory.unmap_private_large_frame(allocation.first).unwrap();
    FAKE.with_borrow_mut(|f| f.fail_revoke_after = true);
    assert!(memory.demote_private_large_pool(allocation.first).is_err());
    assert!(memory.physical_frame_descriptor_from_index(allocation.first).is_none());
    FAKE.with_borrow_mut(|f| f.fail_revoke_after = false);
    memory.restore_private_large_frame(allocation.first).unwrap();
    let mapping = memory.private_large_mapping(500, 0x20000000, 0x20200000).unwrap();
    assert!(!mapping.small);
    assert_eq!(mapping.permissions, 5);
    assert!(memory.physical_frame_descriptor_from_index(allocation.first).is_some());
    assert!(memory.ensure_alpha_frame_at_physical_index(allocation.first).is_err());
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_rollback_unlinks_split_table_before_recreating_huge_frame_and_clears_ready_hints() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).unwrap();
    memory.unmap_private_large_frame(allocation.first).unwrap();
    memory.demote_private_large_pool(allocation.first).unwrap();
    let mut vm = HeapVm::default();
    memory.ensure_private_large_split_table(allocation.first, &mut vm).unwrap();
    let frame = memory.physical_frame_descriptor_from_index(allocation.first).unwrap();
    memory.map_frame_strict(500, frame, 0x20000000, &mut vm).unwrap();
    memory.restore_private_large_frame(allocation.first).unwrap();
    assert!(!memory.private_large_mapping(500, 0x20000000, 0x20200000).unwrap().small);
    assert!(descriptor::descriptor_depth(memory.physical_frame_descriptor_from_index(allocation.first).unwrap()) > WORD_BITS);
    assert_eq!(memory.ensure_alpha_frame_at_physical_index(allocation.first), Err(CapabilityError::IllegalOperation));
    FAKE.with_borrow(|f| {
        assert!(!f.tables.contains_key(&(500, 0x20000000 >> 21, 1)));
        let events = &f.heap_events;
        let last_large = events.iter().rposition(|&x| x == "large-attempt").unwrap();
        assert_eq!(events[last_large - 1], "revoke");
        assert_eq!(events[last_large - 2], "unmap");
    });
}

#[test]
#[cfg(target_arch = "x86_64")]
fn private_large_ambiguous_map_and_fatal_rollback_hold_ram_until_address_space_retirement() {
    let (mut memory, _) = boot(30, true);
    let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
    FAKE.with_borrow_mut(|f| f.fail_frame_map_at = Some((f.frame_maps.len() + 1, true)));
    assert!(memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).is_err());
    assert!(memory.free_physical(allocation.first * 4096, 2 << 20).is_err());
    memory.quarantine_private_large_mapping(allocation.first);
    assert!(memory.private_large_mapping(500, 0x20000000, 0x20200000).unwrap().quarantined);
    FAKE.with_borrow_mut(|f| f.fail_frame_map_at = None);
    // The test supplies the same unreachable-AS precondition as normal reap.
    memory.release_page_tables(500).unwrap();
    memory.free_physical(allocation.first * 4096, 2 << 20).unwrap();
}

#[test]
#[cfg(target_arch = "x86_64")]
fn only_stable_whole_large_mappings_can_be_omitted_from_a_split() {
    for state in 0..5 {
        let (mut memory, _) = boot(30, true);
        let allocation = memory.allocate_private_large_frame().unwrap().unwrap();
        if state == 4 {
            FAKE.with_borrow_mut(|f| f.fail_frame_map_at = Some((f.frame_maps.len() + 1, true)));
            assert!(memory.map_private_large_frame(allocation.first, 500, 0x20000000, 3).is_err());
        } else {
            memory.map_private_large_frame(allocation.first, 500, 0x20000000, if state == 0 { 3 } else { 0 }).unwrap();
            if state == 2 { memory.demote_private_large_pool(allocation.first).unwrap(); }
            if state == 3 { memory.quarantine_private_large_mapping(allocation.first); }
        }
        let before = FAKE.with_borrow(|f| (f.calls, f.frame_maps.len(), f.heap_events.len()));
        let mut inspected = 0;
        let result = memory.private_large_mapping_requiring_split(500, 0x20000000, 0x20200000, |base, _| {
            inspected += 1;
            assert_eq!(base, 0x20000000);
            true
        });
        assert_eq!(result.is_none(), state < 2);
        assert_eq!(inspected, usize::from(state < 2));
        assert!(memory.private_large_mapping(500, 0x20000000, 0x20200000).is_some());
        assert!(memory.private_large_mapping_requiring_split(501, 0x20000000, 0x20200000, |_, _| panic!()).is_none());
        assert_eq!(FAKE.with_borrow(|f| (f.calls, f.frame_maps.len(), f.heap_events.len())), before);
    }
}

#[derive(Clone, Copy)]
struct Cap {
    kind: CapabilityType,
    cursor: usize,
    end: usize,
    radix: usize,
    device: bool,
}
#[derive(Default)]
struct Fake {
    caps: BTreeMap<usize, Cap>,
    frames: BTreeMap<usize, (usize, usize)>,
    extra_frame_runs: Vec<(usize, usize, usize, usize)>,
    fail_kind: Option<(CapabilityType, usize)>,
    calls: usize,
    nodes: usize,
    batches: usize,
    map_attributes: Vec<usize>,
    tables: BTreeMap<(usize, usize, usize), usize>,
    depth_queries: Vec<(usize, usize, usize)>,
    fail_depth_query: bool,
    parents: BTreeMap<usize, usize>,
    fail_revoke: bool,
    fail_revoke_target: Option<usize>,
    fail_revoke_after: bool,
    huge_failure: Option<(usize, CapabilityError)>,
    huge_successes_before_failure: usize,
    heap_events: Vec<&'static str>,
    frame_maps: Vec<(usize, usize)>,
    fail_frame_map_at: Option<(usize, bool)>,
    fail_unmap: bool,
    small_frame_owners: BTreeMap<(usize, usize), usize>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
pub mod arch {
    pub mod generic {
        use super::super::*;
        pub fn convert(
            source: usize,
            kind: CapabilityType,
            radix: usize,
            count: usize,
            node: usize,
            slot: usize,
        ) -> CapabilityResult {
            FAKE.with(|fake| {
                let mut fake = fake.borrow_mut();
                if kind == CapabilityType::Frame && radix == 21 {
                    fake.heap_events.push("large-attempt");
                }
                if let Some((wanted, skip)) = fake.fail_kind {
                    if wanted == kind {
                        if skip == 0 {
                            fake.fail_kind = None;
                            return Err(CapabilityError::Fatal);
                        }
                        fake.fail_kind = Some((wanted, skip - 1));
                    }
                }
                let parent = fake.caps[&node];
                let original = fake.caps[&source];
                assert_eq!(parent.kind, CapabilityType::Node);
                assert_eq!(original.kind, CapabilityType::Generic);
                assert!(slot + count <= 1 << parent.radix);
                assert!(
                    !original.device
                        || matches!(kind, CapabilityType::Generic | CapabilityType::Frame)
                );
                let bits = match kind {
                    CapabilityType::Node => kernel_object::node_memory_size_bits(radix),
                    CapabilityType::PageTable => 12,
                    _ => radix,
                };
                let bytes = 1usize << bits;
                let start = (original.cursor + bytes - 1) & !(bytes - 1);
                let end = start + bytes * count;
                assert!(end <= original.end, "generic exhausted");
                // Process and thread arenas use aligned allocations from
                // already reserved metadata pools. Thread arenas are issued
                // through the append-only capability directory.
                let process_arena = kind == CapabilityType::Generic && (radix == 21
                    || (radix == 18 && parent.radix == 8 && !original.device));
                if kind != CapabilityType::Node && !process_arena {
                    // A partially occupied boot page is reserved, not a usable
                    // untyped prefix. No whole free page may be skipped.
                    assert_eq!(
                        start,
                        (original.cursor + 4095) & !4095,
                        "untyped alignment prefix lost"
                    );
                }
                if kind == CapabilityType::Frame {
                    if radix == 21 {
                        let failure = if fake.huge_successes_before_failure != 0 {
                            fake.huge_successes_before_failure -= 1;
                            None
                        } else { fake.huge_failure.take() };
                        let installed = failure.map_or(count, |(prefix,_)| prefix.min(count));
                        for i in 0..installed {
                            let descriptor = make_child_slot_descriptor(node, parent.radix, slot+i);
                            assert!(!fake.caps.contains_key(&descriptor));
                            fake.caps.insert(descriptor, Cap { kind, cursor: start+i*bytes,
                                end: start+(i+1)*bytes, radix, device: original.device });
                            fake.parents.insert(descriptor, source);
                        }
                        fake.caps.get_mut(&source).unwrap().cursor = start + installed*bytes;
                        if let Some((_,error)) = failure { return Err(error); }
                    } else {
                        assert_eq!(radix,12);
                        fake.small_frame_owners.insert((node, slot), source);
                        if slot == 0 { assert!(fake.frames.insert(node, (start, count)).is_none()); }
                        else { fake.extra_frame_runs.push((node, slot, start, count)); }
                        fake.heap_events.push("small-frames");
                    }
                    fake.batches += 1;
                } else {
                    assert_eq!(count, 1);
                    let descriptor = if node == 0 {
                        make_root_slot_descriptor(12, slot)
                    } else {
                        make_child_slot_descriptor(node, parent.radix, slot)
                    };
                    if fake.caps.contains_key(&descriptor) { return Err(CapabilityError::InvalidArgument); }
                    fake.caps.insert(
                        descriptor,
                        Cap {
                            kind,
                            cursor: start,
                            end,
                            radix,
                            device: original.device,
                        },
                    );
                    fake.parents.insert(descriptor, source);
                    if kind == CapabilityType::Node {
                        fake.nodes += 1;
                    }
                }
                fake.calls += 1;
                fake.caps.get_mut(&source).unwrap().cursor = end;
                Ok(())
            })
        }
    }
    pub mod node {
        use super::super::*;
        pub fn copy(_: usize, _: usize, _: usize) -> CapabilityResult {
            Ok(())
        }
        pub fn revoke(node: usize, index: usize) -> CapabilityResult {
            FAKE.with_borrow_mut(|fake| {
                fake.heap_events.push("revoke");
                if fake.fail_revoke {
                    return Err(CapabilityError::IllegalOperation);
                }
                let target = make_child_slot_descriptor(node, fake.caps[&node].radix, index);
                if fake.fail_revoke_target == Some(target) {
                    return Err(CapabilityError::IllegalOperation);
                }
                assert_eq!(fake.caps[&target].kind, CapabilityType::Generic);
                loop {
                    let children: Vec<_> = fake
                        .parents
                        .iter()
                        .filter_map(|(&child, &parent)| {
                            if parent == target || !fake.caps.contains_key(&parent) {
                                Some(child)
                            } else {
                                None
                            }
                        })
                        .collect();
                    if children.is_empty() {
                        break;
                    }
                    for child in children {
                        fake.parents.remove(&child);
                        fake.caps.remove(&child);
                    }
                }
                let cap = fake.caps.get_mut(&target).unwrap();
                cap.cursor = cap.end - (1usize << cap.radix);
                let batches: Vec<_> = fake.small_frame_owners.iter().filter_map(|(&key, &owner)|
                    (owner == target).then_some(key)).collect();
                for (node, slot) in batches {
                    fake.small_frame_owners.remove(&(node, slot));
                    if slot == 0 { fake.frames.remove(&node); }
                    else { fake.extra_frame_runs.retain(|row| row.0 != node || row.1 != slot); }
                }
                if fake.fail_revoke_after { return Err(CapabilityError::IllegalOperation); }
                Ok(())
            })
        }
    }
    pub mod address_space {
        use super::super::*;
        pub fn unmap(space: usize, object: usize, address: usize) -> CapabilityResult {
            FAKE.with_borrow_mut(|fake| {
                fake.heap_events.push("unmap");
                if fake.fail_unmap { return Err(CapabilityError::Fatal); }
                if let Some(cap) = fake.caps.get(&object).copied() {
                    if cap.kind == CapabilityType::PageTable {
                        let key = (space, address >> (12 + 9 * cap.radix), cap.radix);
                        if let Some(table) = fake.tables.remove(&key) { assert_eq!(table, object); }
                    }
                }
                Ok(())
            })
        }
        pub fn map_range(
            space: usize, base: usize, attr: capability_call::address_space::Attribute,
            node: usize, slot: usize, count: usize,
        ) -> (CapabilityResult, usize) {
            let radix = FAKE.with_borrow(|fake| fake.caps[&node].radix);
            for i in 0..count {
                let frame = make_child_slot_descriptor(node, radix, slot + i);
                if let Err(error) = map(space, frame, base + i * 4096, attr) {
                    return (Err(error), i);
                }
            }
            (Ok(()), count)
        }
        pub fn map(
            address_space: usize,
            object: usize,
            address: usize,
            attribute: capability_call::address_space::Attribute,
        ) -> CapabilityResult {
            FAKE.with_borrow_mut(|fake| {
                let is_table = fake.caps.get(&object).is_some_and(|cap| cap.kind==CapabilityType::PageTable);
                let ordinal = fake.frame_maps.len()+1;
                if !is_table && fake.fail_frame_map_at==Some((ordinal,false)) {
                    return Err(CapabilityError::Fatal);
                }
                fake.map_attributes.push(attribute.bits());
                if !is_table {
                    if object & (1 << (usize::BITS - 1)) != 0 { return Err(CapabilityError::InvalidDepth); }
                    let bits = fake.caps.get(&object).map_or(12,|cap| cap.radix);
                    assert!(matches!(bits,12|21));
                    assert_eq!(address & ((1<<bits)-1),0);
                    if bits == 21 { assert!(!fake.tables.contains_key(&(address_space, address >> 21, 1))); }
                    fake.frame_maps.push((address,bits));
                    if fake.fail_frame_map_at==Some((ordinal,true)) { return Err(CapabilityError::Fatal); }
                }
                if let Some(cap) = fake.caps.get(&object) {
                    if cap.kind == CapabilityType::PageTable {
                        let key = (address_space, address >> (12 + 9 * cap.radix), cap.radix);
                        if fake.tables.contains_key(&key) {
                            return Err(CapabilityError::IllegalOperation);
                        }
                        fake.tables.insert(key, object);
                    }
                }
                Ok(())
            })
        }
        pub fn get_unset_depth(
            address_space: usize,
            address: usize,
            leaf_bits: usize,
        ) -> Result<usize, CapabilityError> {
            FAKE.with_borrow_mut(|fake| {
                fake.depth_queries.push((address_space, address, leaf_bits));
                if fake.fail_depth_query { return Err(CapabilityError::Fatal); }
                let minimum = match leaf_bits {12=>1,21=>2,_=>return Err(CapabilityError::InvalidDepth)};
                for depth in (minimum..=3).rev() {
                    let key = (address_space, address >> (12 + 9 * depth), depth);
                    let Some(table) = fake.tables.get(&key) else {
                        return Ok(depth);
                    };
                    assert_eq!(fake.caps[table].kind, CapabilityType::PageTable);
                }
                Ok(0)
            })
        }
    }
}

fn boot(ram_radix: u8, online: bool) -> (MemoryManager, AlphaEnvironment) {
    boot_with_reserved_prefix(ram_radix, online, 0)
}

fn boot_with_reserved_prefix(
    ram_radix: u8,
    online: bool,
    ram_consumed: usize,
) -> (MemoryManager, AlphaEnvironment) {
    boot_with_heap_preparation(ram_radix, online, ram_consumed, true)
}

fn boot_with_heap_preparation(
    ram_radix: u8, online: bool, ram_consumed: usize, prepare_heap: bool,
) -> (MemoryManager, AlphaEnvironment) {
    boot_with_heap_prefix(ram_radix, online, ram_consumed, prepare_heap, 0)
}
fn boot_with_heap_prefix(
    ram_radix: u8, online: bool, ram_consumed: usize, prepare_heap: bool, heap_prefix: usize,
) -> (MemoryManager, AlphaEnvironment) {
    let mut info = AlphaEnvironment {
        resource_count: 5,
        bootstrap_resource: 1,
        ..AlphaEnvironment::default()
    };
    info.capabilities.root_radix = 12;
    // Deliberately unrelated to A9N's init slots, with reversed leaf indices.
    let node = make_root_slot_descriptor(12, 117);
    for (index, (address, radix, device)) in [
        (0x100000, 20, false),    // root, with 512 KiB already reserved
        (0x100000000, 30, false), // kernel objects and initial metadata pool
        (0x80000000, 26, false),  // alpha heap
        (0x200000000, ram_radix, false),
        (0x90000000, 45, true), // deliberately overlaps RAM, as firmware maps do
    ]
    .into_iter()
    .enumerate()
    {
        info.resources[index] = MemoryResource {
            capability: make_child_slot_descriptor(node, 7, 127 - index),
            address,
            size_radix: radix as usize,
            flags: if device { RESOURCE_DEVICE } else { 0 },
            consumed_bytes: if index == 0 { 0x80000 } else { 0 },
        };
    }
    info.resources[3].consumed_bytes = ram_consumed;
    info.resources[2].consumed_bytes = heap_prefix;
    FAKE.with(|fake| {
        let mut fake = fake.borrow_mut();
        *fake = Fake::default();
        fake.caps.insert(
            0,
            Cap {
                kind: CapabilityType::Node,
                cursor: 0,
                end: 0,
                radix: 12,
                device: false,
            },
        );
        fake.caps.insert(
            node,
            Cap {
                kind: CapabilityType::Node,
                cursor: 0,
                end: 0,
                radix: 7,
                device: false,
            },
        );
        for generic in &info.resources[..5] {
            fake.caps.insert(
                generic.capability,
                Cap {
                    kind: CapabilityType::Generic,
                    cursor: generic.address + generic.consumed_bytes,
                    end: generic.address + (1 << generic.size_radix),
                    radix: generic.size_radix as usize,
                    device: generic.is_device(),
                },
            );
        }
    });
    let mut memory = MemoryManager::bootstrap(&info).unwrap();
    if prepare_heap {
        memory.prepare_bootstrap_frames(2, 0x80000000, 8192).unwrap();
    }
    if online {
        memory.initialize_physical_allocator().unwrap();
        memory
            .allocate_physical_at(0x80000000, 0x2000000, false)
            .unwrap();
    }
    (memory, info)
}
#[derive(Default)]
struct HeapVm {
    frames: BTreeMap<usize,(usize,usize)>,
    ready: std::collections::BTreeSet<usize>,
}

#[test]
fn permanent_heap_growth_zeroes_before_publication_and_needs_no_frame_tracker_slots() {
    let layout = std::alloc::Layout::from_size_align(3 * 4096, 4096).unwrap();
    let region = unsafe { std::alloc::alloc(layout) };
    assert!(!region.is_null());
    unsafe { region.write_bytes(0xa5, layout.size()); }
    let (mut memory, _) = boot(30, true);
    let before = memory.physical_memory_info().unwrap().free_pages;
    let mut vm = HeapVm::default();
    memory.map_permanent_heap(3000, region as usize, layout.size(), &mut vm).unwrap();
    assert!(unsafe { core::slice::from_raw_parts(region, layout.size()) }.iter().all(|&byte| byte == 0));
    assert!(vm.frames.is_empty());
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before - 3);
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.frame_maps.len(), 3);
        assert!(fake.map_attributes.iter().filter(|&&rights| rights == 3).count() >= 3);
    });
    unsafe { std::alloc::dealloc(region, layout); }
}

#[test]
fn mirror_never_zeroes_or_reallocates_published_supervisor_state() {
    let layout = std::alloc::Layout::from_size_align(65 * 4096, 4096).unwrap();
    let region = unsafe { std::alloc::alloc(layout) };
    assert!(!region.is_null());
    let (mut memory, _) = boot(30, true);
    let first = memory.map_permanent_heap(3000, region as usize, layout.size(), &mut HeapVm::default()).unwrap();
    unsafe { region.write_bytes(0x5a, layout.size()); }
    let free = memory.physical_memory_info().unwrap().free_pages;
    memory.mirror_permanent_heap(3001, region as usize, first, 65, &mut HeapVm::default()).unwrap();
    FAKE.with_borrow_mut(|f| f.fail_frame_map_at = Some((f.frame_maps.len() + 2, true)));
    assert!(memory.mirror_permanent_heap(3002, region as usize, first, 65, &mut HeapVm::default()).is_err());
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
    assert!(unsafe { core::slice::from_raw_parts(region, layout.size()) }.iter().all(|&byte| byte == 0x5a));
    unsafe { std::alloc::dealloc(region, layout); }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn huge_scratch_hit_requires_the_same_supervisor_space() {
    let (mut memory, _) = boot(30, true);
    let page = memory.allocate_private_large_frame().unwrap().unwrap().first;
    let frame = memory.physical_frame_descriptor_from_index(page).unwrap();
    for (cpu, expected) in [(1, 1), (1, 1), (2, 2), (1, 3)] {
        memory.select_private_large_space(3000 + cpu);
        memory.map_private_large_alias(frame, None).unwrap().unwrap();
        assert_eq!(FAKE.with_borrow(|f| f.frame_maps.len()), expected);
    }
}

#[test]
fn permanent_heap_failed_map_rolls_back_attempted_leaf_or_retains_all_ram() {
    let layout = std::alloc::Layout::from_size_align(3 * 4096, 4096).unwrap();
    let region = unsafe { std::alloc::alloc(layout) };
    assert!(!region.is_null());
    for after in [false, true] {
        for fail_unmap in [false, true] {
            let (mut memory, _) = boot(30, true);
            let before = memory.physical_memory_info().unwrap().free_pages;
            FAKE.with_borrow_mut(|fake| {
                fake.fail_frame_map_at = Some((2, after));
                fake.fail_unmap = fail_unmap;
                fake.heap_events.clear();
            });
            assert!(memory.map_permanent_heap(3000, region as usize, layout.size(), &mut HeapVm::default()).is_err());
            let retained = if fail_unmap { 3 } else { 0 };
            assert_eq!(memory.physical_memory_info().unwrap().free_pages, before - retained);
            FAKE.with_borrow(|fake| {
                // Even a reported pre-install failure must be acknowledged
                // through UNMAP, not assumed absent by the memory owner.
                let unmaps = fake.heap_events.iter().filter(|&&event| event == "unmap").count();
                assert_eq!(unmaps, if fail_unmap { 1 } else { 2 });
            });
        }
    }
    unsafe { std::alloc::dealloc(region, layout); }
}
impl nanami_core::vm_space::VmTracker for HeapVm {
    fn page_tables_ready(&self, address: usize) -> bool { self.ready.contains(&(address>>21)) }
    fn record_frame(&mut self, address: usize, descriptor: usize) -> Result<(),()> {
        self.frames.insert(address,(descriptor,12));self.ready.insert(address>>21);Ok(())
    }
    fn record_bootstrap_frame(&mut self, address:usize, descriptor:usize, bits:usize)->Result<(),()> {
        if bits==12 {return self.record_frame(address,descriptor);}
        assert_eq!(bits,21);assert_eq!(address&((1<<21)-1),0);
        self.frames.insert(address,(descriptor,bits));Ok(())
    }
    fn record_page_table(&mut self,_:usize,_:usize)->Result<(),()> {Ok(())}
}

#[test]
#[cfg(target_arch="x86_64")]
fn large_heap_preserves_alignment_prefix_as_reusable_small_frames() {
    for small in [false,true] {
        let (mut memory,_) = boot_with_heap_prefix(35,false,0,false,4096);
        if small { FAKE.with_borrow_mut(|f| f.huge_failure=Some((1,CapabilityError::InvalidArgument))); }
        let frames=memory.prepare_bootstrap_heap_frames(2,0x80200000,8192,true).unwrap();
        assert_eq!(frames.leaf_bits(),if small {12}else{21});
        for page in [0x80001,0x801ff] {
            let cap=memory.physical_frame_descriptor_from_index(page).expect("alignment prefix retained");
            memory.ensure_alpha_frame_at_physical_index(page).unwrap();
            assert_eq!(memory.physical_frame_descriptor_from_index(page),Some(cap));
        }
        assert!(memory.physical_frame_descriptor_from_index(0x80000).is_none());
        memory.initialize_physical_allocator().unwrap();
        memory.allocate_physical_at(0x80001000,4096,false).unwrap();
        memory.free_physical(0x80001000,4096).unwrap();
        FAKE.with_borrow(|f| assert!(f.extra_frame_runs.iter().all(|(_,slot,_,count)| slot+count<=8192)));
    }
}

#[test]
#[cfg(target_arch="x86_64")]
fn permanent_heap_uses_sixteen_large_leaves_and_only_two_upper_tables() {
    let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
    let frames = memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,true).unwrap();
    assert_eq!((frames.leaf_bytes(),frames.leaves(),frames.physical_base()),(2*1024*1024,16,0x80000000));
    assert!(frames.frame(16).is_none());
    let mut vm=HeapVm::default();
    for leaf in 0..frames.leaves() {
        memory.map_bootstrap_heap_frame(3000,frames.frame(leaf).unwrap(),
            0x58000000+leaf*frames.leaf_bytes(),frames.leaf_bits(),&mut vm).unwrap();
    }
    assert_eq!(vm.frames.len(),16);assert!(vm.ready.is_empty());
    FAKE.with_borrow(|f| {
        assert_eq!(f.frame_maps.len(),16);assert_eq!(f.tables.len(),2);
        assert!(f.frame_maps.iter().all(|(_,bits)| *bits==21));
    });
    for page in [0,1,511,512,8191] {
        assert!(memory.physical_frame_descriptor_from_index((0x80000000>>12)+page).is_none(),
            "must not return a 2M cap as a 4K frame");
        assert!(memory.ensure_alpha_frame_at_physical_index((0x80000000>>12)+page).is_err());
    }
    assert!(memory.ensure_alpha_frames_for_range_from_initial_generic(0x80001000,4096,false).is_err());
    assert!(memory.prepare_bootstrap_heap_frames(2,0x82000000,8192,true).is_err());
    assert!(memory.prepare_bootstrap_frames(2,0x82000000,8192).is_err());
    memory.initialize_physical_allocator().unwrap();
    memory.allocate_physical_at(0x80000000,32*1024*1024,false).unwrap();
    assert!(memory.free_physical(0x80000000,32*1024*1024).is_err());
}

#[test]
#[cfg(target_arch="x86_64")]
fn permanent_stack_shares_large_frame_node_without_aliasing_heap_or_leaking_ram() {
    let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
    let all = memory.prepare_bootstrap_heap_frames(2,0x80000000,8192+1024,true).unwrap();
    let heap = all.slice_pages(0,8192).unwrap();
    let stack = memory.bootstrap_stack_frames(8192,1024).unwrap();
    assert_eq!((heap.leaves(),stack.leaves(),stack.leaf_bits(),stack.physical_base()),(16,2,21,0x82000000));
    let mut vm=HeapVm::default();
    for (frames,va) in [(heap,0x58000000),(stack,0x50000000)] {
        for i in 0..frames.leaves() {
            memory.map_bootstrap_heap_frame(3000,frames.frame(i).unwrap(),
                va+i*frames.leaf_bytes(),frames.leaf_bits(),&mut vm).unwrap();
        }
    }
    FAKE.with_borrow(|f| {
        assert_eq!(f.frame_maps.len(),18);
        assert_eq!(f.tables.len(),2,"heap and stack share the upper tables");
        let frame_node = make_root_slot_descriptor(12,1101);
        assert_eq!(f.caps[&frame_node].radix,5,"32 cap slots suffice for 18 large leaves");
        for i in 0..2 {
            assert_eq!(f.caps[&stack.frame(i).unwrap()].cursor,0x82000000+i*(1<<21));
            assert_ne!(stack.frame(i),heap.frame(i));
        }
    });
    memory.initialize_physical_allocator().unwrap();
    memory.allocate_physical_at(all.physical_base(),36*1024*1024,false).unwrap();
    for physical in [0x82000000,0x82001000,0x823ff000] {
        assert!(memory.allocate_physical_at(physical,4096,false).is_err());
        assert!(memory.free_physical(physical,4096).is_err());
        assert!(memory.frame_descriptor_from_physical(physical).is_none());
    }
    memory.allocate_physical_at(0x82400000,4096,false).unwrap();
    memory.free_physical(0x82400000,4096).unwrap();
    assert!(all.slice_pages(1,512).is_none());
    assert!(all.slice_pages(8192,513).is_none());
    assert!(all.slice_pages(9216,512).is_none());
    assert!(all.slice_pages(usize::MAX,512).is_none());
    assert!(all.slice_pages(0,0).is_none());
}

#[test]
#[cfg(target_arch="x86_64")]
fn unsupported_stack_leaf_revokes_whole_unpublished_heap_before_small_stack_mapping() {
    for successful_leaves in [0,16,17] {
        let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
        FAKE.with_borrow_mut(|f| {
            f.huge_successes_before_failure=successful_leaves;
            f.huge_failure=Some((1,CapabilityError::InvalidArgument));
        });
        let all=memory.prepare_bootstrap_heap_frames(2,0x80000000,9216,true).unwrap();
        let stack=memory.bootstrap_stack_frames(8192,1024).unwrap();
        assert_eq!((all.leaf_bits(),stack.leaf_bits(),stack.leaves(),stack.physical_base()),(12,12,1024,0x82000000));
        for i in [0,511,512,1023] {
            assert_eq!(stack.frame(i),memory.physical_frame_descriptor_from_index(0x82000+i));
        }
        let mut vm=HeapVm::default();
        for i in 0..stack.leaves() {
            memory.map_bootstrap_heap_frame(3000,stack.frame(i).unwrap(),0x50000000+i*4096,12,&mut vm).unwrap();
        }
        FAKE.with_borrow(|f| {
            assert_eq!(f.frame_maps.len(),1024);
            assert_eq!(f.tables.len(),4);
            assert!(!f.caps.values().any(|cap|cap.kind==CapabilityType::Frame&&cap.radix==21));
            let last_revoke=f.heap_events.iter().rposition(|e|*e=="revoke").unwrap();
            let first_small=f.heap_events.iter().position(|e|*e=="small-frames").unwrap();
            assert!(last_revoke<first_small);
        });
    }
}

#[test]
fn heap_only_reservation_keeps_original_separate_stack_fallback() {
    for prefer_large in [false,true] {
        let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
        let heap=memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,prefer_large).unwrap();
        assert!(memory.bootstrap_stack_frames(8192,1024).is_none());
        assert!(heap.slice_pages(8192,1024).is_none());
    }
}

#[test]
#[cfg(target_arch="x86_64")]
fn unsupported_large_conversion_revokes_even_installed_prefix_before_small_fallback() {
    for prefix in [0,1] {
      for successes in [0,3,15] {
        let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
        FAKE.with_borrow_mut(|f| {f.huge_failure=Some((prefix,CapabilityError::InvalidArgument));f.huge_successes_before_failure=successes;f.heap_events.clear();});
        let frames=memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,true).unwrap();
        assert_eq!((frames.leaf_bits(),frames.leaves()),(12,8192));
        FAKE.with_borrow(|f| {
            assert_eq!(f.heap_events.iter().filter(|e| **e=="revoke").count(),successes+1);
            let last_revoke=f.heap_events.iter().rposition(|e| *e=="revoke").unwrap();
            let first_small=f.heap_events.iter().position(|e| *e=="small-frames").unwrap();
            assert!(last_revoke < first_small);
            assert_eq!(f.extra_frame_runs.len(),15);
            assert!(!f.caps.values().any(|cap| cap.kind==CapabilityType::Frame&&cap.radix==21));
            assert!(f.frame_maps.is_empty());
        });
        for page in [0,1,511,512,8191] {
            assert_eq!(memory.physical_frame_descriptor_from_index((0x80000000>>12)+page),frames.frame(page));
        }
      }
    }
}

#[test]
#[cfg(target_arch="x86_64")]
fn failed_revoke_ack_never_falls_back_even_if_cleanup_may_have_completed() {
    for after in [false,true] {
        let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
        FAKE.with_borrow_mut(|f| {
            f.huge_failure=Some((1,CapabilityError::InvalidArgument));
            f.fail_revoke=!after;f.fail_revoke_after=after;f.heap_events.clear();
        });
        assert!(memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,true).is_err());
        FAKE.with_borrow(|f| {
            assert_eq!(f.heap_events,vec!["large-attempt","revoke"]);
            assert!(f.frames.is_empty());assert!(f.frame_maps.is_empty());
            assert_eq!(f.caps.values().filter(|cap|cap.kind==CapabilityType::Frame&&cap.radix==21).count(),if after {0}else{1});
        });
    }
}

#[test]
#[cfg(target_arch="x86_64")]
fn unexpected_conversion_and_map_failures_hold_caps_and_never_retry_as_small() {
    let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
    FAKE.with_borrow_mut(|f|{f.huge_failure=Some((2,CapabilityError::Fatal));f.heap_events.clear();});
    assert!(memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,true).is_err());
    FAKE.with_borrow(|f|assert_eq!(f.heap_events,vec!["large-attempt"]));
    for after in [false,true] {
        let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
        let frames=memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,true).unwrap();
        FAKE.with_borrow_mut(|f|f.fail_frame_map_at=Some((3,after)));
        let mut vm=HeapVm::default();
        for leaf in 0..2 {
            memory.map_bootstrap_heap_frame(3000,frames.frame(leaf).unwrap(),0x58000000+leaf*(1<<21),21,&mut vm).unwrap();
        }
        assert!(memory.map_bootstrap_heap_frame(3000,frames.frame(2).unwrap(),0x58400000,21,&mut vm).is_err());
        assert_eq!(vm.frames.len(),3); // possible post-install failure remains recorded
        FAKE.with_borrow(|f| {
            assert_eq!(f.frame_maps.len(),if after {3}else{2});
            assert_eq!(f.caps.values().filter(|cap|cap.kind==CapabilityType::Frame&&cap.radix==21).count(),16);
            assert!(!f.heap_events.contains(&"revoke"));assert!(!f.heap_events.contains(&"small-frames"));
        });
    }
}

#[test]
fn explicit_small_heap_preserves_the_original_mapping_and_table_geometry() {
    let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
    let frames=memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,false).unwrap();
    assert_eq!((frames.leaf_bits(),frames.leaves()),(12,8192));
    let mut vm=HeapVm::default();
    for leaf in 0..frames.leaves() {
        memory.map_bootstrap_heap_frame(3000,frames.frame(leaf).unwrap(),0x58000000+leaf*4096,12,&mut vm).unwrap();
    }
    FAKE.with_borrow(|f|{assert_eq!(f.frame_maps.len(),8192);assert_eq!(f.tables.len(),18);});
    for (address,pages) in [(0x80001000,8192),(0x80000000,0),(0x80000000,768),(0,usize::MAX)] {
        assert!(!MemoryManager::large_bootstrap_heap_eligible(address,pages));
    }
}

#[test]
#[cfg(target_arch="x86_64")]
fn ordinary_tracker_rejects_large_bootstrap_leaves_before_any_page_table_or_map() {
    let (mut memory,_) = boot_with_heap_preparation(35,false,0,false);
    let frames=memory.prepare_bootstrap_heap_frames(2,0x80000000,8192,true).unwrap();
    let mut vm=PageTableVm::default();
    assert!(memory.map_bootstrap_heap_frame(3000,frames.frame(0).unwrap(),0x58000000,21,&mut vm).is_err());
    FAKE.with_borrow(|f|{assert!(f.frame_maps.is_empty());assert!(f.tables.is_empty());});
}

fn map(memory: &mut MemoryManager, address: usize, device: bool) -> usize {
    if device {
        memory
            .ensure_alpha_frames_for_range_from_initial_generic(address, 4096, true)
            .unwrap();
    } else {
        memory.allocate_physical_at(address, 4096, false).unwrap();
        memory
            .ensure_alpha_frame_at_physical_index(address >> 12)
            .unwrap();
    }
    let descriptor = memory
        .physical_frame_descriptor_from_index(address >> 12)
        .unwrap();
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert!(
            fake.frames.iter().any(|(&node, &(base, pages))| {
                let radix = fake.caps[&node].radix;
                address >= base
                    && address - base < pages * 4096
                    && make_child_slot_descriptor(node, radix, (address - base) >> 12) == descriptor
            }),
            "descriptor does not reference the requested physical frame"
        );
    });
    descriptor
}

#[test]
fn bootstrap_cost_is_independent_of_installed_ram() {
    let mut costs = Vec::new();
    for radix in [30, 33, 35, 40, 44] {
        let (memory, _) = boot(radix, false);
        costs.push(FAKE.with(|fake| {
            let fake = fake.borrow();
            (fake.calls, fake.nodes, fake.batches)
        }));
        assert!(memory
            .physical_frame_descriptor_from_index(0x80000000 >> 12)
            .is_some());
        assert!(memory
            .physical_frame_descriptor_from_index(0x200000000 >> 12)
            .is_none());
    }
    assert!(costs.iter().all(|cost| *cost == costs[0]));
    assert_eq!(
        costs[0].2, 1,
        "only the alpha heap is materialized before heap init"
    );
}

#[test]
fn pool_origin_is_distinct_from_child_aliases_and_survives_process_arena_reset() {
    let (mut memory, _) = boot(33, true);
    let bootstrap = memory
        .physical_frame_descriptor_from_index(0x80000000 >> 12)
        .unwrap();
    let frame = map(&mut memory, 0x200000000, false);
    assert!(production::pool_frame(&memory, bootstrap));
    assert!(production::pool_frame(&memory, frame));
    let child_root = make_root_slot_descriptor(12, 200);
    let child_alias = make_child_slot_descriptor(child_root, 9, 10);
    assert!(!production::pool_frame(&memory, child_alias));
    let before = FAKE.with(|fake| fake.borrow().frames.clone());
    memory.ensure_process_arena(200).unwrap();
    memory.reset_process_arena(200).unwrap();
    assert_eq!(
        memory.physical_frame_descriptor_from_index(0x200000000 >> 12),
        Some(frame)
    );
    assert!(production::pool_frame(&memory, frame));
    FAKE.with(|fake| assert_eq!(fake.borrow().frames, before));
}

#[test]
fn completed_frame_range_reuses_one_index_lookup_for_dense_page_resolution() {
    let (mut memory, _) = boot(40, true);
    let base = 0x200000000usize;
    let first = map(&mut memory, base, false);
    map(&mut memory, 0x208000000, false);
    map(&mut memory, 0x210000000, false); // Evict the first range even with two entries.
    let before = memory.frame_range_lookup_diagnostics().0;
    let calls = FAKE.with(|fake| fake.borrow().calls);
    for offset in 0..2048 {
        let address = base + offset * 4096;
        let page = address >> 12;
        memory.ensure_alpha_frame_at_physical_index(page).unwrap();
        let descriptor = memory.physical_frame_descriptor_from_index(page).unwrap();
        assert_eq!(memory.physical_frame_descriptor_from_index(page), Some(descriptor));
        FAKE.with(|fake| {
            let fake = fake.borrow();
            let (&node, &(start, _)) = fake.frames.iter().find(|(_, (start, pages))|
                address >= *start && address - *start < *pages * 4096).unwrap();
            assert_eq!(descriptor, make_child_slot_descriptor(node, fake.caps[&node].radix, (address - start) >> 12));
        });
    }
    assert_eq!(memory.frame_range_lookup_diagnostics().0 - before, 1);
    FAKE.with(|fake| assert_eq!(fake.borrow().calls, calls));
    for page in [0, 0x400000000 >> 12, usize::MAX] {
        assert!(memory.physical_frame_descriptor_from_index(page).is_none());
    }
    // Neither a miss nor the independent bootstrap range evicts this entry.
    assert!(memory.physical_frame_descriptor_from_index(0x80000000 >> 12).is_some());
    let before = memory.frame_range_lookup_diagnostics().0;
    assert_eq!(memory.physical_frame_descriptor_from_index(base >> 12), Some(first));
    assert_eq!(memory.frame_range_lookup_diagnostics().0, before);
    println!("READY-FRAME-RANGE pages=2048 resolutions=6144 index-lookups=1 metadata-bytes={}", memory.frame_range_lookup_diagnostics().1);
}

#[test]
fn large_allocation_hint_bounds_cold_frame_cap_creation_and_reuses_ready_ranges() {
    for pages in [256usize, 512, 775, 858, 1024, 1536, 2048] {
        for bounded in [false,true] {
            let (mut memory,_)=boot(40,true);let first=0x200000000usize>>12;
            let before=FAKE.with_borrow(|fake|fake.frames.values().map(|(_,n)|n).sum::<usize>());
            let hint=if bounded {memory.allocation_frame_hint(first,pages)}else{None};
            let mut descriptors=Vec::new();
            for page in first..first+pages {
                memory.ensure_alpha_frame_for_allocation(page,hint).unwrap();
                descriptors.push(memory.physical_frame_descriptor_from_index(page).unwrap());
            }
            let created=FAKE.with_borrow(|fake|fake.frames.values().map(|(_,n)|n).sum::<usize>())-before;
            assert_eq!(created,if bounded {pages.next_power_of_two().min(2048)}else{2048},"pages={pages} bounded={bounded}");
            let calls=FAKE.with_borrow(|fake|fake.calls);
            for (offset,descriptor) in descriptors.iter().enumerate() {
                memory.ensure_alpha_frame_for_allocation(first+offset,hint).unwrap();
                assert_eq!(memory.physical_frame_descriptor_from_index(first+offset),Some(*descriptor));
                FAKE.with_borrow(|fake|{
                    let address=(first+offset)*4096;
                    let (&node,&(start,_))=fake.frames.iter().find(|(_, (base,count))|address>=*base&&address-*base<*count*4096).unwrap();
                    assert_eq!(*descriptor,make_child_slot_descriptor(node,fake.caps[&node].radix,(address-start)>>12));
                });
            }
            assert_eq!(FAKE.with_borrow(|fake|fake.calls),calls);
        }
    }
}

#[test]
fn tiny_zero_backing_hint_bounds_caps_across_alignment_boundaries_and_preserves_ready_identity() {
    for pages in [1usize, 2, 7, 17, 127] {
        for offset in [0usize, 2047] {
            let (mut memory, _) = boot(40, true);
            let first = (0x200000000usize >> 12) + offset;
            let before = FAKE.with_borrow(|fake| fake.frames.values().map(|(_, count)| count).sum::<usize>());
            let hint = memory.small_allocation_frame_hint(first, pages);
            let mut descriptors = Vec::new();
            for page in first..first + pages {
                memory.ensure_alpha_frame_for_allocation(page, hint).unwrap();
                descriptors.push(memory.physical_frame_descriptor_from_index(page).unwrap());
            }
            let created = FAKE.with_borrow(|fake| fake.frames.values().map(|(_, count)| count).sum::<usize>()) - before;
            assert!(created <= 2 * pages.next_power_of_two(), "pages={pages} offset={offset} created={created}");
            if offset == 0 { assert_eq!(created, pages.next_power_of_two()); }
            let calls = FAKE.with_borrow(|fake| fake.calls);
            for (offset, &descriptor) in descriptors.iter().enumerate() {
                memory.ensure_alpha_frame_for_allocation(first + offset, hint).unwrap();
                assert_eq!(memory.physical_frame_descriptor_from_index(first + offset), Some(descriptor));
            }
            assert_eq!(FAKE.with_borrow(|fake| fake.calls), calls);
        }
    }
}

#[test]
fn bounded_frame_ranges_coexist_with_later_ordinary_and_overlapping_requests() {
    let (mut memory,_)=boot(40,true);let first=0x200000000usize>>12;
    let hint=memory.allocation_frame_hint(first,256);assert!(hint.is_some());
    memory.ensure_alpha_frame_for_allocation(first,hint).unwrap();
    let original=memory.physical_frame_descriptor_from_index(first).unwrap();
    // Untyped source remainders, not an assumed old8M range, select the next
    // ordinary conversion. Neither it nor a later overlapping hint can replace
    // or duplicate an already Ready permanent Frame capability.
    for offset in [256,512,1536,2047,2048] {memory.ensure_alpha_frame_at_physical_index(first+offset).unwrap();}
    let calls=FAKE.with_borrow(|fake|fake.calls);
    let broad=memory.allocation_frame_hint(first,1024);
    for offset in 0..1024 {memory.ensure_alpha_frame_for_allocation(first+offset,broad).unwrap();}
    assert_eq!(FAKE.with_borrow(|fake|fake.calls),calls);
    assert_eq!(memory.physical_frame_descriptor_from_index(first),Some(original));
    let mut ranges=FAKE.with_borrow(|fake|fake.frames.values().map(|&(base,pages)|(base,base+pages*4096)).collect::<Vec<_>>());
    ranges.sort_unstable();assert!(ranges.windows(2).all(|pair|pair[0].1<=pair[1].0));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn fork_frame_reader_does_not_confuse_private_slices_and_demoted_frames() {
    let (mut memory, _) = boot(30, true);
    let first = memory.allocate_private_large_frame().unwrap().unwrap().first;
    let pages = (first..first + 512).chain((first..first + 512).rev());
    let before = memory.frame_range_probe_count();
    let slices: Vec<_> = pages.clone().map(memory.physical_frame_reader()).collect();
    assert_eq!(memory.frame_range_probe_count() - before, 1);
    for (i, value) in pages.clone().zip(&slices) {
        assert_eq!(*value, memory.physical_frame_descriptor_from_index(i));
        assert_ne!(value.unwrap() >> (usize::BITS - 1), 0);
    }
    memory.demote_private_large_pool(first).unwrap();
    let before = memory.frame_range_probe_count();
    let ordinary: Vec<_> = pages.clone().map(memory.physical_frame_reader()).collect();
    assert_eq!(memory.frame_range_probe_count() - before, 1);
    for (i, value) in pages.zip(ordinary) {
        assert_eq!(value, memory.physical_frame_descriptor_from_index(i));
        assert_eq!(value.unwrap() >> (usize::BITS - 1), 0);
    }
}

#[test]
fn fork_frame_reader_reuses_only_the_live_node_and_checks_every_page() {
    let (mut memory, _) = boot(40, true);
    let first = 0x200000000usize >> 12;
    for start in [first, first + 256] {
        memory.ensure_alpha_frames_for_allocation(start, 256).unwrap();
    }
    let pages = (first..first + 512).chain((first..first + 512).rev())
        .chain([first + 512, usize::MAX, first, first + 255, first + 256]);
    let expected: Vec<_> = pages.clone().map(|p| memory.physical_frame_descriptor_from_index(p)).collect();
    let probes = memory.frame_range_probe_count();
    let actual: Vec<_> = pages.map(memory.physical_frame_reader()).collect();
    assert_eq!(actual, expected);
    assert_eq!(actual[1024..1026], [None, None]);
    assert!(memory.frame_range_probe_count() - probes <= 6);
}

#[test]
fn shared_allocation_frame_runs_skip_ready_pages_and_preserve_conversion_failures() {
    let (mut memory, _) = boot(40, true);
    let first = 0x200000000usize >> 12;
    let pages = 2048;
    memory.ensure_alpha_frame_at_physical_index(first).unwrap();
    let hint = memory.allocation_frame_hint(first, pages);
    let probes = memory.frame_range_probe_count();
    let expected: Vec<_> = (first..first + pages).map(|page| {
        memory.ensure_alpha_frame_for_allocation(page, hint).unwrap();
        memory.physical_frame_descriptor_from_index(page).unwrap()
    }).collect();
    let old = memory.frame_range_probe_count() - probes;
    assert_eq!(old, 2 * pages);

    let calls = FAKE.with_borrow(|fake| fake.calls);
    let probes = memory.frame_range_probe_count();
    memory.ensure_alpha_frames_for_allocation(first, pages).unwrap();
    let new = memory.frame_range_probe_count() - probes;
    assert_eq!(new, 1);
    assert_eq!(FAKE.with_borrow(|fake| fake.calls), calls);
    let mut frames = vec![0; pages];
    let probes = memory.frame_range_probe_count();
    memory.read_ready_pool_frames(first, &mut frames).unwrap();
    let read_probes = memory.frame_range_probe_count() - probes;
    assert_eq!(read_probes, 1);
    assert_eq!(frames, expected);
    println!("SHARED-FRAME-RUNS pages={pages} prepare_old={old} prepare_new={new} collect_new={read_probes}");

    // The last Ready page is followed by a previously untyped range.
    FAKE.with_borrow_mut(|fake| fake.fail_kind = Some((CapabilityType::Frame, 0)));
    assert_eq!(memory.ensure_alpha_frames_for_allocation(first + pages - 1, 2),
        Err(CapabilityError::Fatal));
    assert!(memory.physical_frame_descriptor_from_index(first + pages - 1).is_some());
    assert!(memory.physical_frame_descriptor_from_index(first + pages).is_none());
    let mut spans = [0; 2];
    assert_eq!(memory.read_ready_pool_frames(first + pages - 1, &mut spans),
        Err(CapabilityError::InvalidArgument));
    let calls = FAKE.with_borrow(|fake| fake.calls);
    assert_eq!(memory.ensure_alpha_frames_for_allocation(first + pages - 1, 2),
        Err(CapabilityError::InvalidArgument));
    assert_eq!(FAKE.with_borrow(|fake| fake.calls), calls);
    assert_eq!(memory.ensure_alpha_frames_for_allocation(usize::MAX, 2),
        Err(CapabilityError::InvalidArgument));

    let (mut memory, _) = boot(40, true);
    memory.ensure_alpha_frames_for_allocation(first, 256).unwrap();
    memory.ensure_alpha_frames_for_allocation(first + 256, 256).unwrap();
    let boundary = first + 255;
    let probes = memory.frame_range_probe_count();
    memory.read_ready_pool_frames(boundary, &mut spans).unwrap();
    assert_eq!(memory.frame_range_probe_count() - probes, 2);
    for (offset, frame) in spans.into_iter().enumerate() {
        assert_eq!(memory.physical_frame_descriptor_from_index(boundary + offset), Some(frame));
    }
}

#[test]
fn invalid_allocation_hints_and_failed_bounded_conversion_never_publish_or_retry_frames() {
    let (mut memory,_)=boot(40,true);let first=0x200000000usize>>12;
    for (base,pages) in [(first,0),(first,255),(usize::MAX,256),(usize::MAX/4096,256)] {
        assert!(memory.allocation_frame_hint(base,pages).is_none());
    }
    let hint=memory.allocation_frame_hint(first,512);let calls=FAKE.with_borrow(|fake|fake.calls);
    for page in [first-1,first+512] {assert_eq!(memory.ensure_alpha_frame_for_allocation(page,hint),Err(CapabilityError::InvalidArgument));}
    assert_eq!(FAKE.with_borrow(|fake|fake.calls),calls);
    FAKE.with_borrow_mut(|fake|fake.fail_kind=Some((CapabilityType::Frame,0)));
    assert_eq!(memory.ensure_alpha_frame_for_allocation(first,hint),Err(CapabilityError::Fatal));
    assert!(memory.physical_frame_descriptor_from_index(first).is_none());
    let calls=FAKE.with_borrow(|fake|fake.calls);
    assert_eq!(memory.ensure_alpha_frame_for_allocation(first,hint),Err(CapabilityError::InvalidArgument));
    assert_eq!(FAKE.with_borrow(|fake|fake.calls),calls);
    memory.ensure_alpha_frame_at_physical_index(first+2048).unwrap();
    assert!(memory.physical_frame_descriptor_from_index(first+2048).is_some());
}

#[test]
fn ready_range_cache_does_not_publish_failed_conversion_or_retry_it() {
    let (mut memory, _) = boot(40, true);
    let ready = map(&mut memory, 0x200000000, false);
    FAKE.with(|fake| fake.borrow_mut().fail_kind = Some((CapabilityType::Frame, 0)));
    for _ in 0..2 {
        assert!(memory.ensure_alpha_frames_for_range_from_initial_generic(0xa1220000, 4096, true).is_err());
        assert!(memory.physical_frame_descriptor_from_index(0xa1220000 >> 12).is_none());
        assert_eq!(memory.physical_frame_descriptor_from_index(0x200000000 >> 12), Some(ready));
    }
    let calls = FAKE.with(|fake| fake.borrow().calls);
    assert!(memory.ensure_alpha_frame_at_physical_index(0xa1220000 >> 12).is_err());
    FAKE.with(|fake| assert_eq!(fake.borrow().calls, calls));
}

#[test]
fn alternating_ready_frame_ranges_avoid_repeated_index_searches() {
    let (mut memory, _) = boot(40, true);
    let bases = [0x200000000usize, 0x208000000];
    for base in bases { map(&mut memory, base, false); }
    let before = memory.frame_range_lookup_diagnostics().0;
    let calls = FAKE.with(|fake| fake.borrow().calls);
    for offset in 0..2048 {
        for base in bases {
            let address = base + offset * 4096;
            let descriptor = memory.physical_frame_descriptor_from_index(address >> 12).unwrap();
            FAKE.with(|fake| {
                let fake = fake.borrow();
                let (&node, &(start, _)) = fake.frames.iter().find(|(_, (start, pages))|
                    address >= *start && address - *start < *pages * 4096).unwrap();
                assert_eq!(descriptor, make_child_slot_descriptor(node, fake.caps[&node].radix,
                    (address - start) >> 12));
            });
        }
    }
    let lookups = memory.frame_range_lookup_diagnostics().0 - before;
    FAKE.with(|fake| assert_eq!(fake.borrow().calls, calls));
    println!("alternating frame ranges resolutions=4096 tree-lookups={lookups} cache-bytes={}",
        memory.frame_range_lookup_diagnostics().1);
    assert_eq!(lookups, 0);
}

#[test]
fn subpage_boot_reservations_exclude_the_whole_page_from_allocation_and_frame_sources() {
    for consumed in [1, 128, 2048, 4095, 4097, 0x200080] {
        let (mut memory, _) = boot_with_reserved_prefix(33, true, consumed);
        let rounded = (consumed + 4095) & !4095;
        assert!(memory
            .allocate_physical_at(0x200000000, 4096, false)
            .is_err());
        assert!(memory
            .allocate_physical_at(0x200000000 + rounded - 4096, 4096, false)
            .is_err());
        assert!(memory
            .ensure_alpha_frame_at_physical_index((0x200000000 + rounded - 4096) >> 12)
            .is_err());
        map(&mut memory, 0x200000000 + rounded, false);
    }
}

#[test]
fn sparse_ram_and_high_mmio_leave_holes_unmaterialized() {
    let (mut memory, _) = boot(40, true);
    let before = FAKE.with(|fake| fake.borrow().batches);
    for address in [0x200000000, 0xf000000000, 0x208000000] {
        map(&mut memory, address, false);
    }
    for address in [0x800000000, 0xa1220000, 0xa1210000, 0x90000000, 0xfed00000] {
        map(&mut memory, address, true);
    }
    assert_eq!(FAKE.with(|fake| fake.borrow().batches) - before, 7);
    assert!(memory
        .physical_frame_descriptor_from_index(0x400000000 >> 12)
        .is_none());
}

#[test]
fn directory_and_metadata_pools_grow_beyond_old_fixed_limit() {
    let (mut memory, _) = boot(40, true);
    let free = memory.physical_memory_info().unwrap().free_pages;
    let mut first = 0;
    for index in 0..1100 {
        let address = 0x200000000 + index * 0x1000000;
        let descriptor = map(&mut memory, address, false);
        if index == 0 {
            first = descriptor;
        }
    }
    assert_eq!(
        memory.physical_frame_descriptor_from_index(0x200000000 >> 12),
        Some(first)
    );
    assert!(memory.physical_memory_info().unwrap().free_pages < free - 1100);
    assert_eq!(FAKE.with(|fake| fake.borrow().batches), 1101);
}

#[test]
fn shared_tasks_reuse_smaller_arenas_and_keep_private_frame_slots_out() {
    let (mut memory, _) = boot(33, true);
    assert!(memory.ensure_thread_arena(4096).is_err());
    let before = memory.physical_memory_info().unwrap().free_pages;
    let mut seen = std::collections::BTreeSet::new();
    for slot in 200..456 {
        let arena = memory.ensure_thread_arena(slot).unwrap();
        assert!(seen.insert(arena));
        assert_eq!(memory.process_arena_descriptor(slot), Ok(arena));
        assert_eq!(memory.ensure_thread_arena(slot), Ok(arena));
        assert!(memory.process_frame_arena(slot, 0, 9).is_err());
        let cap = FAKE.with_borrow(|fake| fake.caps[&arena]);
        assert_eq!(cap.end - cap.cursor, 256 * 1024);
        assert!(memory.allocate_physical_at(cap.cursor, 4096, false).is_err());
    }
    let after = memory.physical_memory_info().unwrap().free_pages;
    assert!((before - after) * 4096 < 128 * 1024 * 1024);
    for slot in 200..456 {
        memory.reset_process_arena(slot).unwrap();
        assert!(seen.remove(&memory.ensure_thread_arena(slot).unwrap()));
    }
    assert!(seen.is_empty());
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, after);
}

#[test]
fn shared_task_promotion_keeps_the_root_alive_and_resets_both_arenas() {
    let (mut memory, _) = boot(33, true);
    let small = memory.ensure_thread_arena(200).unwrap();
    let root = make_root_slot_descriptor(12, 2000);
    arch::generic::convert(small, CapabilityType::Node, 8, 1, 0, 2000).unwrap();
    arch::generic::convert(small, CapabilityType::Node, 8, 1, root, 1).unwrap();
    let origin = make_child_slot_descriptor(root, 8, 1);
    FAKE.with_borrow_mut(|fake| fake.fail_kind = Some((CapabilityType::Generic, 0)));
    assert!(memory.ensure_process_arena(200).is_err());
    assert_eq!(memory.process_arena_descriptor(200), Ok(small));
    let private = memory.ensure_process_arena(200).unwrap();
    assert_ne!(small, private);
    assert_eq!(memory.process_arena_descriptor(200), Ok(private));
    assert_eq!(memory.process_frame_arena(200, 0, 9), Ok(private));
    arch::generic::convert(private, CapabilityType::Node, 10, 1, root, 2).unwrap();
    let frames = make_child_slot_descriptor(root, 8, 2);
    FAKE.with_borrow_mut(|fake| fake.fail_revoke = true);
    assert!(memory.reset_process_arena(200).is_err());
    FAKE.with_borrow_mut(|fake| {
        assert!(fake.caps.contains_key(&origin) && fake.caps.contains_key(&frames));
        fake.fail_revoke = false;
    });
    memory.reset_process_arena(200).unwrap();
    FAKE.with_borrow(|fake| {
        for cap in [root, origin, frames] { assert!(!fake.caps.contains_key(&cap)); }
        for owner in [small, private] {
            let cap = fake.caps[&owner];
            assert_eq!(cap.end - cap.cursor, 1 << cap.radix);
        }
    });
    assert_eq!(memory.ensure_thread_arena(200), Ok(small));
    assert!(memory.process_frame_arena(200, 0, 9).is_err());
    assert_eq!(memory.ensure_process_arena(200), Ok(private));
}

#[test]
fn private_exec_reuses_the_same_backing_across_440_shared_task_slots() {
    let (mut memory, _) = boot(33, true);
    let slots = 3600..4040;
    let small: Vec<_> = slots.clone().map(|slot| memory.ensure_thread_arena(slot).unwrap()).collect();
    let mut used = vec![];
    for (slot, &small) in slots.clone().zip(&small) {
        let private = memory.ensure_process_arena(slot).unwrap();
        let extra = memory.process_frame_arena(slot, 16, 9).unwrap();
        assert_ne!(private, small);
        assert_ne!(private, extra);
        assert_eq!(memory.ensure_process_arena(slot), Ok(private));
        assert_eq!(memory.process_frame_arena(slot, 0, 9), Ok(private));
        memory.reset_process_arena(slot).unwrap();
        used.push((private, extra, memory.physical_memory_info().unwrap().free_pages));
    }
    assert_eq!(used[0].2, used.last().unwrap().2, "free pages after first and last exec");
    assert!(used.iter().all(|entry| *entry == used[0]));
    for (slot, original) in slots.zip(small) {
        assert_eq!(memory.ensure_thread_arena(slot), Ok(original));
    }
}

#[test]
fn a_failed_reset_keeps_both_private_exec_arenas_out_of_the_shared_pool() {
    let (mut memory, _) = boot(33, true);
    let small = memory.ensure_thread_arena(201).unwrap();
    memory.ensure_process_arena(205).unwrap();
    let private = memory.ensure_process_arena(201).unwrap();
    let extra = memory.process_frame_arena(201, 16, 9).unwrap();
    for (i, target) in [small, private, extra].into_iter().enumerate() {
        FAKE.with_borrow_mut(|f| f.fail_revoke_target = Some(target));
        assert!(memory.reset_process_arena(201).is_err());
        assert_eq!(memory.process_arena_descriptor(201), Ok(private));
        memory.ensure_thread_arena(202 + i).unwrap();
        assert!(![private, extra].contains(&memory.ensure_process_arena(202 + i).unwrap()));
        assert!(![private, extra].contains(&memory.process_frame_arena(205, 16 + 32 * i, 9).unwrap()));
    }
    FAKE.with_borrow_mut(|f| f.fail_revoke_target = None);
    memory.reset_process_arena(201).unwrap();
    assert_eq!(memory.process_arena_descriptor(201), Ok(small));
    assert_eq!(memory.process_frame_arena(205, 112, 9), Ok(private));
    assert_eq!(memory.process_frame_arena(205, 144, 9), Ok(extra));
    // A later reset of the shared task must leave the new owner's children intact.
    arch::generic::convert(private, CapabilityType::Node, 9, 1, 0, 2000).unwrap();
    let node = make_root_slot_descriptor(12, 2000);
    memory.reset_process_arena(201).unwrap();
    FAKE.with_borrow(|f| assert!(f.caps.contains_key(&node)));
    memory.reset_process_arena(205).unwrap();
    FAKE.with_borrow(|f| assert!(!f.caps.contains_key(&node)));
}

#[test]
fn arena_alignment_after_directory_growth_keeps_room_for_pool_refill() {
    for prefix in 0..4 {
        let (mut memory, _) = boot(33, true);
        for slot in 0..prefix {
            memory.ensure_thread_arena(slot).unwrap();
        }
        memory.ensure_process_arena(10).unwrap();
        for group in 0..260 {
            // The first overflow group starts at chunk 16. Each holds 32
            // nodes. Cross a radix-8 directory boundary at different offsets.
            let arena = memory.process_frame_arena(10, 16 + 32 * group, 9).unwrap();
            FAKE.with_borrow(|fake| {
                let owner = fake.caps[&fake.parents[&arena]];
                assert!(owner.cursor < owner.end, "pool exhausted at prefix {prefix}, group {group}");
            });
        }
    }
}

#[test]
fn process_arenas_grow_past_bootstrap_pool_and_reuse_root_slots() {
    let (mut memory, _) = boot(33, true);
    let before = memory.physical_memory_info().unwrap().free_pages;
    let mut descriptors = Vec::new();
    for slot in 0..100 {
        let descriptor = memory.ensure_process_arena(slot).unwrap();
        descriptors.push(descriptor);
        let start = FAKE.with(|fake| fake.borrow().caps[&descriptor].cursor);
        assert!(memory.allocate_physical_at(start, 4096, false).is_err());
        assert!(memory
            .ensure_alpha_frame_at_physical_index(start >> 12)
            .is_err());
        // Mix large arenas with frame-directory nodes in the refillable pool.
        map(&mut memory, 0x200000000 + slot * 0x1000000, false);
    }
    assert!(memory.physical_memory_info().unwrap().free_pages < before);
    let after = memory.physical_memory_info().unwrap().free_pages;
    for (slot, descriptor) in descriptors.into_iter().enumerate() {
        memory.reset_process_arena(slot).unwrap();
        assert_eq!(memory.ensure_process_arena(slot).unwrap(), descriptor);
    }
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, after);
}

// Reproduce pressure with free untyped RAM in every other buddy block.
// No cached Frame pool is available for revocation.
fn fragmented_untyped_ram(bits: usize) -> MemoryManager {
    let (mut memory, _) = boot(30, true);
    let bytes = 1usize << bits;
    let mut blocks = Vec::new();
    while let Ok(page) = memory.allocate_physical_any(bytes) {
        let address = page * 4096;
        if address & (2 * bytes - 1) == bytes {
            blocks.push(address);
        }
    }
    assert!(blocks.len() > 128);
    for base in blocks {
        memory.free_physical(base, bytes).unwrap();
    }
    assert!(memory.allocate_physical_any(bytes * 2).is_err());
    memory
}

#[test]
fn webkit_dma_uses_one_contiguous_grant_across_distinct_frame_nodes() {
    const PAGE: usize = 4096;
    const PAGES: usize = 10_460;
    let (mut memory, _) = boot(30, true);
    let start = 0x200000000 + 3 * PAGE;
    memory.allocate_physical_at(0x200000000, 64 << 20, false).unwrap();
    // Keep only small blocks for metadata and a single non-buddy run for DMA.
    while memory.allocate_physical_any(8 << 20).is_ok() {}
    memory.free_physical(start, PAGES * PAGE).unwrap();
    let free = memory.physical_memory_info().unwrap().free_pages;
    assert!(memory.allocate_physical_any(PAGES * PAGE).is_err());
    assert!(memory.allocate_page_aligned_ram((PAGES + 1) * PAGE).is_err());
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);

    let base = memory.allocate_page_aligned_ram(PAGES * PAGE).unwrap();
    assert_eq!(base * PAGE, start);
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free - PAGES);
    let mut seen = std::collections::BTreeSet::new();
    memory.visit_dma_frames(base, PAGES, |offset, frame| {
        assert_eq!(offset, seen.len());
        assert!(seen.insert(frame));
        Ok(())
    }).unwrap();
    assert_eq!(seen.len(), PAGES);
    FAKE.with_borrow(|fake| {
        for i in 0..PAGES {
            let address = start + i * PAGE;
            let (&node, &(first, _)) = fake.frames.iter().find(|(_, (a, n))| {
                address >= *a && address - *a < *n * PAGE
            }).unwrap();
            let frame = make_child_slot_descriptor(node, fake.caps[&node].radix, (address - first) / PAGE);
            assert_eq!(memory.physical_frame_descriptor_from_index(base + i), Some(frame));
        }
    });
    memory.free_physical(start, PAGES * PAGE).unwrap();
    assert_eq!(memory.allocate_page_aligned_ram(PAGES * PAGE).unwrap(), base);
}

#[test]
fn dma_frame_runs_bound_cold_conversion_and_keep_exact_capability_identities() {
    for pages in [469, 512, 775, 1024, 2025, 10_460] {
        let (mut memory, _) = boot(30, true);
        let first = 0x200000000usize >> 12;
        memory.allocate_physical_at(first * 4096, pages * 4096, false).unwrap();
        let created = || FAKE.with_borrow(|fake| fake.frames.values().map(|(_, n)| n).sum::<usize>());
        let before = created();
        let mut copied = Vec::new();
        memory.visit_dma_frames(first, pages, |i, frame| {
            assert_eq!(i, copied.len());
            copied.push(frame);
            Ok(())
        }).unwrap();
        if pages <= 2048 {
            assert_eq!(created() - before, pages.next_power_of_two());
        }
        assert_eq!(copied.len(), pages);
        for (i, frame) in copied.iter().enumerate() {
            assert_eq!(Some(*frame), memory.physical_frame_descriptor_from_index(first + i));
        }
        let start = memory.frame_range_probe_count();
        assert!(memory.dma_frames_ready(first + 1, pages - 2));
        assert!(memory.frame_range_probe_count() - start <= pages.div_ceil(2048));
        let probes = memory.frame_range_probe_count();
        let calls = FAKE.with_borrow(|fake| fake.calls);
        memory.visit_dma_frames(first + 1, pages - 2, |i, frame| {
            assert_eq!(frame, copied[i + 1]);
            Ok(())
        }).unwrap();
        assert_eq!(FAKE.with_borrow(|fake| fake.calls), calls);
        let visits = memory.frame_range_probe_count() - probes;
        assert!(visits <= 2 * pages.div_ceil(2048), "{visits} source probes for {pages} pages");
    }
}

#[test]
fn dma_frame_runs_stop_before_the_next_conversion_if_a_copy_fails() {
    let (mut memory, _) = boot(30, true);
    let first = 0x200000000usize >> 12;
    memory.allocate_physical_at(first * 4096, 4096 * 4096, false).unwrap();
    let mut seen = 0;
    let result = memory.visit_dma_frames(first, 4096, |i, _| {
        assert_eq!(i, seen);
        if i == 2047 { return Err(CapabilityError::IllegalOperation); }
        seen += 1;
        Ok(())
    });
    assert_eq!(result, Err(CapabilityError::IllegalOperation));
    assert_eq!(seen, 2047);
    assert!(memory.physical_frame_descriptor_from_index(first + 2048).is_none());
    assert!(memory.dma_frames_ready(first, 2048));
    assert!(!memory.dma_frames_ready(first + 2047, 2));
    for (base, pages) in [(first, 0), (usize::MAX, 1), (first, usize::MAX), (usize::MAX >> 12, 1)] {
        assert!(!memory.dma_frames_ready(base, pages));
        assert!(memory.visit_dma_frames(base, pages, |_, _| unreachable!()).is_err());
    }
}

#[test]
fn device_mapping_can_refill_metadata_from_fragmented_untyped_ram() {
    for bits in [21, 22] {
        let mut memory = fragmented_untyped_ram(bits);
        let before = memory.physical_memory_info().unwrap().free_pages;
        for i in 0..64 {
            let address = 0xc0000000 + (i << 23);
            let frame = map(&mut memory, address, true);
            assert_eq!(memory.physical_frame_descriptor_from_index(address >> 12), Some(frame));
        }
        assert!(memory.physical_memory_info().unwrap().free_pages < before);
        assert!(memory.allocate_physical_any(1 << bits).is_ok());
    }
}

#[test]
fn exact_size_process_arenas_leave_room_for_directory_growth() {
    let mut memory = fragmented_untyped_ram(21);
    for slot in 0..300 {
        let arena = memory.ensure_process_arena(slot).unwrap();
        assert_eq!(memory.ensure_process_arena(slot).unwrap(), arena);
        if slot % 5 == 0 {
            memory.ensure_thread_arena(1024 + slot).unwrap();
        }
    }
    map(&mut memory, 0xc4800000, true);
}

#[test]
fn process_metadata_can_reuse_free_ram_after_frame_pool_pressure() {
    for bits in [21, 22, 23] {
        let (mut memory, _) = boot(28, true);
        let mut allocations = Vec::new();
        while memory.physical_memory_info().unwrap().free_pages > 8192 {
            let first = memory.allocate_physical_any(1 << bits).unwrap();
            memory.ensure_alpha_frames_for_allocation(first, 1 << (bits - 12)).unwrap();
            allocations.push(first);
        }
        assert!(allocations.len() > 64);
        for first in allocations {
            memory.free_physical(first * 4096, 1 << bits).unwrap();
        }
        for slot in 200..300 {
            let free = memory.physical_memory_info().unwrap().free_pages;
            assert!(free > 32768);
            assert!(memory.ensure_process_arena(slot).is_ok(),
                "arena {slot} failed with {free} free physical pages after Frame reuse");
        }
    }
}

#[test]
fn frame_pool_retyping_requires_whole_range_ownership_and_clears_both_identity_hints() {
    let (mut memory, _) = boot(28, true);
    let first = memory.allocate_physical_any(1 << 23).unwrap();
    memory.ensure_alpha_frames_for_allocation(first, 2048).unwrap();
    let frame = memory.physical_frame_descriptor_from_index(first).unwrap();
    let events = FAKE.with_borrow(|fake| fake.heap_events.len());
    assert_eq!(production::reclaim_metadata(&mut memory), Err(CapabilityError::InvalidArgument));
    assert_eq!(FAKE.with_borrow(|fake| fake.heap_events.len()), events);
    // Even a single still-owned page forbids retiring the whole pool.
    memory.free_physical((first + 1) * 4096, (1 << 23) - 4096).unwrap();
    assert_eq!(production::reclaim_metadata(&mut memory), Err(CapabilityError::InvalidArgument));
    assert_eq!(memory.physical_frame_descriptor_from_index(first), Some(frame));
    memory.free_physical(first * 4096, 4096).unwrap();
    let other = memory.allocate_physical_any(1 << 23).unwrap();
    assert_eq!(other, first);
    // Give both ready-range hints an identity, but retain ownership of the peer.
    let peer = memory.allocate_physical_any(1 << 23).unwrap();
    memory.ensure_alpha_frames_for_allocation(peer, 2048).unwrap();
    let peer_frame = memory.physical_frame_descriptor_from_index(peer).unwrap();
    assert_eq!(memory.physical_frame_descriptor_from_index(first), Some(frame));
    memory.free_physical(first * 4096, 1 << 23).unwrap();
    production::reclaim_metadata(&mut memory).unwrap();
    assert_eq!(memory.physical_frame_descriptor_from_index(first), None);
    assert_eq!(memory.physical_frame_descriptor_from_index(peer), Some(peer_frame));
    assert!(memory.allocate_physical_at(first * 4096, 4096, false).is_err());
    assert!(memory.ensure_alpha_frame_at_physical_index(first).is_err());
    // A cached Frame source is now a real arena, not merely counted as free.
    assert!(memory.ensure_process_arena(200).is_ok());
}

#[test]
fn failed_frame_pool_revoke_quarantines_ram_and_never_returns_stale_frames() {
    for after in [false, true] {
        let (mut memory, _) = boot(28, true);
        let first = memory.allocate_physical_any(1 << 23).unwrap();
        memory.ensure_alpha_frames_for_allocation(first, 2048).unwrap();
        memory.physical_frame_descriptor_from_index(first).unwrap();
        memory.free_physical(first * 4096, 1 << 23).unwrap();
        let free = memory.physical_memory_info().unwrap().free_pages;
        FAKE.with_borrow_mut(|fake| {
            fake.fail_revoke = !after;
            fake.fail_revoke_after = after;
        });
        assert_eq!(production::reclaim_metadata(&mut memory), Err(CapabilityError::IllegalOperation));
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free - 2048);
        assert_eq!(memory.physical_frame_descriptor_from_index(first), None);
        assert!(memory.ensure_alpha_frame_at_physical_index(first).is_err());
        assert!(memory.allocate_physical_at(first * 4096, 4096, false).is_err());
        assert!(memory.free_physical(first * 4096, 1 << 23).is_err());
    }
}

#[test]
fn temporary_aliases_pin_free_pools_until_every_confirmed_unmap() {
    let (mut memory, _) = boot(28, true);
    let first = memory.allocate_physical_any(1 << 23).unwrap();
    memory.ensure_alpha_frames_for_allocation(first, 2048).unwrap();
    let frame = memory.physical_frame_descriptor_from_index(first).unwrap();
    memory.retain_temporary_pool_alias(frame).unwrap();
    memory.retain_temporary_pool_alias(frame).unwrap();
    memory.free_physical(first * 4096, 1 << 23).unwrap();
    let free = memory.physical_memory_info().unwrap().free_pages;
    for _ in 0..2 {
        assert_eq!(production::reclaim_metadata(&mut memory), Err(CapabilityError::InvalidArgument));
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
        assert_eq!(memory.physical_frame_descriptor_from_index(first), Some(frame));
        memory.release_temporary_pool_alias(frame);
    }
    production::reclaim_metadata(&mut memory).unwrap();
    assert_eq!(memory.physical_frame_descriptor_from_index(first), None);
}

#[test]
fn device_frame_pools_are_not_retyped_even_when_firmware_descriptions_overlap_free_ram() {
    let (mut memory, _) = boot(28, true);
    let address = 0x200000000;
    let frame = map(&mut memory, address, true);
    assert_eq!(memory.ready_ram_slots(address / 4096, 1), None);
    assert!(!memory.dma_frames_ready(address / 4096, 1));
    assert!(memory.visit_dma_frames(address / 4096, 1, |_, _| unreachable!()).is_err());
    let events = FAKE.with_borrow(|fake| fake.heap_events.len());
    assert_eq!(production::reclaim_metadata(&mut memory), Err(CapabilityError::InvalidArgument));
    assert_eq!(FAKE.with_borrow(|fake| fake.heap_events.len()), events);
    assert_eq!(memory.physical_frame_descriptor_from_index(address / 4096), Some(frame));
}

#[test]
fn large_process_frame_metadata_grows_lazily_and_reuses_its_backing_on_reap() {
    let (mut memory, _) = boot(33, true);
    let primary = memory.ensure_process_arena(10).unwrap();
    let directory = make_root_slot_descriptor(12, 2000);
    arch::generic::convert(
        memory.kernel_object_generic(),
        CapabilityType::Node,
        10,
        1,
        0,
        2000,
    )
    .unwrap();
    let mut expected = Vec::new();
    let mut plateau = None;
    for lifetime in 0..20 {
        for chunk in 0..100 {
            let source = memory.process_frame_arena(10, chunk, 9).unwrap();
            if chunk < 16 {
                assert_eq!(source, primary);
            } else {
                assert_ne!(source, primary);
            }
            arch::generic::convert(source, CapabilityType::Node, 9, 1, directory, chunk).unwrap();
            let descriptor = make_child_slot_descriptor(directory, 10, chunk);
            let address = FAKE.with_borrow(|fake| fake.caps[&descriptor].end);
            if lifetime == 0 {
                expected.push(address);
            } else {
                assert_eq!(address, expected[chunk]);
            }
        }
        let free = memory.physical_memory_info().unwrap().free_pages;
        assert_eq!(
            *plateau.get_or_insert(free),
            free,
            "metadata RAM leaked across root-slot reuse"
        );
        memory.reset_process_arena(10).unwrap();
    }
    assert!(memory.process_frame_arena(10, 0, usize::MAX).is_err());
}

#[test]
fn large_frame_groups_follow_live_demand_across_different_root_slots() {
    let (mut memory, _) = boot(33, true);
    for root in 10..90 {
        memory.ensure_process_arena(root).unwrap();
    }
    let mut expected = vec![];
    let mut plateau = None;
    for root in 10..90 {
        for group in 0..12 {
            let chunk = 16 + 32 * group;
            let source = memory.process_frame_arena(root, chunk, 9).unwrap();
            if root == 10 {
                assert!(!expected.contains(&source));
                expected.push(source);
            } else {
                assert_eq!(source, expected[group]);
            }
            assert_eq!(memory.process_frame_arena(root, chunk + 31, 9), Ok(source));
        }
        memory.reset_process_arena(root).unwrap();
        let free = memory.physical_memory_info().unwrap().free_pages;
        assert_eq!(*plateau.get_or_insert(free), free);
    }
}

#[test]
fn no_frame_group_is_reassigned_after_a_partial_revoke() {
    let (mut memory, _) = boot(33, true);
    for root in 10..13 {
        memory.ensure_process_arena(root).unwrap();
    }
    let first = memory.process_frame_arena(10, 16, 9).unwrap();
    let last = memory.process_frame_arena(10, 48, 9).unwrap();
    assert_ne!(first, last);
    FAKE.with_borrow_mut(|f| f.fail_revoke_target = Some(last));
    assert!(memory.reset_process_arena(10).is_err());
    let peer = memory.process_frame_arena(11, 16, 9).unwrap();
    assert!(![first, last].contains(&peer));
    FAKE.with_borrow_mut(|f| f.fail_revoke_target = None);
    memory.reset_process_arena(10).unwrap();
    assert_eq!(memory.process_frame_arena(12, 16, 9), Ok(first));
    assert_eq!(memory.process_frame_arena(12, 48, 9), Ok(last));
    // Retrying reset for the old root must not revoke a new owner's children.
    arch::generic::convert(first, CapabilityType::Node, 9, 1, 0, 2000).unwrap();
    let node = make_root_slot_descriptor(12, 2000);
    memory.reset_process_arena(10).unwrap();
    FAKE.with_borrow(|f| assert!(f.caps.contains_key(&node)));
    assert_eq!(memory.process_frame_arena(11, 16, 9), Ok(peer));
    assert!(![first, last, peer].contains(&memory.process_frame_arena(10, 16, 9).unwrap()));
    memory.reset_process_arena(12).unwrap();
    FAKE.with_borrow(|f| assert!(!f.caps.contains_key(&node)));
}

#[test]
fn process_frame_metadata_revoke_keeps_other_processes_alive_and_reports_failure() {
    let (mut memory, _) = boot(33, true);
    memory.ensure_process_arena(10).unwrap();
    memory.ensure_process_arena(11).unwrap();
    let source = memory.process_frame_arena(10, 16, 9).unwrap();
    let peer = memory.process_frame_arena(11, 16, 9).unwrap();
    assert_ne!(source, peer);
    let directory = make_root_slot_descriptor(12, 2000);
    arch::generic::convert(
        memory.kernel_object_generic(),
        CapabilityType::Node,
        10,
        1,
        0,
        2000,
    )
    .unwrap();
    arch::generic::convert(peer, CapabilityType::Node, 9, 1, directory, 0).unwrap();
    let node = make_child_slot_descriptor(directory, 10, 0);
    memory.reset_process_arena(10).unwrap();
    FAKE.with_borrow(|fake| assert!(fake.caps.contains_key(&node)));
    FAKE.with_borrow_mut(|fake| fake.fail_revoke = true);
    assert!(memory.reset_process_arena(11).is_err());
    FAKE.with_borrow(|fake| assert!(fake.caps.contains_key(&node)));
    FAKE.with_borrow_mut(|fake| fake.fail_revoke = false);
    memory.reset_process_arena(11).unwrap();
    FAKE.with_borrow(|fake| assert!(!fake.caps.contains_key(&node)));
}

#[test]
fn fragmented_unaligned_sources_preserve_every_page() {
    let (mut memory, _) = boot(33, true);
    // The root's remainder starts at 1.5 MiB, not on an 8-MiB boundary.
    for page in (0x180000..0x200000).step_by(4096).rev() {
        map(&mut memory, page, false);
    }
    // Remaining heap source was delegated, not reserved with the heap.
    for address in [0x82000000, 0x83fff000] {
        map(&mut memory, address, false);
    }
}

#[test]
fn every_delegated_resource_prefix_is_excluded_from_ram_and_capability_allocation() {
    let (mut memory, _) = boot_with_reserved_prefix(33, true, 0x200000);
    for address in [0x200000000, 0x2001ff000] {
        assert!(memory.allocate_physical_at(address, 4096, false).is_err());
        assert!(memory
            .ensure_alpha_frames_for_range_from_initial_generic(address, 4096, false)
            .is_err());
    }
    map(&mut memory, 0x200200000, false);
    map(&mut memory, 0x200201000, false);
}

#[test]
fn prefix_split_failure_keeps_progress_for_retry_and_lower_addresses() {
    let (mut memory, _) = boot(40, true);
    FAKE.with(|fake| fake.borrow_mut().fail_kind = Some((CapabilityType::Generic, 3)));
    assert!(memory
        .ensure_alpha_frames_for_range_from_initial_generic(0x800000000, 4096, true)
        .is_err());
    for address in [0x800000000, 0x90000000, 0xa1220000, 0xfed00000] {
        map(&mut memory, address, true);
    }
}

#[test]
fn directory_node_failure_can_be_retried_without_losing_the_source() {
    let (mut memory, _) = boot(40, true);
    FAKE.with(|fake| fake.borrow_mut().fail_kind = Some((CapabilityType::Node, 1)));
    assert!(memory
        .ensure_alpha_frames_for_range_from_initial_generic(0x800000000, 4096, true)
        .is_err());
    map(&mut memory, 0x800000000, true);
}

#[test]
fn failed_frame_batch_is_not_converted_again() {
    let (mut memory, _) = boot(40, true);
    FAKE.with(|fake| fake.borrow_mut().fail_kind = Some((CapabilityType::Frame, 0)));
    assert!(memory
        .ensure_alpha_frames_for_range_from_initial_generic(0xa1220000, 4096, true)
        .is_err());
    let calls = FAKE.with(|fake| fake.borrow().calls);
    assert!(memory
        .ensure_alpha_frames_for_range_from_initial_generic(0xa1220000, 4096, true)
        .is_err());
    assert_eq!(FAKE.with(|fake| fake.borrow().calls), calls);
    map(&mut memory, 0x90000000, true);
}

#[test]
fn invalid_requests_do_not_allocate_metadata() {
    let (mut memory, _) = boot(40, true);
    let calls = FAKE.with(|fake| fake.borrow().calls);
    for (address, bytes) in [(0, 0), (usize::MAX - 1, 4096), (usize::MAX, usize::MAX)] {
        assert!(memory
            .ensure_alpha_frames_for_range_from_initial_generic(address, bytes, true)
            .is_err());
    }
    assert_eq!(FAKE.with(|fake| fake.borrow().calls), calls);
}

#[test]
fn mapping_flags_use_the_existing_attribute_word_and_keep_default_normal() {
    use capability_call::address_space::Attribute;
    struct Vm;
    impl nanami_core::vm_space::VmTracker for Vm {
        fn page_tables_ready(&self, _: usize) -> bool {
            true
        }
        fn record_frame(&mut self, _: usize, _: usize) -> Result<(), ()> {
            Ok(())
        }
        fn record_page_table(&mut self, _: usize, _: usize) -> Result<(), ()> {
            Ok(())
        }
    }
    let (mut memory, _) = boot(33, true);
    let mut vm = Vm;
    memory.map_frame(1, 2, 0x1000, &mut vm).unwrap();
    for mapping in [Attribute::NORMAL, Attribute::BUFFERED, Attribute::UNCACHED] {
        memory
            .map_frame_with_attribute(1, 2, 0x2000, Attribute::ALL | mapping, &mut vm)
            .unwrap();
    }
    memory.map_frame_strict(1, 2, 0x3000, &mut vm).unwrap();
    FAKE.with(|fake| assert_eq!(fake.borrow().map_attributes, [7, 7, 0x17, 0x27, 7]));
}

#[derive(Default)]
struct PageTableVm {
    slots: Vec<usize>,
}

impl nanami_core::vm_space::VmTracker for PageTableVm {
    fn page_tables_ready(&self, _: usize) -> bool {
        false
    }
    fn record_frame(&mut self, _: usize, _: usize) -> Result<(), ()> {
        Ok(())
    }
    fn record_page_table(&mut self, _: usize, slot: usize) -> Result<(), ()> {
        self.slots.push(slot);
        Ok(())
    }
}

fn destroy_test_address_space(
    memory: &mut MemoryManager,
    address_space: usize,
) -> CapabilityResult {
    // Model destroying the stopped PCB/root's last address-space alias first.
    FAKE.with_borrow_mut(|fake| {
        fake.tables
            .retain(|&(owner, _, _), _| owner != address_space)
    });
    memory.release_page_tables(address_space)
}

#[test]
fn page_table_preparation_reuses_confirmed_small_tables_but_queries_large_leaves() {
    use nanami_core::vm_space::VmTracker;
    let (mut memory, _) = boot(33, true);
    let base = 0x2000_0000;
    let mut vm = HeapVm::default();
    memory.ensure_page_tables(500, base, &mut vm).unwrap();
    assert!(!vm.page_tables_ready(base)); // Tables alone publish no leaf proof.
    let page = memory.allocate_physical_any(4096).unwrap();
    memory.ensure_alpha_frame_at_physical_index(page).unwrap();
    let frame = memory.physical_frame_descriptor_from_index(page).unwrap();
    memory.map_frame_strict(500, frame, base, &mut vm).unwrap();
    let queries = FAKE.with_borrow(|f| f.depth_queries.len());
    for offset in 0..512 {
        memory.ensure_page_tables(500, base + offset * 4096, &mut vm).unwrap();
    }
    assert_eq!(FAKE.with_borrow(|f| f.depth_queries.len()), queries);
    // A 4K table proof must never bypass the different huge-leaf query.
    memory.ensure_page_tables_for_leaf(500, base, 21, &mut vm).unwrap();
    assert_eq!(FAKE.with_borrow(|f| f.depth_queries[queries..].to_vec()), [(500, base, 21)]);
    // Another address space starts without the original VM's readiness.
    memory.ensure_page_tables(501, base, &mut HeapVm::default()).unwrap();
    FAKE.with_borrow(|f| assert!(f.depth_queries[queries + 1..].iter().all(|row| row.0 == 501)));
    // Removing a leaf leaves its table usable by subsequent page views.
    arch::address_space::unmap(500, frame, base).unwrap();
    vm.frames.remove(&base);
    let queries = FAKE.with_borrow(|f| f.depth_queries.len());
    memory.ensure_page_tables(500, base, &mut vm).unwrap();
    assert_eq!(FAKE.with_borrow(|f| f.depth_queries.len()), queries);
    // Demotion/promotion invalidation must restore the Kernel query path.
    vm.ready.clear();
    FAKE.with_borrow_mut(|f| { f.tables.remove(&(500, base >> 21, 1)); });
    memory.ensure_page_tables(500, base, &mut vm).unwrap();
    assert_eq!(FAKE.with_borrow(|f| f.depth_queries.len()), queries + 2);
    assert!(!vm.page_tables_ready(base));
}

#[test]
fn unconfirmed_page_table_preparation_propagates_query_and_conversion_failure() {
    let (mut memory, _) = boot(33, true);
    let mut vm = HeapVm::default();
    FAKE.with_borrow_mut(|f| f.fail_depth_query = true);
    assert_eq!(memory.ensure_page_tables(500, 0x2000_0000, &mut vm), Err(CapabilityError::Fatal));
    assert!(vm.ready.is_empty());
    FAKE.with_borrow_mut(|f| {
        f.fail_depth_query = false;
        f.fail_kind = Some((CapabilityType::PageTable, 0));
    });
    assert_eq!(memory.ensure_page_tables(500, 0x2000_0000, &mut vm), Err(CapabilityError::Fatal));
    assert!(vm.ready.is_empty());
    memory.ensure_page_tables(500, 0x2000_0000, &mut vm).unwrap();
    assert!(vm.ready.is_empty());
}

#[test]
fn page_tables_reuse_backing_pages_and_slots_across_process_exit_and_exec() {
    let (mut memory, _) = boot(33, true);
    let mut live = PageTableVm::default();
    memory.ensure_page_tables(1, 0x1000, &mut live).unwrap();
    let permanent: Vec<_> = FAKE.with_borrow(|fake| fake.tables.values().copied().collect());
    let mut plateau = None;
    // 2,000 address-space lifetimes and 8,000 tables exceed the old 1,024
    // lifetime allocations. Reuse both identical (exec) and new descriptors.
    for cycle in 0..1000 {
        for address_space in [2, cycle + 3] {
            let mut vm = PageTableVm::default();
            memory
                .ensure_page_tables(address_space, 0x1000, &mut vm)
                .unwrap();
            memory
                .ensure_page_tables(address_space, 0x40_0000, &mut vm)
                .unwrap();
            assert_eq!(vm.slots.len(), 4);
            destroy_test_address_space(&mut memory, address_space).unwrap();
        }
        let cursor = FAKE.with_borrow(|fake| fake.caps[&memory.kernel_object_generic()].cursor);
        assert_eq!(*plateau.get_or_insert(cursor), cursor, "backing RAM leaked");
        memory.ensure_page_tables(1, 0x1000, &mut live).unwrap();
        FAKE.with_borrow(|fake| {
            assert_eq!(fake.tables.values().copied().collect::<Vec<_>>(), permanent);
        });
    }
}

#[test]
fn page_table_pool_grows_past_one_leaf_without_reclaiming_live_tables() {
    let (mut memory, _) = boot(33, true);
    memory
        .ensure_page_tables(1, 0, &mut PageTableVm::default())
        .unwrap();
    let mut vm = PageTableVm::default();
    for region in 0..2050 {
        memory.ensure_page_tables(2, region << 21, &mut vm).unwrap();
    }
    assert!(vm.slots.len() > 2 * 1024);
    let cursor = FAKE.with_borrow(|fake| fake.caps[&memory.kernel_object_generic()].cursor);
    destroy_test_address_space(&mut memory, 2).unwrap();
    memory
        .ensure_page_tables(3, 0, &mut PageTableVm::default())
        .unwrap();
    memory
        .ensure_page_tables(1, 0, &mut PageTableVm::default())
        .unwrap();
    assert_eq!(FAKE.with_borrow(|fake| fake.caps[&memory.kernel_object_generic()].cursor), cursor);
}

#[test]
fn page_table_pool_retries_a_partially_created_node_pair() {
    for skip in [0, 1] {
        let (mut memory, _) = boot(33, true);
        let mut vm = PageTableVm::default();
        FAKE.with_borrow_mut(|fake| fake.fail_kind = Some((CapabilityType::Node, skip)));
        assert_eq!(memory.ensure_page_tables(500, 0x2000_0000, &mut vm), Err(CapabilityError::Fatal));
        memory.ensure_page_tables(500, 0x2000_0000, &mut vm).unwrap();
        destroy_test_address_space(&mut memory, 500).unwrap();
    }
}

#[test]
fn page_table_conversion_and_revoke_failures_do_not_recycle_owned_pages() {
    let (mut memory, _) = boot(33, true);
    FAKE.with_borrow_mut(|fake| fake.fail_kind = Some((CapabilityType::PageTable, 1)));
    assert_eq!(
        memory.ensure_page_tables(1, 0, &mut PageTableVm::default()),
        Err(CapabilityError::Fatal)
    );
    FAKE.with_borrow_mut(|fake| fake.fail_revoke = true);
    assert!(destroy_test_address_space(&mut memory, 1).is_err());
    let mut vm = PageTableVm::default();
    memory.ensure_page_tables(2, 0, &mut vm).unwrap();
    assert!(vm.slots.iter().all(|&slot| slot >= 2));
    FAKE.with_borrow_mut(|fake| fake.fail_revoke = false);
    destroy_test_address_space(&mut memory, 1).unwrap();
    // The other, still-live address space must not have lost any tables.
    memory.ensure_page_tables(2, 0, &mut vm).unwrap();
    destroy_test_address_space(&mut memory, 2).unwrap();
}

#[test]
fn bootstrap_page_tables_remain_permanent_without_heap_owned_metadata() {
    let (mut memory, _) = boot(33, false);
    let mut vm = PageTableVm::default();
    memory.ensure_page_tables(1, 0, &mut vm).unwrap();
    // Bootstrap Alpha tables are not owned by a process teardown path.
    memory.release_page_tables(1).unwrap();
    assert_eq!(vm.slots.len(), 3);
    memory.initialize_physical_allocator().unwrap();
    memory.ensure_page_tables(1, 0, &mut vm).unwrap();
    assert_eq!(vm.slots.len(), 3);
}

#[test]
fn real_generic_partition_excludes_parent_allocation_and_can_be_revoked_and_reused() {
    let (mut memory, _) = boot(33, true);
    let before = memory.physical_memory_info().unwrap().free_pages;
    let id = memory.reserve_alpha_memory(29).unwrap();
    let info = memory.delegation_info(id).unwrap();
    assert_eq!(info.bytes, 1 << 29);
    assert_eq!(info.address % info.bytes, 0);
    assert_eq!(
        before - memory.physical_memory_info().unwrap().free_pages,
        info.bytes / 4096
    );
    assert!(memory
        .allocate_physical_at(info.address, 4096, false)
        .is_err());
    assert!(memory.free_physical(info.address, info.bytes).is_err());
    assert!(memory
        .ensure_alpha_frame_at_physical_index(info.address / 4096)
        .is_err());
    let resources = memory.take_delegated_resources(id).unwrap();
    assert!(memory.take_delegated_resources(id).is_err());
    for (half, resource) in resources.iter().enumerate() {
        assert_eq!(resource.address, info.address + half * (info.bytes / 2));
        assert_eq!(resource.size_bytes(), Some(info.bytes / 2));
        assert!(!resource.is_device());
        FAKE.with_borrow(|fake| {
            let cap = fake.caps[&resource.capability];
            assert_eq!(cap.cursor, resource.address);
            assert_eq!(cap.end, resource.address + info.bytes / 2);
        });
    }
    // No process or external mapping was created from this test partition.
    unsafe {
        memory.reclaim_delegation(id).unwrap();
    }
    assert_eq!(
        memory.delegation_info(id).unwrap().state,
        memory::DelegationState::Reclaimed
    );
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before);
    assert!(unsafe { memory.reclaim_delegation(id) }.is_err());
    FAKE.with_borrow(|fake| {
        assert!(resources
            .iter()
            .all(|resource| !fake.caps.contains_key(&resource.capability)));
    });
    map(&mut memory, info.address, false);
}

#[test]
fn failed_revoke_never_releases_the_partition() {
    let (mut memory, _) = boot(33, true);
    let id = memory.reserve_alpha_memory(29).unwrap();
    let info = memory.delegation_info(id).unwrap();
    let free = memory.physical_memory_info().unwrap().free_pages;
    FAKE.with_borrow_mut(|fake| fake.fail_revoke = true);
    assert!(unsafe { memory.reclaim_delegation(id) }.is_err());
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
    assert_eq!(
        memory.delegation_info(id).unwrap().state,
        memory::DelegationState::Prepared
    );
    assert!(memory
        .allocate_physical_at(info.address, 4096, false)
        .is_err());
}

#[test]
fn child_bootstrap_preserves_a_whole_generic_for_recursive_delegation() {
    let (mut parent, _) = boot(33, true);
    let child_id = parent.reserve_alpha_memory(30).unwrap();
    let child_info = parent.delegation_info(child_id).unwrap();
    let mut resources = parent.take_delegated_resources(child_id).unwrap();
    assert_eq!(resources.len(), 3);
    let mut address = child_info.address;
    for (resource, radix) in resources.iter().zip([28, 28, 29]) {
        assert_eq!(resource.address, address);
        assert_eq!(resource.size_radix, radix);
        address += 1 << radix;
    }
    assert_eq!(address, child_info.address + child_info.bytes);

    // Descriptors are receiver-local. Switch the syscall mock to the child's
    // namespace rather than treating a parent root descriptor as a global ID.
    FAKE.with_borrow_mut(|fake| {
        let caps: Vec<_> = resources
            .iter()
            .map(|resource| fake.caps[&resource.capability])
            .collect();
        *fake = Fake::default();
        fake.caps.insert(
            0,
            Cap {
                kind: CapabilityType::Node,
                cursor: 0,
                end: 0,
                radix: 12,
                device: false,
            },
        );
        let node = make_root_slot_descriptor(12, 117);
        fake.caps.insert(
            node,
            Cap {
                kind: CapabilityType::Node,
                cursor: 0,
                end: 0,
                radix: 7,
                device: false,
            },
        );
        for (index, (resource, cap)) in resources.iter_mut().zip(caps).enumerate() {
            resource.capability = make_child_slot_descriptor(node, 7, 127 - index);
            fake.caps.insert(resource.capability, cap);
        }
    });
    let mut environment = AlphaEnvironment {
        resource_count: resources.len(),
        bootstrap_resource: 0,
        ..AlphaEnvironment::default()
    };
    environment.capabilities.root_radix = 12;
    environment.resources[..resources.len()].copy_from_slice(&resources);
    let mut child = MemoryManager::bootstrap(&environment).unwrap();
    // Exercise the same two bootstrap consumers as a live Alpha: object pools
    // in resource 0 and the 32-MiB heap in the smallest non-bootstrap extent.
    child
        .prepare_bootstrap_frames(1, resources[1].address, 8192)
        .unwrap();
    child.initialize_physical_allocator().unwrap();
    child
        .allocate_physical_at(resources[1].address, 1 << 25, false)
        .unwrap();
    let free = child.physical_memory_info().unwrap().free_pages;
    let grandchild_id = child.reserve_alpha_memory(29).unwrap();
    let grandchild = child.delegation_info(grandchild_id).unwrap();
    assert_eq!(grandchild.address, resources[2].address);
    assert_eq!(grandchild.bytes, 1 << 29);
    assert_eq!(
        free - child.physical_memory_info().unwrap().free_pages,
        (1 << 29) / 4096
    );
    assert!(child
        .allocate_physical_at(grandchild.address, 4096, false)
        .is_err());
    assert!(parent
        .allocate_physical_at(grandchild.address, 4096, false)
        .is_err());
    assert!(child
        .free_physical(grandchild.address, grandchild.bytes)
        .is_err());
    let free = child.physical_memory_info().unwrap().free_pages;
    assert!(child.reserve_alpha_memory(29).is_err());
    assert_eq!(child.physical_memory_info().unwrap().free_pages, free);
}

#[test]
fn failed_partition_preparation_is_accounted_and_quarantined() {
    let (mut memory, _) = boot(33, true);
    let before = memory.physical_memory_info().unwrap().free_pages;
    FAKE.with_borrow_mut(|fake| fake.fail_kind = Some((CapabilityType::Generic, 0)));
    assert!(memory.reserve_alpha_memory(29).is_err());
    let records: Vec<_> = memory.delegation_records().collect();
    assert_eq!(records.len(), 1);
    let (id, info) = records[0];
    assert_eq!(info.state, memory::DelegationState::Reserved);
    assert_eq!(
        before - memory.physical_memory_info().unwrap().free_pages,
        info.bytes / 4096
    );
    assert!(memory.free_physical(info.address, info.bytes).is_err());
    assert!(memory.take_delegated_resources(id).is_err());
}

#[test]
fn aligned_partition_search_uses_free_ram_not_device_or_materialized_frames() {
    let (mut memory, _) = boot(33, true);
    let before = memory.physical_memory_info().unwrap().free_pages;
    for radix in [0, 12, 28, usize::BITS as usize, usize::MAX] {
        assert!(memory.reserve_alpha_memory(radix).is_err());
    }
    assert_eq!(memory.physical_memory_info().unwrap().free_pages, before);
    let first = memory.reserve_alpha_memory(29).unwrap();
    let first = memory.delegation_info(first).unwrap();
    let second = memory.reserve_alpha_memory(29).unwrap();
    let second = memory.delegation_info(second).unwrap();
    assert!(
        first.address + first.bytes <= second.address
            || second.address + second.bytes <= first.address
    );
    for range in [first, second] {
        assert!(
            (0x200000000..0x400000000).contains(&range.address)
                || (0x100000000..0x140000000).contains(&range.address)
        );
    }
}

#[test]
fn partition_exhaustion_is_bounded_and_does_not_fall_back_to_device_authority() {
    let (mut memory, _) = boot(33, true);
    let mut partitions = 0;
    for _ in 0..32 {
        if memory.reserve_alpha_memory(29).is_err() {
            break;
        }
        partitions += 1;
    }
    assert!(partitions > 1 && partitions < 32);
    let free = memory.physical_memory_info().unwrap().free_pages;
    let records = memory.delegation_records().count();
    for _ in 0..4 {
        assert!(memory.reserve_alpha_memory(29).is_err());
        assert_eq!(memory.physical_memory_info().unwrap().free_pages, free);
        assert_eq!(memory.delegation_records().count(), records);
    }
}


#[test]
fn ready_ram_slots_resolve_only_one_complete_node() {
    let (mut memory, _) = boot(40, true);
    let base = 0x200000000usize;
    let page = base / 4096;
    assert_eq!(memory.ready_ram_slots(page, 64), None);
    map(&mut memory, base, false);
    let (node, slot) = memory.ready_ram_slots(page + 42, 64).unwrap();
    let (first, count, radix) = FAKE.with_borrow(|fake| {
        let (start, pages) = fake.frames[&node];
        (start / 4096, pages, fake.caps[&node].radix)
    });
    assert_eq!(slot, page + 42 - first);
    for i in 0..64 {
        assert_eq!(memory.physical_frame_descriptor_from_index(page + 42 + i),
            Some(make_child_slot_descriptor(node, radix, slot + i)));
    }
    assert_eq!(memory.ready_ram_slots(page, 0), None);
    assert_eq!(memory.ready_ram_slots(page, usize::MAX), None);
    assert_eq!(memory.ready_ram_slots(first + count - 63, 64), None);
}
