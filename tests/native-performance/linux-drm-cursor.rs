use super::*;
use poll_objects::{
    syncobj::Snapshot,
    virtgpu::{Fence, Signal},
};

fn setup(r: &mut Runtime) -> (LinuxFile, u32, u32, Word, Word) {
    let file = open(r);
    let (primary, pitch, bytes) = buffer(r, file);
    let framebuffer = fb(r, file, primary, pitch);
    let pixels = drm::map(r, 1, 0, bytes, 3, 1, file, primary as Word * 4096).unwrap();
    unsafe { core::ptr::write_bytes(pixels as *mut u8, 0x40, bytes) };
    modeset(r, file, framebuffer);
    r.damage.borrow_mut().clear();
    let mut create = [0; 32];
    for (i, value) in [64, 64, 32].into_iter().enumerate() {
        put(&mut create, i * 4, value);
    }
    ioctl(r, file, 0xb2, &mut create).unwrap();
    let handle = get(&create, 16);
    let image = drm::map(r, 1, 0, 16384, 3, 1, file, handle as Word * 4096).unwrap();
    for i in 0..4096 {
        unsafe { (image as *mut u32).add(i).write_unaligned(0x80800000) };
    }
    (file, framebuffer, handle, pixels, image)
}

fn cursor(handle: u32, flags: u32, x: i32, y: i32) -> [u8; 36] {
    let mut packet = [0; 36];
    for (i, value) in [flags, 1, x as u32, y as u32, 64, 64, handle, 5, 6]
        .into_iter()
        .enumerate()
    {
        put(&mut packet, i * 4, value);
    }
    packet
}

fn pixel(r: &Runtime, x: Word, y: Word) -> u32 {
    get(&r.framebuffer, (y * 64 + x) * 4)
}

#[test]
fn native_window_forwards_only_shape_and_hotspot_and_never_moves_or_damages_the_canvas() {
    let mut r = runtime();
    let (file, _, handle, _, image) = setup(&mut r);
    let mut staging = vec![0u32; 4096];
    r.graphics[0].cursor = state::CursorMode::Window(staging.as_mut_ptr() as Word);
    let before = r.framebuffer.clone();
    honoka::SHAPES.with_borrow_mut(Vec::clear);
    ioctl(&mut r, file, 0xbb, &mut cursor(handle, 3, -5, -6)).unwrap();
    assert!(staging.iter().all(|&p| p == 0x80800000));
    unsafe { core::ptr::write_bytes(image as *mut u8, 0x3f, 16384) };
    let calls = r.page_calls;
    for x in -10..110 {
        ioctl(&mut r, file, 0xa3, &mut cursor(0, 2, x, 4)[..28]).unwrap();
    }
    assert_eq!(r.page_calls, calls);
    assert!(staging.iter().all(|&p| p == 0x80800000));
    // A fault half-way through the upload cannot publish a partial image.
    r.page_fail_at = Some(r.page_calls + 3);
    assert_eq!(
        ioctl(&mut r, file, 0xbb, &mut cursor(handle, 1, 0, 0)),
        Err(EIO)
    );
    honoka::SHAPES.with_borrow(|items| assert_eq!(items.as_slice(), [Some([5, 6])]));
    r.page_fail_at = None;
    let mut packet = cursor(handle, 1, 0, 0);
    put(&mut packet, 28, 11);
    put(&mut packet, 32, 12);
    ioctl(&mut r, file, 0xbb, &mut packet).unwrap();
    assert!(staging.iter().all(|&p| p == 0x3f3f3f3f));
    ioctl(&mut r, file, 0xa3, &mut cursor(0, 1, 0, 0)[..28]).unwrap();
    honoka::SHAPES.with_borrow(|items| {
        assert_eq!(items.as_slice(), [Some([5, 6]), Some([11, 12]), None]);
    });
    assert_eq!(r.framebuffer, before);
    assert!(r.damage.borrow().is_empty());
}

#[test]
fn native_window_resets_the_image_on_master_loss_invalid_hotspots_and_legacy_uploads() {
    for action in 0..6 {
        let mut r = runtime();
        let (file, _, handle, _, _) = setup(&mut r);
        let mut staging = vec![0u32; 4096];
        r.graphics[0].cursor = state::CursorMode::Window(staging.as_mut_ptr() as Word);
        honoka::SHAPES.with_borrow_mut(Vec::clear);
        ioctl(&mut r, file, 0xbb, &mut cursor(handle, 3, 0, 0)).unwrap();
        match action {
            0 => {
                drm::release(&mut r, file);
                honoka::SHAPES.with_borrow(|items| assert_eq!(items.len(), 1));
                r.files[0] = LinuxFile::EMPTY;
                drm::release(&mut r, file);
            }
            1 => {
                ioctl(&mut r, file, 0x1f, &mut []).unwrap();
            }
            2 => {
                let mut packet = [0; 104];
                put(&mut packet, 12, 1);
                ioctl(&mut r, file, 0xa2, &mut packet).unwrap();
            }
            3 => {
                ioctl(&mut r, file, 0xa3, &mut cursor(handle, 1, 0, 0)[..28]).unwrap();
            }
            _ => {
                let mut packet = cursor(handle, 1, 0, 0);
                if action == 4 {
                    put(&mut packet, 28, 64);
                } else {
                    put(&mut packet, 32, u32::MAX);
                }
                ioctl(&mut r, file, 0xbb, &mut packet).unwrap();
            }
        }
        honoka::SHAPES.with_borrow(|items| {
            assert_eq!(items.as_slice(), [Some([5, 6]), None], "action={action}");
        });
        assert_eq!(pixel(&r, 0, 0), 0x40404040);
        assert!(r.damage.borrow().is_empty());
    }
}

