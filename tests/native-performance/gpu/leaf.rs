//! Walk the DMA tables independently of the driver's occupancy metadata.
use super::*;
use crate::softpin::{GpuBuffer, Object, Submission, ADDRESS_48, PINNED};
use nanami_uapi::intel_graphics::{Generation::*, Platform::*};
use ppgtt::PageTables;

const PAGES: Word = 512;
const REGION: Word = PAGES * PAGE;
const BASE: Word = 3 * REGION;

fn check(hw: &Hardware, vm: &PageTables, at: Word, pages: Word, local: Option<Word>) {
    let hw = hw.0.borrow();
    for i in 0..pages {
        assert_eq!(
            hw.walk(vm.root(), at + i * PAGE + 37),
            local.map(|start| start + i * PAGE + 37),
            "page {i} at {at:#x}"
        );
    }
}

#[test]
fn webkit_buffer_across_a_physical_buddy_boundary_binds_and_retires() {
    let hw = reset();
    let physical = (1 << 26) - PAGE;
    hw.0.borrow_mut().next_physical = physical;
    let bytes = 10_460 * PAGE;
    let buffer = GpuBuffer::allocate(bytes).unwrap();
    assert_eq!(hw.0.borrow().local(physical), buffer.local());

    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let start = (1 << 30) - PAGE;
    let objects = [Object {
        buffer: &buffer,
        offset: start,
        flags: PINNED | ADDRESS_48,
    }];
    let work = Submission::bind(&mut vm, &objects, 0, 8).unwrap();
    check(&hw, &vm, start, bytes / PAGE, Some(buffer.local()));
    assert_eq!(
        hw.0.borrow().ppgtt(vm.root(), start + bytes - 1),
        buffer.local() + bytes - 1
    );
    check(&hw, &vm, start - PAGE, 1, None);
    check(&hw, &vm, start + bytes, 1, None);
    work.retire(&mut vm).unwrap();
    check(&hw, &vm, start, bytes / PAGE, None);
    assert!(vm.vacant());
}

#[test]
fn render_holes_always_resolve_to_private_read_only_zeroes() {
    let hardware = reset();
    let (physical, data) = request_dma(2 * REGION).unwrap();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let mut other = vm.sibling().unwrap();
    let blit = PageTables::new(8).unwrap();
    let lookup = |table: &PageTables, at| hardware.0.borrow().translation(table.root(), at);
    let zero = |table: &PageTables| {
        let (page, writable) = lookup(table, 0).expect("missing scratch hierarchy");
        assert!(!writable);
        assert_eq!(page % PAGE, 0);
        assert!(!(data..data + 2 * REGION).contains(&page));
        // The DMA model owns this page and never writes a read-only PTE.
        let bytes = unsafe { std::slice::from_raw_parts(page as *const u8, PAGE) };
        assert!(bytes.iter().all(|&byte| byte == 0));
        page
    };
    let scratch = zero(&vm);
    let sibling = zero(&other);
    assert_ne!(scratch, sibling);

    // Sparse ANV-style heaps, a high batch BO and boundary crossings.
    let high = (1usize << 48) - 4 * PAGE;
    for (start, size) in [
        (PAGE, PAGE),
        (REGION, REGION),
        ((1 << 30) - PAGE, REGION + 2 * PAGE),
        ((1 << 39) - PAGE, 2 * PAGE),
        (high, 2 * PAGE),
    ] {
        for at in [0, start - 1, start, start + size - 1, start + size, (1 << 48) - 1] {
            assert_eq!(lookup(&vm, at), Some((scratch + at % PAGE, false)));
            assert_eq!(lookup(&other, at), Some((sibling + at % PAGE, false)));
            assert_eq!(lookup(&blit, at), None);
        }
        vm.map(start, physical, size).unwrap();
        assert_eq!(lookup(&vm, start), Some((data, true)));
        assert_eq!(lookup(&vm, start + size - 1), Some((data + size - 1, true)));
        assert_eq!(lookup(&vm, start - 1), Some((scratch + PAGE - 1, false)));
        assert_eq!(lookup(&vm, start + size), Some((scratch, false)));
        assert_eq!(lookup(&other, start), Some((sibling, false)));
        other.map(start, physical, PAGE).unwrap();
        vm.unmap(start, size);
        assert_eq!(lookup(&other, start), Some((data, true)));
        other.unmap(start, PAGE);
        for i in 0..size / PAGE {
            assert_eq!(lookup(&vm, start + i * PAGE), Some((scratch, false)));
        }
        assert!(vm.vacant() && other.vacant());
    }
    assert_eq!(zero(&vm), scratch);
    assert_eq!(zero(&other), sibling);
}

