//! `handoff contacts add`, `contacts approve` and `contacts decline`: the
//! approval of a contact at the terminal (section 9, `contacts add`,
//! `contacts approve` and `contacts decline`; section 10, Connecting;
//! section 11, requirement 15; acceptance test 40 at the level of the
//! command).
//!
//! A device pins a contact only after a person approved it there. An agent
//! whose shell tool has no terminal gets no question when it runs these
//! commands: each refuses, and has not contacted the daemon by then. With a
//! terminal, only a typed `y` or `yes` approves.
//!
//! The daemon here is the scripted one of `tests/support`, which records
//! every request. The terminal is a pseudo-terminal.

#![cfg(unix)]

#[path = "support/cli.rs"]
mod cli;
#[path = "support/pty.rs"]
mod pty;
#[path = "support/scripted_daemon.rs"]
mod scripted_daemon;

use std::ffi::OsString;

use cli::Sandbox;
use handoff_cli::daemon::protocol::{
    Call, ContactInfo, ContactList, Done, ErrorCode, InviterChecked, WaitingConnection,
};
use handoff_core::ids::{Address, Handle};
use handoff_core::invite::InviteId;
use handoff_core::time::Timestamp;
use pty::Terminal;
use scripted_daemon::{ScriptedDaemon, error, method_of, ok};

const LINK: &str = "handoff:invite/0123456789abcdef0123456789abcdef#c2VjcmV0";
const WAITING_ID: &str = "fedcba9876543210fedcba9876543210";

/// What the commands say when no person is at a terminal.
const REFUSAL: &str = "this command must be run by a person in an interactive terminal. Nobody \
was added\n";

fn handle(text: &str) -> Handle {
    Handle::parse(text).unwrap()
}

fn address(text: &str) -> Address {
    Address::parse(text).unwrap()
}

fn contact(name: &str) -> ContactInfo {
    ContactInfo {
        handle: handle(name),
        address: address(&format!("{name}@localhost")),
        pinned_at: Timestamp::parse("2026-12-03T10:00:00Z").unwrap(),
    }
}

fn waiting() -> WaitingConnection {
    WaitingConnection {
        id: InviteId::parse(WAITING_ID).unwrap(),
        handle: handle("elena"),
        address: address("elena@localhost"),
        at: Timestamp::parse("2026-12-03T10:00:00Z").unwrap(),
    }
}

/// A daemon whose invite link was made by finley, and on which elena used an
/// invite of this device.
fn daemon(sandbox: &Sandbox) -> ScriptedDaemon {
    ScriptedDaemon::start(&sandbox.home, |call| match call {
        Call::ContactsCheck { .. } => ok(&InviterChecked {
            handle: handle("finley"),
            address: address("finley@localhost"),
        }),
        Call::ContactsAdd { .. } => ok(&contact("finley")),
        Call::ContactsList => ok(&ContactList {
            contacts: Vec::new(),
            waiting: vec![waiting()],
            open_invites: 0,
        }),
        Call::ContactsApprove { .. } => ok(&contact("elena")),
        Call::ContactsDecline { .. } => ok(&Done {}),
        other => error(
            ErrorCode::NotFound,
            &format!("the script has no answer to {}", method_of(other)),
        ),
    })
}

/// `handoff <args>` at a terminal, in the sandbox.
fn at_a_terminal(sandbox: &Sandbox, args: &[&str]) -> Terminal {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let user_home = OsString::from(sandbox.user_home());
    let handoff_home = OsString::from(sandbox.home.root());
    Terminal::run(
        env!("CARGO_BIN_EXE_handoff"),
        args,
        &[
            ("PATH", &path),
            ("HOME", &user_home),
            ("HANDOFF_HOME", &handoff_home),
        ],
        sandbox.path(),
    )
}

// ----- Without a terminal -----

