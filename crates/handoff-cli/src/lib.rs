//! The handoff.md client (section 9): the CLI, the daemon and, from stage 4,
//! the MCP server, all in the one `handoff` binary.
//!
//! This is the only crate that may depend on `handoff-session`, and through
//! it on libsignal.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod cli;
pub mod client;
pub mod config;
pub mod daemon;
pub mod framing;
pub mod hub;
pub mod hub_url;
pub mod list_chain;
pub mod mcp;
pub mod paths;
pub mod setup;
pub mod storage_key;
pub mod store;
pub mod stream;
pub mod terminal;
pub mod web;
