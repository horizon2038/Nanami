#![allow(dead_code, unused_attributes)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
pub use std::println;
pub type Word = usize;
pub use nanami_uapi::{device, RequestError};
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = 2;
#[path = "../../nanami/servers/libs/nanami-client/src/gpu.rs"]
mod client;
#[path = "../../nanami/servers/apps/nanami-info/src/display_bench.rs"]
mod display_bench;
#[path = "../../nanami/servers/apps/nanami-info/src/renderer_info.rs"]
mod renderer_info;
#[path = "gpu/mock.rs"]
mod mock;
#[path = "gpu/endpoint.rs"]
mod endpoint;
#[path = "gpu/render.rs"]
mod render;
pub mod gpu {
    pub use super::client::*;
}
pub mod timer {
    use crate::{RequestError, Word};
    pub use nanami_uapi::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT;

    pub fn timer_service_sleep_milliseconds(
        _: Word,
        milliseconds: Word,
    ) -> Result<(), RequestError> {
        assert_eq!(milliseconds, 1);
        crate::mock::FAKE.with_borrow_mut(|fake| fake.shared_sleeps += 1);
        Ok(())
    }

    pub fn timer_service_sleep_on_notification_milliseconds(
        _: Word,
        milliseconds: Word,
        slot: Word,
    ) -> Result<(), RequestError> {
        assert_eq!(milliseconds, 1);
        crate::mock::FAKE.with_borrow_mut(|fake| {
            assert_eq!(
                fake.delay_notification,
                Some((slot, TIMER_NOTIFICATION_IDENTIFIER_BIT))
            );
            fake.private_sleeps += 1;
            if let Some(frame) = &mut fake.pipe {
                *frame = frame.wrapping_add(fake.frames_per_park);
            }
        });
        Ok(())
    }

    // A deterministic clock for checking measurement arithmetic and request
    // ordering, not for estimating native CPU or GPU performance.
    pub struct MonotonicReader {
        ticks: Word,
    }
    impl MonotonicReader {
        pub fn new() -> Self {
            Self { ticks: 0 }
        }
        pub fn sample(&mut self, provider: Word) -> Result<(Word, Word), RequestError> {
            if provider == 0 {
                return Err(RequestError::InvalidArgument);
            }
            self.ticks += 1_000_000;
            Ok((self.ticks, 1_000_000_000))
        }
        pub fn uses_local_counter(&self) -> bool {
            false
        }
    }
}
pub fn request_notification_port_create(slot: Word, badge: Word) -> Result<(), RequestError> {
    mock::FAKE.with_borrow_mut(|fake| {
        if fake.fail_notification {
            return Err(RequestError::Transport);
        }
        assert_eq!(slot, 26);
        assert!(fake.delay_notification.replace((slot, badge)).is_none());
        Ok(())
    })
}
pub fn request_process_alive(peer: Word) -> Result<bool, RequestError> {
    Ok(mock::FAKE.with_borrow(|fake| !fake.dead_owners.contains(&peer)))
}
pub fn request_shared_memory(peer: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    mock::shared(peer, bytes)
}
pub fn request_mapping_release(address: Word, bytes: Word) -> Result<(), RequestError> {
    assert!(mock::release_if_owned(address, bytes));
    Ok(())
}
fn call_port(
    _: Word,
    code: Word,
    a: Word,
    b: Word,
    c: Word,
    d: Word,
    words: u8,
) -> Result<(Word, Word, Word), RequestError> {
    mock::call(code, [a, b, c, d], words)
}
use client::*;
fn surface() -> Surface {
    create(
        20,
        Layout::new(80, 40, 384).unwrap(),
        info(20).unwrap().accelerated,
    )
    .unwrap()
}
fn rect(x: Word, y: Word, width: Word, height: Word) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn production_client_and_provider_fill_copy_and_present_with_padded_rows() {
    mock::reset();
    assert_eq!(
        info(20).unwrap(),
        Info {
            supported: CAP_ALL,
            accelerated: 0
        }
    );
    let source = surface();
    let target = surface();
    fill(&source, rect(2, 3, 7, 9), 0xaabbccdd).unwrap();
    copy(&source, &target, rect(2, 3, 7, 9), 11, 12).unwrap();
    present(&target, rect(11, 12, 7, 9)).unwrap();
    let pixels = unsafe {
        std::slice::from_raw_parts(target.address as *const u32, target.layout.bytes / 4)
    };
    for y in 0..40 {
        for x in 0..96 {
            let expected = if (12..21).contains(&y) && (11..18).contains(&x) {
                0xaabbccdd
            } else {
                0
            };
            assert_eq!(pixels[y * 96 + x], expected);
        }
    }
    destroy(&source).unwrap();
    destroy(&target).unwrap();
    assert!(fill(&target, rect(0, 0, 1, 1), 1).is_err());
}

#[test]
fn handles_are_owner_scoped_and_destroyed_identifiers_never_alias_new_buffers() {
    mock::reset();
    let first = surface();
    mock::caller(43);
    assert_eq!(
        fill(&first, rect(0, 0, 1, 1), 1),
        Err(RequestError::Status(2))
    );
    assert_eq!(destroy(&first), Err(RequestError::Status(2)));
    mock::caller(42);
    destroy(&first).unwrap();
    let second = surface();
    assert_ne!(first.id, second.id);
    assert!(present(&first, rect(0, 0, 1, 1)).is_err());
    destroy(&second).unwrap();
}

#[test]
fn sparse_present_validates_all_rectangles_and_owner_before_dispatch() {
    mock::reset();
    let surface = surface();
    let rects = [rect(0, 0, 1, 1), rect(79, 39, 1, 1), rect(3, 7, 5, 8)];
    assert_eq!(
        present_batch(&surface, &rects),
        Err(RequestError::Status(4))
    );
    mock::FAKE.with(|fake| fake.borrow_mut().batch_supported = true);
    mock::caller(43);
    assert_eq!(
        present_batch(&surface, &rects),
        Err(RequestError::Status(2))
    );
    mock::caller(42);
    let packed = rects[0].packed(surface.layout).unwrap();
    let invalid = rect(80, 0, 1, 1)
        .packed(Layout::new(96, 40, 384).unwrap())
        .unwrap();
    for args in [
        [surface.id, 0, 0, 0],
        [surface.id, packed, 0, packed],
        [surface.id, packed, packed, invalid],
        [surface.id, packed, 1, 0],
    ] {
        assert_eq!(mock::call(PRESENT_BATCH, args, 5).unwrap().0, 1);
    }
    assert!(present_batch(&surface, &[]).is_err());
    assert!(present_batch(&surface, &[rects[0]; 4]).is_err());
    mock::FAKE.with(|fake| assert!(fake.borrow().batches.is_empty()));
    for count in 1..=rects.len() {
        present_batch(&surface, &rects[..count]).unwrap();
    }
    mock::FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.presents, 3);
        assert_eq!(fake.batches, [&rects[..1], &rects[..2], &rects[..3]]);
    });
    destroy(&surface).unwrap();
}

