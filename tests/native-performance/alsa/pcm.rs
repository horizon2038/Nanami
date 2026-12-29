//! Exercise the production ALSA ioctls against a controllable playback head.
//! Tests advance time and DMA independently, including across an underrun.
#![allow(dead_code)]
use super::{any, fix, params, ring, A};
use nanami_uapi::Word;
use std::cell::OnceCell;

#[path = "../../../nanami/servers/apps/alter/shared/src/personality/linux/alsa/pcm.rs"]
mod pcm;

const EIO: i32 = 5;
const EAGAIN: i32 = 11;
const ENOMEM: i32 = 12;
const EBUSY: i32 = 16;
const ENODEV: i32 = 19;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const EPIPE: i32 = 32;
const LINUX_PAGE_SIZE: Word = 4096;
const LINUX_POLLOUT: i16 = 4;
const LINUX_POLLERR: i16 = 8;
const LINUX_POLLWRNORM: i16 = 256;

fn error(errno: i32) -> i32 {
    errno
}

mod audio {
    use super::{Word, A, EPIPE};
    pub use nanami_uapi::audio::*;
    use std::cell::Cell;
    thread_local! {
        pub static HEAD:Cell<(Word,Word)>=const { Cell::new((0, PLAYING)) };
        pub static QUERIES:Cell<usize>=const { Cell::new(0) };
    }
    pub struct Playback;
    impl Playback {
        pub fn open(_: Word, format: Format) -> Result<Self, i32> {
            assert_eq!(format, A.format);
            QUERIES.set(0);
            Ok(Self)
        }
        pub fn position(&self) -> Result<(Word, Word), i32> {
            QUERIES.set(QUERIES.get() + 1);
            Ok(HEAD.get())
        }
        pub fn prepare(&self) -> Result<(), i32> {
            HEAD.set((0, PLAYING));
            Ok(())
        }
        pub fn start(&self) -> Result<(), i32> {
            Ok(())
        }
        pub fn stop(&self) -> Result<(), i32> {
            Ok(())
        }
        pub fn drain(&self) -> Result<(), i32> {
            unreachable!()
        }
        pub fn close(self) -> Result<(), i32> {
            Ok(())
        }
        pub fn write(&mut self, data: &[u8]) -> Result<(Word, Word), i32> {
            let (played, state) = HEAD.get();
            if state == XRUN {
                return Err(EPIPE);
            }
            Ok((data.len() / A.format.frame_bytes(), played))
        }
    }
}

