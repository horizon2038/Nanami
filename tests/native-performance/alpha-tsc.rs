#![cfg(target_arch = "x86_64")]

#[path = "../../nanami/src/nanami_core/alpha/vm_worker/tsc.rs"]
mod tsc;

fn intel(leaf: u32) -> [u32; 4] {
    match leaf {
        0 => [0x16, 0x756e6547, 0x6c65746e, 0x49656e69],
        1 => [0, 0, 0, 1 << 4],
        0x15 => [2, 201, 24_000_000, 0],
        0x16 => [3100, 0, 0, 0],
        0x8000_0000 => [0x8000_0007, 0, 0, 0],
        0x8000_0007 => [0, 0, 0, 1 << 8],
        _ => panic!("unexpected leaf {leaf:x}"),
    }
}

fn kvm(leaf: u32) -> [u32; 4] {
    match leaf {
        1 => [0, 0, 1 << 31, 1 << 4],
        0x4000_0000 => [0x4000_0010, 0x4b4d564b, 0x564b4d56, 0x4d],
        0x4000_0010 => [2_431_123, 0, 0, 0],
        0x15 | 0x16 => panic!("host-model rate in a VM"),
        _ => intel(leaf),
    }
}

#[test]
fn intel_requires_a_nonzero_ratio_and_a_rate() {
    assert_eq!(tsc::frequency(intel), Some(2_412_000_000));
    let rate = |data| tsc::frequency(|l| if l == 0x15 { data } else { intel(l) });
    assert_eq!(rate([2, 201, 0, 0]), Some(3_100_000_000));
    for invalid in [
        [0, 1, 1, 0],
        [1, 0, 1, 0],
        [0; 4],
        [3, 1, 2_000_000_000, 0],
        [1, u32::MAX, u32::MAX, 0],
        [1, 1, 1, 0],
    ] {
        assert_eq!(rate(invalid), None);
    }
    assert_eq!(
        tsc::frequency(|l| match l {
            0 => [0x15, 0x756e6547, 0x6c65746e, 0x49656e69],
            0x15 => [1, 1, 0, 0],
            0x16 => panic!(),
            _ => intel(l),
        }),
        None
    );
}

#[test]
fn intel_client_ratio_survives_missing_crystal_and_rounded_base_mhz() {
    // Model 9E with a non-integral number of 100 MHz units.
    for model in [0x4e, 0x5e, 0x8e, 0x9e] {
        for stepping in [0, 10, 15] {
            let signature = ((model & 0xf0) << 12) | (6 << 8) | ((model & 15) << 4) | stepping;
            let candidate = tsc::frequency(|leaf| match leaf {
                1 => [signature, 0, 0, 1 << 4],
                0x15 => [2, 258, 0, 0],
                0x16 => panic!("used rounded base frequency"),
                _ => intel(leaf),
            });
            assert_eq!(candidate, Some(3_096_000_000));
        }
    }
}

#[test]
fn fixed_crystal_never_overrides_an_explicit_rate_or_the_guest_clock() {
    let rate = |signature, data| tsc::frequency(|leaf| match leaf {
        1 => [signature, 0, 0, 1 << 4],
        0x15 => data,
        _ => intel(leaf),
    });
    assert_eq!(rate(0x906ea, [2, 258, 25_000_000, 0]), Some(3_225_000_000));
    assert_eq!(rate(0x906ea, [0, 258, 0, 0]), None);
    assert_eq!(rate(0x906ea, [2, 0, 0, 0]), None);
    assert_eq!(rate(0x906ea, [7, 900, 0, 0]), None);
    for signature in [0x50654, 0x906fa, 0x90fea, 0x905ea] {
        assert_eq!(rate(signature, [2, 258, 0, 0]), Some(3_100_000_000));
    }
    assert_eq!(tsc::frequency(|leaf| match leaf {
        1 => [0x906ea, 0, 1 << 31, 1 << 4],
        _ => kvm(leaf),
    }), Some(2_431_123_000));
}

#[test]
fn kvm_requires_explicit_virtual_frequency_and_invariance() {
    assert_eq!(tsc::frequency(kvm), Some(2_431_123_000));
    for absent in [0, 1, 0x8000_0000, 0x8000_0007, 0x4000_0000, 0x4000_0010] {
        assert_eq!(
            tsc::frequency(|l| if l == absent { [0; 4] } else { kvm(l) }),
            None
        );
    }
    for base in [
        [0x4000_0001, 0x4b4d564b, 0x564b4d56, 0x4d],
        [0x4000_0010, 1, 2, 3],
    ] {
        assert_eq!(
            tsc::frequency(|l| if l == 0x4000_0000 { base } else { kvm(l) }),
            None
        );
    }
}

#[test]
fn every_online_cpu_must_respond_and_agree() {
    let hz = Some(2_400_000_000);
    let core = |n, cpus: &[Option<u64>]| tsc::common_rate(n, hz, cpus.iter().copied());
    assert_eq!(core(1, &[]), hz);
    assert_eq!(core(0, &[]), None);
    assert_eq!(core(4, &[hz, hz, hz]), hz);
    assert_eq!(core(4, &[hz, hz]), None);
    assert_eq!(core(3, &[hz, hz, hz]), None);
    assert_eq!(core(4, &[hz, None, hz]), None);
    assert_eq!(core(3, &[hz, Some(2_399_999_999)]), None);
    assert_eq!(tsc::common_rate(1, None, [].into_iter()), None);
}

#[test]
fn brackets_detect_warp_and_must_include_tight_roundtrips() {
    let mut samples = tsc::Samples::default();
    let hz = 1_000_000_000;
    for _ in 0..128 {
        assert!(samples.observe(1, 2, 2002, hz));
    }
    assert!(!samples.sufficient());
    for _ in 0..32 {
        assert!(samples.observe(1, 2, 2001, hz));
    }
    assert!(samples.sufficient());
    for (a, b, c) in [
        (10, 10, 11),
        (10, 9, 11),
        (9, 11, 11),
        (9, 12, 11),
        (u64::MAX, 0, 1),
    ] {
        assert!(!samples.observe(a, b, c, hz));
    }
}

#[test]
fn missing_or_late_worker_does_not_block_startup() {
    let probe = tsc::Probe::default();
    assert_eq!(probe.primary(), None);
    probe.secondary();
    assert_eq!(probe.primary(), None);
}
