//! `handoff clean`: delete the folders of messages that are over from
//! `inbox/` and `outbox/` (section 9).
//!
//! It asks nothing and runs with or without a terminal. The daemon decides
//! which folders go ([`crate::daemon::clean`]). The notes in `store.db`
//! stay, so `inbox` lists what it listed.

use crate::client::DaemonClient;
use crate::daemon::protocol::{Call, Cleaned};
use crate::framing::human_size;
use crate::paths::Home;

use super::{Failure, count, print};

/// Asks the daemon to delete the folders and prints what that did.
pub(crate) async fn run(home: &Home) -> Result<(), Failure> {
    let mut daemon = DaemonClient::connect(home).await?;
    let cleaned: Cleaned = daemon.call(Call::Clean).await?;
    print(&render(&cleaned))
}

/// How many folders were deleted, and the space that freed.
pub(crate) fn render(cleaned: &Cleaned) -> String {
    let folders = usize::try_from(cleaned.folders).unwrap_or(usize::MAX);
    format!(
        "Deleted {}, freeing {}\n",
        count(folders, "folder", "folders"),
        human_size(cleaned.bytes)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_result_says_how_many_folders_went_and_the_space_freed() {
        for (folders, bytes, text) in [
            (0, 0, "Deleted 0 folders, freeing 0 B\n"),
            (1, 512, "Deleted 1 folder, freeing 512 B\n"),
            (3, 1_500_000, "Deleted 3 folders, freeing 1.5 MB\n"),
        ] {
            assert_eq!(render(&Cleaned { folders, bytes }), text);
        }
    }
}
