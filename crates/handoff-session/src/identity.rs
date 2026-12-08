//! The device's libsignal identity key pair (section 6, "Device keys").

use std::fmt;

use handoff_core::encoding::b64_encode;
use libsignal_protocol::IdentityKeyPair;
use zeroize::Zeroizing;

use crate::error::SessionError;
use crate::rng::SodiumRng;

/// A device's libsignal identity key pair.
///
/// Its public half is the device's `box_pk` in the device list. The private
/// half never leaves the device. The daemon stores [`DeviceIdentity::to_bytes`]
/// encrypted in `store.db`.
pub struct DeviceIdentity {
    pair: IdentityKeyPair,
}

impl DeviceIdentity {
    /// Makes a new identity key pair from libsodium's random bytes.
    pub fn generate() -> Self {
        Self {
            pair: IdentityKeyPair::generate(&mut SodiumRng::new()),
        }
    }

    /// Reads back what [`DeviceIdentity::to_bytes`] wrote.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SessionError> {
        let invalid = || SessionError::Invalid("device identity key pair".to_owned());
        let pair = IdentityKeyPair::try_from(bytes).map_err(|_| invalid())?;
        // A pair whose halves do not belong together would sign pre-keys that
        // nobody can verify, so refuse it here.
        let derived = pair.private_key().public_key().map_err(|_| invalid())?;
        if derived != *pair.public_key() {
            return Err(invalid());
        }
        Ok(Self { pair })
    }

    /// The key pair in libsignal's own serialisation, for encrypted storage.
    /// The bytes hold the private key and are wiped when dropped.
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(self.pair.serialize().into_vec())
    }

    /// The public half in libsignal's own serialisation, 33 bytes. This is
    /// the device's `box_pk`.
    pub fn public_key(&self) -> Vec<u8> {
        self.pair.identity_key().serialize().into_vec()
    }

    pub(crate) fn pair(&self) -> &IdentityKeyPair {
        &self.pair
    }
}

impl fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("box_pk", &b64_encode(&self.public_key()))
            .finish_non_exhaustive()
    }
}
