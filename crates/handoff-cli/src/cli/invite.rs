//! `handoff invite`: print a one-time invite link (sections 4 and 9).

use crate::client::DaemonClient;
use crate::daemon::protocol::{Call, InviteLinkMade};
use crate::paths::Home;

use super::{Failure, complain, one_line, print};

/// Asks the daemon for an invite and prints its link.
///
/// The link is all that goes to standard output, so that `$(handoff invite)`
/// is the link and nothing else. How long it works is said beside it, on
/// standard error, once the link is out.
pub(crate) async fn run(home: &Home) -> Result<(), Failure> {
    let mut daemon = DaemonClient::connect(home).await?;
    let made: InviteLinkMade = daemon.call(Call::Invite).await?;
    print(&link_line(&made))?;
    complain(&how_long(&made));
    Ok(())
}

/// What goes to standard output: the link, whole, on a line of its own.
fn link_line(made: &InviteLinkMade) -> String {
    format!("{}\n", one_line(&made.link))
}

/// What goes to standard error: how long the link works (section 4: once,
/// and for 7 days).
fn how_long(made: &InviteLinkMade) -> String {
    format!("This link works once, until {}.", made.expires_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::time::Timestamp;

    #[test]
    fn the_link_is_printed_whole_on_a_line_of_its_own_and_nothing_else_with_it() {
        // Section 4: `handoff:invite/<invite_id>#<s>`, which is longer
        // than the 80 characters of a line.
        let link = format!(
            "handoff:invite/0123456789abcdef0123456789abcdef#{}",
            "s".repeat(43)
        );
        let made = InviteLinkMade {
            link: link.clone(),
            expires_at: Timestamp::parse("2026-12-03T10:15:00Z").unwrap(),
        };
        assert_eq!(link_line(&made), format!("{link}\n"));
        assert_eq!(
            how_long(&made),
            "This link works once, until 2026-12-03T10:15:00Z."
        );
    }
}