#[test]
fn allocation_pressure_retires_dead_clients_without_reusing_stale_handles() {
    mock::reset();
    let old: Vec<_> = (0..16).map(|_| surface()).collect();
    mock::FAKE.with(|fake| {
        fake.borrow_mut().dead_owners.insert(42);
    });
    mock::caller(43);
    let new = surface();
    assert!(old.iter().all(|surface| surface.id != new.id));
    assert!(fill(&old[0], rect(0, 0, 1, 1), 0).is_err());
    destroy(&new).unwrap();
}

#[test]
fn malformed_rectangles_formats_and_overlapping_copy_have_no_side_effects() {
    mock::reset();
    let buffer = surface();
    for invalid in [
        rect(80, 0, 1, 1),
        rect(0, 40, 1, 1),
        rect(0, 0, 0, 1),
        rect(79, 0, 2, 1),
    ] {
        assert!(fill(&buffer, invalid, 3).is_err());
    }
    assert!(copy(&buffer, &buffer, rect(0, 0, 4, 4), 1, 1).is_err());
    assert_eq!(
        mock::call(CREATE, [10 | (10 << 32), 64, 99, 0], 4)
            .unwrap()
            .0,
        4
    );
    mock::FAKE.with(|fake| assert_eq!((fake.borrow().fills, fake.borrow().copies), (0, 0)));
    destroy(&buffer).unwrap();
}

#[test]
fn buffer_limits_and_uncertain_destroy_retire_handles_without_reuse() {
    mock::reset();
    let buffers: Vec<_> = (0..16).map(|_| surface()).collect();
    assert!(create(20, buffers[0].layout, 0).is_err());
    destroy(&buffers[0]).unwrap();
    let replacement = surface();
    assert_ne!(replacement.id, buffers[0].id);
    mock::FAKE.with(|fake| fake.borrow_mut().fail_release = true);
    assert!(destroy(&replacement).is_err());
    assert!(fill(&replacement, rect(0, 0, 1, 1), 1).is_err());
    mock::FAKE.with(|fake| fake.borrow_mut().fail_release = false);
    for buffer in &buffers[1..] {
        destroy(buffer).unwrap();
    }
}

#[test]
fn layout_and_capability_decoders_reject_overflow_reserved_bits_and_false_acceleration() {
    for dimensions in [
        (0, 1, 64),
        (1, 0, 64),
        (8193, 1, 0),
        (1, 8193, 0),
        (1, 1, 63),
        (8192, 1, 0),
        (1, 1, usize::MAX),
    ] {
        assert!(Layout::new(dimensions.0, dimensions.1, dimensions.2).is_none());
    }
    assert!(Info::decode(1 | (1 << 16), 2 | (1 << 16)).is_none());
    assert!(Info::decode(2 | (7 << 16), 1 << 16).is_none());
    assert!(Info::decode(1 | (0xff << 16), 1 << 16).is_none());
}

#[test]
fn offscreen_measurement_never_presents_and_releases_completed_work() {
    mock::reset();
    let mut output = String::new();
    display_bench::run(20, 24, &mut output).unwrap();
    assert!(output.contains("timer RPC (overhead included)"));
    assert!(output.contains("GET_INFO API: 62 us/op"));
    assert!(output.contains("1ms timer sleep: 62 us/op"));
    assert!(output.contains("1ms private timer sleep: 62 us/op"));
    assert!(output.contains("CPU fill 256 KiB: 62 us/op"));
    assert!(output.contains("CPU copy 128 KiB: 62 us/op"));
    assert!(output.contains("FILL API 1x1: 62 us/op"));
    assert!(output.contains("FILL API 256x256: 62 us/op"));
    assert!(output.contains("COPY API 1x1: 62 us/op"));
    assert!(output.contains("COPY API 256x128: 62 us/op"));
    mock::FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.shared_sleeps, 17);
        assert_eq!(fake.private_sleeps, 17);
        assert_eq!(fake.fills, 34);
        assert_eq!(fake.copies, 34);
        assert_eq!(fake.presents, 0);
        assert_eq!(fake.calls.iter().filter(|call| call.0 == CREATE).count(), 1);
        assert_eq!(
            fake.calls.iter().filter(|call| call.0 == DESTROY).count(),
            1
        );
        assert!(fake
            .calls
            .iter()
            .all(|call| call.0 != PRESENT && call.0 != PRESENT_BATCH));
    });
}

#[test]
fn offscreen_measurement_reports_private_notification_failure_before_gpu_allocation() {
    mock::reset();
    mock::FAKE.with_borrow_mut(|fake| fake.fail_notification = true);
    assert_eq!(
        display_bench::run(20, 24, &mut String::new()),
        Err(RequestError::Transport)
    );
    mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.private_sleeps, 0);
        assert!(fake.calls.iter().all(|call| call.0 == GET_INFO));
    });
}

#[test]
fn offscreen_measurement_retains_uncertain_work_instead_of_freeing_backing() {
    mock::reset();
    mock::FAKE.with(|fake| fake.borrow_mut().fail_work = true);
    let mut output = String::new();
    assert!(display_bench::run(20, 24, &mut output).is_err());
    assert!(output.contains("measurement failed; buffer retained"));
    mock::FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.fills, 1);
        assert_eq!(fake.presents, 0);
        assert!(fake.calls.iter().all(|call| call.0 != DESTROY));
    });
}

#[test]
fn offscreen_measurement_requires_a_clock_before_allocating() {
    mock::reset();
    assert_eq!(
        display_bench::run(20, 0, &mut String::new()),
        Err(RequestError::InvalidArgument)
    );
    mock::FAKE.with(|fake| {
        assert!(fake.borrow().calls.iter().all(|call| call.0 == GET_INFO));
    });
}

#[test]
fn cursor_needs_a_primary_lease_and_moves_without_primary_damage() {
    use display::Cursor;
    mock::reset();
    let show = || Cursor::show(1, 79, 39, |x, y| 0xff00_0033 + x as u32 + y as u32);
    assert!(show().is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.cursor_support = true);
    assert!(show().is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.display_owner = 42);
    let cursor = show().unwrap();
    let id = mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.cursor_updates, [(79, 39, 0xff00_0033, true)]);
        fake.calls.last().unwrap().1[0]
    });
    assert!(show().is_err());
    assert!(cursor.move_to(80, 0).is_err());
    assert!(cursor.move_to(0, 40).is_err());
    mock::caller(7);
    assert!(cursor.move_to(5, 4).is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.display_owner = 7);
    assert!(cursor.move_to(5, 4).is_err());
    mock::caller(42);
    assert!(cursor.move_to(5, 4).is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.display_owner = 42);
    assert_ne!(mock::call(display::MOVE_CURSOR, [id, 0, 1, 0], 3).unwrap().0, 0);
    assert_ne!(mock::call(display::IMPORT_IMAGE, [id, display::XRGB8888 as Word, 0, 0], 5).unwrap().0, 0);
    cursor.move_to(0, 1).unwrap();
    cursor.hide().unwrap();
    assert_ne!(mock::call(display::MOVE_CURSOR, [id, 0, 0, 0], 3).unwrap().0, 0);
    mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.cursor_updates.len(), 2);
        assert_eq!(fake.cursor_updates[1], (0, 1, 0xff00_0033, false));
        assert_eq!(fake.cursor_hides, 1);
        assert_eq!(fake.presents, 0);
    });
}

