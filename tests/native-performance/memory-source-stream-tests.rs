//! Actual Alpha transaction and ProcessManager, with checked mapping mocks.
use super::*;

fn begin(input: usize, bytes: usize, prefix: usize) -> OsRequestEvent {
    OsRequestEvent {
        arg0: nanami_uapi::os::OS_MEMORY_SOURCE_STREAM_BEGIN,
        ..owned_request(bytes, input, prefix)
    }
}

fn source_across_adjacent_blocks(stream: bool, bytes: usize) {
    let mut a = alpha();
    let entry = a.processes.find_entry_by_pid(1).unwrap();
    a.processes.install_process(1, entry.reaper_pid, entry.root_slot, entry.root_node, entry.pcb,
        entry.address_space, entry.os_port, entry.os_port_identifier, entry.affinity,
        entry.next_frame_slot, entry.user_heap_next_va, 256 << 20).unwrap();
    a.processes.ensure_vm_space_for_pid(1).unwrap();
    let pages = bytes.div_ceil(PAGE_SIZE);
    let first = 32768 + 3;
    let (input, _) = a.handle_shared_memory_request(owned_request(PAGE_SIZE, 0, 0)).unwrap();
    machine(|m| {
        let mut ram = ram_allocator::PhysicalAllocator::new();
        ram.add_region(first * PAGE_SIZE, pages * PAGE_SIZE, false, false)
            .unwrap_or_else(|_| panic!("normal RAM"));
        assert!(ram.allocate_any(pages * PAGE_SIZE).is_err());
        m.ram = Some(ram);
    });
    let free = || machine(|m| m.ram.as_ref().unwrap().memory_info().free_pages);
    for _ in 0..3 {
        let req = if stream {
            begin(input, bytes, PAGE_SIZE)
        } else {
            owned_request(bytes, input, PAGE_SIZE)
        };
        let (source, _) = a.handle_memory_source_request(req).unwrap();
        let grant = a.processes.find_active_physical_allocation_reference(1, source, pages).unwrap();
        assert_eq!((grant.base_page, grant.page_count, free()), (first, pages, 0));
        // Incomplete streams must be releasable without ever exposing their tail.
        if stream {
            assert!(a.processes.shared_memory_containing_range(1, source, PAGE_SIZE).is_none());
        }
        release(&mut a, 1, source, pages).unwrap();
        assert_eq!(free(), pages);
    }
    machine(|m| m.ram = None);
    release(&mut a, 1, input, 1).unwrap();
    assert_empty();
}

#[test]
fn streamed_source_uses_adjacent_ram_for_the_debian_webkit_library() {
    // libwebkit2gtk-4.1.so.0.24.8 on trixie occupies 23,727 pages.
    source_across_adjacent_blocks(true, 97_185_552);
}

#[test]
fn synchronous_source_uses_adjacent_normal_ram() {
    source_across_adjacent_blocks(false, 17 * PAGE_SIZE);
}

