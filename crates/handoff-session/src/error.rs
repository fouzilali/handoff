//! Errors of this crate.

/// The storage behind a [`RatchetStore`](crate::RatchetStore) failed.
///
/// The text is written by the daemon's storage layer and must not contain key
/// material.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("ratchet store failed: {0}")]
pub struct StoreError(pub String);

/// Why a ratchet operation produced no result.
///
/// No variant ever carries key material or plaintext.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    /// There is no session with that device, or the one there can no longer
    /// be used. The sender claims a pre-key bundle and encrypts again with it.
    #[error("no usable ratchet session with that device")]
    NoSession,
    /// The other device's identity key is not the `box_pk` the caller took
    /// from the verified device list (section 6, "Sender check").
    #[error("identity key does not match the verified device list")]
    UntrustedIdentity,
    /// The message was decrypted before. A ratchet message decrypts only once.
    #[error("ratchet message was already decrypted")]
    Duplicate,
    /// An input is malformed: a key, a signature, a message or a stored record.
    #[error("invalid {0}")]
    Invalid(String),
    /// libsignal refused the operation for any other reason. The receiving
    /// device reports this to the hub as a key it could not decrypt.
    #[error("ratchet operation failed: {0}")]
    Decrypt(String),
    /// The store failed. Nothing was decided about the message.
    #[error(transparent)]
    Store(#[from] StoreError),
}
