use super::*;
use honoka_api::{
    HONOKA_CURSOR_BYTES as BYTES, HONOKA_CURSOR_SIDE as SIDE,
    HONOKA_REQUEST_ATTACH_WINDOW_CURSOR as ATTACH, HONOKA_REQUEST_SET_WINDOW_CURSOR as SET,
};

const COLOR: u32 = 0xfff0_317c;

fn attach(c: &mut Compositor, id: usize) -> usize {
    let (address, bytes) = c.cursor_request(18, ATTACH, [id, 0, 0, 0]).unwrap();
    assert_eq!(bytes, BYTES);
    address
}

fn put(address: usize, x: usize, y: usize, argb: u32) {
    assert!(x < SIDE && y < SIDE);
    // The test runtime maps the same allocation for owner and compositor.
    unsafe { (address as *mut u32).add(y * SIDE + x).write(argb) };
}

fn flush(c: &mut Compositor) {
    while c.render_if_needed() {}
    assert!(!c.has_pending_render());
}

#[test]
fn only_the_owner_can_attach_commit_or_retire_a_shape() {
    let (mut c, _pixels) = setup();
    assert!(c.cursor_request(7, ATTACH, [1, 0, 0, 0]).is_err());
    assert!(c.cursor_request(18, ATTACH, [1, 0, 0, 1]).is_err());
    assert!(c.cursor_request(18, SET, [1, 1, 0, 0]).is_err());
    FAIL_ALLOCATION.with(|fail| fail.set(true));
    assert!(c.cursor_request(18, ATTACH, [1, 0, 0, 0]).is_err());
    let address = attach(&mut c, 1);
    assert!(c.cursor_request(18, ATTACH, [1, 0, 0, 0]).is_err());
    assert!(c.cursor_request(7, SET, [1, 1, 0, 0]).is_err());
    for args in [
        [1, 1, SIDE, 0],
        [1, 1, 0, SIDE],
        [1, 1, usize::MAX, 0],
        [1, 2, 0, 0],
        [1, 0, 3, 2],
    ] {
        assert!(c.cursor_request(18, SET, args).is_err());
    }
    put(address, 63, 63, COLOR);
    c.cursor_request(18, SET, [1, 1, 63, 63]).unwrap();
    assert!(c.cursor_request(7, SET, [1, 0, 0, 0]).is_err());
    c.destroy_window(18, 1).unwrap();
    let id = c.create_window(18, 80, 80, 400, 300).unwrap();
    assert_ne!(id, 1);
    assert!(c.cursor_request(18, SET, [1, 1, 0, 0]).is_err());
    assert!(c.cursor_request(18, SET, [id, 1, 0, 0]).is_err());
    RELEASED.with_borrow(|calls| {
        assert_eq!(
            calls.iter().filter(|&&it| it == (address, BYTES)).count(),
            1
        );
    });
}

#[test]
fn local_snapshot_tracks_content_and_restores_the_native_pointer_on_occlusion() {
    let (mut c, pixels) = setup();
    let at = |x: usize, y: usize| pixels[y * 800 + x] & 0xffffff;
    let address = attach(&mut c, 1);
    put(address, 11, 12, COLOR);
    put(address, 10, 12, 0xff43_210f);
    c.cursor_request(18, SET, [1, 1, 11, 12]).unwrap();
    // The old shared bytes no longer determine what will be painted.
    put(address, 11, 12, 0);
    put(address, 10, 12, 0);
    assert!(!c.has_pending_render());
    c.process_input(move_by(-400, -100));
    flush(&mut c);
    assert_eq!(at(200, 200), COLOR & 0xffffff);
    assert_eq!(at(199, 200), 0x43210f);
    let second = c.create_window(18, 160, 180, 320, 200).unwrap();
    flush(&mut c);
    // The second window's title is above the first window's content.
    assert_ne!(at(200, 200), COLOR & 0xffffff);
    c.set_window_visible(18, second, false).unwrap();
    flush(&mut c);
    assert_eq!(at(200, 200), COLOR & 0xffffff);
    c.process_input(move_by(22, 13));
    flush(&mut c);
    assert_ne!(at(200, 200), COLOR & 0xffffff);
    assert_eq!(at(222, 213), COLOR & 0xffffff);
    c.cursor_request(18, SET, [1, 1, 11, 12]).unwrap();
    flush(&mut c);
    assert_ne!(at(222, 213), COLOR & 0xffffff);
}

#[test]
fn fullscreen_keeps_the_hotspot_at_each_screen_edge_and_clears_old_pixels() {
    let (mut c, pixels) = setup();
    let address = attach(&mut c, 1);
    put(address, 0, 0, 0xff45_6789);
    put(address, 63, 63, COLOR);
    c.cursor_request(18, SET, [1, 1, 63, 63]).unwrap();
    c.process_input(InputEvent::Key {
        code: 0x57,
        pressed: true,
    });
    flush(&mut c);
    for (dx, dy, x, y) in [
        (-800, -600, 0, 0),
        (800, 0, 799, 0),
        (0, 600, 799, 599),
        (-800, 0, 0, 599),
    ] {
        c.process_input(move_by(dx, dy));
        flush(&mut c);
        assert_eq!(pixels[y * 800 + x] & 0xffffff, COLOR & 0xffffff);
        let partial = pixels.clone();
        c.render_reference_for_test();
        assert_eq!(partial, pixels);
    }
    c.cursor_request(18, SET, [1, 0, 0, 0]).unwrap();
    flush(&mut c);
    assert_ne!(pixels[599 * 800] & 0xffffff, COLOR & 0xffffff);
}

