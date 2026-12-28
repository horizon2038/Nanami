//! Production ALSA LP64 negotiation with synthetic audio-service profiles.
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/alsa/params.rs"]
mod params;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/alsa/ring.rs"]
mod ring;
#[path = "alsa/pcm.rs"]
mod playback;
mod state {
    pub mod readiness {
        pub const READY_OBJECT: usize = 1;
    }
}
use nanami_uapi::audio::{Format, Profile, Sample};
use params::*;

fn any() -> [u8; BYTES] {
    let mut data = [0; BYTES];
    data[4..100].fill(255);
    for i in 0..12 {
        put(&mut data, 264 + i * 12, u32::MAX);
    }
    put(&mut data, 512, u32::MAX);
    data
}

fn fix(data: &mut [u8], param: usize, value: u32) {
    let offset = 260 + (param - 8) * 12;
    put(data, offset, value);
    put(data, offset + 4, value);
    // Fixing a value closes both endpoints of a previous open interval.
    put(data, offset + 8, 4);
}

const A: Profile = Profile {
    format: Format {
        sample: Sample::S16Le,
        channels: 2,
        rate: 48000,
    },
    capacity: 8192,
};
const B: Profile = Profile {
    format: Format {
        sample: Sample::S24PackedLe,
        channels: 1,
        rate: 44100,
    },
    capacity: 4400,
};

#[test]
fn lp64_masks_rate_and_periods_follow_the_selected_profile() {
    let mut data = any();
    refine(&mut data, &[A, B], false).unwrap();
    assert_eq!(get(&data, 4), 1 | (1 << 3));
    assert_eq!(get(&data, 36), 1 << 2);
    assert_eq!(get(&data, 40), 1);
    assert_eq!(get(&data, 68), 1);
    assert_eq!(get(&data, 512), 0);
    assert_eq!(get(&data, 516), 0xfff07);
    assert_eq!(get(&data, 520) & 0x1000_0003, 0x1000_0003);
    assert_eq!(get(&data, 524), 0);
    assert_eq!(get(&data, 528), 0);
    put(&mut data, 516, 0);
    refine(&mut data, &[A, B], false).unwrap();
    assert_eq!(get(&data, 516), 0);
    fix(&mut data, 10, 1);
    fix(&mut data, 12, 10000);
    fix(&mut data, 15, 8);
    let config = refine(&mut data, &[A, B], true).unwrap();
    assert_eq!(
        config,
        Config {
            format: B.format,
            mmap: false,
            period: 441,
            buffer: 3528
        }
    );
    assert_eq!(get(&data, 36), 0);
    assert_eq!(get(&data, 40), 1);
    assert_eq!(get(&data, 524), 24);
    assert_eq!(get(&data, 528), 44100);
    assert_eq!(get(&data, 532), 1);
    assert_eq!(get(&data, 260 + 10 * 12), 10584);
    fix(&mut data, 10, 2);
    assert!(refine(&mut data, &[A, B], true).is_none());
}

#[test]
fn mapped_access_keeps_commits_within_a_single_exchange_window() {
    let wide = Profile {
        capacity: A.capacity * 4,
        ..A
    };
    for (mask, mmap) in [(1, true), (8, false), (9, false)] {
        let mut data = any();
        put(&mut data, 4, mask);
        refine(&mut data, &[wide], false).unwrap();
        assert_eq!(get(&data, 4), mask);
        let config = refine(&mut data, &[wide], true).unwrap();
        assert_eq!(config.mmap, mmap);
        assert_eq!(config.buffer, if mmap { A.capacity } else { wide.capacity });
        assert_eq!(get(&data, 4), if mmap { 1 } else { 8 });
    }
    for unsupported in [2, 4, 16] {
        let mut data = any();
        put(&mut data, 4, unsupported);
        assert!(refine(&mut data, &[A], false).is_none());
    }
}