#[test]
fn cursor_hotspot_is_validated_before_upload_and_latched_until_retirement() {
    use display::{Cursor, SET_CURSOR, TEST_CURSOR};
    mock::reset();
    mock::FAKE.with_borrow_mut(|fake| {
        fake.cursor_support = true;
        fake.display_owner = 42;
    });
    // A legacy provider and an out-of-bounds hotspot fail before writing any pixels.
    for hot in [[1, 1], [64, 0], [0, 64], [Word::MAX, 0]] {
        assert!(Cursor::show_with_hotspot(1, 0, 0, hot, |_, _| panic!("upload")).is_err());
    }
    mock::FAKE.with_borrow_mut(|fake| {
        assert!(fake.cursor_updates.is_empty());
        fake.cursor_hotspots = true;
    });
    let (status, id, _) = mock::call(
        display::CREATE_CURSOR, [64 | (64 << 32), 256, display::ARGB8888 as Word, 0], 4,
    ).unwrap();
    assert_eq!(status, 0);
    for code in [TEST_CURSOR, SET_CURSOR] {
        for hot in [64, 64 << 32, Word::MAX] {
            assert_ne!(mock::call(code, [id, 0, hot, 0], 4).unwrap().0, 0);
        }
    }
    assert_eq!(mock::call(DESTROY, [id, 0, 0, 0], 2).unwrap().0, 0);
    let cursor = Cursor::show_with_hotspot(1, 0, 0, [63, 12], |_, _| 0xff66_7788).unwrap();
    cursor.move_to(79, 39).unwrap();
    mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.last_hotspot, [63, 12]);
        assert_eq!(fake.cursor_updates, [(0, 0, 0xff66_7788, true), (79, 39, 0xff66_7788, false)]);
        let (request, args, words) = fake.calls.last().copied().unwrap();
        assert_eq!((request, words), (display::MOVE_CURSOR, 3));
        assert_eq!(args[2..], [0, 0]);
    });
    cursor.hide().unwrap();
    Cursor::show(1, 0, 0, |_, _| 0).unwrap().hide().unwrap();
    mock::FAKE.with_borrow(|fake| assert_eq!(fake.last_hotspot, [0, 0]));
}

#[test]
fn cursor_replacement_reuses_one_allocation_and_waits_for_each_hide() {
    use display::{Cursor, CREATE_CURSOR, PREPARE_CURSOR_UPDATE, SET_CURSOR};
    mock::reset();
    mock::FAKE.with_borrow_mut(|fake| {
        fake.cursor_support = true;
        fake.cursor_hotspots = true;
        fake.cursor_reuse = true;
        fake.display_owner = 42;
    });
    assert!(mock::provider::Service::handles(PREPARE_CURSOR_UPDATE));
    let mut cursor = Cursor::show(1, 0, 0, |_, _| 0xff00_0000).unwrap();
    for i in 1..=128 {
        let hot = [i % 64, i * 2 % 64];
        cursor = cursor.replace(15, 17, hot, |x, y| {
            if (x, y) == (0, 0) {
                mock::FAKE.with_borrow(|fake| assert_eq!(fake.cursor_hides, i));
            }
            0xff00_0000 + i as u32
        }).unwrap();
        cursor.move_to(13, 14).unwrap();
        mock::FAKE.with_borrow(|fake| {
            assert_eq!(fake.last_hotspot, hot);
            assert_eq!(fake.cursor_updates[2*i - 1], (15, 17, 0xff00_0000 + i as u32, true));
            assert_eq!(fake.cursor_updates[2*i], (13, 14, 0xff00_0000 + i as u32, false));
        });
    }
    cursor.hide().unwrap();
    mock::FAKE.with_borrow(|fake| {
        let count = |op| fake.calls.iter().filter(|call| call.0 == op).count();
        assert_eq!((count(CREATE_CURSOR), count(DESTROY)), (1, 1));
        assert_eq!((count(PREPARE_CURSOR_UPDATE), count(SET_CURSOR)), (128, 129));
        assert_eq!(fake.cursor_hides, 129);
    });
}

#[test]
fn prepare_cursor_update_checks_the_active_lease_and_keeps_uncertain_backing_pinned() {
    use display::{CREATE_CURSOR, MOVE_CURSOR, PREPARE_CURSOR_UPDATE, SET_CURSOR};
    mock::reset();
    mock::FAKE.with_borrow_mut(|fake| {
        fake.cursor_support = true;
        fake.display_owner = 42;
    });
    let create = || {
        let (status, id, _) = mock::call(CREATE_CURSOR,
            [64 | (64 << 32), 256, display::ARGB8888 as Word, 0], 4).unwrap();
        assert_eq!(status, 0);
        [id, 0, 0, 0]
    };
    let current = create();
    let other = create();
    let prepare = |args: [Word; 4]| mock::call(PREPARE_CURSOR_UPDATE,
        args, if args[2] == 0 { 3 } else { 4 }).unwrap().0;
    assert_eq!(mock::call(SET_CURSOR, current, 3).unwrap().0, 0);
    assert_ne!(prepare(current), 0);
    mock::FAKE.with_borrow_mut(|f| f.cursor_reuse = true);
    assert_ne!(prepare(other), 0);
    mock::caller(43);
    assert_ne!(prepare(current), 0);
    mock::caller(42);
    for bad in [[current[0], 80, 0, 0], [current[0], 0, 1, 0], [current[0], 0, 0, 1]] {
        assert_ne!(prepare(bad), 0);
    }
    mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.cursor_hides, 0);
        fake.cursor_hotspots = true;
        fake.fail_release = true;
    });
    assert_ne!(prepare([current[0], 0, 64 << 32, 0]), 0);
    assert_eq!(mock::call(MOVE_CURSOR, current, 3).unwrap().0, 0);
    assert_ne!(prepare(current), 0);
    assert_ne!(prepare(current), 0);
    assert_ne!(mock::call(MOVE_CURSOR, current, 3).unwrap().0, 0);
    assert_ne!(mock::call(SET_CURSOR, other, 3).unwrap().0, 0);
    mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.cursor_hides, 1);
        fake.fail_release = false;
    });
    assert_eq!(mock::call(DESTROY, current, 2).unwrap().0, 0);
    assert_eq!(mock::call(SET_CURSOR, other, 3).unwrap().0, 0);
    assert_eq!(prepare(other), 0);
    assert_ne!(prepare(other), 0);
    assert_ne!(mock::call(MOVE_CURSOR, other, 3).unwrap().0, 0);
    assert_eq!(mock::call(DESTROY, other, 2).unwrap().0, 0);
}