#[test]
fn fault_status_distinguishes_global_unbound_and_bound_high_pages() {
    use execlist::{fault_space, FaultSpace::*};
    let _hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let (physical, _) = request_dma(REGION).unwrap();
    let high = (1usize << 48) - REGION;
    vm.map(high, physical, REGION).unwrap();
    assert_eq!(fault_space(&vm, u32::MAX, 0xf), Buffer);
    assert_eq!(fault_space(&vm, u32::MAX, 0xe), Unbound);
    assert_eq!(fault_space(&vm, u32::MAX, 0x1f), Global);
    assert_eq!(fault_space(&vm, u32::MAX, u32::MAX), Unreadable);
    vm.unmap(high, REGION);
    assert_eq!(fault_space(&vm, u32::MAX, 0xf), Unbound);
}

#[test]
fn only_render_reconnects_a_whole_retired_leaf_and_keeps_it_private() {
    let hw = reset();
    let (physical, local) = request_dma(REGION).unwrap();
    for platform in [Broadwell, Gen9(Skylake), Gen9(KabyLake), Gen9(CoffeeLake)] {
        let mut vm = PageTables::for_render(8, platform).unwrap();
        let mut other = vm.sibling().unwrap();
        let (different, addr) = request_dma(REGION).unwrap();
        vm.map(BASE, physical, REGION).unwrap();
        vm.unmap(BASE, REGION);
        assert!(vm.vacant());
        check(&hw, &vm, BASE, PAGES, None);
        other.map(BASE, different, REGION).unwrap();
        let barriers = hw.0.borrow().table_barriers;
        hw.0.borrow_mut().flushes.clear();
        vm.map(BASE, physical, REGION).unwrap();
        assert!(!vm.vacant());
        check(&hw, &vm, BASE, PAGES, Some(local));
        vm.unmap(BASE, REGION);
        check(&hw, &vm, BASE, PAGES, None);
        check(&hw, &other, BASE, PAGES, Some(addr));
        let model = hw.0.borrow();
        assert_eq!(model.table_barriers - barriers, 2);
        let [(map, 8), (unmap, 8)] = model.flushes[..] else {
            panic!("expected just two directory writes");
        };
        assert_eq!(map, unmap);
    }
    let mut vm = PageTables::new(8).unwrap();
    vm.map(BASE, physical, REGION).unwrap();
    vm.unmap(BASE, REGION);
    hw.0.borrow_mut().flushes.clear();
    vm.map(BASE, physical, REGION).unwrap();
    vm.unmap(BASE, REGION);
    assert!(matches!(hw.0.borrow().flushes[..], [(_, PAGE), (_, PAGE)]));
    check(&hw, &vm, BASE, PAGES, None);
}

#[test]
fn changed_span_or_backing_exposes_only_the_current_extent() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let (a, first) = request_dma(REGION).unwrap();
    let (b, second) = request_dma(REGION).unwrap();
    for (start, count, phys, local) in [
        (0, PAGES, a, first),
        (0, PAGES, b, second),
        (64, 264, b, second),
        (1, 264, b, second),
        (304, 208, a, first),
        (27, 1, a, first),
        (0, PAGES, a, first),
    ] {
        let addr = BASE + start * PAGE;
        vm.map(addr, phys, count * PAGE).unwrap();
        check(&hw, &vm, BASE, start, None);
        check(&hw, &vm, addr, count, Some(local));
        check(&hw, &vm, addr + count * PAGE, PAGES - start - count, None);
        vm.unmap(addr, count * PAGE);
        check(&hw, &vm, BASE, PAGES, None);
        assert!(vm.vacant());
        assert!(vm.map(addr, phys + 4, count * PAGE).is_err());
        assert!(vm.map(addr, 1 << 39, count * PAGE).is_err());
        check(&hw, &vm, BASE, PAGES, None);
    }
}

