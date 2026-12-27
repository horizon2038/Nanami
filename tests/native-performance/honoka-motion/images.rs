use super::*;
use gpu::{resource::*, session::Session};
use honoka_api::{
    HONOKA_REQUEST_ATTACH_IMAGE as ATTACH, HONOKA_REQUEST_COMMIT_IMAGE as COMMIT,
    HONOKA_REQUEST_IMAGE_SESSION as OPEN,
};

const OWNER: Word = 43;
const DESKTOP: Word = 42;
const DESC: ImageDescriptor = ImageDescriptor {
    width: 128,
    height: 96,
    stride: 512,
    offset: 0,
    format: XRGB8888,
    modifier: LINEAR,
};

fn prepare(producer: &Session, destination: Word, desc: ImageDescriptor, color: u32) -> Word {
    let (buffer, bytes) = producer
        .buffer(desc.packed_bytes().unwrap(), BUFFER_RIGHTS)
        .unwrap();
    let mut map = producer.map(buffer, bytes).unwrap();
    unsafe {
        std::slice::from_raw_parts_mut(map.address() as *mut u32, bytes / 4).fill(color);
    }
    let image = producer.packed_image(buffer, desc).unwrap();
    let token = producer
        .export(image, destination, CPU_MAPPING)
        .unwrap()
        .token;
    producer.unmap(&mut map).unwrap();
    producer.release(image).unwrap();
    producer.release(buffer).unwrap();
    token
}

#[test]
fn owner_attaches_two_images_and_only_replacement_releases_the_front() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    let (destination, slots) = c.image_request(OWNER, OPEN, [id, 0, 0, 0]).unwrap();
    assert_eq!(slots, 2);
    gpu_mock::caller(OWNER);
    let mut producer = Session::open(20).unwrap();
    let from = producer.id();
    let timeline = producer.timeline(0, SYNC_RIGHTS).unwrap();
    let wait = producer.export(timeline, destination, WAIT).unwrap().token;
    let a = prepare(&producer, destination, DESC, 0x135792);
    let b = prepare(&producer, destination, DESC, 0x2468ab);
    gpu_mock::caller(DESKTOP);
    assert!(c.image_request(18, ATTACH, [id, from, a, wait]).is_err());
    assert_eq!(
        c.image_request(OWNER, ATTACH, [id, from, a, wait]).unwrap(),
        (1, 0)
    );
    assert!(c.attach_logical_framebuffer(OWNER, id).is_err());
    assert!(c
        .attach_logical_framebuffer_to_process(OWNER, id, OWNER)
        .is_err());
    assert_eq!(
        c.image_request(OWNER, ATTACH, [id, from, b, 0]).unwrap(),
        (2, 0)
    );
    assert_eq!(
        c.image_request(OWNER, COMMIT, [id, 1, 1, 0]).unwrap(),
        (0, 0)
    );
    gpu_mock::caller(OWNER);
    producer.signal(timeline, 2).unwrap();
    producer.close().unwrap();
    gpu_mock::caller(DESKTOP);
    assert_eq!(gpu_mock::live(), 2);
    assert!(c
        .image_request(OWNER, COMMIT, [id, 1, 1, 1 << 32 | 1 << 48])
        .is_err());
    assert_eq!(
        c.image_request(OWNER, COMMIT, [id, 1, 1, 0]).unwrap(),
        (1, 0)
    );
    while c.render_if_needed() {}
    let position = (140 + 30 + 12) * 800 + 120 + 4 + 12;
    assert_eq!(pixels[position] & 0xffffff, 0x135792);
    assert!(c.detach_logical_framebuffer(OWNER, id).is_err());
    assert!(c.image_request(OWNER, COMMIT, [id, 1, 2, 0]).is_err());
    assert!(c.image_request(OWNER, COMMIT, [id, 2, 1, 0]).is_err());
    assert!(c
        .image_request(OWNER, COMMIT, [id, 2, 2, u64::MAX as usize])
        .is_err());
    let rect = 10 | 10 << 16 | 6 << 32 | 6 << 48;
    assert_eq!(
        c.image_request(OWNER, COMMIT, [id, 2, 2, rect]).unwrap(),
        (2, 1)
    );
    while c.render_if_needed() {}
    assert_eq!(pixels[position] & 0xffffff, 0x2468ab);
    assert_eq!(pixels[position + 10] & 0xffffff, 0x135792);
    c.destroy_window(OWNER, id).unwrap();
    assert_eq!(gpu_mock::live(), 0);
    assert!(c.image_request(OWNER, COMMIT, [id, 1, 3, 0]).is_err());
}

