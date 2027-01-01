//! Exercise the production display adapter, allocation, plane latch and
//! teardown against the same register model as legacy scanout.
use super::*;
use nanami_uapi::gpu::DESTROY;
use transaction::*;

fn cursor_firmware(pipe: usize) {
    reset();
    MODEL.with_borrow_mut(|m| {
        let step = pipe * 0x1000;
        for register in [CONTROL, 0x70188, 0x70190, 0x6001c] {
            m.mmio.swap(register / 4, (register + step) / 4);
        }
        m.mmio[(CONTROL + step) / 4] |= (1 << 30) | (1 << 23);
        m.mmio[(0x7027c + step) / 4] = 859 << 16;
        m.mmio[(0x7017c + step) / 4] = (891 << 16) | 860;
        m.mmio[(0x70140 + step) / 4] = (1 << 31) | 4;
        m.mmio[(0x70144 + step) / 4] = (1 << 31) | (3 << 14) | 6;
    });
}

#[test]
fn display_mode_measures_the_active_pipe_across_counter_wrap_without_an_extra_wait() {
    for (pipe, period) in [Some(16667u32), Some(20000), Some(6944), None].into_iter().enumerate() {
        let pipe = pipe % 3;
        cursor_firmware(pipe);
        MODEL.with_borrow_mut(|m| {
            m.period_us = period;
            let step = pipe * 0x1000;
            m.mmio[(FRAME + step) / 4] = u32::MAX;
            m.mmio[(0x70048 + step) / 4] = u32::MAX - 30000;
            m.mmio[0x44070 / 4] = u32::MAX - 29000;
        });
        let mut display = scanout();
        let mut shared = Shared { owner: 0 };
        let mut gpu = adapter::Adapter { display: &mut display, shared: &mut shared };
        let mut service = gpu_provider::Service::default();
        let (size, timing) = service.request(42, ENUMERATE_MODES, [0; 4], &mut gpu).unwrap();
        let mode = transaction::Mode::decode(size, timing).unwrap();
        assert_eq!(mode.refresh_millihz, period.map_or(0, |us| (1_000_000_000 + us / 2) / us));
        assert_eq!(mode.width, WIDTH as u32);
        assert_eq!(mode.height, HEIGHT as u32);
        MODEL.with_borrow(|m| assert_eq!(m.sleeps, [40]));
    }
}

#[test]
fn display_flip_wakeups_across_refresh_rates_and_phases() {
    const SAMPLES: u32 = 240;
    for (index, period) in [20_000u32, 16_683, 16_667, 8_333, 6_944].into_iter().enumerate() {
        let pipe = index % 3;
        let step = pipe * 0x1000;
        cursor_firmware(pipe);
        MODEL.with_borrow_mut(|m| m.period_us = Some(period));
        let mut display = scanout();
        let shared = vec![0xaa; display.mode.bytes];
        let mut budget_ms = 0;
        for sample in 0..SAMPLES {
            let age = sample * period / SAMPLES;
            let last = u32::MAX.wrapping_sub(period / 2);
            let count = MODEL.with_borrow_mut(|m| {
                m.mmio[(0x70048 + step) / 4] = last;
                m.mmio[0x44070 / 4] = last.wrapping_add(age);
                m.mmio[(FRAME + step) / 4]
            });
            display.present(shared.as_ptr() as Word, rect(0, 0)).unwrap();
            budget_ms += (period - age).div_ceil(1000) as usize;
            MODEL.with_borrow(|m| {
                assert_eq!(m.mmio[(FRAME + step) / 4], count.wrapping_add(1));
                assert_eq!(m.mmio[(LIVE + step) / 4], m.mmio[(SURFACE + step) / 4]);
            });
        }
        MODEL.with_borrow(|m| {
            let waits = &m.private_sleeps;
            assert_eq!(waits.iter().sum::<usize>(), budget_ms);
            assert!(waits.len() <= 2 * SAMPLES as usize);
            std::println!("period-us={period} flips={SAMPLES} waits={} sleep-ms={budget_ms}", waits.len());
        });
    }
}