#[test]
fn failed_cursor_prepare_never_writes_pixels() {
    for reuse in [false, true] {
        mock::reset();
        mock::FAKE.with_borrow_mut(|fake| {
            fake.cursor_support = true;
            fake.cursor_reuse = reuse;
            fake.display_owner = 42;
        });
        let c = display::Cursor::show(1, 0, 0, |_, _| 0).unwrap();
        mock::FAKE.with_borrow_mut(|f| f.fail_release = reuse);
        assert!(c.replace(1, 1, [0, 0], |_, _| panic!("write before retirement")).is_err());
    }
    mock::reset();
}

#[test]
fn cursor_retains_uncertain_dma_until_hide_is_acknowledged() {
    mock::reset();
    mock::FAKE.with_borrow_mut(|fake| {
        fake.cursor_support = true;
        fake.display_owner = 42;
        fake.fail_work = true;
        fake.fail_release = true;
    });
    let args = [64 | (64 << 32), 256, display::ARGB8888 as Word, 0];
    for i in 0..3 {
        let mut invalid = args;
        invalid[i] += 1;
        assert_ne!(mock::call(display::CREATE_CURSOR, invalid, 4).unwrap().0, 0);
    }
    let (status, id, _) = mock::call(display::CREATE_CURSOR, args, 4).unwrap();
    assert_eq!(status, 0);
    let plane = [id, 0, 0, 0];
    assert_eq!(mock::call(display::TEST_CURSOR, plane, 3).unwrap().0, 0);
    assert_ne!(mock::call(display::SET_CURSOR, plane, 3).unwrap().0, 0);
    assert_ne!(mock::call(DESTROY, plane, 2).unwrap().0, 0);
    mock::FAKE.with_borrow_mut(|fake| {
        fake.fail_work = false;
        fake.fail_release = false;
    });
    assert_ne!(mock::call(display::MOVE_CURSOR, plane, 3).unwrap().0, 0);
    assert_eq!(mock::call(DESTROY, plane, 2).unwrap().0, 0);
    mock::FAKE.with_borrow(|fake| assert_eq!(fake.cursor_hides, 2));
}

#[test]
fn display_discovery_and_test_commit_are_side_effect_free() {
    mock::reset();
    mock::FAKE.with_borrow_mut(|fake| fake.batch_supported = true);
    let surface = surface();
    let info = display::info(surface.port).unwrap();
    assert_eq!(info.kind, display::FRAMEBUFFER);
    assert_eq!(info.features, display::DAMAGE_TRACKING);
    assert_eq!(info.max_damage, 3);
    let mode = display::mode(surface.port, 0).unwrap().unwrap();
    assert_eq!((mode.width, mode.height, mode.stride_bytes), (80, 40, 384));
    assert_eq!(mode.refresh_millihz, 0);
    assert_eq!(display::mode(surface.port, 1).unwrap(), None);
    assert_eq!(
        display::format(surface.port, 0).unwrap(),
        Some((display::XRGB8888, 0))
    );
    assert_eq!(display::format(surface.port, 1).unwrap(), None);
    let image = display::Image::import(&surface).unwrap();
    let damage = [rect(0, 0, 1, 1), rect(79, 39, 1, 1)];
    image.test_commit(&damage).unwrap();
    mock::FAKE.with_borrow(|fake| assert_eq!(fake.presents, 0));
    mock::FAKE.with_borrow_mut(|fake| fake.display_owner = 7);
    assert!(image.commit(&damage).is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.display_owner = 42);
    let done = image.commit(&damage).unwrap();
    assert_eq!((done.presented, done.released), (1, 1));
    mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.presents, 1);
        assert_eq!(fake.batches, [damage]);
    });
    image.release().unwrap();
    destroy(&surface).unwrap();
}

#[test]
fn modeset_revalidates_the_owner_image_and_timing_before_atomic_scanout() {
    mock::reset();
    let a = surface();
    let b = surface();
    let first = display::Image::import(&a).unwrap();
    let second = display::Image::import(&b).unwrap();
    let current = display::mode(a.port, 0).unwrap().unwrap();
    let target = display::Mode { refresh_millihz: 50000, ..current };
    assert!(second.test_modeset(target).is_err());
    mock::FAKE.with_borrow_mut(|f| {
        f.direct = true;
        f.alternate = Some(target);
    });
    assert_eq!(display::mode(a.port, 1).unwrap(), Some(target));
    assert_eq!(display::mode(a.port, 2).unwrap(), None);
    assert!(second.test_modeset(target).is_err());
    assert_eq!(first.scanout().unwrap().presented, 1);
    assert!(second.test_modeset(target).is_err());
    mock::FAKE.with_borrow_mut(|f| f.display_owner = 42);
    assert!(first.test_modeset(target).is_err());
    assert!(second.test_modeset(display::Mode { height: 1, ..target }).is_err());
    assert!(second.test_modeset(display::Mode { refresh_millihz: 0, ..target }).is_err());
    assert!(second.test_modeset(display::Mode { refresh_millihz: 1, ..target }).is_err());
    second.test_modeset(target).unwrap();
    assert_eq!(display::mode(a.port, 0).unwrap(), Some(current));
    mock::FAKE.with_borrow_mut(|f| {
        assert_eq!(f.scanout, Some(a.id));
        f.display_owner = 43;
    });
    assert!(second.modeset_scanout(target).is_err());
    mock::FAKE.with_borrow_mut(|f| {
        f.display_owner = 42;
        f.fail_work = true;
    });
    assert!(second.modeset_scanout(target).is_err());
    mock::FAKE.with_borrow_mut(|f| {
        assert_eq!(f.scanout, Some(a.id));
        assert_eq!(f.refresh, 0);
        f.fail_work = false;
    });
    let point = second.modeset_scanout(target).unwrap();
    assert_eq!((point.presented, point.released), (2, 1));
    assert_eq!(display::mode(a.port, 0).unwrap(), Some(target));
    assert_eq!(display::mode(a.port, 1).unwrap(), None);
    assert!(fill(&b, rect(0, 0, 1, 1), 0).is_err());
    first.release().unwrap();
    second.release().unwrap();
    destroy(&a).unwrap();
    destroy(&b).unwrap();
}