#[test]
fn unavailable_window_cursor_attachment_preserves_a_single_native_pointer() {
    let mut r = runtime();
    let (file, _, handle, _, _) = setup(&mut r);
    r.graphics[0].cursor = state::CursorMode::Native;
    honoka::SHAPES.with_borrow_mut(Vec::clear);
    ioctl(&mut r, file, 0xbb, &mut cursor(handle, 3, 0, 0)).unwrap();
    ioctl(&mut r, file, 0xa3, &mut cursor(0, 2, 10, 10)[..28]).unwrap();
    assert_eq!(pixel(&r, 0, 0), 0x40404040);
    assert_eq!(pixel(&r, 10, 10), 0x40404040);
    assert!(r.damage.borrow().is_empty());
    honoka::SHAPES.with_borrow(|items| assert!(items.is_empty()));
}

#[test]
fn moves_use_the_snapshot_clip_signed_coordinates_and_do_not_touch_gem() {
    let mut r = runtime();
    let (file, _, handle, _, image) = setup(&mut r);
    unsafe { (image as *mut u32).add(4095).write_unaligned(0xffabcdef) };
    ioctl(&mut r, file, 0xbb, &mut cursor(handle, 3, -62, -63)).unwrap();
    assert_eq!(pixel(&r, 0, 0), 0x40a02020);
    assert_eq!(pixel(&r, 1, 0), 0x40abcdef);
    let mut close = [0; 8];
    put(&mut close, 0, handle);
    ioctl(&mut r, file, 0x09, &mut close).unwrap();
    let pages = r.page_calls;
    unsafe { (image as *mut u32).write_unaligned(0) };
    ioctl(&mut r, file, 0xa3, &mut cursor(handle, 2, 63, 47)[..28]).unwrap();
    assert_eq!(pixel(&r, 63, 47), 0x40a02020);
    assert_eq!(pixel(&r, 1, 0), 0x40404040);
    ioctl(&mut r, file, 0xbb, &mut cursor(0, 2, i32::MIN, i32::MAX)).unwrap();
    assert_eq!(pixel(&r, 63, 47), 0x40404040);
    assert_eq!(
        &*r.damage.borrow(),
        &[[0, 0, 2, 1], [0, 0, 2, 1], [63, 47, 1, 1], [63, 47, 1, 1]]
    );
    assert_eq!(r.page_calls, pages);
}

#[test]
fn transparent_padding_and_stationary_moves_generate_no_extra_damage() {
    let mut r = runtime();
    let (file, _, h, _, image) = setup(&mut r);
    unsafe {
        core::ptr::write_bytes(image as *mut u8, 0, 16384);
        (image as *mut u32)
            .add(2 * 64 + 3)
            .write_unaligned(0xff112233);
    }
    ioctl(&mut r, file, 0xbb, &mut cursor(h, 3, 0, 0)).unwrap();
    ioctl(&mut r, file, 0xbb, &mut cursor(0, 2, 1, 0)).unwrap();
    ioctl(&mut r, file, 0xbb, &mut cursor(0, 2, 1, 0)).unwrap();
    assert_eq!(pixel(&r, 3, 2), 0x40404040);
    assert_eq!(pixel(&r, 4, 2), 0x40112233);
    assert_eq!(&*r.damage.borrow(), &[[3, 2, 1, 1], [3, 2, 2, 1]]);
    unsafe { core::ptr::write_bytes(image as *mut u8, 0, 16384) };
    ioctl(&mut r, file, 0xbb, &mut cursor(h, 1, 0, 0)).unwrap();
    ioctl(&mut r, file, 0xbb, &mut cursor(0, 2, 2, 0)).unwrap();
    assert_eq!(r.damage.borrow().len(), 3);
    assert_eq!(pixel(&r, 4, 2), 0x40404040);
}

