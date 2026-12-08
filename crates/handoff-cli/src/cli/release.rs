//! `handoff release <id>`: give a claimed message back (sections 7 and 9).
//!
//! From the terminal this gives back a message the device holds, or one a
//! session on this device holds. The daemon decides which it is.

use handoff_core::ids::MessageId;

use crate::client::DaemonClient;
use crate::daemon::protocol::{Call, Released};
use crate::paths::Home;

use super::{Failure, print};

/// The arguments of `handoff release`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// The claimed message to give back
    id: MessageId,
}

/// Gives a message back and prints where it stands afterwards.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    let mut daemon = DaemonClient::connect(home).await?;
    let released: Released = daemon.call(Call::Release { id: args.id }).await?;
    print(&render(&released))
}

/// The message and its state afterwards. `handoff_release` returns the same
/// text (section 10, Tools).
pub(crate) fn render(released: &Released) -> String {
    format!(
        "{} released (now {})\n",
        released.id,
        released.state.as_str()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::api::MessageState;

    #[test]
    fn the_result_names_the_message_and_its_state() {
        let released = Released {
            id: MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap(),
            state: MessageState::Waiting,
        };
        assert_eq!(
            render(&released),
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV released (now waiting)\n"
        );
    }
}