#[test]
fn queued_scanout_negotiates_the_delay_unit_before_posting() {
    use display::{QUEUE_SCANOUT, QUEUE_SCANOUT_US, WAIT_SCANOUT};
    assert!(mock::provider::Service::handles(QUEUE_SCANOUT_US));
    for us in [None, Some(0), Some(1), Some(1000), Some(8_667), Some(Word::MAX)] {
        mock::reset();
        mock::FAKE.with_borrow_mut(|f| {
            f.direct = true;
            f.queue_delay = Some(9);
            f.queue_delay_us = us;
        });
        let a = surface();
        let image = display::Image::import(&a).unwrap();
        if us.is_none() {
            assert_eq!(mock::call(QUEUE_SCANOUT_US, [0; 4], 2).unwrap().0, 4);
        }
        mock::FAKE.with_borrow_mut(|f| f.calls.clear());
        let pending = image.queue_scanout(&[rect(1, 2, 8, 9)]).unwrap();
        let expected = us.unwrap_or(9_000).min(display::MAX_SCANOUT_WAIT_US);
        assert_eq!(pending.delay_us(), expected);
        assert_eq!(pending.delay_ms(), expected.div_ceil(1000));
        assert_eq!(pending.wait().unwrap().presented, 1);
        mock::FAKE.with_borrow(|f| {
            let calls: Vec<_> = f.calls.iter().map(|c| c.0).collect();
            let op = if us.is_some() { QUEUE_SCANOUT_US } else { QUEUE_SCANOUT };
            assert_eq!(calls, [op, WAIT_SCANOUT]);
        });
        image.release().unwrap();
        destroy(&a).unwrap();
    }
}

#[test]
fn blocking_scanout_client_waits_for_a_latch_with_or_without_an_alarm() {
    for delay in [None, Some(0), Some(9)] {
        mock::reset();
        mock::FAKE.with_borrow_mut(|fake| {
            fake.direct = true;
            fake.queue_delay = delay;
        });
        let a = surface();
        let image = display::Image::import(&a).unwrap();
        let mut waited = None;
        let point = image.scanout_with_wait(&[rect(1, 2, 8, 9)], |ms| {
            mock::FAKE.with_borrow(|f| {
                assert_eq!(f.pending_plane, Some(a.id));
                assert_eq!(f.scanout, None);
            });
            waited = Some(ms);
        }).unwrap();
        assert_eq!(waited, delay.filter(|&ms| ms > 0));
        assert_eq!((point.presented, point.released), (1, 0));
        mock::FAKE.with_borrow(|f| assert_eq!(f.scanout, Some(a.id)));
        image.release().unwrap();
        destroy(&a).unwrap();
    }
}

#[test]
fn scanout_negotiates_a_separate_lease_and_only_retires_the_previous_point() {
    mock::reset();
    let a = surface();
    let b = surface();
    let first = display::Image::import(&a).unwrap();
    let second = display::Image::import(&b).unwrap();
    let damage = [rect(1, 2, 8, 9)];
    assert!(first.test_scanout().is_err());
    assert!(first.scanout().is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.direct = true);
    first.test_scanout().unwrap();
    mock::FAKE.with_borrow(|fake| assert_eq!(fake.scanout, None));
    assert_eq!(first.commit(&damage).unwrap().released, 1);
    let point = first.scanout().unwrap();
    assert_eq!((point.presented, point.released), (2, 0));
    assert!(first.scanout().is_err());
    assert!(second.commit(&damage).is_err());
    assert!(present(&b, damage[0]).is_err());
    assert!(fill(&a, damage[0], 0).is_err());
    assert!(copy(&b, &a, damage[0], 10, 20).is_err());
    fill(&b, damage[0], 1).unwrap();
    mock::FAKE.with_borrow_mut(|fake| fake.fail_work = true);
    assert!(second.scanout().is_err());
    mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.scanout, Some(a.id));
        fake.fail_work = false;
        fake.display_owner = 3;
    });
    assert!(second.scanout().is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.display_owner = 42);
    let point = second.scanout().unwrap();
    assert_eq!((point.presented, point.released), (3, 2));
    fill(&a, damage[0], 0).unwrap();
    first.release().unwrap();
    destroy(&a).unwrap();
    destroy(&b).unwrap();
    mock::FAKE.with_borrow(|fake| assert_eq!(fake.scanout, Some(b.id)));
    second.release().unwrap();
    mock::FAKE.with_borrow(|fake| assert_eq!(fake.scanout, None));
    assert_eq!(mock::live(), 0);
}

#[test]
fn failed_scanout_detach_retains_name_and_backing_and_rechecks_ownership() {
    mock::reset();
    mock::FAKE.with_borrow_mut(|fake| fake.direct = true);
    let a = surface();
    let image = display::Image::import(&a).unwrap();
    image.scanout().unwrap();
    let args = mock::FAKE.with_borrow(|fake| fake.calls.last().unwrap().1);
    destroy(&a).unwrap();
    mock::caller(17);
    assert_ne!(mock::call(display::RELEASE_IMAGE, args, 2).unwrap().0, 0);
    mock::caller(42);
    mock::FAKE.with_borrow_mut(|fake| fake.fail_work = true);
    assert!(image.release().is_err());
    mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.scanout, Some(a.id));
        fake.fail_work = false;
    });
    assert_eq!(mock::call(display::RELEASE_IMAGE, args, 2).unwrap().0, 0);
    assert_eq!(mock::live(), 0);
}

#[test]
fn display_retains_an_import_after_surface_close_and_rejects_stale_names() {
    mock::reset();
    let surface = surface();
    let image = display::Image::import(&surface).unwrap();
    assert!(display::Image::import(&surface).is_err());
    let damage = [rect(0, 0, 80, 40)];
    fill(&surface, damage[0], 0x123456).unwrap();
    destroy(&surface).unwrap();
    assert!(present(&surface, damage[0]).is_err());
    mock::caller(10);
    assert!(image.test_commit(&damage).is_err());
    assert!(image.commit(&damage).is_err());
    mock::caller(42);
    image.commit(&damage).unwrap();
    let stale = mock::FAKE.with_borrow(|fake| {
        assert_eq!(&fake.presented[..4], &0x123456u32.to_le_bytes());
        fake.calls.last().unwrap().1
    });
    image.release().unwrap();
    assert!(!mock::release_if_owned(
        surface.address,
        surface.layout.bytes
    ));
    let other = create(20, surface.layout, 0).unwrap();
    let other_image = display::Image::import(&other).unwrap();
    assert_ne!(mock::call(display::COMMIT, stale, 5).unwrap().0, 0);
    other_image.release().unwrap();
    destroy(&other).unwrap();
}

#[test]
fn display_rejects_bad_wire_data_without_advancing_completion() {
    mock::reset();
    let surface = surface();
    let bad = create(20, Layout::new(79, 40, 384).unwrap(), 0).unwrap();
    for args in [
        [bad.id, display::XRGB8888 as Word, 0, 0],
        [surface.id, display::XBGR8888 as Word, 0, 0],
        [surface.id, display::XRGB8888 as Word, 1, 0],
        [surface.id, display::XRGB8888 as Word, 0, 1],
    ] {
        assert_ne!(mock::call(display::IMPORT_IMAGE, args, 5).unwrap().0, 0);
    }
    assert_ne!(
        mock::call(display::GET_DISPLAY_INFO, [2, 0, 0, 0], 2)
            .unwrap()
            .0,
        0
    );
    let image = display::Image::import(&surface).unwrap();
    let damage = [rect(1, 1, 5, 5)];
    image.test_commit(&damage).unwrap();
    let [id, packed, _, _] = mock::FAKE.with_borrow(|fake| fake.calls.last().unwrap().1);
    for fields in [
        [id, 0, 0, 0],
        [id, packed, packed, 0],
        [id, 0, packed, 0],
        [id, packed | 0xffff, 0, 0],
    ] {
        for code in [display::TEST_COMMIT, display::COMMIT] {
            assert_ne!(mock::call(code, fields, 5).unwrap().0, 0);
        }
    }
    mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.presents, 0);
        fake.fail_work = true;
    });
    assert!(image.commit(&damage).is_err());
    mock::FAKE.with_borrow_mut(|fake| fake.fail_work = false);
    assert_eq!(image.commit(&damage).unwrap().presented, 1);
    assert_eq!(image.commit(&damage).unwrap().presented, 2);
    image.release().unwrap();
    destroy(&bad).unwrap();
    destroy(&surface).unwrap();
}

