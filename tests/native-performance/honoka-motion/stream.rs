use super::*;
use honoka_api::{
    scanout, ImageStream, HONOKA_REQUEST_ABORT_IMAGES as ABORT,
    HONOKA_REQUEST_MAP_SCANOUT_IMAGE as MAP, HONOKA_REQUEST_OPEN_SCANOUT_STREAM as OPEN,
};

const OWNER: Word = 43;
const DESKTOP: Word = 42;

fn desktop(cursor: bool, delay: Word) -> (Compositor, Word) {
    gpu_mock::reset();
    gpu_mock::FAKE.with_borrow_mut(|f| {
        f.display_layout = gpu::Layout::new(800, 600, 3200);
        f.batch_supported = true;
        f.direct = true;
        f.direct_only = true;
        f.display_owner = DESKTOP;
        f.cursor_support = cursor;
        f.queue_delay = Some(delay);
        f.pollable = true;
    });
    let mut fb = framebuffer::Framebuffer::try_gpu(1, gpu_screen())
        .unwrap()
        .unwrap();
    fb.enable_transactions().unwrap();
    let mut c = setup_framebuffer(fb);
    c.enable_queued_scanout();
    let id = c.create_window(OWNER, 0, 0, 800, 600).unwrap();
    c.set_framebuffer_mode(OWNER, id, 800, 600).unwrap();
    toggle(&mut c);
    (c, id)
}

fn toggle(c: &mut Compositor) {
    for pressed in [true, false] {
        c.process_input(InputEvent::Key {
            code: 0x57,
            pressed,
        });
    }
}

fn open(c: Compositor, id: Word) -> (Compositor, ImageStream) {
    IMAGE_SERVER.with_borrow_mut(|s| *s = Some((OWNER, DESKTOP, c)));
    gpu_mock::caller(OWNER);
    let stream = ImageStream::open(20, 21, id, 800, 600).unwrap();
    gpu_mock::caller(DESKTOP);
    (
        IMAGE_SERVER.with_borrow_mut(|s| s.take().unwrap().2),
        stream,
    )
}

fn publish(stream: &mut ImageStream, color: u32) -> (Word, bool) {
    let (addr, previous) = stream.buffers(true).unwrap();
    assert_ne!(Some(addr), previous);
    unsafe { std::slice::from_raw_parts_mut(addr as *mut u32, 800 * 600) }.fill(color);
    (addr, stream.publish([&[]; scanout::SLOTS]).unwrap())
}

fn displayed() -> Word {
    gpu_mock::FAKE.with_borrow(|f| f.scanout_address)
}

fn pixel(base: Word, x: Word, y: Word) -> u32 {
    unsafe { (base as *const u32).add(y * 800 + x).read() }
}

fn pump(c: &mut Compositor, id: Word) {
    c.invalidate_presented_framebuffers(id, false);
    while c.render_if_needed() {}
}

#[test]
fn direct_stream_coalesces_while_both_display_planes_are_pinned() {
    let (c, id) = desktop(true, 8);
    let (mut c, mut stream) = open(c, id);
    let (first, wake) = publish(&mut stream, 1);
    assert!(wake);
    pump(&mut c, id);
    c.poll_scanout();
    assert_eq!(displayed(), first);
    let (second, wake) = publish(&mut stream, 2);
    assert!(wake);
    pump(&mut c, id);
    assert_eq!(displayed(), first);
    let mut latest = 0;
    for color in 3..=18 {
        let (addr, wake) = publish(&mut stream, color);
        assert_eq!(wake, color == 3);
        assert_ne!(addr, first);
        assert_ne!(addr, second);
        latest = addr;
        if wake {
            pump(&mut c, id);
        }
        assert!(!c.can_render_ahead());
    }
    gpu_mock::FAKE.with_borrow_mut(|f| f.retry_us = Some(300));
    c.poll_scanout();
    assert_eq!(displayed(), first);
    assert_eq!(pixel(first, 799, 599), 1);
    assert_eq!(pixel(second, 799, 599), 2);
    c.poll_scanout();
    assert_eq!(displayed(), second);
    // A single already consumed notification must be sufficient.
    assert!(c.has_pending_render());
    while c.render_if_needed() {}
    c.poll_scanout();
    assert_eq!(displayed(), latest);
    assert_eq!(pixel(latest, 799, 599), 18);
    assert_eq!(stream.commits(), 18);
    assert!(c.image_request(OWNER, ABORT, [id, 0, 0, 0]).is_err());
}