#[test]
fn predicted_edge_never_confers_plane_ownership_or_extends_the_timeout() {
    for (rate, age, first, fail_timer) in [
        (50_000, 100, 19, false),
        (50_000, 20_001, 1, false), // stale timestamp
        (50_000, 19_999, 1, false),
        (0, 100, 1, false),
        (1, 0, 1, false), // estimate exceeds the entire flip budget
        (50_000, 5000, 15, true),
    ] {
        reset();
        MODEL.with_borrow_mut(|m| m.period_us = Some(20_000));
        let mut display = scanout();
        display.mode.refresh_millihz = rate;
        let shared = vec![0xaa; display.mode.bytes];
        MODEL.with_borrow_mut(|m| {
            m.mmio[0x44070 / 4] = m.mmio[0x70048 / 4] + age;
            m.timer_error = fail_timer;
            m.latch = false;
        });
        assert_eq!(
            display.present(shared.as_ptr() as Word, rect(0, 0)),
            Err(RequestError::Transport)
        );
        MODEL.with_borrow(|m| {
            assert_eq!(m.private_sleeps[0], first);
            assert!(m.private_sleeps[1..].iter().all(|&t| t == 1));
            assert_eq!(m.private_sleeps.iter().sum::<usize>(), if fail_timer { first } else { 200 });
            assert_eq!(m.mmio[LIVE / 4], 0);
            assert_ne!(m.table[1], 0);
        });
    }
}

#[test]
fn intel_cursor_hotspot_encodes_negative_coordinates_without_moving_the_pointer() {
    for pipe in 0..3 {
        cursor_firmware(pipe);
        let mut display = scanout();
        let mut shared = Shared { owner: 42 };
        let mut adapter = adapter::Adapter { display: &mut display, shared: &mut shared };
        assert_ne!(adapter.display().unwrap().info.features & CURSOR_HOTSPOT, 0);
        assert_ne!(adapter.display().unwrap().info.features & CURSOR_REUSE, 0);
        let mut service = gpu_provider::Service::default();
        let mut call = |code, args| service.request(42, code, args, &mut adapter);
        let (id, _) = call(CREATE_CURSOR, [64 | 64 << 32, 256, ARGB8888 as Word, 0]).unwrap();
        let read = || MODEL.with_borrow(|m| m.mmio[(0x70088 + pipe * 0x1000) / 4]);
        call(SET_CURSOR, [id, 0, 11 | 12 << 32, 0]).unwrap();
        assert_eq!(read(), 0x800c_800b);
        for (x, y, register) in [
            (10, 13, 0x0001_8001),
            (12, 11, 0x8001_0001),
            (11, 12, 0),
            (12, 14, 0x0002_0001),
        ] {
            call(MOVE_CURSOR, [id, x | y << 32, 0, 0]).unwrap();
            assert_eq!(read(), register);
        }
        let live = || MODEL.with_borrow(|m| m.mmio[(0x700ac + pipe * 0x1000) / 4]);
        let base = live();
        assert_ne!(base, 0);
        let next = [id, 0, 2 | 3 << 32, 0];
        call(PREPARE_CURSOR_UPDATE, next).unwrap();
        assert_eq!(live(), 0);
        assert!(call(MOVE_CURSOR, [id, 0, 0, 0]).is_err());
        call(SET_CURSOR, next).unwrap();
        assert_eq!(live(), base);
        assert_eq!(read(), 0x8003_8002);
        call(DESTROY, [id, 0, 0, 0]).unwrap();
    }
}