#[test]
fn partial_unmaps_and_neighbors_do_not_detach_live_translations() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(KabyLake)).unwrap();
    let (a, first) = request_dma(REGION).unwrap();
    let (b, second) = request_dma(REGION).unwrap();
    vm.map(BASE, a, REGION).unwrap();
    vm.unmap(BASE, REGION);
    vm.map(BASE, a, REGION).unwrap();
    let hole = BASE + 127 * PAGE;
    vm.unmap(hole, 259 * PAGE);
    check(&hw, &vm, BASE, 127, Some(first));
    check(&hw, &vm, hole, 259, None);
    check(&hw, &vm, hole + 259 * PAGE, 126, Some(first + 386 * PAGE));
    vm.map(hole, b, 259 * PAGE).unwrap();
    vm.unmap(BASE, 127 * PAGE);
    vm.unmap(BASE + 386 * PAGE, 126 * PAGE);
    check(&hw, &vm, hole, 259, Some(second));
    vm.unmap(hole, 259 * PAGE);
    vm.map(BASE, a, REGION / 2).unwrap();
    vm.map(BASE + REGION / 2, b, REGION / 2).unwrap();
    vm.unmap(BASE, REGION / 2);
    check(&hw, &vm, BASE, PAGES / 2, None);
    check(&hw, &vm, BASE + REGION / 2, PAGES / 2, Some(second));
    vm.unmap(BASE + REGION / 2, REGION / 2);
    vm.map(BASE, a, REGION).unwrap();
    check(&hw, &vm, BASE, PAGES, Some(first));
}

#[test]
fn recycling_across_directory_levels_returns_a_clean_page_without_growing_dma() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Broadwell).unwrap();
    let (a, _) = request_dma(REGION).unwrap();
    let (b, local) = request_dma(PAGE).unwrap();
    vm.map(BASE, a, REGION).unwrap();
    vm.unmap(BASE, REGION);
    let blocks = hw.0.borrow().memory.len();
    for span in [1 << 21, 1 << 30, 1 << 39, (1usize << 48) - REGION - BASE] {
        let addr = BASE + span;
        vm.map(addr, b, PAGE).unwrap();
        check(&hw, &vm, addr, 1, Some(local));
        check(&hw, &vm, addr + PAGE, PAGES - 1, None);
        check(&hw, &vm, BASE, PAGES, None);
        vm.unmap(addr, PAGE);
        vm.map(BASE, a, REGION).unwrap();
        vm.unmap(BASE, REGION);
        check(&hw, &vm, addr, PAGES, None);
        assert_eq!(blocks, hw.0.borrow().memory.len());
    }
}

#[test]
fn a_late_conflict_rolls_back_a_reconnected_directory_link() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(Skylake)).unwrap();
    let (a, local) = request_dma(PAGE).unwrap();
    let batch = GpuBuffer::allocate(REGION).unwrap();
    let tail = GpuBuffer::allocate(PAGE).unwrap();
    let flags = PINNED | ADDRESS_48;
    let objects = [
        Object {
            buffer: &batch,
            offset: BASE,
            flags,
        },
        Object {
            buffer: &tail,
            offset: BASE + REGION,
            flags,
        },
    ];
    Submission::bind(&mut vm, &objects, 0, 8)
        .unwrap()
        .retire(&mut vm)
        .unwrap();
    vm.map(BASE + REGION, a, PAGE).unwrap();
    let barriers = hw.0.borrow().table_barriers;
    assert!(matches!(
        Submission::bind(&mut vm, &objects, 0, 8),
        Err(RequestError::Protocol)
    ));
    assert_eq!(hw.0.borrow().table_barriers - barriers, 1);
    check(&hw, &vm, BASE, PAGES, None);
    check(&hw, &vm, BASE + REGION, 1, Some(local));
    vm.unmap(BASE + REGION, PAGE);
    let work = Submission::bind(&mut vm, &objects, 0, 8).unwrap();
    check(&hw, &vm, BASE, PAGES, Some(batch.local()));
    work.retire(&mut vm).unwrap();
    assert!(vm.vacant());
}