#[test]
fn req_15_add_approve_and_decline_without_a_terminal_refuse_before_they_contact_the_daemon() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);
    for args in [
        &["contacts", "add", LINK][..],
        &["contacts", "approve", WAITING_ID],
        &["contacts", "decline", WAITING_ID],
    ] {
        for input in [&b""[..], b"y\n", b"yes\n"] {
            let outcome = sandbox.run_with_input(args, input);
            assert_eq!(outcome.status, 1, "{args:?}: {outcome:?}");
            assert_eq!(outcome.stderr, REFUSAL, "{args:?}");
            assert_eq!(outcome.stdout, "", "{args:?}");
        }
    }
    assert_eq!(daemon.connections(), 0);
    assert_eq!(daemon.requests(), []);
}

#[test]
fn req_15_no_option_answers_the_question() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);
    for option in ["--yes", "-y", "--force", "--approve"] {
        for args in [
            &["contacts", "add", LINK, option][..],
            &["contacts", "approve", WAITING_ID, option],
        ] {
            let outcome = sandbox.run_with_input(args, b"y\n");
            assert_eq!(outcome.status, 2, "{args:?}: {outcome:?}");
        }
    }
    assert_eq!(daemon.requests(), []);
}

#[test]
fn listing_the_contacts_needs_no_terminal_and_names_what_waits() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);
    let outcome = sandbox.run(&["contacts"]);
    assert_eq!(outcome.status, 0, "{outcome:?}");
    assert_eq!(
        outcome.stdout,
        format!(
            "No contacts.\n{WAITING_ID}  elena@localhost used your invite, waits for your \
             approval\n"
        )
    );
    assert_eq!(daemon.calls(), [Call::ContactsList]);
}

// ----- At a terminal -----

#[test]
fn req_15_add_asks_about_the_inviter_and_adds_only_after_yes() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);

    let mut terminal = at_a_terminal(&sandbox, &["contacts", "add", LINK]);
    let shown = terminal.wait_for("Connect? [y/N] ");
    assert_eq!(
        shown,
        "Connect with finley@localhost? Accept only if this link came from them.\n\
         Connect? [y/N] "
    );
    terminal.type_line("y");
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert!(shown.ends_with("Added finley@localhost\n"), "{shown:?}");
    // The whole link, and the account the person was asked about.
    assert_eq!(
        daemon.calls(),
        [
            Call::ContactsCheck {
                link: LINK.to_owned()
            },
            Call::ContactsAdd {
                link: LINK.to_owned(),
                approved: handle("finley"),
            },
        ]
    );
}

#[test]
fn req_15_add_without_yes_adds_nobody() {
    for answer in ["n", "", "no", "Y es", "ok"] {
        let sandbox = Sandbox::set_up();
        let daemon = daemon(&sandbox);
        let mut terminal = at_a_terminal(&sandbox, &["contacts", "add", LINK]);
        terminal.wait_for("Connect? [y/N] ");
        terminal.type_line(answer);
        let (status, shown) = terminal.finish();
        assert_eq!(status, 0, "{answer:?}: {shown}");
        assert!(
            shown.ends_with("Not added. The invite stays open.\n"),
            "{answer:?}: {shown:?}"
        );
        assert_eq!(
            daemon.calls(),
            [Call::ContactsCheck {
                link: LINK.to_owned()
            }],
            "{answer:?}"
        );
    }
}

#[test]
fn req_15_approve_asks_about_who_used_the_invite_and_adds_only_after_yes() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);

    let mut terminal = at_a_terminal(&sandbox, &["contacts", "approve", WAITING_ID]);
    let shown = terminal.wait_for("Connect? [y/N] ");
    assert_eq!(
        shown,
        "Connect with elena@localhost? They used your invite link.\nConnect? [y/N] "
    );
    terminal.type_line("yes");
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert!(shown.ends_with("Added elena@localhost\n"), "{shown:?}");
    assert_eq!(
        daemon.calls(),
        [
            Call::ContactsList,
            Call::ContactsApprove {
                id: InviteId::parse(WAITING_ID).unwrap(),
                approved: handle("elena"),
            },
        ]
    );

    // Without a yes, nothing is approved.
    let sandbox = Sandbox::set_up();
    let daemon = self::daemon(&sandbox);
    let mut terminal = at_a_terminal(&sandbox, &["contacts", "approve", WAITING_ID]);
    terminal.wait_for("Connect? [y/N] ");
    terminal.type_line("n");
    let (_, shown) = terminal.finish();
    assert!(
        shown.ends_with("Not added. The connection still waits.\n"),
        "{shown:?}"
    );
    assert_eq!(daemon.calls(), [Call::ContactsList]);
}