#[test]
fn intel_cursor_reuses_inherited_watermarks_and_never_flips_the_primary_on_motion() {
    for pipe in 0..3 {
        cursor_firmware(pipe);
        let mut display = scanout();
        let mut shared = Shared { owner: 42 };
        let mut adapter = adapter::Adapter { display: &mut display, shared: &mut shared };
        assert_ne!(adapter.display().unwrap().info.features & HARDWARE_CURSOR, 0);
        let mut service = gpu_provider::Service::default();
        let mut call = |code, args| service.request(42, code, args, &mut adapter);
        let (id, peer) = call(CREATE_CURSOR, [64 | 64 << 32, 256, ARGB8888 as Word, 0]).unwrap();
        unsafe { core::ptr::write_bytes(peer as *mut u8, 0x3a, 64 * 64 * 4) };
        let args = [id, 2 | 3 << 32, 0, 0];
        let step = pipe * 0x1000;
        let read = |reg: usize| MODEL.with_borrow(|m| m.mmio[(reg + step) / 4]);
        call(TEST_CURSOR, args).unwrap();
        assert_eq!(read(0x70080), 0);
        call(SET_CURSOR, args).unwrap();
        assert_eq!(read(0x70080), 0x0500_0027);
        let base = read(0x70084);
        assert_ne!(base, 0);
        assert_eq!(read(0x700ac), base);
        assert_eq!(read(0x70088), 2 | 3 << 16);
        let index = base as usize / 4096;
        let sample = || MODEL.with_borrow(|m| (m.sleeps.len(), m.flushed.len()));
        let before = sample();
        for x in 0..WIDTH {
            call(MOVE_CURSOR, [id, x | 8 << 32, 0, 0]).unwrap();
            assert_eq!(read(0x70088), x as u32 | 8 << 16);
        }
        assert_eq!(sample(), before);
        assert_eq!(read(SURFACE), 0);
        assert_eq!(read(0x7017c), 891 << 16 | 860);
        assert_eq!(read(0x70140), 1 << 31 | 4);
        MODEL.with_borrow_mut(|m| {
            assert!(m.table[index..index + 4].iter().all(|e| e & 1 != 0));
            m.latch = false;
        });
        assert!(call(DESTROY, [id, 0, 0, 0]).is_err());
        assert_eq!(read(0x700ac), base);
        MODEL.with_borrow_mut(|m| {
            assert!(m.table[index..index + 4].iter().all(|e| e & 1 != 0));
            assert!(m.planes[0].is_some());
            m.latch = true;
        });
        call(DESTROY, [id, 0, 0, 0]).unwrap();
        assert_eq!(read(0x700ac), 0);
        MODEL.with_borrow(|m| {
            assert_eq!(m.table[index..index + 4], [0; 4]);
            assert!(m.planes[0].is_none());
        });
        assert_eq!(adapter.display().unwrap().info.features & HARDWARE_CURSOR, 0);
    }
}