#[test]
fn paired_render_runs_reconnect_together_and_stay_detached_on_partial_rebind() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let (a, first) = request_dma(REGION).unwrap();
    let (b, second) = request_dma(REGION).unwrap();
    let head = BASE + 8 * PAGE;
    let tail = BASE + 336 * PAGE;
    let large = 320 * PAGE;
    let small = 160 * PAGE;
    for n in 0..3 {
        hw.0.borrow_mut().flushes.clear();
        {
            let mut edit = vm.edit();
            edit.map(head, a, large).unwrap();
            edit.map(tail, b, small).unwrap();
        }
        check(&hw, &vm, head, 320, Some(first));
        check(&hw, &vm, head + large, 8, None);
        check(&hw, &vm, tail, 160, Some(second));
        {
            let mut edit = vm.edit();
            edit.unmap(tail, small);
            edit.unmap(head, large);
        }
        assert!(vm.vacant());
        check(&hw, &vm, BASE, PAGES, None);
        if n > 0 {
            // Only the parent link should change for this complete pair.
            assert!(matches!(hw.0.borrow().flushes[..], [(_, 8), (_, 8)]));
        }
    }

    // Returning early from an edit must not publish the second span.
    {
        let mut edit = vm.edit();
        edit.map(head, a, large).unwrap();
        assert!(matches!(
            edit.map(head, b, PAGE),
            Err(RequestError::Protocol)
        ));
    }
    check(&hw, &vm, head, 320, Some(first));
    check(&hw, &vm, tail, 160, None);
    vm.map(tail, b, small).unwrap();
    vm.unmap(tail, small);
    check(&hw, &vm, head, 320, Some(first));
    check(&hw, &vm, tail, 160, None);
    vm.unmap(head, large);
    assert!(vm.vacant());
}

#[test]
fn replacement_render_runs_flush_only_new_or_vacated_pages() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let (a, first) = request_dma(REGION).unwrap();
    let (b, second) = request_dma(REGION).unwrap();
    let (c, third) = request_dma(REGION).unwrap();
    let tail = BASE + 336 * PAGE;
    let retire = |vm: &mut PageTables, at, bytes| {
        let mut edit = vm.edit();
        edit.unmap(tail, 160 * PAGE);
        edit.unmap(at, bytes);
    };
    let seed = |vm: &mut PageTables| {
        let mut edit = vm.edit();
        edit.map(BASE + 8 * PAGE, a, 320 * PAGE).unwrap();
        edit.map(tail, b, 160 * PAGE).unwrap();
    };
    for (start, pages) in [(8, 320), (24, 256), (0, 336), (0, 240), (48, 288)] {
        seed(&mut vm);
        retire(&mut vm, BASE + 8 * PAGE, 320 * PAGE);
        hw.0.borrow_mut().flushes.clear();
        let at = BASE + start * PAGE;
        {
            let mut edit = vm.edit();
            edit.map(at, c, pages * PAGE).unwrap();
            edit.map(tail, b, 160 * PAGE).unwrap();
        }
        check(&hw, &vm, BASE, start, None);
        check(&hw, &vm, at, pages, Some(third));
        check(&hw, &vm, at + pages * PAGE, 336 - start - pages, None);
        check(&hw, &vm, tail, 160, Some(second));
        let touched = (start + pages).max(328) - start.min(8);
        let flushed: usize = hw.0.borrow().flushes.iter().map(|&(_, bytes)| bytes).sum();
        // One directory entry plus each PTE in the union. The stable
        // neighbor should need no new writes or cache maintenance.
        assert!(flushed <= (1 + touched) * 8, "pages={pages} flushed={flushed}");
        retire(&mut vm, at, pages * PAGE);
        assert!(vm.vacant());
        check(&hw, &vm, BASE, PAGES, None);
    }
    // Only the changed range is bound if a later mapping fails.
    {
        let mut edit = vm.edit();
        edit.map(BASE, a, 256 * PAGE).unwrap();
        assert!(edit.map(BASE, c, PAGE).is_err());
    }
    check(&hw, &vm, BASE, 256, Some(first));
    check(&hw, &vm, BASE + 256 * PAGE, PAGES - 256, None);
}

