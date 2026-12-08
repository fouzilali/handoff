//! The one error type of this crate.

/// Why an input was refused.
///
/// Callers map these to hub error codes and to the reason codes a device
/// reports when it rejects a message (section 6, Receiving).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The input is not in the shape the specification requires.
    #[error("invalid {what}: {reason}")]
    Invalid {
        /// The thing that was being read, for example `handle` or `envelope`.
        what: &'static str,
        /// What was wrong with it. Never contains secret material.
        reason: String,
    },
    /// A signature did not verify over the bytes received.
    #[error("signature does not verify")]
    BadSignature,
    /// A signed object names a different key, account or device than the one
    /// it was checked against.
    #[error("{what} does not match the expected value")]
    Mismatch {
        /// The field that disagreed.
        what: &'static str,
    },
    /// A device list is older than one already seen (section 4).
    #[error("device list version {got} is lower than {seen}, the highest seen")]
    Rollback {
        /// The highest version seen so far.
        seen: u64,
        /// The version that was offered.
        got: u64,
    },
    /// A device list has the version of the highest one already seen and is
    /// not that same list, byte for byte (section 4). Two lists carry one
    /// version: the hub lied, or the account key was misused.
    #[error("another device list with version {version} was already seen")]
    VersionReused {
        /// The version both lists carry.
        version: u64,
    },
    /// A device list with a later version than the one held does not link to
    /// it (section 4): between the two there is a version that is missing,
    /// carries another number than the next one, or does not name in `prev`
    /// the hash of the one before. The client keeps the list it has.
    #[error("device list version {got} does not link to version {held}, the one held")]
    NotLinked {
        /// The version of the list held.
        held: u64,
        /// The version of the list that was offered.
        got: u64,
    },
    /// Ciphertext did not decrypt or authenticate.
    #[error("decryption failed")]
    Decrypt,
    /// An invite proof did not verify.
    #[error("invite proof does not verify")]
    BadProof,
    /// Something is larger than section 5 or section 8 allows.
    #[error("{what} is larger than the limit of {limit}")]
    TooLarge {
        /// The thing that was too large.
        what: &'static str,
        /// The limit it exceeded.
        limit: u64,
    },
}

impl Error {
    /// Shorthand for [`Error::Invalid`].
    pub fn invalid(what: &'static str, reason: impl Into<String>) -> Self {
        Self::Invalid {
            what,
            reason: reason.into(),
        }
    }
}

/// Result type of this crate.
pub type Result<T> = std::result::Result<T, Error>;