#[test]
fn direct_stream_reverts_to_composition_for_overlays_and_f11() {
    let (c, id) = desktop(true, 0);
    let (mut c, mut stream) = open(c, id);
    let (frame, _) = publish(&mut stream, 0x31af54);
    pump(&mut c, id);
    assert_eq!(displayed(), frame);
    let overlay = c.create_window(55, 100, 120, 90, 80).unwrap();
    while c.render_if_needed() {}
    assert_ne!(displayed(), frame);
    assert_eq!(pixel(displayed(), 799, 599) & 0xffffff, 0x31af54);
    assert_ne!(pixel(displayed(), 130, 125) & 0xffffff, 0x31af54);
    c.destroy_window(55, overlay).unwrap();
    while c.render_if_needed() {}
    assert_eq!(displayed(), frame);
    c.set_window_opacity(OWNER, id, 128).unwrap();
    while c.render_if_needed() {}
    assert_ne!(displayed(), frame);
    c.set_window_opacity(OWNER, id, honoka_api::HONOKA_WINDOW_OPACITY_OPAQUE.into())
        .unwrap();
    while c.render_if_needed() {}
    assert_eq!(displayed(), frame);
    // Closing the overlaid window clears keyboard focus.
    c.process_input(button(true));
    c.process_input(button(false));
    toggle(&mut c);
    while c.render_if_needed() {}
    assert_ne!(displayed(), frame);
    toggle(&mut c);
    while c.render_if_needed() {}
    assert_eq!(displayed(), frame);
}

#[test]
fn direct_stream_retains_queued_and_latched_planes_through_close() {
    let (c, id) = desktop(true, 8);
    let baseline = gpu_mock::live();
    let (mut c, mut stream) = open(c, id);
    let (a, _) = publish(&mut stream, 1);
    pump(&mut c, id);
    c.retire_scanout();
    let (b, _) = publish(&mut stream, 2);
    pump(&mut c, id);
    drop(stream);
    c.destroy_window(OWNER, id).unwrap();
    assert_eq!(gpu_mock::live(), baseline + 2);
    assert_eq!(displayed(), a);
    c.retire_scanout();
    assert_eq!(displayed(), b);
    assert_eq!(gpu_mock::live(), baseline + 1);
    while c.render_if_needed() {}
    c.retire_scanout();
    assert_eq!(gpu_mock::live(), baseline);
}

#[test]
fn direct_stream_only_maps_for_owner_once_and_unwinds_partial_setup() {
    let (mut c, id) = desktop(true, 8);
    let baseline = gpu_mock::live();
    assert!(c.image_request(DESKTOP, OPEN, [id, 800, 600, 0]).is_err());
    assert!(c.image_request(OWNER, OPEN, [id, 799, 600, 0]).is_err());
    let (page, count) = c.image_request(OWNER, OPEN, [id, 800, 600, 0]).unwrap();
    assert_eq!(count, honoka_api::HONOKA_IMAGE_DAMAGE_BYTES);
    assert!(c.image_request(OWNER, MAP, [id, 1, 0, 0]).is_err());
    assert!(c.image_request(DESKTOP, MAP, [id, 0, 0, 0]).is_err());
    let (base, bytes) = c.image_request(OWNER, MAP, [id, 0, 0, 0]).unwrap();
    assert!(c.image_request(OWNER, MAP, [id, 0, 0, 0]).is_err());
    assert_eq!(gpu_mock::live(), baseline + 4);
    c.image_request(OWNER, ABORT, [id, 0, 0, 0]).unwrap();
    assert_eq!(gpu_mock::live(), baseline + 1);
    request_mapping_release(base, bytes).unwrap();
    request_mapping_release(page, honoka_api::HONOKA_IMAGE_DAMAGE_BYTES).unwrap();
    assert_eq!(gpu_mock::live(), baseline);
    c.image_request(OWNER, OPEN, [id, 800, 600, 0]).unwrap();
}

