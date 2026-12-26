//! Exercise the production display adapter, allocation, plane latch and
//! teardown against the same register model as legacy scanout.
use super::*;
use transaction::*;

fn plane(display: &mut hardware::Scanout, id: Word, color: u8) -> Buffer {
    let layout = Layout::new(WIDTH, HEIGHT, STRIDE).unwrap();
    let allocation = display.allocate_scanout(42, layout).unwrap();
    unsafe { core::ptr::write_bytes(allocation.peer as *mut u8, color, layout.bytes) };
    Buffer {
        owner: 42,
        id,
        layout,
        allocation,
    }
}

#[test]
fn service_pins_the_live_ggtt_range_and_latches_without_copying() {
    reset();
    let mut display = scanout();
    assert_eq!(display.accelerated(), 0);
    let mut shared = Shared { owner: 0 };
    let mut gpu = adapter::Adapter {
        display: &mut display,
        shared: &mut shared,
    };
    let mut service = gpu_provider::Service::default();
    let info = gpu.display().unwrap();
    assert_ne!(info.info.features & DIRECT_SCANOUT, 0);
    let mut call = |code, args| service.request(42, code, args, &mut gpu);
    let create = [
        WIDTH | (HEIGHT << 32),
        STRIDE,
        nanami_uapi::gpu::FORMAT_XRGB8888,
        0,
    ];
    let mut bad = create;
    bad[0] -= 1;
    assert!(call(CREATE_SCANOUT, bad).is_err());
    let (a, ap) = call(CREATE_SCANOUT, create).unwrap();
    let (b, bp) = call(CREATE_SCANOUT, create).unwrap();
    let import = |id| [id, XRGB8888 as Word, LINEAR as Word, 0];
    let first = call(IMPORT_IMAGE, import(a)).unwrap().0;
    let second = call(IMPORT_IMAGE, import(b)).unwrap().0;
    let image = |id| [id, 0, 0, 0];
    let private = MODEL.with_borrow(|m| m.dma.clone());
    unsafe { core::ptr::write_bytes(ap as *mut u8, 0x23, FRAME_BYTES) };
    unsafe { core::ptr::write_bytes(bp as *mut u8, 0x67, FRAME_BYTES) };
    assert_eq!(call(TEST_SCANOUT, image(first)), Ok((0, 0)));
    MODEL.with_borrow(|m| assert_eq!(m.mmio[SURFACE / 4], 0));
    assert_eq!(call(SCANOUT, image(first)), Ok((1, 0)));
    call(nanami_uapi::gpu::DESTROY, image(a)).unwrap();
    let old = MODEL.with_borrow(|m| {
        let index = m.mmio[LIVE / 4] as Word / FRAME_BYTES;
        assert_eq!(m.table[index], (DMA_BASE + FRAME_BYTES * 2) as u64 | 1);
        assert_eq!(m.dma, private);
        assert_eq!(m.flushed.last(), Some(&(ap, STRIDE * HEIGHT)));
        index
    });
    assert_eq!(call(SCANOUT, image(second)), Ok((2, 1)));
    call(RELEASE_IMAGE, image(first)).unwrap();
    MODEL.with_borrow(|m| {
        let index = m.mmio[LIVE / 4] as Word / FRAME_BYTES;
        assert_ne!(index, old);
        assert_eq!(m.table[old] & 1, 0);
        assert_eq!(m.table[index], (DMA_BASE + FRAME_BYTES * 3) as u64 | 1);
        assert_eq!(m.dma, private);
        assert!(m.planes[0].is_none());
        assert!(m.planes[1].is_some());
    });
    call(RELEASE_IMAGE, image(second)).unwrap();
    call(nanami_uapi::gpu::DESTROY, image(b)).unwrap();
    assert_eq!(shared.owner, 42);
    MODEL.with_borrow(|m| {
        assert!(m.planes.iter().all(Option::is_none));
        let offset = m.mmio[LIVE / 4] as Word / FRAME_BYTES;
        assert!([DMA_BASE, DMA_BASE + FRAME_BYTES].contains(&((m.table[offset] as Word) & !4095)));
    });
    let mut visible = vec![0x67u8; STRIDE * HEIGHT];
    for row in visible.chunks_exact_mut(STRIDE) {
        row[WIDTH * 4..].fill(0x35);
    }
    let mut copied = vec![0; STRIDE * HEIGHT];
    display.copy_current(copied.as_mut_ptr() as Word).unwrap();
    assert_eq!(copied, visible);
    visible[..4].fill(0x3a);
    display
        .present(visible.as_ptr() as Word, rect(0, 0))
        .unwrap();
    display.copy_current(copied.as_mut_ptr() as Word).unwrap();
    assert_eq!(copied, visible);
}