#[test]
fn intel_cursor_does_not_displace_active_firmware_or_invent_display_bandwidth() {
    for (register, value) in [
        (0x70080, 0x27), (0x70084, 4096), (0x700ac, 4096), (0x700a0, 1 << 31),
        (0x7017c, 0), (0x7017c, (892 << 16) | 860), (0x7017c, (891 << 16) | 861),
        (0x7027c, 860 << 16), (0x70140, 0), (0x70140, (1 << 31) | 32),
        (0x70144, (1 << 31) | 1), (0x70144, (1 << 31) | (32 << 14) | 8),
        (0x7014c, (1 << 31) | 9), (0x70168, u32::MAX),
    ] {
        cursor_firmware(0);
        MODEL.with_borrow_mut(|m| m.mmio[register / 4] = value);
        let display = scanout();
        assert!(!display.cursor_available(), "accepted {register:#x}={value:#x}");
        MODEL.with_borrow(|m| assert_eq!(m.mmio[register / 4], value));
    }
}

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
fn profile_samples_bind_observed_latches_to_a_live_pipe_and_one_run() {
    reset();
    let mut display = scanout();
    display.mode.refresh_millihz = 60_000;
    display.render_service = true;
    let a = plane(&mut display, 101, 1);
    let b = plane(&mut display, 102, 2);
    let sample = DISPLAY_PROFILE_FLIP_SAMPLE;
    assert!(display.profile_request(sample).is_err());
    display.profile_request(DISPLAY_PROFILE_START).unwrap();
    let run = display.profile_request(sample).unwrap().0 >> 32;
    assert_ne!(run, 0);
    let mut latch = |buffer, frame| {
        display.queue_scanout_us(buffer, &[]).unwrap();
        MODEL.with_borrow_mut(|m| {
            m.mmio[FRAME / 4] = frame;
            m.mmio[LIVE / 4] = m.mmio[SURFACE / 4];
        });
        display.wait_scanout(buffer).unwrap();
        display.profile_request(sample).unwrap()
    };
    assert_eq!(latch(a, u32::MAX), (run << 32 | u32::MAX as Word, 1));
    assert_eq!(latch(b, 0), (run << 32, 1 << 32 | 2));
    assert_eq!(latch(a, 3), (run << 32 | 3, 1 << 32 | 3));
    assert_eq!(latch(b, 3), (run << 32 | 3, 1 << 32 | 3));
    // A static front still consumes refreshes. A backwards counter
    // or another profiling run invalidates a previously collected pair.
    MODEL.with_borrow_mut(|m| m.mmio[FRAME / 4] = 7);
    assert_eq!(display.profile_request(sample), Ok((run << 32 | 7, 1 << 32 | 3)));
    display.queue_scanout_us(a, &[]).unwrap();
    MODEL.with_borrow_mut(|m| {
        m.mmio[FRAME / 4] = 1;
        m.mmio[LIVE / 4] = m.mmio[SURFACE / 4];
    });
    display.wait_scanout(a).unwrap();
    let next = display.profile_request(sample).unwrap().0 >> 32;
    assert_ne!(next, run);
    display.profile_request(DISPLAY_PROFILE_STOP).unwrap();
    assert!(display.profile_request(sample).is_err());
    display.profile_request(DISPLAY_PROFILE_START).unwrap();
    assert_ne!(display.profile_request(sample).unwrap().0 >> 32, next);
    assert_eq!(display.profile_request(sample).unwrap().1, 0);
}

#[test]
fn scanout_samples_work_without_timing_and_preserve_a_stopped_profile() {
    reset();
    let mut display = scanout();
    display.mode.refresh_millihz = 60_000;
    display.render_service = true;
    let a = plane(&mut display, 101, 1);
    let b = plane(&mut display, 102, 2);
    let sample = DISPLAY_SCANOUT_SAMPLE;
    let latch = |display: &mut hardware::Scanout, buffer: Buffer, frame| {
        display.queue_scanout_us(buffer, &[]).unwrap();
        MODEL.with_borrow_mut(|m| {
            m.mmio[FRAME / 4] = frame;
            m.mmio[LIVE / 4] = m.mmio[SURFACE / 4];
        });
        display.wait_scanout(buffer).unwrap();
        display.profile_request(sample).unwrap()
    };

    let (first, count) = display.profile_request(sample).unwrap();
    let run = first >> 32;
    assert_ne!(run, 0);
    assert_eq!(count, 0);
    assert_eq!(latch(&mut display, a, u32::MAX).1, 1);
    assert_eq!(latch(&mut display, b, 0), (run << 32, 1 << 32 | 2));
    assert_eq!(latch(&mut display, a, 0), (run << 32, 1 << 32 | 2));
    MODEL.with_borrow_mut(|m| m.mmio[FRAME / 4] = 9);
    assert_eq!(display.profile_request(sample), Ok((run << 32 | 9, 1 << 32 | 2)));
    assert!(display.profile_request(DISPLAY_PROFILE_FLIP_SAMPLE).is_err());
    assert_eq!(display.profile_request(DISPLAY_PROFILE_FLIP_INTERVALS), Ok((0, 0)));
    latch(&mut display, b, 10);
    let reset = latch(&mut display, a, 3).0 >> 32;
    assert_ne!(reset, run);

    display.profile_request(DISPLAY_PROFILE_START).unwrap();
    let timed = latch(&mut display, b, 4).0 >> 32;
    assert_ne!(timed, reset);
    let active = latch(&mut display, a, 6);
    assert_eq!(display.profile_request(DISPLAY_PROFILE_FLIP_SAMPLE), Ok(active));
    assert_eq!(active, (timed << 32 | 6, 2));
    display.profile_request(DISPLAY_PROFILE_STOP).unwrap();
    let next = display.profile_request(sample).unwrap().0 >> 32;
    assert_ne!(next, timed);
    latch(&mut display, b, 7);
    assert_eq!(latch(&mut display, a, 8), (next << 32 | 8, 1 << 32 | 2));
    assert_eq!(display.profile_request(DISPLAY_PROFILE_FLIP_INTERVALS), Ok((1, 0)));
    assert_eq!(display.profile_request(DISPLAY_PROFILE_FLIP_SPAN), Ok((2, 2)));
    assert!(display.profile_request(DISPLAY_PROFILE_FLIP_SAMPLE).is_err());
}