#[test]
fn streamed_source_query_is_native_only_and_creates_no_reservations() {
    let mut alpha = large_arena();
    let query = begin(0, 0, 0);
    let before = machine(|m| (m.operation, m.live.clone()));
    assert_eq!(
        alpha.handle_memory_source_request(query),
        Ok((usize::MAX, 1))
    );
    assert_eq!(machine(|m| (m.operation, m.live.clone())), before);
    assert_eq!(
        alpha.handle_memory_source_request(OsRequestEvent {
            identifier: 0,
            ..query
        }),
        Err(CapabilityError::PermissionDenied)
    );
    alpha.processes.seal_capabilities(1).unwrap();
    assert_eq!(
        alpha.handle_memory_source_request(query),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(machine(|m| (m.operation, m.live.clone())), before);
}

#[test]
fn streamed_source_exports_no_incomplete_range_and_initializes_each_chunk_without_native_maps() {
    let mut alpha = large_arena();
    let (input, _) = alpha
        .handle_shared_memory_request(owned_request(3 * PAGE_SIZE, 0, 0))
        .unwrap();
    let total = 7 * PAGE_SIZE + 17;
    let before = machine(|m| (m.zero_calls, m.user_map_calls, m.initialization_calls));
    let (source, copied) = alpha
        .handle_memory_source_request(begin(input, total, 2 * PAGE_SIZE))
        .unwrap();
    assert_eq!(copied, 2 * PAGE_SIZE);
    assert_eq!(
        machine(|m| (m.zero_calls, m.user_map_calls, m.initialization_calls)),
        (before.0, before.1, before.2 + 1)
    );
    assert!(alpha
        .processes
        .shared_memory_containing_range(1, source, PAGE_SIZE)
        .is_none());
    assert!(alpha
        .processes
        .vm_space(1)
        .unwrap()
        .find_frame(source + 2 * PAGE_SIZE)
        .is_none());
    assert_eq!(
        alpha.check_private_snapshot_source(1, source, PAGE_SIZE),
        Err(CapabilityError::PermissionDenied)
    );
    let before = machine(|m| m.operation);
    for request in [
        OsRequestEvent {
            identifier: 2,
            arg0: source,
            arg1: copied,
            arg2: input,
            arg3: PAGE_SIZE,
        },
        OsRequestEvent {
            identifier: 1,
            arg0: source,
            arg1: 0,
            arg2: input,
            arg3: PAGE_SIZE,
        },
        OsRequestEvent {
            identifier: 1,
            arg0: source,
            arg1: copied,
            arg2: input,
            arg3: 17,
        },
    ] {
        assert!(alpha.handle_memory_source_request(request).is_err());
    }
    assert_eq!(machine(|m| m.operation), before);
    let append = OsRequestEvent {
        identifier: 1,
        arg0: source,
        arg1: copied,
        arg2: input,
        arg3: 3 * PAGE_SIZE,
    };
    assert_eq!(
        alpha.handle_memory_source_request(append).unwrap(),
        (source, 5 * PAGE_SIZE)
    );
    assert!(alpha
        .processes
        .shared_memory_containing_range(1, source, PAGE_SIZE)
        .is_none());
    let append = OsRequestEvent {
        arg1: 5 * PAGE_SIZE,
        arg3: 2 * PAGE_SIZE + 17,
        ..append
    };
    assert_eq!(
        alpha.handle_memory_source_request(append).unwrap(),
        (source, total)
    );
    assert!(alpha.processes.source_initialization(1, source).is_none());
    assert!(alpha
        .processes
        .shared_memory_containing_range(1, source, 8 * PAGE_SIZE)
        .is_some());
    for page in 0..8 {
        assert!(alpha
            .processes
            .vm_space(1)
            .unwrap()
            .find_frame(source + page * PAGE_SIZE)
            .is_some());
        assert_eq!(
            alpha
                .processes
                .vm_space(1)
                .unwrap()
                .permissions(source + page * PAGE_SIZE),
            0
        );
    }
    alpha
        .check_private_snapshot_source(1, source, 8 * PAGE_SIZE)
        .unwrap();
    assert!(alpha.handle_memory_source_request(append).is_err());
    let live = machine(|m| m.live.len());
    alpha
        .handle_mapping_release_request(OsRequestEvent {
            identifier: 1,
            arg0: source,
            arg1: 8 * PAGE_SIZE,
            arg2: 0,
            arg3: 0,
        })
        .unwrap();
    assert!(machine(|m| m.live.len()) < live);
    assert!(alpha
        .processes
        .shared_memory_reservation(1, source, 8)
        .is_none());
}

#[test]
fn failed_stream_append_stays_unexported_and_cannot_be_replayed_but_can_be_released() {
    let mut alpha = large_arena();
    let (input, _) = alpha
        .handle_shared_memory_request(owned_request(PAGE_SIZE, 0, 0))
        .unwrap();
    let (source, _) = alpha
        .handle_memory_source_request(begin(input, 3 * PAGE_SIZE, PAGE_SIZE))
        .unwrap();
    machine(|m| m.fail_at = Some(m.operation + 1));
    let append = OsRequestEvent {
        identifier: 1,
        arg0: source,
        arg1: PAGE_SIZE,
        arg2: input,
        arg3: PAGE_SIZE,
    };
    assert!(alpha.handle_memory_source_request(append).is_err());
    assert_eq!(
        alpha
            .processes
            .source_initialization(1, source)
            .unwrap()
            .copied,
        None
    );
    assert_eq!(
        alpha.check_private_snapshot_source(1, source, PAGE_SIZE),
        Err(CapabilityError::PermissionDenied)
    );
    machine(|m| m.fail_at = None);
    let before = machine(|m| m.operation);
    assert_eq!(
        alpha.handle_memory_source_request(append),
        Err(CapabilityError::IllegalOperation)
    );
    assert_eq!(machine(|m| m.operation), before);
    alpha
        .handle_mapping_release_request(OsRequestEvent {
            identifier: 1,
            arg0: source,
            arg1: 3 * PAGE_SIZE,
            arg2: 0,
            arg3: 0,
        })
        .unwrap();
    assert!(alpha.processes.source_initialization(1, source).is_none());
    assert!(alpha
        .processes
        .shared_memory_reservation(1, source, 3)
        .is_none());
}

#[test]
fn streamed_source_bad_begin_headers_do_not_reserve_or_initialize_backing() {
    let mut alpha = large_arena();
    let (input, _) = alpha
        .handle_shared_memory_request(owned_request(PAGE_SIZE, 0, 0))
        .unwrap();
    let before = machine(|m| (m.operation, m.live.clone()));
    for (bytes, prefix) in [
        (0, 1),
        (usize::MAX, 1),
        (3 * PAGE_SIZE, 17),
        (PAGE_SIZE, PAGE_SIZE + 1),
    ] {
        assert_eq!(
            alpha.handle_memory_source_request(begin(input, bytes, prefix)),
            Err(CapabilityError::InvalidArgument)
        );
        assert_eq!(machine(|m| (m.operation, m.live.clone())), before);
    }
    // The public entrypoint's existing native-only check also guards streaming.
    alpha.processes.seal_capabilities(1).unwrap();
    assert_eq!(
        alpha.handle_memory_source_request(begin(input, PAGE_SIZE, PAGE_SIZE)),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(machine(|m| (m.operation, m.live.clone())), before);
}

#[test]
fn streamed_begin_initialization_failure_rolls_back_unpublished_source_and_allows_fresh_begin() {
    for failure in 1..=4 {
        let mut alpha = large_arena();
        let (input, _) = alpha
            .handle_shared_memory_request(owned_request(3 * PAGE_SIZE, 0, 0))
            .unwrap();
        let live = machine(|m| m.live.len());
        machine(|m| m.fail_at = Some(m.operation + failure));
        assert!(alpha
            .handle_memory_source_request(begin(input, 5 * PAGE_SIZE, 3 * PAGE_SIZE))
            .is_err());
        machine(|m| m.fail_at = None);
        assert_eq!(machine(|m| m.live.len()), live);
        let (source, _) = alpha
            .handle_memory_source_request(begin(input, 5 * PAGE_SIZE, 3 * PAGE_SIZE))
            .unwrap();
        release(&mut alpha, 1, source, 5).unwrap();
        release(&mut alpha, 1, input, 3).unwrap();
        assert_empty();
    }
}

fn scattered_library_ram() {
    machine(|m| {
        let mut ram = ram_allocator::PhysicalAllocator::new();
        for (first, pages, device) in [
            (0x8000, 4, false), (0x8004, 32, true), (0x9000, 2, false),
            (0x9100, 1, false), (0x9200, 1, false),
        ] {
            ram.add_region(first * PAGE_SIZE, pages * PAGE_SIZE, device, false)
                .unwrap_or_else(|_| panic!("RAM region"));
        }
        assert_eq!(ram.memory_info().free_pages, 8);
        m.ram = Some(ram);
    });
}

fn scattered_free_pages() -> usize {
    machine(|m| m.ram.as_ref().unwrap().memory_info().free_pages)
}

#[test]
fn fragmented_stream_handles_a_split_append_and_preserves_the_snapshot_after_close() {
    let mut a = large_arena();
    let (input, _) = a.handle_shared_memory_request(owned_request(5 * PAGE_SIZE, 0, 0)).unwrap();
    scattered_library_ram();
    let bytes = 7 * PAGE_SIZE + 13;
    let (source, copied) = a.handle_memory_source_request(begin(input, bytes, 3 * PAGE_SIZE)).unwrap();
    assert_eq!(copied, 3 * PAGE_SIZE);
    assert_eq!(scattered_free_pages(), 0);
    assert!(a.check_private_snapshot_source(1, source, PAGE_SIZE).is_err());
    let append = OsRequestEvent {
        identifier: 1, arg0: source, arg1: copied, arg2: input, arg3: bytes - copied,
    };
    assert_eq!(a.handle_memory_source_request(append), Ok((source, bytes)));
    assert!(a.handle_memory_source_request(append).is_err());
    let copies = machine(|m| m.source_copies.clone());
    let mut cursor = 0;
    for (first, pages, address, copied) in copies {
        let local = if cursor < 3 * PAGE_SIZE { cursor } else { cursor - 3 * PAGE_SIZE };
        assert_eq!(address, input + local);
        assert_eq!(copied, (bytes - cursor).min(pages * PAGE_SIZE));
        for offset in 0..pages {
            let va = source + cursor + offset * PAGE_SIZE;
            assert_eq!(a.processes.vm_space(1).unwrap().find_frame(va), Some(pool_frame(first + offset)));
        }
        cursor += copied;
    }
    assert_eq!(cursor, bytes);
    let len = 8 * PAGE_SIZE;
    a.check_private_snapshot_source(1, source, len).unwrap();
    let refs = a.processes.physical_pages_in_range(1, source, source + len);
    assert_eq!(refs.len(), 8);
    let mut physical: Vec<_> = refs.iter().map(|page| page.base_page).collect();
    physical.sort_unstable();
    assert_eq!(physical, [0x8000, 0x8001, 0x8002, 0x8003, 0x9000, 0x9001, 0x9100, 0x9200]);
    for (i, page) in refs.iter().enumerate() {
        let va = source + i * PAGE_SIZE;
        let vm = a.processes.vm_space(1).unwrap();
        assert_eq!(vm.permissions(va), 0);
        assert_eq!(vm.find_frame(va), Some(pool_frame(page.base_page)));
    }
    let e = a.processes.find_entry_by_pid(2).unwrap();
    a.processes.install_process(2, 1, e.root_slot, e.root_node, e.pcb, e.address_space, e.os_port,
        e.os_port_identifier, e.affinity, e.next_frame_slot, e.user_heap_next_va, e.user_heap_limit_va).unwrap();
    a.processes.seal_capabilities(2).unwrap();
    let dst = 0x500000;
    a.map_process_private_snapshot(1, 2, source, dst, len, 5).unwrap();
    release(&mut a, 1, source, 8).unwrap();
    assert_eq!(scattered_free_pages(), 0);
    for (i, page) in refs.iter().enumerate() {
        let va = dst + i * PAGE_SIZE;
        let frame = a.processes.vm_space(2).unwrap().find_frame(va).unwrap();
        assert_eq!(frame, pool_frame(page.base_page));
        arch::address_space::unmap(e.address_space, frame, va).unwrap();
        a.processes.vm_space_mut(2).unwrap().forget_frame(va);
        a.processes.retire_active_physical_allocation(2, va, 1, |p, last| {
            assert!(last);
            a.memory.free_physical(p.base_page * PAGE_SIZE, PAGE_SIZE)
        }).unwrap();
    }
    assert_eq!(scattered_free_pages(), 8);
    machine(|m| m.ram = None);
    release(&mut a, 1, input, 5).unwrap();
    assert_empty();
}

#[test]
fn fragmented_stream_does_not_leak_or_publish_on_exhaustion_or_cancel() {
    let mut a = large_arena();
    let (input, _) = a.handle_shared_memory_request(owned_request(PAGE_SIZE, 0, 0)).unwrap();
    scattered_library_ram();
    for _ in 0..3 {
        assert!(a.handle_memory_source_request(begin(input, 9 * PAGE_SIZE, PAGE_SIZE)).is_err());
        assert_eq!(scattered_free_pages(), 8);
        let (source, _) = a.handle_memory_source_request(begin(input, 8 * PAGE_SIZE, PAGE_SIZE)).unwrap();
        assert_eq!(scattered_free_pages(), 0);
        assert!(a.check_private_snapshot_source(1, source, PAGE_SIZE).is_err());
        release(&mut a, 1, source, 8).unwrap();
        assert_eq!(scattered_free_pages(), 8);
    }
    machine(|m| m.ram = None);
    release(&mut a, 1, input, 1).unwrap();
    assert_empty();
}

#[test]
fn fragmented_stream_closes_on_each_failure_inside_a_multi_run_write() {
    // Allocation + eight Frame conversions + four initializer calls.
    for failure in 1..=13 {
        let mut a = large_arena();
        let (input, _) = a.handle_shared_memory_request(owned_request(8 * PAGE_SIZE, 0, 0)).unwrap();
        scattered_library_ram();
        let req = begin(input, 8 * PAGE_SIZE, 8 * PAGE_SIZE);
        machine(|m| m.fail_at = Some(m.operation + failure));
        assert!(a.handle_memory_source_request(req).is_err());
        assert_eq!(scattered_free_pages(), 8);
        machine(|m| m.fail_at = None);
        let (base, n) = a.handle_memory_source_request(begin(input, 8 * PAGE_SIZE, PAGE_SIZE)).unwrap();
        let append = OsRequestEvent {
            identifier: 1, arg0: base, arg1: n, arg2: input, arg3: 7 * PAGE_SIZE,
        };
        // Includes failures after several runs have been written.
        machine(|m| m.fail_at = Some(m.operation + failure.min(11)));
        assert!(a.handle_memory_source_request(append).is_err());
        machine(|m| m.fail_at = None);
        assert_eq!(a.handle_memory_source_request(append), Err(CapabilityError::IllegalOperation));
        assert!(a.check_private_snapshot_source(1, base, PAGE_SIZE).is_err());
        release(&mut a, 1, base, 8).unwrap();
        assert_eq!(scattered_free_pages(), 8);
        machine(|m| m.ram = None);
        release(&mut a, 1, input, 8).unwrap();
        assert_empty();
    }
}
