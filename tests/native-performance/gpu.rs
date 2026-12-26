#![allow(dead_code, unused_attributes)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
pub use std::println;
pub type Word = usize;
pub use nanami_uapi::RequestError;
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = 2;
#[path = "../../nanami/servers/libs/nanami-client/src/gpu.rs"]
mod client;
#[path = "../../nanami/servers/apps/nanami-info/src/display_bench.rs"]
mod display_bench;
#[path = "gpu/mock.rs"]
mod mock;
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
