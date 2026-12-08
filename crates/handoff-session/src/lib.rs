//! handoff.md ratchet sessions on libsignal (section 6, "Ratchet sessions").
//!
//! A message key travels from one device to another through the Signal
//! Protocol, in Signal's own library. This crate is the only place in the
//! workspace that touches libsignal. Only the client depends on it. The hub
//! never does, directly or through another crate (section 6 and acceptance
//! test 22).
//!
//! What the daemon gets from it:
//!
//! - [`DeviceIdentity`], the device's libsignal identity key pair. Its public
//!   half is the device's `box_pk`.
//! - [`generate_prekeys`], which makes the keys of one pre-key upload.
//! - [`encrypt`] and [`decrypt`], which carry the 32-byte message key through
//!   the session with one remote device, and [`discard_session`] for a
//!   session that broke. Each names a device as a [`Peer`]: the handle of its
//!   account and its device id together.
//!
//! Rules this crate keeps:
//!
//! - It does no I/O. State lives behind [`RatchetStore`], which the daemon
//!   implements over `store.db`. The daemon runs each call inside one database
//!   transaction, commits before it uses the result, and rolls back when the
//!   call fails (section 6, "One writer").
//! - It trusts no identity key on first use. Every call names the one key the
//!   remote device may have, taken from its verified device list (section 6,
//!   "Sender check").
//! - It keeps one session record for each device of each account. A device id
//!   is unique only within one account's device list (section 4), so a contact
//!   who lists a device id that another account uses never reaches that
//!   account's session.
//! - A session carries the 32-byte message key and nothing else (section 6,
//!   "Key delivery"). [`encrypt`] takes no other length, and [`decrypt`]
//!   returns no other length.
//! - Every random byte comes from libsodium, through `handoff-core` (section
//!   11, requirement 10).
//! - Keys, signatures and messages cross its interface in libsignal's own
//!   serialisation, as section 6 puts them on the wire.

#![forbid(unsafe_code)]

mod adapter;
mod error;
mod identity;
mod prekeys;
mod rng;
mod session;
mod store;

pub use error::{SessionError, StoreError};
pub use identity::DeviceIdentity;
pub use prekeys::{
    GeneratedPreKeys, PreKeyBundle, PreKeyCounts, PublicKey, SignedPublicKey,
    count_one_time_prekeys, generate_prekeys, prune_prekeys_before,
};
pub use session::{
    MESSAGE_TYPE_PREKEY, MESSAGE_TYPE_WHISPER, Peer, RatchetMessage, decrypt, discard_session,
    encrypt,
};
pub use store::{MemoryStore, RatchetStore, RecordKind};