#[test]
fn open_bounds_and_buffer_bytes_intersect_and_never_expand() {
    let mut data = any();
    fix(&mut data, 15, 4);
    let offset = 260 + 5 * 12;
    put(&mut data, offset, 511);
    put(&mut data, offset + 4, 1025);
    put(&mut data, offset + 8, 3);
    put(&mut data, 264 + 10 * 12, 16383);
    refine(&mut data, &[A], false).unwrap();
    assert_eq!((get(&data, offset), get(&data, offset + 4)), (512, 1023));
    assert_eq!(get(&data, 264 + 9 * 12), 4092);
    fix(&mut data, 17, 4091);
    assert!(refine(&mut data, &[A], true).is_none());
}

#[test]
fn unsupported_combinations_and_empty_masks_are_rejected() {
    for (param, value) in [
        (8, 8),
        (9, 24),
        (10, 0),
        (11, 44100),
        (13, 0),
        (15, 1),
        (17, 8193),
        (18, u32::MAX),
    ] {
        let mut data = any();
        fix(&mut data, param, value);
        assert!(refine(&mut data, &[A], false).is_none());
    }
    for index in 0..3 {
        let mut data = any();
        data[4 + index * 32..36 + index * 32].fill(0);
        assert!(refine(&mut data, &[A], false).is_none());
    }
    let mut data = any();
    fix(&mut data, 10, 2);
    fix(&mut data, 11, 44100);
    assert!(refine(&mut data, &[A, B], false).is_none());
    put(&mut data, 268, 8);
    assert!(refine(&mut data, &[A], false).is_none());
    assert!(refine(&mut any(), &[], true).is_none());
}

#[test]
fn bounded_negotiation_handles_small_and_extreme_backend_limits() {
    for rate in [1, 8000, 44100, 48000, 96000, u32::MAX] {
        for sample in [
            Sample::U8,
            Sample::S16Le,
            Sample::S24PackedLe,
            Sample::S32Le,
            Sample::FloatLe,
        ] {
            for capacity in [2, 7, 8192, usize::MAX] {
                let format = Format {
                    sample,
                    channels: 8,
                    rate,
                };
                let profiles = [Profile { format, capacity }];
                let mut data = any();
                let chosen = refine(&mut data, &profiles, true).unwrap();
                assert!(chosen.period > 0 && chosen.buffer <= capacity);
                assert_eq!(chosen.buffer % chosen.period, 0);
                assert_eq!(refine(&mut data, &profiles, true), Some(chosen));
            }
        }
    }
}

#[test]
fn fractional_microseconds_remain_open_across_refine_and_hw_params() {
    let mut data = any();
    fix(&mut data, 13, 2048);
    fix(&mut data, 15, 4);
    let at = |i: usize| 260 + (i - 8) * 12;
    for select in [false, false, true, true] {
        let c = refine(&mut data, &[A], select).unwrap();
        assert_eq!((c.period, c.buffer), (2048, 8192));
        for (index, lo) in [(12, 42666), (16, 170666)] {
            let p = at(index);
            assert_eq!(
                (get(&data, p), get(&data, p + 4), get(&data, p + 8)),
                (lo, lo + 1, 3)
            );
        }
    }
    put(&mut data, at(12) + 8, 4);
    assert!(refine(&mut data, &[A], true).is_none());
}

#[test]
fn integral_times_and_open_endpoints_can_restrict_the_frame_step() {
    let p = 260 + 4 * 12;
    let b = 260 + 8 * 12;
    let mut data = any();
    fix(&mut data, 15, 4);
    put(&mut data, p + 8, 4);
    let c = refine(&mut data, &[A], true).unwrap();
    assert_eq!((c.period, c.buffer), (2046, 8184));
    assert_eq!(get(&data, p), 42625);
    let mut data = any();
    fix(&mut data, 15, 4);
    put(&mut data, b + 8, 4);
    let c = refine(&mut data, &[A], true).unwrap();
    assert_eq!((c.period, c.buffer), (2046, 8184));
    let mut data = any();
    fix(&mut data, 13, 480);
    put(&mut data, p, 10000);
    put(&mut data, p + 8, 1);
    assert!(refine(&mut data, &[A], false).is_none());
    put(&mut data, p, 9999);
    put(&mut data, p + 4, 10000);
    put(&mut data, p + 8, 3);
    assert!(refine(&mut data, &[A], false).is_none());
    put(&mut data, p + 8, 1);
    assert!(refine(&mut data, &[A], false).is_some());
}
