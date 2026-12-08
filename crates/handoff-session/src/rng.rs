//! The random number generator handed to libsignal.
//!
//! Section 11 requirement 10 allows random bytes from libsodium only. libsignal
//! takes its generator as an argument, so this adapter gives it libsodium's
//! `randombytes_buf` behind the `rand` traits. It is the only generator this
//! crate constructs.

use rand_core::{CryptoRng, RngCore};

/// libsodium's `randombytes_buf`, in the shape libsignal asks for.
pub(crate) struct SodiumRng(());

impl SodiumRng {
    pub(crate) fn new() -> Self {
        Self(())
    }
}

impl RngCore for SodiumRng {
    fn next_u32(&mut self) -> u32 {
        let mut bytes = [0u8; 4];
        self.fill_bytes(&mut bytes);
        u32::from_le_bytes(bytes)
    }

    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0u8; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn fill_bytes(&mut self, destination: &mut [u8]) {
        handoff_core::sodium::random_bytes(destination);
    }
}

/// `randombytes_buf` is a cryptographically secure generator.
impl CryptoRng for SodiumRng {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_buffers_of_any_length_with_fresh_bytes() {
        let mut rng = SodiumRng::new();
        let mut a = [0u8; 64];
        let mut b = [0u8; 64];
        rng.fill_bytes(&mut a);
        rng.fill_bytes(&mut b);
        assert_ne!(a, [0u8; 64]);
        assert_ne!(a, b);

        let mut empty = [0u8; 0];
        rng.fill_bytes(&mut empty);
    }

    #[test]
    fn numbers_differ_between_calls() {
        let mut rng = SodiumRng::new();
        let numbers: Vec<u64> = (0..8).map(|_| rng.next_u64()).collect();
        assert!(numbers.windows(2).any(|pair| pair[0] != pair[1]));
        let numbers: Vec<u32> = (0..8).map(|_| rng.next_u32()).collect();
        assert!(numbers.windows(2).any(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn libsignal_accepts_it_as_its_generator() {
        // libsignal asks for `R: Rng + CryptoRng` from the `rand` crate. This
        // compiles only if the adapter meets those bounds.
        let mut rng = SodiumRng::new();
        let a = libsignal_protocol::KeyPair::generate(&mut rng);
        let b = libsignal_protocol::KeyPair::generate(&mut rng);
        assert_eq!(a.public_key.serialize().len(), 33);
        assert_ne!(a.public_key.serialize(), b.public_key.serialize());
    }
}