#[test]
fn req_15_decline_asks_first_and_drops_the_connection_only_after_yes() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);
    let mut terminal = at_a_terminal(&sandbox, &["contacts", "decline", WAITING_ID]);
    terminal.wait_for("Decline elena@localhost? [y/N] ");
    terminal.type_line("y");
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert!(
        shown.ends_with("Declined elena@localhost. Nobody was added\n"),
        "{shown:?}"
    );
    assert_eq!(
        daemon.calls(),
        [
            Call::ContactsList,
            Call::ContactsDecline {
                id: InviteId::parse(WAITING_ID).unwrap(),
            },
        ]
    );
}

#[test]
fn an_id_that_does_not_wait_is_refused_without_a_question() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);
    for id in ["00000000000000000000000000000000", "not-an-id"] {
        let mut terminal = at_a_terminal(&sandbox, &["contacts", "approve", id]);
        let (status, shown) = terminal.finish();
        assert_eq!(status, 1, "{id}: {shown}");
        assert!(!shown.contains("Connect?"), "{id}: {shown:?}");
    }
    assert!(
        daemon
            .calls()
            .iter()
            .all(|call| matches!(call, Call::ContactsList))
    );
}

// ----- What every command does, at a terminal -----

#[test]
fn every_error_of_the_daemon_reaches_the_person_at_the_terminal_with_status_1() {
    for code in [
        ErrorCode::NotSignedIn,
        ErrorCode::Invalid,
        ErrorCode::NotFound,
        ErrorCode::Forbidden,
        ErrorCode::HubUnreachable,
        ErrorCode::Hub,
        ErrorCode::Internal,
    ] {
        let sandbox = Sandbox::set_up();
        let message = format!("what the daemon says for {code:?}: `quoted`, 100%");
        let said = message.clone();
        let _daemon = ScriptedDaemon::start(&sandbox.home, move |_| error(code, &said));
        for args in [
            &["contacts", "add", LINK][..],
            &["contacts", "approve", WAITING_ID],
            &["contacts", "decline", WAITING_ID],
        ] {
            let (status, shown) = at_a_terminal(&sandbox, args).finish();
            assert_eq!(status, 1, "{args:?} {code:?}: {shown}");
            assert_eq!(shown, format!("{message}\n"), "{args:?} {code:?}");
        }
    }
}

/// Section 9: a command does not talk to whatever listens in a folder that
/// other users can get into, and says how to close the folder.
#[test]
fn a_folder_other_users_can_get_into_is_refused_at_the_terminal_before_anything_is_sent() {
    use std::os::unix::fs::PermissionsExt;

    let sandbox = Sandbox::set_up();
    let daemon = daemon(&sandbox);
    let folder = sandbox.home.root();
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    for args in [
        &["contacts", "add", LINK][..],
        &["contacts", "approve", WAITING_ID],
        &["contacts", "decline", WAITING_ID],
    ] {
        let (status, shown) = at_a_terminal(&sandbox, args).finish();
        assert_eq!(status, 1, "{args:?}: {shown}");
        assert_eq!(
            shown,
            format!("{folder:?} is open to other users. To fix it, run: chmod 700 {folder:?}\n"),
            "{args:?}"
        );
    }
    assert_eq!(daemon.requests(), []);
}