#[test]
fn replacement_render_run_covering_both_old_spans_never_republishes_their_edges() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let (a, _) = request_dma(REGION).unwrap();
    let (b, _) = request_dma(REGION).unwrap();
    let (c, third) = request_dma(REGION).unwrap();
    {
        let mut edit = vm.edit();
        edit.map(BASE, a, 304 * PAGE).unwrap();
        edit.map(BASE + 320 * PAGE, b, 192 * PAGE).unwrap();
    }
    {
        let mut edit = vm.edit();
        edit.unmap(BASE + 320 * PAGE, 192 * PAGE);
        edit.unmap(BASE, 304 * PAGE);
    }
    hw.0.borrow_mut().flushes.clear();
    vm.map(BASE + 32 * PAGE, c, 448 * PAGE).unwrap();
    check(&hw, &vm, BASE, 32, None);
    check(&hw, &vm, BASE + 32 * PAGE, 448, Some(third));
    check(&hw, &vm, BASE + 480 * PAGE, 32, None);
    let flushed: usize = hw.0.borrow().flushes.iter().map(|&(_, bytes)| bytes).sum();
    assert!(flushed <= PAGE + 8, "flushed={flushed}");
    vm.unmap(BASE, REGION);
    assert!(vm.vacant());
    check(&hw, &vm, BASE, PAGES, None);
}

#[test]
fn paired_render_edit_replaces_changed_pages_and_never_links_an_old_neighbor() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let (a, first) = request_dma(REGION).unwrap();
    let (b, second) = request_dma(REGION).unwrap();
    let (c, third) = request_dma(REGION).unwrap();
    let low = BASE + 32 * PAGE;
    let high = BASE + 192 * PAGE;
    let bind = |vm: &mut PageTables| {
        let mut edit = vm.edit();
        edit.map(high, a, 300 * PAGE).unwrap();
        edit.map(low, b, 128 * PAGE).unwrap();
    };
    let retire = |vm: &mut PageTables| {
        let mut edit = vm.edit();
        edit.unmap(low, 128 * PAGE);
        edit.unmap(high, 300 * PAGE);
    };
    let hole = hw.0.borrow().translation(vm.root(), BASE);
    assert!(!hole.unwrap().1);
    for (gpu, dma, local, pages) in [
        (low, c, third, 128),
        (low, b, second, 96),
        (BASE, b, second, 128),
        (BASE, c, third, 180),
    ] {
        bind(&mut vm);
        retire(&mut vm);
        {
            let mut edit = vm.edit();
            edit.map(high, a, 300 * PAGE).unwrap();
            edit.map(gpu, dma, pages * PAGE).unwrap();
        }
        check(&hw, &vm, high, 300, Some(first));
        for n in 0..192 {
            let at = BASE + n * PAGE;
            let expected = if (gpu..gpu + pages * PAGE).contains(&at) {
                Some((local + (at - gpu), true))
            } else {
                hole
            };
            assert_eq!(hw.0.borrow().translation(vm.root(), at), expected);
        }
        // Partial unbind of either span, leaving the other live.
        vm.unmap(high + PAGE, 299 * PAGE);
        check(&hw, &vm, gpu, pages, Some(local));
        check(&hw, &vm, high, 1, Some(first));
        check(&hw, &vm, high + PAGE, 299, None);
        vm.unmap(BASE, REGION);
        assert!(vm.vacant());
    }
    bind(&mut vm);
    retire(&mut vm);
    // Abort after reconnecting just the first span. The old low mapping
    // must not survive the rollback or the next single, different bind.
    {
        let mut edit = vm.edit();
        edit.map(high, a, 300 * PAGE).unwrap();
        edit.unmap(high, 300 * PAGE);
    }
    vm.map(high, c, PAGE).unwrap();
    check(&hw, &vm, high, 1, Some(third));
    check(&hw, &vm, high + PAGE, 319, None);
    check(&hw, &vm, BASE, 192, None);
}