#[test]
fn direct_stream_keeps_a_software_cursor_visible() {
    let (c, id) = desktop(false, 0);
    let (mut c, mut stream) = open(c, id);
    let (frame, _) = publish(&mut stream, 0x31af54);
    pump(&mut c, id);
    assert_eq!(displayed(), frame);
    assert_eq!(pixel(displayed(), 799, 599) & 0xffffff, 0x31af54);
    assert!((600..620).any(|x| (300..330).any(|y| pixel(frame, x, y) != 0x31af54)));
    c.set_clock(0, 0, 1);
    assert!(
        !c.has_pending_render(),
        "a hidden clock displaced the fullscreen plane"
    );
    c.process_input(move_by(100, 50));
    while c.render_if_needed() {}
    assert_ne!(displayed(), frame);
    for y in 300..330 {
        for x in 600..620 {
            assert_eq!(pixel(displayed(), x, y) & 0xffffff, 0x31af54);
        }
    }
}

#[test]
fn direct_stream_sparse_repairs_get_the_clean_image_even_before_latch() {
    let (c, id) = desktop(false, 7);
    let (mut c, mut stream) = open(c, id);
    let (first, _) = publish(&mut stream, 0x112233);
    pump(&mut c, id);
    let pixels = |base: Word| unsafe { std::slice::from_raw_parts(base as *const u32, 800 * 600) };
    assert!(pixels(first).iter().any(|p| *p != 0x112233));
    IMAGE_SERVER.with_borrow_mut(|s| *s = Some((OWNER, DESKTOP, c)));
    gpu_mock::caller(OWNER);
    let (_, clean) = stream.buffers(false).unwrap();
    let clean = clean.unwrap();
    assert_ne!(clean, first);
    assert!(pixels(clean).iter().all(|p| *p == 0x112233));
    assert!(pixels(first).iter().any(|p| *p != 0x112233));
    let mut c = IMAGE_SERVER.with_borrow_mut(|s| s.take().unwrap().2);
    gpu_mock::caller(DESKTOP);
    c.retire_scanout();
    assert_eq!(displayed(), first);
    let mut reused = false;
    for color in 1..9 {
        if stream.buffers(true).unwrap().0 == first {
            reused = true;
            assert!(stream.needs_repair().unwrap());
        }
        publish(&mut stream, color);
        pump(&mut c, id);
        c.retire_scanout();
    }
    assert!(reused);
}

#[test]
fn direct_stream_does_not_overlay_if_a_repair_starts_before_presentation() {
    let (c, id) = desktop(false, 0);
    let (mut c, mut stream) = open(c, id);
    let (frame, _) = publish(&mut stream, 0x334455);
    c.invalidate_presented_framebuffers(id, false);
    assert_eq!(stream.buffers(false).unwrap().1, Some(frame));
    while c.render_if_needed() {}
    assert_ne!(displayed(), frame);
    assert!(
        unsafe { std::slice::from_raw_parts(frame as *const u32, 800 * 600) }
            .iter()
            .all(|p| *p == 0x334455)
    );
}

#[test]
fn direct_stream_pins_slots_when_flip_completion_is_lost() {
    let (c, id) = desktop(true, 6);
    let (mut c, mut stream) = open(c, id);
    let (front, _) = publish(&mut stream, 1);
    pump(&mut c, id);
    c.poll_scanout();
    let (queued, _) = publish(&mut stream, 2);
    pump(&mut c, id);
    gpu_mock::FAKE.with_borrow_mut(|f| f.fail_work = true);
    c.poll_scanout();
    for i in 3..=10 {
        let (next, _) = publish(&mut stream, i);
        assert_ne!(next, front);
        assert_ne!(next, queued);
        c.invalidate_presented_framebuffers(id, false);
    }
    assert_eq!(pixel(front, 799, 599), 1);
    assert_eq!(pixel(queued, 799, 599), 2);
}