#[test]
fn flip_intervals_count_latches_across_wrap_and_freeze_after_stop() {
    reset();
    let mut display = scanout();
    display.mode.refresh_millihz = 60_000;
    display.render_service = true;
    let a = plane(&mut display, 101, 1);
    let b = plane(&mut display, 102, 2);
    let intervals = DISPLAY_PROFILE_FLIP_INTERVALS;
    let span = DISPLAY_PROFILE_FLIP_SPAN;
    display.profile_request(DISPLAY_PROFILE_START).unwrap();

    // Latch at a known hardware count independently of the sleep estimate.
    let latch = |display: &mut hardware::Scanout, buffer: Buffer, frame| {
        MODEL.with_borrow_mut(|m| {
            m.mmio[FRAME / 4] = frame;
            m.mmio[LIVE / 4] = m.mmio[SURFACE / 4];
        });
        display.wait_scanout(buffer).unwrap();
    };
    display.queue_scanout_us(a, &[]).unwrap();
    latch(&mut display, a, u32::MAX);
    display.queue_scanout_us(b, &[]).unwrap();
    assert_eq!(display.profile_request(intervals), Ok((0, 0)));
    latch(&mut display, b, 0);
    assert_eq!(display.profile_request(intervals), Ok((1, 1)));
    display.queue_scanout_us(a, &[]).unwrap();
    latch(&mut display, a, 3);

    // Neither a repeated sample nor a counter reset is a forward interval.
    display.queue_scanout_us(b, &[]).unwrap();
    latch(&mut display, b, 3);
    display.queue_scanout_us(a, &[]).unwrap();
    latch(&mut display, a, 1);
    display.profile_request(DISPLAY_PROFILE_STOP).unwrap();
    assert_eq!(display.profile_request(intervals), Ok((2, 1)));
    assert_eq!(display.profile_request(span), Ok((4, 3)));
    display.scanout(b, &[]).unwrap();
    assert_eq!(display.profile_request(span), Ok((4, 3)));

    display.profile_request(DISPLAY_PROFILE_START).unwrap();
    display.scanout(a, &[]).unwrap();
    assert_eq!(display.profile_request(intervals), Ok((0, 0)));
    assert_eq!(display.profile_request(span), Ok((0, 0)));
}