#[test]
fn retiring_paired_leaves_together_preserves_other_spans_and_clears_recycled_tables() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Broadwell).unwrap();
    let (a, local) = request_dma(REGION).unwrap();
    let (b, other) = request_dma(REGION).unwrap();
    let mid = BASE + REGION / 2;
    let next = BASE + REGION;
    let pair = |vm: &mut PageTables| {
        let mut edit = vm.edit();
        edit.map(BASE, a, REGION / 2).unwrap();
        edit.map(next, b, REGION / 2).unwrap();
        edit.map(mid, b, REGION / 4).unwrap();
        edit.map(mid + REGION, a, REGION / 4).unwrap();
    };
    let retire = |vm: &mut PageTables| {
        let mut edit = vm.edit();
        edit.unmap(mid, REGION / 4);
        edit.unmap(mid + REGION, REGION / 4);
        edit.unmap(next, REGION / 2);
        edit.unmap(BASE, REGION / 2);
    };
    pair(&mut vm);
    // A third mapping survives one of the two staged unmaps.
    vm.map(next - PAGE, a, PAGE).unwrap();
    retire(&mut vm);
    check(&hw, &vm, next - PAGE, 1, Some(local));
    check(&hw, &vm, BASE, PAGES - 1, None);
    check(&hw, &vm, next, PAGES, None);
    vm.unmap(next - PAGE, PAGE);
    pair(&mut vm);
    check(&hw, &vm, mid, PAGES / 4, Some(other));
    check(&hw, &vm, mid + REGION, PAGES / 4, Some(local));
    retire(&mut vm);
    assert!(vm.vacant());
    let far = BASE + (1 << 39);
    vm.map(far, b, PAGE).unwrap();
    check(&hw, &vm, far, 1, Some(other));
    check(&hw, &vm, far + PAGE, PAGES - 1, None);
    check(&hw, &vm, BASE, 2 * PAGES, None);
}

#[test]
fn mixed_edits_match_an_independent_page_map_across_leaf_boundaries() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let banks = [
        request_dma(2 * REGION).unwrap(),
        request_dma(2 * REGION).unwrap(),
    ];
    let mut pages = [None; 2 * PAGES];
    let zero = hw.0.borrow().translation(vm.root(), 0).expect("scratch PTE");
    assert!(!zero.1);
    let mut seed = 0x88873114u32;
    let mut sample = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as usize
    };
    for attempt in 0..2048 {
        let mut start = sample() % pages.len();
        let mut len = 1 + sample() % (pages.len() - start);
        if attempt % 16 == 0 {
            start = 0;
            len = pages.len();
        }
        let span = &mut pages[start..start + len];
        let addr = BASE + start * PAGE;
        if attempt % 16 == 0 || sample() % 3 == 0 {
            vm.unmap(addr, len * PAGE);
            span.fill(None);
        } else {
            let (physical, local) = banks[sample() % banks.len()];
            let result = vm.map(addr, physical, len * PAGE);
            if span.iter().any(Option::is_some) {
                assert_eq!(result, Err(RequestError::Protocol));
            } else {
                result.unwrap();
                for (i, page) in span.iter_mut().enumerate() {
                    *page = Some(local + i * PAGE);
                }
            }
        }
        let model = hw.0.borrow();
        for (i, page) in pages.iter().enumerate() {
            assert_eq!(
                model.translation(vm.root(), BASE + i * PAGE),
                Some(page.map_or(zero, |data| (data, true))),
                "edit {attempt} page {i}"
            );
        }
        assert_eq!(vm.vacant(), pages.iter().all(Option::is_none));
    }
}