struct Device {
    port: Word,
    profiles: [audio::Profile; 1],
}
struct Card {
    device: OnceCell<Device>,
    ring: Option<Word>,
}
struct Runtime {
    audio: Card,
    readiness_changes: Word,
    data: [u8; params::BYTES],
    monotonic_ticks: Word,
    monotonic_tick_hz: Word,
    clock_reads: usize,
}
fn refresh_clock(r: &mut Runtime) -> Result<(), i32> {
    r.clock_reads += 1;
    if r.monotonic_tick_hz == 0 {
        Err(EIO)
    } else {
        Ok(())
    }
}
fn split_ticks(t: Word, hz: Word) -> (Word, Word) {
    (t / hz, (t % hz) * 1_000_000_000 / hz)
}
mod realtime {
    use super::*;
    pub(super) fn realtime(r: &Runtime) -> Result<(Word, Word), i32> {
        Ok(split_ticks(r.monotonic_ticks, r.monotonic_tick_hz))
    }
}
mod control {
    use super::*;
    pub(super) fn pcm_info(_: &Runtime, _: Word, _: Word, _: bool) -> Result<(), i32> {
        unreachable!()
    }
}
mod memfd {
    use super::*;
    pub(super) fn page(_: &Runtime, _: Word, _: Word) -> Result<Word, i32> {
        unreachable!()
    }
    pub(super) fn collect(_: &mut Runtime, _: Word) {
        unreachable!()
    }
}
fn read_guest_bytes<const N: usize>(r: &Runtime, _: Word, _: Word) -> Result<[u8; N], i32> {
    Ok(r.data[..N].try_into().unwrap())
}
fn write_guest_bytes(r: &mut Runtime, _: Word, _: Word, data: &[u8]) -> Result<(), i32> {
    r.data[..data.len()].copy_from_slice(data);
    Ok(())
}
fn read_guest_slice(_: &Runtime, _: Word, _: Word, data: &mut [u8]) -> Result<(), i32> {
    data.fill(0x55);
    Ok(())
}
fn read_guest_u32(r: &Runtime, _: Word, _: Word) -> Result<u32, i32> {
    Ok(params::get(&r.data, 0))
}
fn read_guest_words(_: &Runtime, _: Word, _: Word) -> Result<[Word; 3], i32> {
    unreachable!()
}
fn write_guest_words(r: &mut Runtime, _: Word, _: Word, words: [Word; 1]) -> Result<(), i32> {
    r.data[..8].copy_from_slice(&words[0].to_le_bytes());
    Ok(())
}
fn word(r: &Runtime, at: usize) -> Word {
    Word::from_le_bytes(r.data[at..at + 8].try_into().unwrap())
}
fn ioctl(r: &mut Runtime, p: &mut pcm::Pcm, op: Word) {
    assert_eq!(p.ioctl(r, 1, op, 0), Ok(0))
}
fn sync(r: &mut Runtime, p: &mut pcm::Pcm, flags: u32) -> Word {
    params::put(&mut r.data, 0, flags);
    ioctl(r, p, 0xc088_4123);
    word(r, 16)
}
fn setup(period: u32) -> (Runtime, pcm::Pcm) {
    let mut r = Runtime {
        audio: Card {
            device: OnceCell::from(Device {
                port: 4,
                profiles: [A],
            }),
            ring: None,
        },
        data: any(),
        monotonic_ticks: 10_000,
        monotonic_tick_hz: 1_000_000,
        clock_reads: 0,
        readiness_changes: 0,
    };
    let mut p = pcm::Pcm::new(1, 0);
    params::put(&mut r.data, 4, 8);
    fix(&mut r.data, 13, period);
    fix(&mut r.data, 15, 4);
    ioctl(&mut r, &mut p, 0xc260_4111);
    ioctl(&mut r, &mut p, 0x4140);
    assert_eq!(
        p.write_bytes(&mut r, 1, 1, period as Word * 8),
        Ok(period as Word * 8)
    );
    (r, p)
}

#[test]
fn repeated_read_only_syncs_reuse_hardware_progress_without_extrapolation() {
    let (mut r, mut p) = setup(1024);
    audio::HEAD.set((48, audio::PLAYING));
    assert_eq!(sync(&mut r, &mut p, 6), 48);
    audio::HEAD.set((92, audio::PLAYING));
    r.monotonic_ticks += 999;
    assert_eq!(sync(&mut r, &mut p, 6), 48);
    assert_eq!(word(&r, 72), 2048);
    assert_eq!(audio::QUERIES.get(), 1);
    r.monotonic_ticks += 1001;
    assert_eq!(sync(&mut r, &mut p, 6), 92);
    audio::HEAD.set((100, audio::PLAYING));
    assert_eq!(sync(&mut r, &mut p, 7), 100);
    audio::HEAD.set((111, audio::PLAYING));
    ioctl(&mut r, &mut p, 0x8008_4121);
    assert_eq!(word(&r, 0), 2048 - 111);
    assert_eq!(sync(&mut r, &mut p, 6), 111);
}

#[test]
fn delay_and_explicit_sync_query_the_device_and_supply_fresh_read_only_samples() {
    let (mut r, mut p) = setup(1024);
    for (op, head) in [(0x8008_4121, 128), (0x4122, 224)] {
        let before = audio::QUERIES.get();
        audio::HEAD.set((head, audio::PLAYING));
        let reads = r.clock_reads;
        ioctl(&mut r, &mut p, op);
        assert_eq!(r.clock_reads, reads);
        assert_eq!(audio::QUERIES.get(), before + 1);
        if op == 0x8008_4121 {
            assert_eq!(word(&r, 0), 2048 - head);
        }
        audio::HEAD.set((head + 48, audio::PLAYING));
        r.monotonic_ticks += 1_000;
        assert_eq!(sync(&mut r, &mut p, 6), head);
        assert_eq!(audio::QUERIES.get(), before + 1);
        r.monotonic_ticks += 1_000;
        assert_eq!(sync(&mut r, &mut p, 6), head + 48);
        assert_eq!(audio::QUERIES.get(), before + 2);
    }
}

#[test]
fn an_old_clock_bound_makes_the_next_read_query_hardware() {
    let (mut r, mut p) = setup(1024);
    audio::HEAD.set((320, audio::PLAYING));
    assert_eq!(p.write_bytes(&mut r, 1, 1, 4096), Ok(4096));
    r.monotonic_ticks += 2_001;
    audio::HEAD.set((416, audio::PLAYING));
    assert_eq!(sync(&mut r, &mut p, 6), 416);
    assert_eq!(audio::QUERIES.get(), 1);
}

