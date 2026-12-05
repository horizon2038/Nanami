//! User-mode CPU RNG access. Never infer entropy from clocks, PIDs or addresses.
use super::Error;

const RETRIES: usize = 100;

fn collect(mut word: impl FnMut() -> Option<u64>) -> Result<[u8; 32], Error> {
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    let mut previous = None;
    for bytes in seed.chunks_exact_mut(core::mem::size_of::<u64>()) {
        let mut sample = None;
        for _ in 0..RETRIES {
            if let Some(value) = word() {
                // Catch stuck/all-ones CPU failures without crediting them as
                // entropy. This is not a statistical entropy certification.
                if value != 0 && value != u64::MAX && previous != Some(value) {
                    sample = Some(value);
                    break;
                }
            }
            core::hint::spin_loop();
        }
        let value = sample.ok_or(Error::Unavailable)?;
        bytes.copy_from_slice(&value.to_le_bytes());
        previous = Some(value);
    }
    Ok(*seed)
}

#[cfg(target_arch = "x86_64")]
pub(super) fn seed() -> Result<[u8; 32], Error> {
    use core::arch::x86_64::{__cpuid, __cpuid_count, _rdrand64_step, _rdseed64_step};
    const CPUID_RDRAND: u32 = 1 << 30;
    const CPUID_RDSEED: u32 = 1 << 18;
    // CPUID is unprivileged. Check before executing optional instructions.
    let maximum = __cpuid(0).eax;
    let rdrand = maximum >= 1 && __cpuid(1).ecx & CPUID_RDRAND != 0;
    let rdseed = maximum >= 7 && __cpuid_count(7, 0).ebx & CPUID_RDSEED != 0;
    if rdseed {
        // Conditioned hardware seeds are preferred to a hardware DRBG stream.
        return collect(|| {
            let mut value = 0;
            (unsafe { _rdseed64_step(&mut value) } == 1).then_some(value)
        });
    }
    if rdrand {
        return collect(|| {
            let mut value = 0;
            (unsafe { _rdrand64_step(&mut value) } == 1).then_some(value)
        });
    }
    Err(Error::Unsupported)
}

#[cfg(all(target_arch = "aarch64", target_feature = "rand"))]
pub(super) fn seed() -> Result<[u8; 32], Error> {
    // Only a target that explicitly guarantees FEAT_RNG may execute RNDRRS.
    // Do not probe privileged ID registers from an arbitrary user context.
    collect(|| {
        let value: u64;
        let valid: u32;
        unsafe {
            core::arch::asm!("mrs {value}, S3_3_C2_C4_1", "cset {valid:w}, ne",
                value = out(reg) value, valid = out(reg) valid, options(nomem, nostack));
        }
        (valid != 0).then_some(value)
    })
}

#[cfg(not(any(target_arch = "x86_64", all(target_arch = "aarch64", target_feature = "rand"))))]
pub(super) fn seed() -> Result<[u8; 32], Error> {
    Err(Error::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_flags_are_required_and_failed_samples_are_not_used() {
        let mut calls = 0u64;
        let seed = collect(|| {
            calls += 1;
            if calls % 3 != 0 { return None; }
            Some(calls)
        }).unwrap();
        assert_eq!(calls, 12);
        for (bytes, expected) in seed.chunks_exact(8).zip([3u64, 6, 9, 12]) {
            assert_eq!(bytes, expected.to_le_bytes());
        }
    }

    #[test]
    fn retries_are_bounded_and_obvious_stuck_sources_fail_closed() {
        for stuck in [None, Some(0), Some(u64::MAX), Some(17)] {
            let mut calls = 0;
            assert_eq!(collect(|| { calls += 1; stuck }), Err(Error::Unavailable));
            assert!(calls <= RETRIES + 1);
        }
    }
}