#[test]
fn missing_surflive_keeps_both_possible_scanout_readers_pinned() {
    reset();
    let mut display = scanout();
    let a = plane(&mut display, 1, 0x10);
    let b = plane(&mut display, 2, 0x42);
    display.scanout(a, &[]).unwrap();
    assert!(display.scanout(a, &[]).is_err());
    MODEL.with_borrow_mut(|m| m.latch = false);
    assert_eq!(display.scanout(b, &[]), Err(RequestError::Transport));
    assert!(!display.direct_available());
    for candidate in [a, b] {
        assert_eq!(
            display.release_surface(candidate),
            Err(RequestError::Transport)
        );
        MODEL.with_borrow(|m| assert_eq!(m.table[candidate.allocation.gpu / FRAME_BYTES] & 1, 1));
    }
    MODEL.with_borrow(|m| {
        assert_eq!(m.mmio[LIVE / 4] as Word, a.allocation.gpu);
        assert_eq!(m.mmio[SURFACE / 4] as Word, b.allocation.gpu);
        assert_eq!(m.planes.iter().flatten().count(), 2);
    });
}

#[test]
fn direct_requires_a_real_gpu_address_and_matching_layout() {
    reset();
    let mut display = scanout();
    let mut pixels = vec![0; STRIDE * HEIGHT];
    let ram = cpu_surface(&mut pixels);
    assert_eq!(display.check_scanout(ram), Err(RequestError::Unsupported));
    let good = plane(&mut display, 1, 0x72);
    for address in [1, 1usize << 32, usize::MAX - 4095] {
        let mut bad = good;
        bad.allocation.gpu = address;
        assert!(display.scanout(bad, &[]).is_err());
    }
    let mut bad = good;
    bad.layout.width -= 1;
    assert!(display.scanout(bad, &[]).is_err());
    MODEL.with_borrow(|m| assert_eq!(m.mmio[SURFACE / 4], 0));
    let small = Rect {
        x: 2,
        y: 1,
        width: 3,
        height: 2,
    };
    let invalid = Rect {
        x: WIDTH - 1,
        ..small
    };
    MODEL.with_borrow_mut(|m| m.flushed.clear());
    assert_eq!(
        display.scanout(good, &[small, invalid]),
        Err(RequestError::InvalidArgument)
    );
    MODEL.with_borrow(|m| assert!(m.flushed.is_empty()));
    display.scanout(good, &[small]).unwrap();
    MODEL.with_borrow(|m| {
        assert_eq!(
            m.flushed,
            [
                (good.allocation.local + STRIDE + 8, 12),
                (good.allocation.local + 2 * STRIDE + 8, 12)
            ]
        )
    });
    display.detach_scanout(good).unwrap();
    display.release_surface(good).unwrap();
}

#[test]
fn physical_counter_does_not_require_a_flip_or_a_lease() {
    reset();
    let mut display = scanout();
    let mut shared = Shared { owner: 9 };
    let mut gpu = adapter::Adapter {
        display: &mut display,
        shared: &mut shared,
    };
    let mut service = gpu_provider::Service::default();
    assert_ne!(gpu.display().unwrap().info.features & VBLANK, 0);
    let mut sample = |args| service.request(42, WAIT_VBLANK, args, &mut gpu);
    assert!(sample([0; 4]).is_err());
    assert!(sample([VERSION, 1, 0, 0]).is_err());
    for frame in [u32::MAX, 0, 0, 5] {
        MODEL.with_borrow_mut(|m| m.mmio[FRAME / 4] = frame);
        assert_eq!(sample([VERSION, 0, 0, 0]), Ok((frame as Word, 0)));
    }
    assert_eq!(shared.owner, 9);
    MODEL.with_borrow(|m| {
        assert_eq!(m.sleeps, [40]);
        assert_eq!(m.mmio[SURFACE / 4], 0);
    });
}
