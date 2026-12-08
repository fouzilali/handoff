//! handoff.md formats, signatures, device lists and invite proofs.
//!
//! This crate does no I/O and does not depend on libsignal. All cryptography
//! goes through libsodium, wrapped by the [`sodium`] module, which is the only
//! place in the workspace where `unsafe` is allowed (section 11, requirement 10).

#![deny(unsafe_code)]

pub mod address;
pub mod api;
pub mod auth;
pub mod crypto;
pub mod devicelist;
pub mod encoding;
pub mod envelope;
pub mod error;
pub mod header;
pub mod ids;
pub mod invite;
mod json;
pub mod keys;
pub mod pin;
pub mod prekeys;
#[allow(unsafe_code)]
pub mod sodium;
pub mod time;

pub use error::{Error, Result};
