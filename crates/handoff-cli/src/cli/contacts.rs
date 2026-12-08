//! `handoff contacts`, `contacts add <link>`, `contacts approve <id>`,
//! `contacts decline <id>` and `contacts remove <handle>` (sections 4, 9
//! and 10).
//!
//! `add`, `approve` and `decline` run only in an interactive terminal, and
//! pin a contact only after the person typed `y` or `yes` to the question
//! of section 10, Connecting (section 11, requirement 15).

use std::io;

use clap::Subcommand;
use handoff_core::ids::{Address, Handle};
use handoff_core::invite::InviteId;

use crate::client::DaemonClient;
use crate::daemon::protocol::{
    Call, ContactInfo, ContactList, Done, InviterChecked, WaitingConnection,
};
use crate::paths::Home;
use crate::terminal;

use super::{Failure, count, print};

/// What `add`, `approve` and `decline` say when there is no person at a
/// terminal.
const NOT_INTERACTIVE: &str = "this command must be run by a person in an interactive terminal. \
Nobody was added";

/// The arguments of `handoff contacts`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Option<Action>,
}

/// What to do with the contacts. Without one, they are listed.
#[derive(Debug, Subcommand)]
enum Action {
    /// Use someone's invite link, which makes them a contact once you approve
    Add {
        /// The whole link, with the part after the # sign
        link: String,
    },
    /// Approve someone who used an invite of this device
    Approve {
        /// The connection's id, as `handoff contacts` lists it
        id: String,
    },
    /// Decline someone who used an invite of this device
    Decline {
        /// The connection's id, as `handoff contacts` lists it
        id: String,
    },
    /// Remove a contact
    Remove {
        /// The contact's handle
        handle: Handle,
    },
}

/// The question about the account that made an invite link (section 10,
/// Connecting). The address is the one the inviter's proof names.
pub(crate) fn question_for_link(address: &Address) -> String {
    format!("Connect with {address}? Accept only if this link came from them.")
}

/// The question about an account that used an invite of this device
/// (section 10, Connecting).
pub(crate) fn question_for_connection(address: &Address) -> String {
    format!("Connect with {address}? They used your invite link.")
}

/// Lists the contacts, adds one, approves or declines one, or removes one.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    // Section 11, requirement 15. This comes before anything is sent to
    // the daemon: without a terminal there is not even a connection.
    if matches!(
        args.action,
        Some(Action::Add { .. } | Action::Approve { .. } | Action::Decline { .. })
    ) && !terminal::is_interactive()
    {
        return Err(Failure::new(NOT_INTERACTIVE));
    }
    let mut daemon = DaemonClient::connect(home).await?;
    match args.action {
        None => {
            let list: ContactList = daemon.call(Call::ContactsList).await?;
            print(&render(&list))
        }
        Some(Action::Add { link }) => {
            let link = zeroize::Zeroizing::new(link);
            let inviter: InviterChecked = daemon
                .call(Call::ContactsCheck {
                    link: link.as_str().to_owned(),
                })
                .await?;
            print(&format!("{}\n", question_for_link(&inviter.address)))?;
            if !confirmed("Connect?")? {
                return print("Not added. The invite stays open.\n");
            }
            let added: ContactInfo = daemon
                .call(Call::ContactsAdd {
                    link: link.as_str().to_owned(),
                    approved: inviter.handle,
                })
                .await?;
            print(&format!("Added {}\n", added.address))
        }
        Some(Action::Approve { id }) => {
            let connection = waiting(&mut daemon, &id).await?;
            print(&format!(
                "{}\n",
                question_for_connection(&connection.address)
            ))?;
            if !confirmed("Connect?")? {
                return print("Not added. The connection still waits.\n");
            }
            let added: ContactInfo = daemon
                .call(Call::ContactsApprove {
                    id: connection.id,
                    approved: connection.handle,
                })
                .await?;
            print(&format!("Added {}\n", added.address))
        }
        Some(Action::Decline { id }) => {
            let connection = waiting(&mut daemon, &id).await?;
            if !confirmed(&format!("Decline {}?", connection.address))? {
                return print("Not declined. The connection still waits.\n");
            }
            let _: Done = daemon
                .call(Call::ContactsDecline { id: connection.id })
                .await?;
            print(&format!(
                "Declined {}. Nobody was added\n",
                connection.address
            ))
        }
        Some(Action::Remove { handle }) => {
            let _: Done = daemon
                .call(Call::ContactsRemove {
                    handle: handle.clone(),
                })
                .await?;
            print(&format!("Removed {handle}\n"))
        }
    }
}

/// The connection `id` that waits on this device.
async fn waiting(daemon: &mut DaemonClient, id: &str) -> Result<WaitingConnection, Failure> {
    let id = InviteId::parse(id).map_err(|_| {
        Failure::new("that is not the id of a connection. `handoff contacts` lists them")
    })?;
    let list: ContactList = daemon.call(Call::ContactsList).await?;
    list.waiting
        .into_iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| Failure::new("no connection waits under that id on this device"))
}

/// Asks `question` with `[y/N]`. Only `y` or `yes` is yes.
fn confirmed(question: &str) -> Result<bool, Failure> {
    terminal::confirm(question, &mut io::stdin().lock(), &mut io::stdout()).map_err(|error| {
        Failure::new(format!(
            "could not read the answer from the terminal ({error}). Nobody was added"
        ))
    })
}

/// One line for each contact, with its address and when its account key was
/// verified, then one for each connection that waits on this device, then
/// the number of invites nobody has used yet, if any.
fn render(list: &ContactList) -> String {
    let mut text = String::new();
    if list.contacts.is_empty() {
        text.push_str("No contacts.\n");
    }
    for contact in &list.contacts {
        text.push_str(&format!(
            "{}  pinned {}\n",
            contact.address, contact.pinned_at
        ));
    }
    for connection in &list.waiting {
        text.push_str(&format!(
            "{}  {} used your invite, waits for your approval\n",
            connection.id.as_str(),
            connection.address
        ));
    }
    if list.open_invites > 0 {
        text.push_str(&count(list.open_invites, "open invite", "open invites"));
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::ids::Address;
    use handoff_core::time::Timestamp;

    fn contact(handle: &str) -> ContactInfo {
        ContactInfo {
            handle: Handle::parse(handle).unwrap(),
            address: Address::parse(&format!("{handle}@hub.example")).unwrap(),
            pinned_at: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
        }
    }

    #[test]
    fn each_contact_is_one_line_and_invites_are_counted_last() {
        let list = ContactList {
            contacts: vec![contact("elena"), contact("sam")],
            waiting: Vec::new(),
            open_invites: 1,
        };
        assert_eq!(
            render(&list),
            "elena@hub.example  pinned 2026-11-23T10:00:00Z\n\
             sam@hub.example  pinned 2026-11-23T10:00:00Z\n\
             1 open invite\n"
        );
    }

    #[test]
    fn no_contacts_and_no_invites_is_one_line() {
        let list = ContactList {
            contacts: Vec::new(),
            waiting: Vec::new(),
            open_invites: 0,
        };
        assert_eq!(render(&list), "No contacts.\n");
    }
}