fn display_cursor(hotspots: bool) -> Compositor {
    display_cursor_features(hotspots, false)
}

fn display_cursor_features(hotspots: bool, reuse: bool) -> Compositor {
    gpu_mock::reset();
    let screen = gpu_screen();
    gpu_mock::FAKE.with_borrow_mut(|fake| {
        fake.display_layout = gpu::Layout::new(screen.width, screen.height, screen.stride_bytes);
        fake.cursor_support = true;
        fake.cursor_hotspots = hotspots;
        fake.cursor_reuse = reuse;
        fake.display_owner = 42;
    });
    let mut fb = framebuffer::Framebuffer::try_gpu(1, screen)
        .unwrap()
        .unwrap();
    fb.enable_transactions().unwrap();
    setup_framebuffer(fb)
}

#[test]
fn legacy_cursor_planes_keep_their_existing_arrow_and_position_path() {
    let mut c = display_cursor(false);
    assert!(matches!(
        c.cursor_request(18, ATTACH, [1, 0, 0, 0]),
        Err(RequestError::Unsupported)
    ));
    c.process_input(move_by(-400, -100));
    flush(&mut c);
    gpu_mock::FAKE.with_borrow(|f| {
        assert_eq!(f.cursor_updates.len(), 2);
        assert!(!f.cursor_updates[1].3);
        assert_eq!(f.cursor_hides, 0);
    });
}

#[test]
fn failed_image_upload_repaints_the_pointer_in_software_and_keeps_moving() {
    let mut c = display_cursor(true);
    let address = attach(&mut c, 1);
    put(address, 11, 12, COLOR);
    c.cursor_request(18, SET, [1, 1, 11, 12]).unwrap();
    gpu_mock::FAKE.with_borrow_mut(|f| f.fail_cursor = true);
    c.process_input(move_by(-400, -100));
    flush(&mut c);
    let at = |x: usize, y: usize| {
        gpu_mock::FAKE.with_borrow(|f| {
            let offset = (y * 800 + x) * 4;
            u32::from_le_bytes(f.presented[offset..offset + 4].try_into().unwrap()) & 0xffffff
        })
    };
    assert_eq!(at(200, 200), COLOR & 0xffffff);
    c.process_input(move_by(3, 2));
    flush(&mut c);
    assert_ne!(at(200, 200), COLOR & 0xffffff);
    assert_eq!(at(203, 202), COLOR & 0xffffff);
    gpu_mock::FAKE.with_borrow(|f| {
        assert_eq!(f.cursor_hides, 2);
        assert_eq!(f.cursor_updates.len(), 2);
    });
}

#[test]
fn changing_window_shapes_reuses_cursor_dma_only_if_negotiated() {
    for reuse in [false, true] {
        let mut c = display_cursor_features(true, reuse);
        let address = attach(&mut c, 1);
        c.process_input(move_by(-400, -100));
        flush(&mut c);
        gpu_mock::FAKE.with_borrow_mut(|f| f.calls.clear());
        for i in 1..=24 {
            put(address, 2, 3, COLOR + i as u32);
            c.cursor_request(18, SET, [1, 1, i, 2]).unwrap();
            flush(&mut c);
        }
        gpu_mock::FAKE.with_borrow(|f| {
            let count = |code| f.calls.iter().filter(|c| c.0 == code).count();
            assert_eq!(count(gpu::display::SET_CURSOR), 24);
            assert_eq!(count(gpu::display::CREATE_CURSOR), if reuse { 0 } else { 24 });
            assert_eq!(count(gpu::display::PREPARE_CURSOR_UPDATE), if reuse { 24 } else { 0 });
            assert_eq!(f.last_hotspot, [24, 2]);
        });
    }
}

#[test]
fn hardware_cursor_is_uploaded_once_per_shape_and_keeps_moving_without_primary_work() {
    let mut c = display_cursor(true);
    let presents = gpu_mock::FAKE.with_borrow(|f| f.presents);
    let address = attach(&mut c, 1);
    put(address, 0, 0, 0xfffffe);
    put(address, 11, 12, COLOR);
    c.cursor_request(18, SET, [1, 1, 11, 12]).unwrap();
    c.process_input(move_by(-400, -100));
    flush(&mut c);
    // The transparent first pixel must not leak color onto the plane.
    gpu_mock::FAKE.with_borrow(|f| {
        assert_eq!(f.cursor_updates[1], (200, 200, 0, true));
        assert_eq!(f.last_hotspot, [11, 12]);
        assert_eq!(f.cursor_hides, 1);
    });
    for step in 0..64 {
        // A repeated image neither queues a frame nor drops pending motion.
        assert_eq!(c.has_pending_render(), step != 0);
        c.cursor_request(18, SET, [1, 1, 11, 12]).unwrap();
        assert_eq!(c.has_pending_render(), step != 0);
        c.process_input(move_by(1, 1));
    }
    flush(&mut c);
    gpu_mock::FAKE.with_borrow(|f| {
        assert_eq!(f.cursor_updates.len(), 3);
        assert_eq!(f.cursor_updates[2], (264, 264, 0, false));
        assert_eq!(f.cursor_hides, 1);
        assert_eq!(f.presents, presents);
    });
    c.cursor_request(18, SET, [1, 1, 2, 4]).unwrap();
    flush(&mut c);
    gpu_mock::FAKE.with_borrow(|f| assert_eq!(f.last_hotspot, [2, 4]));
    c.destroy_window(18, 1).unwrap();
    flush(&mut c);
    gpu_mock::FAKE.with_borrow(|f| {
        assert_eq!(f.last_hotspot, [0, 0]);
        assert_eq!(f.cursor_hides, 3);
    });
}
