//! Small offscreen measurements. Never present or take over Honoka's scanout.
use core::fmt::Write;
use core::sync::atomic::{compiler_fence, Ordering};
use nanami_client::{gpu, timer::MonotonicReader};
use nanami_runtime::{RequestError, Word};

const SAMPLES: Word = 16;
const SIDE: Word = 256;
const SLOT_DELAY_NOTIFICATION: Word = 26;

fn mean_ns(
    clock: &mut MonotonicReader,
    timer: Word,
    mut operation: impl FnMut(u32) -> Result<(), RequestError>,
) -> Result<Word, RequestError> {
    operation(0)?;
    let (start, hz) = clock.sample(timer)?;
    compiler_fence(Ordering::SeqCst);
    for color in 1..=SAMPLES {
        operation(color as u32)?;
    }
    compiler_fence(Ordering::SeqCst);
    let (end, end_hz) = clock.sample(timer)?;
    if hz == 0 || hz != end_hz || end < start {
        return Err(RequestError::Protocol);
    }
    Word::try_from((end - start) as u128 * 1_000_000_000 / hz as u128 / SAMPLES as u128)
        .map_err(|_| RequestError::Protocol)
}

fn measure(
    clock: &mut MonotonicReader,
    timer: Word,
    operation: impl FnMut(u32) -> Result<(), RequestError>,
) -> Result<Word, RequestError> {
    Ok(mean_ns(clock, timer, operation)? / 1000)
}

pub fn run(port: Word, timer: Word, text: &mut impl Write) -> Result<(), RequestError> {
    let info = gpu::info(port)?;
    if info.supported & gpu::CAP_FILL == 0 {
        return Err(RequestError::Unsupported);
    }
    let mut clock = MonotonicReader::new();
    clock.sample(timer)?;
    let _ = writeln!(
        text,
        "Offscreen averages ({} samples, wall time, not GPU-only):",
        SAMPLES
    );
    let _ = writeln!(
        text,
        "  clock: {}",
        if clock.uses_local_counter() {
            "local counter"
        } else {
            "timer RPC (overhead included)"
        }
    );
    let rpc = mean_ns(&mut clock, timer, |_| gpu::info(port).map(|_| ()))?;
    let _ = writeln!(text, "  GET_INFO API: {} us/op", rpc / 1000);
    let sleep = mean_ns(&mut clock, timer, |_| {
        nanami_client::timer::timer_service_sleep_milliseconds(timer, 1)
    })?;
    let _ = writeln!(text, "  1ms timer sleep: {} us/op", sleep / 1000);
    nanami_runtime::request_notification_port_create(
        SLOT_DELAY_NOTIFICATION,
        nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT,
    )?;
    let private = mean_ns(&mut clock, timer, |_| {
        nanami_client::timer::timer_service_sleep_on_notification_milliseconds(
            timer,
            1,
            SLOT_DELAY_NOTIFICATION,
        )
    })?;
    let _ = writeln!(text, "  1ms private timer sleep: {} us/op", private / 1000);
    let layout = gpu::Layout::new(SIDE, SIDE, 0).ok_or(RequestError::Protocol)?;
    let surface = gpu::create(port, layout, info.accelerated)?;
    // Only this command owns/writes this private surface. No GPU work is in
    // flight during the CPU pass. Every subsequent FILL completes synchronously.
    let result = (|| {
        let cpu = measure(&mut clock, timer, |color| {
            let pixels = unsafe {
                core::slice::from_raw_parts_mut(surface.address as *mut u32, layout.bytes / 4)
            };
            core::hint::black_box(pixels).fill(color);
            Ok(())
        })?;
        let _ = writeln!(
            text,
            "  CPU fill {} KiB: {} us/op",
            layout.bytes / 1024,
            cpu
        );
        let cpu_copy = measure(&mut clock, timer, |_| {
            let pixels = unsafe {
                core::slice::from_raw_parts_mut(surface.address as *mut u32, layout.bytes / 4)
            };
            let (source, destination) = pixels.split_at_mut(pixels.len() / 2);
            core::hint::black_box(destination).copy_from_slice(core::hint::black_box(source));
            Ok(())
        })?;
        let _ = writeln!(
            text,
            "  CPU copy {} KiB: {} us/op",
            layout.bytes / 2 / 1024,
            cpu_copy
        );
        for side in [1, SIDE] {
            let rect = gpu::Rect {
                x: 0,
                y: 0,
                width: side,
                height: side,
            };
            let api = measure(&mut clock, timer, |color| gpu::fill(&surface, rect, color))?;
            let _ = writeln!(text, "  FILL API {}x{}: {} us/op", side, side, api);
            // Source and destination halves never overlap, even for the
            // largest copy. No second buffer or scanout ownership is needed.
            let rect = gpu::Rect {
                height: side.min(SIDE / 2),
                ..rect
            };
            let api = measure(&mut clock, timer, |_| {
                gpu::copy(&surface, &surface, rect, 0, SIDE / 2)
            })?;
            let _ = writeln!(
                text,
                "  COPY API {}x{}: {} us/op",
                rect.width, rect.height, api
            );
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            gpu::destroy(&surface)?;
            nanami_runtime::println!(
                "[display.bench] samples={} local-clock={} info-ns={} sleep-ns={} private-ns={}",
                SAMPLES, clock.uses_local_counter(), rpc, sleep, private
            );
            Ok(())
        }
        Err(error) => {
            // A transport/device error can leave work in flight. Do not free
            // or inspect possibly active backing as though it completed.
            let _ = writeln!(text, "  measurement failed; buffer retained");
            Err(error)
        }
    }
}

/// Measure the time between observed hardware counter advances. The
/// timer bounds polling and measures elapsed time, never supplies ticks.
pub fn vblank(port: Word, timer: Word, text: &mut impl Write) -> Result<(), RequestError> {
    use nanami_client::{gpu::display, timer as clock};
    let mut reader = MonotonicReader::new();
    reader.sample(timer)?;
    nanami_runtime::request_notification_port_create(
        SLOT_DELAY_NOTIFICATION,
        clock::TIMER_NOTIFICATION_IDENTIFIER_BIT,
    )?;
    let next = |event| {
        display::wait_vblank(port, event, 200, || {
            clock::timer_service_sleep_on_notification_milliseconds(
                timer,
                1,
                SLOT_DELAY_NOTIFICATION,
            )
        })?
        .ok_or(RequestError::Transport)
    };
    // Discard the initial partial period.
    let first = next(display::vblank(port)?)?;
    let (start, hz) = reader.sample(timer)?;
    let mut last = first;
    let mut frames = 0u64;
    for _ in 0..SAMPLES {
        let event = next(last)?;
        frames += event.sequence.wrapping_sub(last.sequence) as u64;
        last = event;
    }
    let (end, end_hz) = reader.sample(timer)?;
    if hz == 0 || hz != end_hz || end <= start {
        return Err(RequestError::Protocol);
    }
    let elapsed = (end - start) as u128 * 1_000_000_000 / hz as u128;
    nanami_runtime::println!(
        "[display.vblank] first={} last={} samples={} frames={} elapsed-ns={}",
        first.sequence,
        last.sequence,
        SAMPLES,
        frames,
        elapsed
    );
    let _ = writeln!(
        text,
        "  Hardware vblank, {} frames in {} us",
        frames,
        elapsed / 1000
    );
    Ok(())
}