#[test]
fn dirty_replaces_only_committed_pixels_beneath_the_sprite() {
    let mut r = runtime();
    let (file, fb, handle, pixels, _) = setup(&mut r);
    ioctl(&mut r, file, 0xbb, &mut cursor(handle, 3, 0, 0)).unwrap();
    unsafe { core::ptr::write_bytes(pixels as *mut u8, 0xfe, 16) };
    let clips = [1u16, 0, 3, 1, 2, 0, 4, 1];
    let mut dirty = [0; 24];
    put(&mut dirty, 0, fb);
    put(&mut dirty, 12, 2);
    put64(&mut dirty, 16, clips.as_ptr() as Word);
    ioctl(&mut r, file, 0xb1, &mut dirty).unwrap();
    assert_eq!(pixel(&r, 0, 0), 0x40a02020);
    for x in 1..4 {
        assert_eq!(pixel(&r, x, 0), 0xfeff7f7f);
    }
    ioctl(&mut r, file, 0xa3, &mut cursor(0, 1, 0, 0)[..28]).unwrap();
    assert_eq!(pixel(&r, 0, 0), 0x40404040);
    for x in 1..4 {
        assert_eq!(pixel(&r, x, 0), 0xfefefefe);
    }
}

#[test]
fn failed_replacement_leaves_the_existing_cursor_intact() {
    let mut r = runtime();
    let (f, _, h, _, _) = setup(&mut r);
    ioctl(&mut r, f, 0xbb, &mut cursor(h, 3, 0, 0)).unwrap();
    let other = open(&mut r);
    assert_eq!(
        ioctl(&mut r, other, 0xbb, &mut cursor(0, 2, 3, 4)),
        Err(EACCES)
    );
    for (offset, value, error) in [
        (0, 0, EINVAL),
        (0, 4, EINVAL),
        (4, 7, EINVAL),
        (16, 32, EINVAL),
        (20, 0, EINVAL),
        (24, h + 1, ENOENT),
        (24, 1, EINVAL),
    ] {
        let mut p = cursor(h, 3, 63, 47);
        put(&mut p, offset, value);
        assert_eq!(ioctl(&mut r, f, 0xbb, &mut p), Err(error));
    }
    r.page_fail_at = Some(r.page_calls + 3);
    assert_eq!(ioctl(&mut r, f, 0xbb, &mut cursor(h, 3, 63, 47)), Err(EIO));
    assert_eq!(pixel(&r, 0, 0), 0x40a02020);
    assert_eq!(r.damage.borrow().len(), 1);
}

#[test]
fn cursor_release_is_scoped_to_the_master_and_last_close() {
    for event in [0, 0x1f, 0xa2, 0xaf] {
        let mut r = runtime();
        let (f, fb, h, _, _) = setup(&mut r);
        ioctl(&mut r, f, 0xbb, &mut cursor(h, 3, 1, 1)).unwrap();
        drm::release(&mut r, f);
        assert_eq!(pixel(&r, 1, 1), 0x40a02020);
        match event {
            0 => {
                r.files[0] = LinuxFile::EMPTY;
                drm::release(&mut r, f);
            }
            0xa2 => {
                let mut off = [0; 104];
                put(&mut off, 12, 1);
                ioctl(&mut r, f, event, &mut off).unwrap();
            }
            0xaf => {
                ioctl(&mut r, f, event, &mut fb.to_le_bytes()).unwrap();
            }
            _ => {
                ioctl(&mut r, f, event, &mut []).unwrap();
            }
        }
        assert_eq!(pixel(&r, 1, 1), 0x40404040);
    }
}

#[test]
fn set_waits_for_implicit_writer_retains_metadata_and_rechecks_handle() {
    for close in [false, true] {
        let mut r = runtime();
        let (f, _, h, _, image) = setup(&mut r);
        let view = r.poll_objects.drm_mut(f.resource).unwrap().buffers[&h].view;
        let writer = Fence::default();
        r.poll_objects
            .dma_reservations
            .prepare(view, true, &Snapshot::Single(writer.clone()))
            .unwrap()
            .publish();
        let mut p = cursor(h, 3, 5, 6);
        let pending = drm::submit_display(&mut r, 1, f, 0xc02464bb, p.as_mut_ptr() as Word)
            .unwrap()
            .unwrap();
        p.fill(0);
        assert!(r.damage.borrow().is_empty());
        if close {
            let mut packet = [0; 8];
            put(&mut packet, 0, h);
            ioctl(&mut r, f, 0x09, &mut packet).unwrap();
        }
        unsafe { (image as *mut u32).write_unaligned(0xff010203) };
        writer.set(Some(Signal::default()));
        let result = drm::resume_display(&mut r, 1, pending);
        if close {
            assert_eq!(result, Err(ENOENT));
            assert!(r.damage.borrow().is_empty());
        } else {
            result.unwrap();
            assert_eq!(pixel(&r, 5, 6), 0x40010203);
            assert_eq!(p, cursor(h, 3, 5, 6));
        }
    }
}