#[test]
fn direct_scanout_service_time_before_an_independent_request() {
    const FLIPS: usize = 240;
    let periods = [20_000u32, 16_667, 8_333, 6_944];
    let operations = [SCANOUT, QUEUE_SCANOUT, QUEUE_SCANOUT_US];
    for (period, code) in periods.into_iter().flat_map(|p| operations.map(|code| (p, code))) {
        let queued = code != SCANOUT;
        let precise = code == QUEUE_SCANOUT_US;
        reset();
        MODEL.with_borrow_mut(|m| m.period_us = Some(period));
        let mut display = scanout();
        display.render_service = true;
        let mut shared = Shared { owner: 0 };
        let mut gpu = adapter::Adapter { display: &mut display, shared: &mut shared };
        let features = gpu.display().unwrap().info.features;
        assert_ne!(features & QUEUED_SCANOUT, 0);
        assert_ne!(features & QUEUED_SCANOUT_US, 0);
        let mut service = gpu_provider::Service::default();
        let create = [WIDTH | HEIGHT << 32, STRIDE, nanami_uapi::gpu::FORMAT_XRGB8888, 0];
        let images = [(); 2].map(|_| {
            let id = service.request(42, CREATE_SCANOUT, create, &mut gpu).unwrap().0;
            service.request(42, IMPORT_IMAGE, [id, XRGB8888 as Word, 0, 0], &mut gpu).unwrap().0
        });
        let time = || MODEL.with_borrow(|m| m.clock_ns / 1000);
        let mut blocked = 0;
        let mut total = 0;
        for i in 0..FLIPS {
            let age = i as u32 * period / FLIPS as u32;
            MODEL.with_borrow_mut(|m| m.mmio[0x44070 / 4] = m.mmio[0x70048 / 4] + age);
            let start = time();
            let image = images[i % 2];
            let reply = service.request(42, code, [image, 0, 0, 0], &mut gpu).unwrap();
            service.request(73, nanami_uapi::gpu::GET_INFO, [0; 4], &mut gpu).unwrap();
            blocked += time() - start;
            let result = if queued {
                // Advance only the caller's clock and the modeled display.
                // There must be no private sleep in either service request.
                assert_eq!(reply.0, i + 1);
                assert!(reply.1 > 0);
                if precise {
                    assert_eq!(reply.1, (period - age) as usize);
                    timer::advance_us(reply.1).unwrap();
                } else {
                    timer::timer_service_sleep_milliseconds(0, reply.1).unwrap();
                }
                service.request(42, WAIT_SCANOUT, [image, reply.0, 0, 0], &mut gpu).unwrap()
            } else {
                reply
            };
            assert_eq!(result, (i + 1, i));
            let left = (period - age) as usize;
            assert_eq!(time() - start, if precise { left } else { left.div_ceil(1000) * 1000 });
            total += time() - start;
        }
        let waits = MODEL.with_borrow(|m| m.private_sleeps.len());
        assert_eq!(blocked, if queued { 0 } else { total });
        assert_eq!(waits == 0, queued);
        std::println!(
            "period-us={period} queued={queued} precise={precise} service-us={blocked} total-us={total} driver-waits={waits}"
        );
    }
}