#[test]
fn rejected_attachment_cannot_replace_a_legacy_window_or_leak_mappings() {
    gpu_mock::reset();
    let (mut c, _pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    let destination = c.image_request(OWNER, OPEN, [id, 0, 0, 0]).unwrap().0;
    gpu_mock::caller(OWNER);
    let mut producer = Session::open(20).unwrap();
    let bad = prepare(
        &producer,
        destination,
        ImageDescriptor { height: 95, ..DESC },
        0,
    );
    let wrong = prepare(
        &producer,
        destination,
        ImageDescriptor {
            format: XBGR8888,
            ..DESC
        },
        0,
    );
    let good = prepare(&producer, destination, DESC, 0);
    gpu_mock::caller(DESKTOP);
    for token in [bad, wrong] {
        assert!(c
            .image_request(OWNER, ATTACH, [id, producer.id(), token, 0])
            .is_err());
    }
    assert_eq!(gpu_mock::live(), 1);
    c.attach_logical_framebuffer(OWNER, id).unwrap();
    assert!(c
        .image_request(OWNER, ATTACH, [id, producer.id(), good, 0])
        .is_err());
    gpu_mock::caller(OWNER);
    producer.close().unwrap();
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn slots_with_different_pitches_sample_visible_pixels_and_omit_padding() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    let (destination, _) = c.image_request(OWNER, OPEN, [id, 0, 0, 0]).unwrap();
    gpu_mock::caller(OWNER);
    let mut producer = Session::open(20).unwrap();
    let source = producer.id();
    let packed = prepare(&producer, destination, DESC, 0x214365);
    let padded = ImageDescriptor {
        stride: 576,
        ..DESC
    };
    let (buffer, bytes) = producer
        .buffer(padded.mapped_bytes().unwrap(), BUFFER_RIGHTS)
        .unwrap();
    let mut map = producer.map(buffer, bytes).unwrap();
    let values = unsafe { std::slice::from_raw_parts_mut(map.address() as *mut u32, bytes / 4) };
    values.fill(0xff00ff);
    for y in 0..96 {
        for x in 0..128 {
            values[y * 144 + x] = 0x800000 | (y * 256 + x) as u32;
        }
    }
    let image = producer.mapped_image(buffer, padded).unwrap();
    let token = producer
        .export(image, destination, CPU_MAPPING)
        .unwrap()
        .token;
    producer.unmap(&mut map).unwrap();
    gpu_mock::caller(DESKTOP);
    c.image_request(OWNER, ATTACH, [id, source, packed, 0])
        .unwrap();
    c.image_request(OWNER, ATTACH, [id, source, token, 0])
        .unwrap();
    gpu_mock::caller(OWNER);
    producer.close().unwrap();
    gpu_mock::caller(DESKTOP);
    for slot in [1, 2, 1, 2] {
        c.image_request(OWNER, COMMIT, [id, slot, 0, 0]).unwrap();
        while c.render_if_needed() {}
        for y in 0..96 {
            for x in 0..128 {
                let expected = if slot == 1 {
                    0x214365
                } else {
                    0x800000 | (y * 256 + x) as u32
                };
                assert_eq!(
                    pixels[(170 + y) * 800 + 124 + x] & 0xffffff,
                    expected,
                    "slot {slot} x={x} y={y}"
                );
            }
        }
    }
    c.destroy_window(OWNER, id).unwrap();
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn multi_rect_commit_is_atomic_and_only_uncommitted_pairs_can_be_aborted() {
    use crate::honoka_api::{
        HONOKA_IMAGE_DAMAGE_BYTES, HONOKA_IMAGE_DAMAGE_LIMIT, HONOKA_REQUEST_ABORT_IMAGES as ABORT,
        HONOKA_REQUEST_COMMIT_IMAGE_LIST as LIST, HONOKA_REQUEST_IMAGE_DAMAGE_PAGE as PAGE,
    };
    use core::sync::atomic::{AtomicUsize, Ordering};
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    let (dest, _) = c.image_request(OWNER, OPEN, [id, 0, 0, 0]).unwrap();
    gpu_mock::caller(OWNER);
    let mut producer = Session::open(20).unwrap();
    let from = producer.id();
    let first = prepare(&producer, dest, DESC, 1);
    let a = prepare(&producer, dest, DESC, 0x123456);
    let b = prepare(&producer, dest, DESC, 0x789abc);
    gpu_mock::caller(DESKTOP);
    c.image_request(OWNER, ATTACH, [id, from, first, 0])
        .unwrap();
    assert!(c.image_request(18, ABORT, [id, 0, 0, 0]).is_err());
    c.image_request(OWNER, ABORT, [id, 0, 0, 0]).unwrap();
    assert_eq!(
        c.image_request(OWNER, ATTACH, [id, from, a, 0]).unwrap().0,
        1
    );
    c.image_request(OWNER, ATTACH, [id, from, b, 0]).unwrap();
    assert!(c.image_request(18, PAGE, [id, 0, 0, 0]).is_err());
    let (base, bytes) = c.image_request(OWNER, PAGE, [id, 0, 0, 0]).unwrap();
    assert_eq!(bytes, HONOKA_IMAGE_DAMAGE_BYTES);
    assert!(c.image_request(OWNER, PAGE, [id, 0, 0, 0]).is_err());
    let words = unsafe { core::slice::from_raw_parts(base as *const AtomicUsize, 2) };
    let rect = |x: usize| x | (12 << 16) | (2 << 32) | (2 << 48);
    words[0].store(rect(10), Ordering::Release);
    words[1].store(rect(70), Ordering::Release);
    assert!(c.image_request(OWNER, LIST, [id, 1, 0, 2]).is_err());
    c.image_request(OWNER, COMMIT, [id, 1, 0, 0]).unwrap();
    assert!(c.image_request(OWNER, ABORT, [id, 0, 0, 0]).is_err());
    while c.render_if_needed() {}
    words[1].store(rect(127), Ordering::Release);
    for count in [0, 2, HONOKA_IMAGE_DAMAGE_LIMIT + 1, usize::MAX] {
        assert!(c.image_request(OWNER, LIST, [id, 2, 0, count]).is_err());
        assert!(c.pending_damage_for_test().is_empty());
    }
    words[1].store(rect(70), Ordering::Release);
    assert_eq!(c.image_request(OWNER, LIST, [id, 2, 0, 2]).unwrap(), (2, 1));
    words[0].store(rect(30), Ordering::Release);
    assert_eq!(c.pending_damage_for_test().len(), 2);
    while c.render_if_needed() {}
    let row = (140 + 30 + 12) * 800 + 120 + 4;
    for x in 0..120 {
        let changed = (10..12).contains(&x) || (70..72).contains(&x);
        assert_eq!(
            pixels[row + x] & 0xffffff,
            if changed { 0x789abc } else { 0x123456 }
        );
    }
    c.destroy_window(OWNER, id).unwrap();
    assert!(RELEASED.with_borrow(|list| list.contains(&(base, bytes))));
    gpu_mock::caller(OWNER);
    producer.close().unwrap();
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn producer_reuses_only_confirmed_releases_and_stops_on_lost_reply() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    IMAGE_SERVER.with_borrow_mut(|server| *server = Some((OWNER, DESKTOP, c)));
    gpu_mock::caller(OWNER);
    let mut pair = honoka_api::ImageSwapchain::open(20, 21, id, 128, 96).unwrap();
    let a = pair.buffers().unwrap().0.address();
    assert!(pair.buffers().unwrap().1.is_none());
    let rect = |x| gpu::Rect {
        x,
        y: 10,
        width: 3,
        height: 6,
    };
    assert!(pair.present(&[rect(5)]).is_err());
    unsafe {
        std::slice::from_raw_parts_mut(a as *mut u32, 128 * 96).fill(0x112233);
    }
    pair.present(&[]).unwrap();
    let (back, front) = pair.buffers().unwrap();
    assert_eq!(front.unwrap().address(), a);
    let b = back.address();
    assert_ne!(a, b);
    unsafe {
        let image = std::slice::from_raw_parts_mut(b as *mut u32, 128 * 96);
        image.fill(0x112233);
        image[128 * 10 + 7] = 0x445566;
        image[128 * 10 + 83] = 0x778899;
    }
    pair.present(&[rect(5), rect(82)]).unwrap();
    assert_eq!(pair.buffers().unwrap().0.address(), a);
    assert_eq!(pair.commits(), 2);
    IMAGE_SERVER.with_borrow_mut(|server| {
        let c = &mut server.as_mut().unwrap().2;
        while c.render_if_needed() {}
        let row = (140 + 30 + 10) * 800 + 120 + 4;
        assert_eq!(pixels[row + 7] & 0xffffff, 0x445566);
        assert_eq!(pixels[row + 83] & 0xffffff, 0x778899);
    });
    LOSE_REPLY.with(|flag| flag.set(true));
    assert!(pair.present(&[]).is_err());
    assert!(pair.buffers().is_err());
    assert!(pair.present(&[]).is_err());
    pair.close().unwrap();
    gpu_mock::caller(DESKTOP);
    IMAGE_SERVER
        .with_borrow_mut(|server| server.take().unwrap().2.destroy_window(OWNER, id).unwrap());
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn full_display_stream_keeps_its_last_row_and_column_across_f11() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 0, 0, 800, 600).unwrap();
    assert_eq!(c.window_content_size(OWNER, id).unwrap(), (792, 566));
    assert!(c.set_framebuffer_mode(DESKTOP, id, 800, 600).is_err());
    assert!(c.set_framebuffer_mode(OWNER, id, 0, 600).is_err());
    assert_eq!(c.set_framebuffer_mode(OWNER, id, 1920, 1080).unwrap(), (800, 600));
    assert!(c.image_request(OWNER, OPEN, [id, 792, 566, 0]).is_err());
    let (base, _) = c.attach_input_queue(OWNER, id).unwrap();
    let mut events = honoka_api::WindowEventQueue::new(base);
    IMAGE_SERVER.with_borrow_mut(|s| *s = Some((OWNER, DESKTOP, c)));
    gpu_mock::caller(OWNER);
    let mut stream = honoka_api::ImageSwapchain::open_stream(20, 21, id, 800, 600).unwrap();
    let address = stream.buffers().unwrap().0.address();
    unsafe {
        let image = std::slice::from_raw_parts_mut(address as *mut u32, 800 * 600);
        image.fill(0x123456);
        image[599 * 800..].fill(0xfedcba);
        image[100 * 800 + 799] = 0xabcdef;
    }
    assert!(stream.publish([&[]; 3]).unwrap());
    IMAGE_SERVER.with_borrow_mut(|server| {
        let c = &mut server.as_mut().unwrap().2;
        c.invalidate_presented_framebuffers(id, false);
        while c.render_if_needed() {}
        assert!(c.set_framebuffer_mode(OWNER, id, 640, 400).is_err());
        for (width, height) in [(800, 600), (792, 566), (800, 600)] {
            c.process_input(InputEvent::Key { code: 0x57, pressed: true });
            c.process_input(InputEvent::Key { code: 0x57, pressed: false });
            c.resize_viewport(OWNER, id, width, height).unwrap();
            assert_eq!(c.window_content_size(OWNER, id).unwrap(), (width, height));
            while c.render_if_needed() {}
            if width == 800 {
                assert!(pixels[599 * 800..].iter().all(|p| p & 0xffffff == 0xfedcba));
                assert_eq!(pixels[100 * 800 + 799] & 0xffffff, 0xabcdef);
            }
        }
        while events.pop().is_some() {}
        c.process_input(move_by(900, 900));
        let (kind, _, x, y, _) = input::unpack_input_event(events.pop().unwrap());
        assert_eq!((kind, x, y), (input::INPUT_EVENT_KIND_MOUSE_MOVE, 799, 599));
    });
    stream.close().unwrap();
    gpu_mock::caller(DESKTOP);
    IMAGE_SERVER.with_borrow_mut(|s| s.take().unwrap().2.destroy_window(OWNER, id).unwrap());
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn stream_skips_unread_frames_without_modifying_the_displayed_slot() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    IMAGE_SERVER.with_borrow_mut(|s| *s = Some((OWNER, DESKTOP, c)));
    gpu_mock::caller(OWNER);
    let mut stream = honoka_api::ImageSwapchain::open_stream(20, 21, id, 128, 96).unwrap();
    let frame = |stream: &mut honoka_api::ImageSwapchain, color| {
        let address = stream.buffers().unwrap().0.address();
        unsafe {
            std::slice::from_raw_parts_mut(address as *mut u32, 128 * 96).fill(color);
        }
        address
    };
    let consume = || {
        IMAGE_SERVER.with_borrow_mut(|s| {
            let c = &mut s.as_mut().unwrap().2;
            c.invalidate_presented_framebuffers(id, false);
            let count = c.pending_damage_for_test().len();
            while c.render_if_needed() {}
            count
        })
    };
    let row = (140 + 30 + 10) * 800 + 120 + 4;
    let a = frame(&mut stream, 0x123456);
    let old = stream.writable_index().unwrap();
    assert!(stream.present(&[]).is_err());
    assert!(stream.publish([&[]; 3]).unwrap());
    consume();
    assert_eq!(pixels[row + 10] & 0xffffff, 0x123456);
    let rect = |x| gpu::Rect {
        x,
        y: 10,
        width: 3,
        height: 6,
    };
    for n in 0..16 {
        let addr = frame(&mut stream, 0xabc000 + n);
        assert_ne!(addr, a);
        let delta = [rect(10), rect(81)];
        let mut lists: [&[gpu::Rect]; 3] = [&[]; 3];
        lists[old] = &delta;
        assert_eq!(stream.publish(lists).unwrap(), n == 0);
    }
    assert_eq!(unsafe { *(a as *const u32) }, 0x123456);
    assert_eq!(consume(), 2);
    assert_ne!(stream.buffers().unwrap().0.address(), a);
    assert_eq!(pixels[row + 10] & 0xffffff, 0xabc00f);
    assert_eq!(pixels[row + 25] & 0xffffff, 0x123456);
    assert_eq!(pixels[row + 81] & 0xffffff, 0xabc00f);
    assert_eq!(consume(), 0);
    assert!(stream.publish([&[]; 3]).unwrap());
    assert_eq!(stream.buffers().unwrap().0.address(), a);
    stream.close().unwrap();
    gpu_mock::caller(DESKTOP);
    IMAGE_SERVER.with_borrow_mut(|s| s.take().unwrap().2.destroy_window(OWNER, id).unwrap());
    assert_eq!(gpu_mock::live(), 0);
}

#[path = "../../../nanami/servers/apps/alter/shared/src/personality/linux/drm_repair.rs"]
mod repair;

#[test]
fn linux_slot_repairs_match_a_complete_image_after_irregular_desktop_wakes() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    IMAGE_SERVER.with_borrow_mut(|s| *s = Some((OWNER, DESKTOP, c)));
    gpu_mock::caller(OWNER);
    let mut stream = honoka_api::ImageSwapchain::open_stream(20, 21, id, 128, 96).unwrap();
    let mut stale: [repair::Damage; 3] = Default::default();
    let mut expected = vec![0u32; 128 * 96];
    let mut pending = false;
    for n in 0..159usize {
        let x = (n * 37) % 113;
        let y = (n * 7) % 85;
        let r = if n == 0 || n == 108 {
            [0, 0, 128, 96]
        } else {
            [x, y, x + 15, y + 11]
        };
        let index = stream.writable_index().unwrap();
        let (back, front) = stream.buffers().unwrap();
        if let Some(last) = front {
            unsafe {
                stale[index].repair(last.address(), back.address(), 128, core::iter::once(r));
            }
        }
        let image = unsafe { std::slice::from_raw_parts_mut(back.address() as *mut u32, 128 * 96) };
        for row in r[1]..r[3] {
            let span = row * 128 + r[0]..row * 128 + r[2];
            let color = (n as u32 * 0x5ad7 + 0x123456) & 0xffffff;
            expected[span.clone()].fill(color);
            image[span].fill(color);
        }
        assert_eq!(image, &expected[..]);
        for (i, damage) in stale.iter_mut().enumerate() {
            if i == index {
                damage.clear()
            } else {
                damage.extend(core::iter::once(r), 128, 96)
            }
        }
        let changes = std::array::from_fn(|i| {
            if stale[i].is_full(128, 96) {
                &[][..]
            } else {
                stale[i].rects()
            }
        });
        assert_eq!(stream.publish(changes).unwrap(), !pending);
        pending = true;
        // Include 70 skipped updates to overflow a sparse damage list.
        if n == 0 || n == 158 || (n > 70 && n % 5 <= 1) {
            IMAGE_SERVER.with_borrow_mut(|s| {
                let c = &mut s.as_mut().unwrap().2;
                c.invalidate_presented_framebuffers(id, false);
                while c.render_if_needed() {}
            });
            pending = false;
            for y in 0..96 {
                for x in 0..128 {
                    assert_eq!(
                        pixels[(140 + 30 + y) * 800 + 120 + 4 + x] & 0xffffff,
                        expected[y * 128 + x],
                        "frame={n} x={x} y={y}"
                    );
                }
            }
        }
    }
    stream.close().unwrap();
    gpu_mock::caller(DESKTOP);
    IMAGE_SERVER.with_borrow_mut(|s| s.take().unwrap().2.destroy_window(OWNER, id).unwrap());
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn multiple_windows_share_a_session_but_never_recycle_one_anothers_slots() {
    gpu_mock::reset();
    let (mut c, _pixels) = setup();
    let windows: [Word; 5] =
        std::array::from_fn(|_| c.create_window(OWNER, 120, 140, 128, 96).unwrap());
    IMAGE_SERVER.with_borrow_mut(|s| *s = Some((OWNER, DESKTOP, c)));
    gpu_mock::caller(OWNER);
    let mut session = Session::open(20).unwrap();
    let mut pairs =
        windows.map(|id| honoka_api::ImageSwapchain::open_in(&session, 20, id, 128, 96).unwrap());
    let mut addresses = std::collections::BTreeSet::new();
    for pair in &mut pairs {
        for _ in 0..2 {
            let address = pair.buffers().unwrap().0.address();
            assert!(addresses.insert(address));
            pair.present(&[]).unwrap();
        }
    }
    pairs[1].close().unwrap();
    assert!(pairs[1].buffers().is_err());
    pairs[3].present(&[]).unwrap();
    assert_eq!(pairs[3].commits(), 3);
    drop(pairs);
    let (buffer, _) = session.buffer(4096, BUFFER_RIGHTS).unwrap();
    session.release(buffer).unwrap();
    session.close().unwrap();
    gpu_mock::caller(DESKTOP);
    IMAGE_SERVER.with_borrow_mut(|s| {
        let mut c = s.take().unwrap().2;
        for id in windows {
            c.destroy_window(OWNER, id).unwrap();
        }
    });
    assert_eq!(gpu_mock::live(), 0);
}
