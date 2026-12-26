//! Exercise the native control plane without acquiring display ownership.
use core::fmt::Write;
use nanami_client::{
    gpu::{
        resource::*,
        session::{self, Session},
    },
    ipc,
    timer::MonotonicReader,
};
use nanami_runtime::{RequestError, Word};

const SLOT: Word = 27;
const SAMPLES: Word = 16;

fn check(ok: bool) -> Result<(), RequestError> {
    ok.then_some(()).ok_or(RequestError::Protocol)
}

pub fn run(port: Word, timer: Word, text: &mut impl Write) -> Result<(), RequestError> {
    check(session::features(port)? & FEATURES == FEATURES)?;
    nanami_runtime::request_notification_port_create(SLOT, SYNC_NOTIFICATION)?;
    let mut clock = MonotonicReader::new();
    let (_, hz) = clock.sample(timer)?;
    check(hz != 0)?;
    let mut sample = || {
        let (now, freq) = clock.sample(timer)?;
        check(freq == hz)?;
        Ok::<Word, RequestError>(now)
    };
    let mut receiver = Session::open(port)?;
    let mut stats = [0u128; 6];
    for i in 0..=SAMPLES {
        let start = sample()?;
        let mut producer = Session::open(port)?;
        let opened = sample()?;
        let (buffer, bytes) = producer.buffer(256 * 256 * 4, BUFFER_RIGHTS)?;
        let allocated = sample()?;
        let mut source = producer.map(buffer, bytes)?;
        let mapped = sample()?;
        let ticket = producer.export(buffer, receiver.id(), CPU_MAPPING)?;
        let (alias, rights) = receiver.import(ticket)?;
        let shared = sample()?;
        check(rights == CPU_MAPPING && receiver.size(alias)? == bytes)?;
        let mut target = receiver.map(alias, bytes)?;
        let layout = ImageDescriptor {
            width: 256,
            height: 256,
            stride: 1024,
            offset: 0,
            format: XRGB8888,
            modifier: LINEAR,
        };
        let image = receiver.image(alias, layout)?;
        check(receiver.layout(image)? == layout)?;
        let timeline = producer.timeline(0, SYNC_RIGHTS)?;
        let (waiter, _) = receiver.import(producer.export(timeline, receiver.id(), WAIT)?)?;
        check(!receiver.arm(waiter, 1, SLOT)?)?;
        // Use both ends of the mapping and a distinct value each iteration.
        let pattern = 0x45ab_0000 | i as u32;
        unsafe {
            for offset in [0, bytes - 4] {
                let p = (source.address() + offset) as *mut u32;
                check(p.read_volatile() == 0)?;
                p.write_volatile(pattern);
            }
        }
        let signal = sample()?;
        producer.signal(timeline, 1)?;
        let signalled = sample()?;
        check(
            ipc::notification_wait(ipc::process_slot_descriptor(SLOT))? & SYNC_NOTIFICATION != 0,
        )?;
        check(receiver.value(waiter)? == 1)?;
        let complete = sample()?;
        if i == 0 {
            check(!receiver.wait(waiter, 2, timer, SLOT, Some(1_000_000))?)?;
            check(receiver.wait(waiter, 1, timer, SLOT, Some(0))?)?;
        }
        producer.release(buffer)?;
        producer.unmap(&mut source)?;
        producer.close()?;
        receiver.release(alias)?;
        receiver.release(image)?;
        unsafe {
            for offset in [0, bytes - 4] {
                check(((target.address() + offset) as *const u32).read_volatile() == pattern)?;
            }
        }
        receiver.unmap(&mut target)?;
        receiver.release(waiter)?;
        if i > 0 {
            let times = [
                (start, opened),
                (opened, allocated),
                (allocated, mapped),
                (mapped, shared),
                (signal, signalled),
                (signalled, complete),
            ];
            for (total, (a, b)) in stats.iter_mut().zip(times) {
                *total += b.checked_sub(a).ok_or(RequestError::Protocol)? as u128;
            }
        }
    }
    receiver.close()?;
    let means = stats.map(|ticks| ticks * 1_000_000_000 / hz as u128 / SAMPLES as u128);
    let _ = writeln!(text, "GPU system RAM ({} samples, mean ns)", SAMPLES);
    for (key, mean) in [
        "open",
        "allocate",
        "map",
        "export+import",
        "signal",
        "wake+query",
    ]
    .iter()
    .zip(means)
    {
        let _ = writeln!(text, "  {} {}", key, mean);
    }
    nanami_runtime::println!(
        "[gpu.resources] PASS samples={} local-clock={} mean-ns={:?}",
        SAMPLES,
        clock.uses_local_counter(),
        means
    );
    Ok(())
}