#[test]
fn queued_flip_holds_both_images_until_an_authenticated_latch_or_teardown() {
    use nanami_uapi::gpu::{FILL, PRESENT};
    for (abort, fail, polls) in [
        (false, false, 0), (true, false, 0), (false, true, 0), (true, true, 0),
        (false, true, 3), (true, true, 3),
    ] {
        reset();
        MODEL.with_borrow_mut(|m| m.period_us = Some(20_000));
        let mut display = scanout();
        let mut shared = Shared { owner: 0 };
        let mut gpu = adapter::Adapter { display: &mut display, shared: &mut shared };
        assert_eq!(gpu.display().unwrap().info.features & QUEUED_SCANOUT, 0);
        let mut service = gpu_provider::Service::default();
        let create = [WIDTH | HEIGHT << 32, STRIDE, nanami_uapi::gpu::FORMAT_XRGB8888, 0];
        let [(a, first), (b, second)] = [(); 2].map(|_| {
            let id = service.request(42, CREATE_SCANOUT, create, &mut gpu).unwrap().0;
            let name = service.request(42, IMPORT_IMAGE, [id, XRGB8888 as Word, 0, 0], &mut gpu).unwrap().0;
            (id, name)
        });
        let image = |id| [id, 0, 0, 0];
        assert_eq!(
            service.request(42, QUEUE_SCANOUT, image(first), &mut gpu),
            Err(RequestError::Unsupported)
        );
        assert_eq!(service.request(42, SCANOUT, image(first), &mut gpu), Ok((1, 0)));
        gpu.display.render_service = true;
        assert_eq!(service.request(42, QUEUE_SCANOUT, image(second), &mut gpu), Ok((2, 20)));
        let wait = [second, 2, 0, 0];
        let valid = |id| [id, 0, 1 | 1 << 32, 0];
        for (owner, code, args) in [
            (73, WAIT_SCANOUT, wait),
            (42, WAIT_SCANOUT, [first, 2, 0, 0]),
            (42, WAIT_SCANOUT, [second, 1, 0, 0]),
            (42, WAIT_SCANOUT, [second, 2, 0, 1]),
            (42, SCANOUT, image(second)),
            (42, QUEUE_SCANOUT, image(second)),
            (42, FILL, valid(a)),
            (42, FILL, valid(b)),
            (42, PRESENT, valid(b)),
        ] {
            assert!(service.request(owner, code, args, &mut gpu).is_err());
        }
        let legacy = vec![0xa5u8; gpu.display.mode.bytes];
        assert!(gpu.display.present(legacy.as_ptr() as Word, rect(0, 0)).is_err());
        for id in [a, b] {
            service.request(42, DESTROY, image(id), &mut gpu).unwrap();
        }
        MODEL.with_borrow_mut(|m| {
            assert_ne!(m.mmio[LIVE / 4], m.mmio[SURFACE / 4]);
            assert_eq!(m.private_sleeps, [20]);
            m.latch = !fail;
        });
        // Even a caller that ignores the delay cannot extend the
        // blocking wait by polling first and then closing either image.
        for _ in 0..polls {
            assert_eq!(service.request(42, POLL_SCANOUT, wait, &mut gpu), Ok((0, 1000)));
        }
        // No client sleep. The server still has to prove both ownership
        // transitions, even on a release instead of a normal wait.
        if fail {
            MODEL.with_borrow_mut(|m| m.clock_ns = 0);
            if !abort {
                assert_eq!(service.request(42, WAIT_SCANOUT, wait, &mut gpu), Err(RequestError::Transport));
            }
            for name in [first, second] {
                assert!(service.request(42, RELEASE_IMAGE, image(name), &mut gpu).is_err());
            }
            MODEL.with_borrow(|m| {
                assert_eq!(m.clock_ns, (180 - polls) * 1_000_000);
                assert!(m.planes[0].is_some() && m.planes[1].is_some());
                for reg in [LIVE, SURFACE] {
                    assert_ne!(m.table[m.mmio[reg / 4] as usize / FRAME_BYTES] & 1, 0);
                }
            });
        } else {
            if !abort {
                assert_eq!(service.request(42, WAIT_SCANOUT, wait, &mut gpu), Ok((2, 1)));
            }
            for name in [second, first] {
                service.request(42, RELEASE_IMAGE, image(name), &mut gpu).unwrap();
            }
            assert!(service.request(42, WAIT_SCANOUT, wait, &mut gpu).is_err());
            MODEL.with_borrow(|m| assert!(m.planes.iter().all(Option::is_none)));
        }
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
    display.profile_request(DISPLAY_PROFILE_START).unwrap();
    let a = plane(&mut display, 1, 0x10);
    let b = plane(&mut display, 2, 0x42);
    display.scanout(a, &[]).unwrap();
    assert!(display.scanout(a, &[]).is_err());
    MODEL.with_borrow_mut(|m| m.latch = false);
    assert_eq!(display.scanout(b, &[]), Err(RequestError::Transport));
    assert!(!display.direct_available());
    assert_eq!(display.profile_request(DISPLAY_PROFILE_FLIP_INTERVALS), Ok((0, 0)));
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
fn direct_flushes_disjoint_and_overlapping_writes_as_one_batch() {
    reset();
    let mut display = scanout();
    let image = plane(&mut display, 1, 0x72);
    let writes = [
        Rect {
            x: 2,
            y: 1,
            width: 4,
            height: 2,
        },
        Rect {
            x: 4,
            y: 2,
            width: 3,
            height: 1,
        },
        Rect {
            x: 20,
            y: 14,
            width: 4,
            height: 1,
        },
    ];
    MODEL.with_borrow_mut(|m| {
        m.flushed.clear();
        m.flush_batches.clear();
    });
    display.scanout(image, &writes).unwrap();
    MODEL.with_borrow(|m| {
        let base = image.allocation.local;
        assert_eq!(
            m.flushed,
            [
                (base + STRIDE + 8, 16),
                (base + 2 * STRIDE + 8, 16),
                (base + 2 * STRIDE + 16, 12),
                (base + 14 * STRIDE + 80, 16),
            ]
        );
        assert_eq!(m.flush_batches, [4]);
        assert_eq!(m.mmio[LIVE / 4] as Word, image.allocation.gpu);
    });
    display.detach_scanout(image).unwrap();
    display.release_surface(image).unwrap();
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

#[test]
fn polling_a_late_latch_leaves_the_display_service_available_and_both_images_pinned() {
    for timeout in [false, true] {
        reset();
        MODEL.with_borrow_mut(|m| m.period_us = Some(16_667));
        let mut display = scanout();
        display.render_service = true;
        let mut shared = Shared { owner: 0 };
        let mut gpu = adapter::Adapter { display: &mut display, shared: &mut shared };
        assert_ne!(gpu.display().unwrap().info.features & POLLABLE_SCANOUT, 0);
        let mut service = gpu_provider::Service::default();
        let create = [WIDTH | HEIGHT << 32, STRIDE, nanami_uapi::gpu::FORMAT_XRGB8888, 0];
        let [(a, first), (b, second)] = [(); 2].map(|_| {
            let id = service.request(42, CREATE_SCANOUT, create, &mut gpu).unwrap().0;
            let name = service.request(42, IMPORT_IMAGE, [id, XRGB8888 as Word, 0, 0], &mut gpu).unwrap().0;
            (id, name)
        });
        let image = |id| [id, 0, 0, 0];
        assert_eq!(service.request(42, SCANOUT, image(first), &mut gpu), Ok((1, 0)));
        let (point, delay) = service.request(42, QUEUE_SCANOUT_US, image(second), &mut gpu).unwrap();
        assert_eq!(point, 2);
        MODEL.with_borrow_mut(|m| {
            m.private_sleeps.clear();
            m.latch = false;
        });
        timer::advance_us(delay).unwrap();
        let poll = [second, point, 0, 0];
        for (owner, args) in [(73, poll), (42, [first, point, 0, 0]),
            (42, [second, 1, 0, 0]), (42, [second, point, 1, 0])]
        {
            assert!(service.request(owner, POLL_SCANOUT, args, &mut gpu).is_err());
        }
        let mut remaining = MAX_SCANOUT_WAIT_MS - delay.div_ceil(1000);
        loop {
            let now = MODEL.with_borrow(|m| m.clock_ns);
            let result = service.request(42, POLL_SCANOUT, poll, &mut gpu);
            if timeout && remaining == 0 {
                assert_eq!(result, Err(RequestError::Transport));
                break;
            }
            assert_eq!(result, Ok((0, 1000)));
            service.request(73, nanami_uapi::gpu::GET_INFO, [0; 4], &mut gpu).unwrap();
            MODEL.with_borrow(|m| {
                assert_eq!(m.clock_ns, now);
                assert_ne!(m.mmio[LIVE / 4], m.mmio[SURFACE / 4]);
            });
            for id in [a, b] {
                assert!(service.request(42, nanami_uapi::gpu::FILL,
                    [id, 0, 1 | 1 << 32, 0], &mut gpu).is_err());
            }
            if !timeout {
                MODEL.with_borrow_mut(|m| m.latch = true);
                timer::advance_us(16_667).unwrap();
                assert_eq!(service.request(42, POLL_SCANOUT, poll, &mut gpu), Ok((2, 1)));
                break;
            }
            timer::advance_us(1000).unwrap();
            remaining -= 1;
        }
        for op in [WAIT_SCANOUT, POLL_SCANOUT] {
            assert!(service.request(42, op, poll, &mut gpu).is_err());
        }
        MODEL.with_borrow(|m| {
            assert!(m.private_sleeps.is_empty());
            assert_eq!(m.mmio[LIVE / 4] == m.mmio[SURFACE / 4], !timeout);
            assert!(m.planes[0].is_some() && m.planes[1].is_some());
        });
    }
}
