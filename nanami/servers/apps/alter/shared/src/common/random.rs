//! Supervisor-owned randomness: hardware seeding, no guest-forked RNG state.
use rand_chacha::{rand_core::{RngCore, SeedableRng}, ChaCha20Rng};
use zeroize::Zeroizing;

#[path = "random/hardware.rs"]
mod hardware;

const RESEED_BYTES: usize = 1024 * 1024;
pub const AUX_RANDOM_BYTES: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Unavailable,
}

pub struct Generator {
    rng: Option<ChaCha20Rng>,
    remaining: usize,
}

impl Generator {
    pub const fn new() -> Self {
        Self { rng: None, remaining: 0 }
    }

    pub fn fill(&mut self, output: &mut [u8]) -> Result<(), Error> {
        self.fill_with(output, hardware::seed)
    }

    fn fill_with(&mut self, output: &mut [u8], mut seed: impl FnMut() -> Result<[u8; 32], Error>)
        -> Result<(), Error>
    {
        if output.is_empty() {
            return Ok(());
        }
        if self.rng.is_none() {
            let key = Zeroizing::new(seed()?);
            self.rng = Some(ChaCha20Rng::from_seed(*key));
            self.remaining = RESEED_BYTES;
        }
        // A seeded CSPRNG does not become predictable if fresh hardware input
        // is temporarily unavailable. Keep its key evolution and retry later.
        if self.remaining == 0 {
            if let Ok(key) = seed() {
                let mut key = Zeroizing::new(key);
                let mut retained = Zeroizing::new([0; 32]);
                self.rng.as_mut().ok_or(Error::Unavailable)?.fill_bytes(retained.as_mut());
                for (fresh, previous) in key.iter_mut().zip(retained.iter()) {
                    *fresh ^= previous;
                }
                self.rng = Some(ChaCha20Rng::from_seed(*key));
                self.remaining = RESEED_BYTES;
            }
        }
        let rng = self.rng.as_mut().ok_or(Error::Unavailable)?;
        rng.fill_bytes(output);
        self.remaining = self.remaining.saturating_sub(output.len());
        // Never return the next key. Replace the old stream after each fill;
        // guest-visible bytes cannot recover this supervisor's future state.
        let mut next_key = Zeroizing::new([0u8; 32]);
        rng.fill_bytes(next_key.as_mut());
        *rng = ChaCha20Rng::from_seed(*next_key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_key_matches_the_published_chacha20_block_vector() {
        let expected = [0xade0b876u32, 0x903df1a0, 0xe56a5d40, 0x28bd8653,
            0xb819d2bd, 0x1aed8da0, 0xccef36a8, 0xc70d778b,
            0x7c5941da, 0x8d485751, 0x3fe02477, 0x374ad8b8,
            0xf4b8436a, 0x1ca11815, 0x69b687c3, 0x8665eeb2];
        let mut generator = Generator::new();
        let mut output = [0; 64];
        generator.fill_with(&mut output, || Ok([0; 32])).unwrap();
        for (bytes, word) in output.chunks_exact(4).zip(expected) {
            assert_eq!(bytes, word.to_le_bytes());
        }
    }

    #[test]
    fn unavailable_entropy_never_publishes_a_generator_or_changes_output() {
        let mut generator = Generator::new();
        let mut output = [0xa5; 32];
        for error in [Error::Unsupported, Error::Unavailable] {
            assert_eq!(generator.fill_with(&mut output, || Err(error)), Err(error));
            assert_eq!(output, [0xa5; 32]);
            assert!(generator.rng.is_none());
        }
        assert_eq!(generator.fill_with(&mut [], || panic!("empty request")), Ok(()));
    }

    #[test]
    fn output_matches_chacha20_and_the_next_request_uses_a_private_new_key() {
        let key = [0x42; 32];
        let mut reference = ChaCha20Rng::from_seed(key);
        let mut expected = [0; 256];
        reference.fill_bytes(&mut expected);
        let mut next_key = [0; 32];
        reference.fill_bytes(&mut next_key);
        let mut next = ChaCha20Rng::from_seed(next_key);
        let mut expected_next = [0; 256];
        next.fill_bytes(&mut expected_next);
        let mut generator = Generator::new();
        let mut output = [0; 256];
        assert_eq!(generator.fill_with(&mut output, || Ok(key)), Ok(()));
        assert_eq!(output, expected);
        assert_eq!(generator.fill_with(&mut output, || panic!("already seeded")), Ok(()));
        assert_eq!(output, expected_next);
        assert_ne!(output, expected);
    }

    #[test]
    fn hardware_reseeding_does_not_turn_a_temporary_failure_into_fixed_output() {
        let mut generator = Generator::new();
        let mut output = [0; 32];
        generator.fill_with(&mut output, || Ok([1; 32])).unwrap();
        generator.remaining = 0;
        let previous = output;
        generator.fill_with(&mut output, || Err(Error::Unavailable)).unwrap();
        assert_ne!(output, previous);
        assert_eq!(generator.remaining, 0);
        let mut reference = generator.rng.as_ref().unwrap().clone();
        let mut key = [0; 32];
        reference.fill_bytes(&mut key);
        for byte in &mut key { *byte ^= 2; }
        generator.fill_with(&mut output, || Ok([2; 32])).unwrap();
        let mut reference = ChaCha20Rng::from_seed(key);
        let mut expected = [0; 32];
        reference.fill_bytes(&mut expected);
        assert_eq!(output, expected);
        assert_eq!(generator.remaining, RESEED_BYTES - output.len());
    }

    #[test]
    fn repeated_hardware_seed_does_not_restart_a_previously_used_stream() {
        let mut generator = Generator::new();
        let mut first = [0; 32];
        generator.fill_with(&mut first, || Ok([3; 32])).unwrap();
        for _ in 0..16 {
            generator.remaining = 0;
            let mut output = [0; 32];
            generator.fill_with(&mut output, || Ok([3; 32])).unwrap();
            assert_ne!(first, output);
        }
    }
}
