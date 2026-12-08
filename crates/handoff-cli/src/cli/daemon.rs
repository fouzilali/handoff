//! `handoff daemon`: run the daemon in the foreground, for debugging
//! (section 9, Daemon).
//!
//! Every command starts this same command in the background when no daemon
//! answers for the folder ([`crate::client`]).

use crate::daemon::{Options, run as run_daemon};
use crate::paths::Home;

use super::Failure;

/// Runs the daemon of this folder until it exits by itself.
pub(crate) async fn run(home: Home) -> Result<(), Failure> {
    run_daemon(home, Options::default())
        .await
        .map_err(|error| Failure::new(error.to_string()))
}
