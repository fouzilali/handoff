//! `handoff trust own-account [on|off]` (sections 7, 9 and 11).
//!
//! Showing the setting (`handoff trust` or `handoff trust own-account`) works
//! without a terminal. Changing it (`on` or `off`) runs only in an interactive
//! terminal, and enabling (`on`) asks for explicit confirmation first.
//!
//! The setting lives only in `store.db` (section 7), where the daemon writes
//! it. This command writes nothing itself, and nothing to `config.json`.

use std::io;

use clap::{Subcommand, ValueEnum};

use crate::client::DaemonClient;
use crate::daemon::protocol::{Call, TrustStatus};
use crate::paths::Home;
use crate::terminal;

use super::{Failure, print};

/// What `on` / `off` say when there is no person at a terminal.
const NOT_INTERACTIVE: &str = "this command must be run by a person in an interactive terminal. \
Own-account trust was not changed";

/// Warning shown before asking confirmation to enable own-account trust.
const ENABLE_NOTICE: &str = "When enabled, verified messages from your own account's current \
devices offered to an agent session can be read without prompting.\n\
Messages from external contacts still require your approval.\n";

/// Confirmation question when turning own-account trust on.
const ENABLE_QUESTION: &str = "Enable own-account trust?";

/// The arguments of `handoff trust`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Show or set local trust for verified messages from your own account
    OwnAccount {
        /// `on` or `off` (omit to show the current setting)
        #[arg(value_enum)]
        setting: Option<Setting>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Setting {
    On,
    Off,
}

impl Setting {
    fn as_bool(self) -> bool {
        matches!(self, Self::On)
    }
}

/// Runs `handoff trust`.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    let bare_trust = args.action.is_none();
    let requested = match args.action {
        None => None,
        Some(Action::OwnAccount { setting }) => setting.map(Setting::as_bool),
    };

    if let Some(enabled) = requested {
        if !terminal::is_interactive() {
            return Err(Failure::new(NOT_INTERACTIVE));
        }
        if enabled {
            print(ENABLE_NOTICE)?;
            let confirmed =
                terminal::confirm(ENABLE_QUESTION, &mut io::stdin().lock(), &mut io::stdout());
            match confirmed {
                Ok(true) => {}
                Ok(false) => return print("Own-account trust stays off.\n"),
                Err(error) => {
                    return Err(Failure::new(format!(
                        "could not read the answer from the terminal ({error}). Own-account trust \
                         was not changed"
                    )));
                }
            }
        }
    }

    let mut daemon = DaemonClient::connect(home).await?;
    let status: TrustStatus = daemon
        .call(Call::TrustOwnAccount { enabled: requested })
        .await?;

    let word = if status.own_account { "on" } else { "off" };
    if bare_trust || requested.is_some() {
        print(&format!("own-account: {word}\n"))
    } else {
        print(&format!("{word}\n"))
    }
}