pub use mock::{create as request_memory_create, share as request_mapping_share};
#[path = "gpu/resources.rs"]
mod resources;
pub use resources::{ipc, request_notification_port_copy};

#[path = "gpu/channel.rs"]
mod channel;

#[test]
fn vblank_wait_yields_without_owning_the_display_and_handles_wrap() {
    use display::{vblank, wait_vblank, VBlankEvent};
    mock::reset();
    assert_eq!(display::info(20).unwrap().features & display::VBLANK, 0);
    assert!(vblank(20).is_err());
    mock::FAKE.with_borrow_mut(|f| {
        f.display_owner = 31;
        f.pipe = Some(u32::MAX - 1);
    });
    let start = vblank(20).unwrap();
    let mut parks = 0;
    let event = wait_vblank(20, start, 3, || {
        // Another request must complete while the first task waits.
        assert_ne!(display::info(20)?.features & display::VBLANK, 0);
        parks += 1;
        if parks == 2 {
            mock::FAKE.with_borrow_mut(|f| f.pipe = Some(0));
        }
        Ok(())
    })
    .unwrap()
    .unwrap();
    assert_eq!(parks, 2);
    assert_eq!(event.sequence, 0);
    assert_eq!(
        wait_vblank(20, start, 0, || unreachable!()),
        Ok(Some(event))
    );
    assert_eq!(
        wait_vblank(20, event, 2, || {
            parks += 1;
            Ok(())
        }),
        Ok(None)
    );
    assert_eq!(parks, 4);
    assert_eq!(
        wait_vblank(20, event, 1, || Err(RequestError::Transport)),
        Err(RequestError::Transport)
    );
    assert_eq!(
        wait_vblank(20, VBlankEvent { sequence: 1 }, 1, || unreachable!()),
        Err(RequestError::Protocol)
    );
}

#[test]
fn vblank_benchmark_counts_skips_and_fails_on_stopped_pipe() {
    mock::reset();
    mock::FAKE.with_borrow_mut(|f| {
        f.pipe = Some(u32::MAX - 3);
        f.frames_per_park = 2;
    });
    let mut report = String::new();
    display_bench::vblank(20, 24, &mut report).unwrap();
    assert!(report.contains("32 frames in 1000 us"));
    mock::FAKE.with_borrow(|f| assert_eq!(f.private_sleeps, 17));
    mock::reset();
    mock::FAKE.with_borrow_mut(|f| f.pipe = Some(7));
    report.clear();
    assert_eq!(
        display_bench::vblank(20, 24, &mut report),
        Err(RequestError::Transport)
    );
    assert!(report.is_empty());
    mock::FAKE.with_borrow(|f| assert_eq!(f.private_sleeps, 200));
}

#[test]
fn renderer_activity_separates_posting_retirement_and_delivery() {
    use gpu::renderer::{Activity, QueueFault};
    let stats = Activity {
        submitted: 8, completed: 7, interrupts: 6, interrupt_mode: true,
        fault: QueueFault::InterruptDelivery,
    };
    let (jobs, irq) = stats.encode();
    assert_eq!(Activity::decode(jobs, irq), Some(stats));
    assert_eq!(Activity::decode(jobs, irq | 1 << 33), None);
    assert_eq!(Activity::decode(jobs, irq | 1 << 60), None);
    assert_eq!(Activity::decode(jobs, irq & !(1 << 32)), None);
    assert_eq!(Activity::decode(jobs, irq + 2), None);
    assert_eq!(Activity::decode(jobs - 2, irq), None);
    let full = Activity { submitted: u32::MAX, completed: u32::MAX, ..Activity::default() };
    let (a, b) = full.encode();
    assert_eq!(Activity::decode(a, b), Some(full));
}

#[test]
fn local_queue_stall_report_requires_a_reset_and_a_valid_snapshot() {
    use gpu::renderer::{Activity, QueueFault, QueueStall, StallReason, State, Status};
    let stall = QueueStall {
        reason: StallReason::Timeout, sleeps: 200, fence: true, context_saved: false,
        idle: true, address_fault: false, engine_error: true, unreadable: false,
    };
    let (flags, waits) = stall.encode();
    assert_eq!(QueueStall::decode(flags, waits), Some(stall));
    for invalid in [flags & !0xff, flags | 4, flags | (1 << 14), usize::MAX] {
        assert_eq!(QueueStall::decode(invalid, waits), None);
    }
    assert_eq!(QueueStall::decode(flags, 1 << 32), None);
    let status = Status {
        state: State::Lost, vendor: 0x8086, device: 0x3e91, revision: 0xb, checked_pixels: 0,
    };
    for (fault, snapshot) in [
        (QueueFault::None, true), (QueueFault::EngineReset, false),
        (QueueFault::EngineReset, true), (QueueFault::RetirementUnknown, true),
    ] {
        let stats = Activity { submitted: 1, fault, ..Activity::default() };
        mock::FAKE.with_borrow_mut(|f| {
            *f = Default::default();
            f.diagnostics.insert(venus::ACTIVITY, stats.encode());
            if snapshot {
                f.diagnostics.insert(venus::QUEUE_STALL, stall.encode());
            }
        });
        let mut text = String::new();
        renderer_info::write(&mut text, 20, status);
        let visible = snapshot && fault != QueueFault::None;
        assert_eq!(text.contains("Before reset attempt timeout, waits=200"), visible);
        assert_eq!(text.contains("Observed fence=true saved=false idle=true"), visible);
        assert_eq!(text.contains("Address fault=false engine error=true unreadable=false"), visible);
    }
}