#[test]
fn sparse_edits_check_the_whole_span_after_inserting_and_recycling_leaves() {
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let (physical, local) = request_dma(3 * REGION).unwrap();
    let far = (1 << 39) + BASE;
    let end = BASE + 2 * REGION;
    {
        let mut edit = vm.edit();
        edit.map(far, physical, PAGE).unwrap();
        edit.map(end, physical + PAGE, PAGE).unwrap();
        edit.map(BASE, physical + 2 * PAGE, PAGE).unwrap();
        // The middle leaf doesn't exist. An overlap in the last leaf
        // must still reject the entire request before mapping its prefix.
        assert!(edit.map(BASE + PAGE, physical, 2 * REGION).is_err());
        edit.map(BASE + PAGE, physical, PAGE).unwrap();
        edit.unmap(BASE, 2 * REGION);
        edit.map(far + REGION, physical + 3 * PAGE, PAGE).unwrap();
        // Populating the far leaf can recycle BASE and shift both
        // remaining indices. Now insert both missing leaves below them.
        edit.map(BASE, physical, 2 * REGION).unwrap();
        assert!(edit.map(far, physical, PAGE).is_err());
        assert!(edit.map(end, physical, PAGE).is_err());
    }
    check(&hw, &vm, BASE, 2 * PAGES, Some(local));
    check(&hw, &vm, end, 1, Some(local + PAGE));
    check(&hw, &vm, far, 1, Some(local));
    check(&hw, &vm, far + REGION, 1, Some(local + 3 * PAGE));
    {
        let mut edit = vm.edit();
        edit.unmap(far + REGION, PAGE);
        edit.unmap(BASE + REGION, 2 * REGION);
        edit.unmap(far, PAGE);
        edit.unmap(0, BASE + REGION);
    }
    assert!(vm.vacant());
    check(&hw, &vm, BASE, 2 * PAGES + 1, None);
    check(&hw, &vm, far, PAGES + 1, None);
}

#[test]
fn neighboring_render_links_flush_each_parent_line_once_per_edit() {
    // Three entries before the 1 GiB boundary and eight after it.
    // Exercise the ascending bind and reverse retirement orders used
    // by softpin, with two physical page directories.
    let hw = reset();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let base = (512 - 3) * REGION;
    let (physical, local) = request_dma(11 * REGION).unwrap();
    vm.map(base, physical, 11 * REGION).unwrap();
    vm.unmap(base, 11 * REGION);
    let barriers = hw.0.borrow().table_barriers;
    hw.0.borrow_mut().flushes.clear();
    {
        let mut edit = vm.edit();
        for i in 0..11 {
            edit.map(base + i * REGION, physical + i * REGION, REGION)
                .unwrap();
        }
        assert!(edit.map(base, physical, PAGE).is_err());
    }
    check(&hw, &vm, base, 11 * PAGES, Some(local));
    {
        let mut edit = vm.edit();
        for i in (0..11).rev() {
            edit.unmap(base + i * REGION, REGION);
        }
    }
    check(&hw, &vm, base, 11 * PAGES, None);
    assert!(vm.vacant());
    let model = hw.0.borrow();
    assert_eq!(model.table_barriers - barriers, 2);
    let lines: Vec<_> = model
        .flushes
        .iter()
        .map(|&(address, _)| address / 64)
        .collect();
    assert_eq!(lines.len(), 4);
    assert_ne!(lines[0], lines[1]);
    assert_eq!(lines[0], lines[3]);
    assert_eq!(lines[1], lines[2]);
}

/// Measure a stable render working set using the host's real x86 cache
/// maintenance instructions. The page tables are ordinary test allocations.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "run optimized on an otherwise idle x86-64 host"]
fn render_directory_benchmark() {
    use std::time::Instant;

    reset();
    cache::HOST_FLUSH.set(true);
    host_cache::initialize();
    let mut vm = PageTables::for_render(8, Gen9(CoffeeLake)).unwrap();
    let base = 0x0005_4000_0000;
    for pages in [2025, 10460, 13696, 16384] {
        let bytes = pages * PAGE;
        let mut samples = [0u128; 101];
        // Populate all levels before timing repeated bind/retire pairs.
        vm.map(base, 0x4000_0000, bytes).unwrap();
        vm.unmap(base, bytes);
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..64 {
                vm.map(base, 0x4000_0000, bytes).unwrap();
                vm.unmap(base, bytes);
            }
            *sample = start.elapsed().as_nanos() / 64;
        }
        samples.sort_unstable();
        std::println!("render {pages} pages bind+unbind median={} ns", samples[50]);
    }
    cache::HOST_FLUSH.set(false);
}