#[test]
fn direct_stream_allocation_failure_returns_to_the_regular_mailbox() {
    let (c, id) = desktop(true, 0);
    let baseline = gpu_mock::live();
    gpu_mock::FAKE.with_borrow_mut(|f| f.no_scanout_memory = true);
    let (mut c, mut stream) = open(c, id);
    assert_eq!(gpu_mock::live(), baseline + 3);
    let (addr, _) = publish(&mut stream, 0x5eb19e);
    pump(&mut c, id);
    assert_ne!(displayed(), addr);
    assert_eq!(pixel(displayed(), 799, 599) & 0xffffff, 0x5eb19e);
}

#[test]
fn exchange_preserves_two_readers_for_all_short_publish_and_release_orders() {
    use std::sync::atomic::Ordering::Relaxed;
    for schedule in 0u32..3u32.pow(9) {
        let mut steps = schedule;
        let channel: scanout::Exchange = unsafe { std::mem::zeroed() };
        channel.init();
        let mut held = [scanout::READER, scanout::SPARE];
        let mut writer = scanout::WRITER;
        let mut ready = None;
        for seq in 1..=9 {
            match steps % 3 {
                0 => {
                    assert!(!held.contains(&writer));
                    channel.frames[writer].sequence.store(seq, Relaxed);
                    let (next, wake) = channel.publish(writer).unwrap();
                    assert_eq!(wake, ready.is_none());
                    ready = Some((writer, seq));
                    writer = next;
                }
                i => {
                    let release = i as usize - 1;
                    let new = channel.acquire(held[release], held[1 - release]).unwrap();
                    assert_eq!(new, ready.map(|(slot, _)| slot));
                    if let Some((slot, seq)) = ready.take() {
                        assert_eq!(channel.frames[slot].sequence.load(Relaxed), seq);
                        held[release] = slot;
                    }
                }
            }
            assert_ne!(held[0], held[1]);
            assert!(!held.contains(&writer));
            steps /= 3;
        }
    }
}

#[path = "../../../nanami/servers/apps/alter/shared/src/personality/linux/drm_repair.rs"]
mod repair;

#[test]
fn sparse_kms_repairs_after_a_cursor_and_skipped_full_frames_leave_no_trails() {
    let (c, id) = desktop(false, 4);
    let (mut c, mut stream) = open(c, id);
    let mut stale: [repair::Damage; scanout::SLOTS] = Default::default();
    let mut expected = vec![0u32; 800 * 600];
    for n in 0..36 {
        let full = n % 5 == 0;
        let x = (n * 47) % 781;
        let rect = if full {
            [0, 0, 800, 600]
        } else {
            [x, 302, x + 19, 335]
        };
        let index = stream.writable_index().unwrap();
        if !full && stream.needs_repair().unwrap() {
            stale[index].full(800, 600);
        }
        IMAGE_SERVER.with_borrow_mut(|s| *s = Some((OWNER, DESKTOP, c)));
        gpu_mock::caller(OWNER);
        let (back, front) = stream.buffers(full).unwrap();
        gpu_mock::caller(DESKTOP);
        c = IMAGE_SERVER.with_borrow_mut(|s| s.take().unwrap().2);
        if let Some(last) = front {
            unsafe { stale[index].repair(last, back, 800, core::iter::once(rect)) };
        }
        let image = unsafe { std::slice::from_raw_parts_mut(back as *mut u32, 800 * 600) };
        for y in rect[1]..rect[3] {
            let range = y * 800 + rect[0]..y * 800 + rect[2];
            image[range.clone()].fill(n as u32);
            expected[range].fill(n as u32);
        }
        assert!(image == expected, "cursor leaked into guest at frame {n}");
        for (i, delta) in stale.iter_mut().enumerate() {
            if i == index {
                delta.clear();
            } else {
                delta.extend(core::iter::once(rect), 800, 600);
            }
        }
        stream
            .publish(std::array::from_fn(|i| {
                if stale[i].is_full(800, 600) {
                    &[][..]
                } else {
                    stale[i].rects()
                }
            }))
            .unwrap();
        if n % 5 != 2 {
            pump(&mut c, id);
            c.retire_scanout();
            while c.render_if_needed() {}
            c.retire_scanout();
            assert_eq!(pixel(displayed(), x, 331) & 0xffffff, n as u32);
        }
    }
}