#[test]
fn queue_timing_is_optional_and_never_inferred_from_successful_posting() {
    use gpu::renderer::{Activity, ClientUsage, QueueTiming, State, Status};
    let usage = ClientUsage { completed: 73, samples: 69, engine_ns: 6_800_000_000 };
    let (counts, ns) = usage.encode();
    assert_eq!(ClientUsage::decode(counts, ns), Some(usage));
    assert_eq!(ClientUsage::decode(0, 0), Some(ClientUsage::default()));
    assert_eq!(ClientUsage::decode(counts, 0), None);
    assert_eq!(ClientUsage::decode(1, 1), None);
    assert_eq!(ClientUsage::decode(1 | 2 << 32, 8), None);
    let status = Status {
        state: State::Verified, vendor: 0x8086, device: 0x3e91,
        revision: 0xb, checked_pixels: 65536,
    };
    let stats = Activity { submitted: 13, completed: 12, ..Activity::default() };
    mock::FAKE.with_borrow_mut(|f| {
        *f = Default::default();
        f.diagnostics.insert(venus::ACTIVITY, stats.encode());
    });
    let mut text = String::new();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("GPU batches completed 12 / submitted 13"));
    assert!(!text.contains("Queue retirement"));
    assert!(!text.contains("Render buffers"));
    assert!(!text.contains("GPU clock"));
    use gpu::renderer::QueueFrequency;
    let clock = QueueFrequency {
        samples: 10, last: 333, requested: 0, minimum: 300, rated: 1100, peak: 950, mean: 589,
    };
    let (sample, rates) = clock.encode();
    assert_eq!(QueueFrequency::decode(sample, rates), Some(clock));
    for (s, r) in [
        (sample & !0xffff_ffff, rates), (sample & !0xffff_ffff | 1, rates), (10, rates),
        (sample, rates | 0xffff), (sample, rates | 0xffff << 48), (sample, rates & !(0xffff << 32)),
    ] {
        assert_eq!(QueueFrequency::decode(s, r), None);
    }
    mock::FAKE.with_borrow_mut(|f| f.diagnostics.insert(venus::QUEUE_FREQUENCY, (sample, rates)));
    use gpu::renderer::BufferMemory;
    let memory = BufferMemory { live: 12, peak: 701, reserved: 720, budget: 32768 };
    let (usage, capacity) = memory.encode();
    assert_eq!(BufferMemory::decode(usage, capacity), Some(memory));
    assert_eq!(BufferMemory::decode(0, 0), None);
    assert_eq!(BufferMemory::decode(702 | 701 << 32, capacity), None);
    assert_eq!(BufferMemory::decode(usage, 730 | 729 << 32), None);
    assert_eq!(BufferMemory::decode(usage, 700 | 720 << 32), None);
    mock::FAKE.with_borrow_mut(|f| f.diagnostics.insert(venus::BUFFER_MEMORY, (usage, capacity)));
    let timing = QueueTiming { samples: 10, delayed: 3, total_ns: 5_000_000_000 };
    let (counts, ns) = timing.encode();
    assert_eq!(QueueTiming::decode(counts, ns), Some(timing));
    assert_eq!(QueueTiming::decode(0, 5), None);
    assert_eq!(QueueTiming::decode(2 | 3 << 32, ns), None);
    mock::FAKE.with_borrow_mut(|f| f.diagnostics.insert(venus::QUEUE_TIMING, (counts, ns)));
    text.clear();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("Queue retirement 500000000 ns mean, 10 timed, 3 needed sleep"));
    assert!(text.contains("Total measured queue time 5000000000 ns"));
    assert!(text.contains("GPU clock (MHz) last=333 mean=589 peak=950 samples=10"));
    assert!(text.contains("GPU clock (MHz) min=300 rated=1100 request=0"));
    assert!(text.contains("Render buffers (KiB) live=48 peak=2804 reserved=2880 budget=131072"));
}

#[test]
fn local_failure_report_preserves_phase_and_stays_optional_on_older_providers() {
    use gpu::renderer::{StartupFailure, State, Status};
    let mut status = Status {
        state: State::QueueUnavailable, vendor: 0x8086, device: 0x3e91,
        revision: 0xb, checked_pixels: 0,
    };
    mock::FAKE.with_borrow_mut(|f| *f = Default::default());
    let mut text = String::new();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("GPU queue unavailable"));
    assert!(!text.contains("stopped at"));
    let set = |step: StartupFailure| mock::FAKE.with_borrow_mut(|f| {
        f.diagnostics.insert(venus::STARTUP_FAILURE, step.encode());
    });
    for (reason, label) in [
        (StartupFailure::Workarounds, "render engine workarounds"),
        (StartupFailure::BatchRegisters, "batch register permissions"),
        (StartupFailure::ObjectPolicy, "memory object cache policy"),
        (StartupFailure::ContextMemory, "render context allocation"),
        (StartupFailure::ContextMapping, "render context mapping"),
        (StartupFailure::StatusPage, "hardware status page"),
        (StartupFailure::StatusPointer, "context status pointer"),
        (StartupFailure::ExecutionLists, "execution list mode"),
        (StartupFailure::CommandParser, "command parser enable"),
    ] {
        set(reason);
        text.clear();
        renderer_info::write(&mut text, 20, status);
        assert!(text.contains(&format!("GPU startup stopped at {label}")));
        assert!(!text.contains("Verified pixels"));
    }
    set(StartupFailure::Topology);
    text.clear();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("GPU startup stopped at GPU topology"));
    set(StartupFailure::Device(device::DisplayStage::Reset));
    text.clear();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("GPU startup stopped at GPU reset"));
    set(StartupFailure::Memory {
        batch: 7, first_ok: false, last_ok: true, neighbors_ok: false, interior_ok: true,
    });
    status.state = State::SubmissionFailed;
    text.clear();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("GPU memory check failed in batch 7"));
    assert!(text.contains("GPU writes matched first=false last=true"));
    assert!(text.contains("CPU data preserved neighbors=false interior=true"));
    assert!(!text.contains("Verified pixels"));
    set(StartupFailure::Vulkan { phase: 10, result: -4, checked: 287 });
    status.state = State::ReadbackFailed;
    text.clear();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("probe step 10 (pixel validation and cleanup), result -4"));
    assert!(text.contains("Matching pixels before failure 287"));
    assert!(!text.contains("Verified pixels"));
    status.state = State::Forwarded;
    let before = mock::FAKE.with_borrow(|f| f.calls.len());
    text.clear();
    renderer_info::write(&mut text, 20, status);
    assert!(text.contains("host renderer unverified"));
    mock::FAKE.with_borrow(|f| assert_eq!(f.calls.len(), before));
}