#[test]
fn short_periods_discontinuities_and_low_water_force_new_samples() {
    let (mut r, mut p) = setup(48);
    assert_eq!(sync(&mut r, &mut p, 6), 0);
    for (time, hz, pos) in [
        (11000, 1_000_000, 12),
        (10999, 1_000_000, 17),
        (11000, 999_999, 22),
        (11000, 0, 23),
        (11000, 1_000_000, 72),
        (11000, 1_000_000, 74),
    ] {
        r.monotonic_ticks = time;
        r.monotonic_tick_hz = hz;
        audio::HEAD.set((pos, audio::PLAYING));
        assert_eq!(sync(&mut r, &mut p, 6), pos);
    }
    audio::HEAD.set((96, audio::XRUN));
    assert_eq!(sync(&mut r, &mut p, 6), 96);
    assert_eq!(params::get(&r.data, 8), 4);
}

#[test]
fn write_reply_reports_real_progress_and_underruns_without_a_redundant_position_call() {
    let (mut r, mut p) = setup(1024);
    audio::HEAD.set((512, audio::PLAYING));
    let reads = r.clock_reads;
    assert_eq!(p.write_bytes(&mut r, 1, 1, 4096), Ok(4096));
    assert_eq!(r.clock_reads, reads);
    assert_eq!(audio::QUERIES.get(), 0);
    audio::HEAD.set((560, audio::PLAYING));
    assert_eq!(sync(&mut r, &mut p, 6), 512);
    assert_eq!(audio::QUERIES.get(), 0);
    ioctl(&mut r, &mut p, 0x8098_4120);
    assert_eq!(word(&r, 56), 2512);
    assert_eq!(word(&r, 64), 1584);
    assert_eq!(word(&r, 72), 2560); // Highest free space, before the second write.
    audio::HEAD.set((3072, audio::XRUN));
    assert_eq!(p.write_bytes(&mut r, 1, 1, 4), Err(EPIPE));
    ioctl(&mut r, &mut p, 0x8098_4120);
    assert_eq!(word(&r, 48), 3072);
    assert_eq!(word(&r, 56), 0);
    ioctl(&mut r, &mut p, 0x4140);
    assert_eq!(p.write_bytes(&mut r, 1, 1, 8192), Ok(8192));
    audio::HEAD.set((4, audio::PLAYING));
    assert_eq!(sync(&mut r, &mut p, 6), 4);
}

#[test]
fn timestamps_control_updates_and_stop_thresholds_still_observe_the_device() {
    let (mut r, mut p) = setup(1024);
    assert_eq!(sync(&mut r, &mut p, 6), 0);
    audio::HEAD.set((100, audio::PLAYING));
    assert_eq!(sync(&mut r, &mut p, 2), 100);
    params::put(&mut r.data, 0, 1);
    ioctl(&mut r, &mut p, 0x4004_4102);
    for played in [120, 140] {
        audio::HEAD.set((played, audio::PLAYING));
        assert_eq!(sync(&mut r, &mut p, 6), played);
        assert_eq!(word(&r, 32), 10_000_000);
    }
    r.data.fill(0);
    params::put(&mut r.data, 4, 1);
    params::put(&mut r.data, 16, 1024);
    params::put(&mut r.data, 40, 3000);
    ioctl(&mut r, &mut p, 0xc088_4113);
    audio::HEAD.set((1024, audio::PLAYING));
    assert_eq!(p.write_bytes(&mut r, 1, 1, 4), Err(EPIPE));
    assert_eq!(sync(&mut r, &mut p, 6), 1024);
    assert_eq!(params::get(&r.data, 8), 4);
}

#[test]
fn a_full_software_queue_refreshes_before_short_write_or_eagain() {
    let (mut r, mut p) = setup(1024);
    assert_eq!(p.write_bytes(&mut r, 1, 1, 8192), Ok(8192));
    assert_eq!(p.write_bytes(&mut r, 1, 1, 4), Err(EAGAIN));
    audio::HEAD.set((2, audio::PLAYING));
    assert_eq!(p.write_bytes(&mut r, 1, 1, 16), Ok(8));
    assert_eq!(audio::QUERIES.get(), 2);
}