#[test]
fn renderer_reports_boot_failure_without_exposing_device_or_client_memory() {
    use gpu::renderer::{StartupFailure::{self, *}, State::*};
    for batch in [1, 7, u32::MAX] {
        for checks in 0..15 {
            let detail = (batch as Word) << 32 | checks;
            let step = StartupFailure::decode(14, detail).unwrap();
            assert_eq!(step.encode(), (14, detail));
        }
    }
    for invalid in [0, 1, 14, 1 << 32 | 15, 7 << 32 | 16, Word::MAX] {
        assert_eq!(StartupFailure::decode(14, invalid), None);
    }
    let (tag, _) = Device(device::DisplayStage::Reset).encode();
    for invalid in [0, 16, 1 << 32 | 7] {
        assert_eq!(StartupFailure::decode(tag, invalid), None);
    }
    for code in 1..=15 {
        let stage = device::DisplayStage::decode(code).unwrap();
        assert_eq!(StartupFailure::decode(tag, code), Some(Device(stage)));
        let (vendor, device) = if code <= 2 { (0, 0) } else { (0x8086, 0x3e91) };
        let failure = device::DisplayFailure { stage, vendor, device };
        assert_eq!(device::DisplayFailure::decode(failure.encode()), Some(failure));
        let mut text = String::new();
        renderer_info::write_display_failure(&mut text, failure);
        assert_eq!(text.contains("Display candidate 8086:3e91"), vendor != 0);
        assert!(text.contains("Display probe stopped at "));
        assert!(!text.contains("Verified"));
    }
    for step in [
        Firmware, AddressSpace, Ownership, Topology, BusMaster, CachePolicy, Engine, Blitter,
        Submission, Driver, Endpoint, Workarounds, BatchRegisters, ObjectPolicy, ContextMemory,
        ContextMapping, StatusPage, StatusPointer, ExecutionLists, CommandParser,
        Vulkan { phase: 10, result: -4, checked: 65535 },
        Vulkan { phase: 4, result: i32::MIN, checked: 0 },
    ] {
        let (tag, detail) = step.encode();
        assert_eq!(StartupFailure::decode(tag, detail), Some(step));
        assert_eq!(StartupFailure::decode(tag | 1 << 17, detail), None);
        if !matches!(step, Vulkan { .. }) {
            assert_eq!(StartupFailure::decode(tag, 1), None);
            assert_eq!(StartupFailure::decode(tag | 1 << 32, 0), None);
        }
    }
    for state in [Disabled, Verified, Forwarded, Lost] {
        assert!(!state.startup_failed());
    }
    for state in [QueueUnavailable, SubmissionFailed, DriverFailed, ReadbackFailed, ServiceFailed] {
        assert!(state.startup_failed());
    }
}

#[test]
fn display_only_provider_answers_status_without_advertising_venus() {
    use gpu::{renderer::Status, venus};
    let mut backend = mock::Fake::default();
    let mut service = mock::provider::Service::default();
    assert!(mock::provider::Service::handles(venus::REQUEST));
    let query = [venus::STATUS, 0, 0, 0];
    let (id, result) = service.request(7, venus::REQUEST, query, &mut backend).unwrap();
    assert_eq!(Status::decode(id, result), Some(Status::DISPLAY_ONLY));
    assert!(!Status::DISPLAY_ONLY.state.accepts_clients());
    assert!(service.request(0, venus::REQUEST, query, &mut backend).is_err());
    for args in [[venus::STATUS, 1, 0, 0], [venus::OPEN, 0, 0, 0], [venus::SUBMIT, 1, 0, 0]] {
        assert!(service.request(7, venus::REQUEST, args, &mut backend).is_err());
    }
}

#[test]
fn renderer_status_requires_actual_readback_and_distinguishes_forwarding() {
    use gpu::renderer::{State::*, Status};
    let native = Status {
        state: Verified, vendor: 0x8086, device: 0x3e91, revision: 0xb, checked_pixels: 65536,
    };
    let (id, result) = native.encode();
    assert_eq!(Status::decode(id, result), Some(native));
    assert_eq!(Status::decode(id, Verified as usize), None);
    assert_eq!(Status::decode(0, result), None);
    assert_eq!(Status::decode(id | 1 << 40, result), None);
    assert_eq!(Status::decode(id, result | 1 << 8), None);
    assert_eq!(Status::decode(id, Forwarded as usize), None);
    assert_eq!(Status::decode(0, Forwarded as usize).unwrap().state, Forwarded);
    assert!(Verified.accepts_clients());
    assert!(Forwarded.accepts_clients());
    for state in [Disabled, QueueUnavailable, SubmissionFailed, DriverFailed, ReadbackFailed,
                  ServiceFailed, Lost] {
        assert!(!state.accepts_clients());
        let failed = Status { state, checked_pixels: 0, ..native };
        let (a, b) = failed.encode();
        assert_eq!(Status::decode(a, b), Some(failed));
        assert_eq!(Status::decode(a, b | 1 << 32), None);
    }
}

#[test]
fn scanout_poll_negotiates_before_sampling_and_consumes_the_same_reservation() {
    use display::{ScanoutPoll, POLL_SCANOUT, QUEUE_SCANOUT_US, WAIT_SCANOUT};
    assert!(mock::provider::Service::handles(POLL_SCANOUT));
    for (pollable, block) in [(false, false), (true, true), (true, false)] {
        mock::reset();
        mock::FAKE.with_borrow_mut(|f| {
            f.direct = true;
            f.queue_delay = Some(6);
            f.queue_delay_us = Some(5777);
            f.pollable = pollable;
            f.retry_us = Some(1000);
        });
        let a = surface();
        let image = display::Image::import(&a).unwrap();
        mock::FAKE.with_borrow_mut(|f| f.calls.clear());
        let queued = image.queue_scanout(&[]).unwrap();
        assert_eq!(queued.delay_us(), 5777);
        let done = match queued.poll().unwrap() {
            ScanoutPoll::Presented(res) => {
                assert!(!pollable);
                res
            }
            ScanoutPoll::Pending(next) => {
                assert!(pollable);
                assert_eq!(next.delay_us(), 1000);
                mock::FAKE.with_borrow(|f| assert_eq!(f.pending_plane, Some(a.id)));
                if block {
                    next.wait().unwrap()
                } else {
                    let ScanoutPoll::Presented(res) = next.poll().unwrap() else { panic!() };
                    res
                }
            }
        };
        assert_eq!((done.presented, done.released), (1, 0));
        mock::FAKE.with_borrow(|f| {
            let codes: Vec<_> = f.calls.iter().map(|x| x.0).collect();
            if pollable {
                assert_eq!(codes, [QUEUE_SCANOUT_US, POLL_SCANOUT, if block { WAIT_SCANOUT } else { POLL_SCANOUT }]);
                assert_eq!(f.calls[1].1, f.calls[2].1);
            } else {
                assert_eq!(codes, [QUEUE_SCANOUT_US, WAIT_SCANOUT]);
            }
            assert!(f.pending_plane.is_none());
        });
        image.release().unwrap();
        destroy(&a).unwrap();
    }
}

#[test]
fn invalid_retry_or_exhausted_poll_budget_never_releases_a_plane() {
    for retry in [0, 1001, display::MAX_SCANOUT_WAIT_US + 1] {
        mock::reset();
        mock::FAKE.with_borrow_mut(|f| {
            f.direct = true;
            f.pollable = true;
            f.queue_delay = Some(display::MAX_SCANOUT_WAIT_MS - 1);
            f.retry_us = Some(retry);
        });
        let a = surface();
        let image = display::Image::import(&a).unwrap();
        let queued = image.queue_scanout(&[]).unwrap();
        assert!(queued.poll().is_err());
        mock::FAKE.with_borrow(|f| {
            assert_eq!(f.pending_plane, Some(a.id));
            assert!(f.scanout.is_none());
        });
        image.release().unwrap();
        destroy(&a).unwrap();
    }
}
