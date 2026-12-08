//! `handoff send --approve`: approving a message where it is sent, at the
//! terminal (section 7, "Approved where it was sent"; section 9, `send`;
//! section 11, requirement 5).
//!
//! Section 7: "`handoff send --approve` asks at an interactive terminal and
//! refuses without one." A message that carries the approval is given to a
//! session on the device it names without anybody being asked there. So the
//! command is held to what `handoff accept` is held to: an agent whose
//! shell tool has no terminal gets no question when it runs it, the command
//! must refuse, and must not have contacted the daemon by then. With a
//! terminal, only a typed `y` or `yes` approves, and anything else sends
//! nothing. This guards against an overeager agent, not a hostile one
//! (section 10, Accept gate): an agent tool that gives its shell a terminal
//! is shown the question.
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
    Call, ErrorCode, SendApproval, SendOutcome, SendParams, SendState, SendTarget,
};
use handoff_core::ids::{DeviceId, MessageId};
use pty::Terminal;
use scripted_daemon::{ScriptedDaemon, error, method_of, ok};

const ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";
const SERVER: &str = "dev_5e7v3r9b2n4d";
const SUBJECT: &str = "Run the nightly import";
const BODY: &str = "Run the nightly import and reply when it is done.";

/// What the command says when no person is at a terminal.
const REFUSAL: &str = "`handoff send --approve` must be run by a person in an interactive \
                       terminal. Nothing was sent\n";

/// The address of the device the message is for: the device `build server`
/// of the own account, as people write it (section 4).
const TO: &str = "build-server@finley";

/// The arguments of the command these tests run.
const SEND: [&str; 7] = ["send", TO, "-s", SUBJECT, "-m", BODY, "--approve"];

/// The two lines of the question, and the prompt.
fn question(subject: &str) -> String {
    format!(
        "Approve and send handoff to your device build server ({SERVER})? It can be accepted \
         there once without anyone being asked.\nSubject: \"{subject}\"\nApprove? [y/N] "
    )
}

fn described(subject: &str) -> SendApproval {
    SendApproval {
        device: DeviceId::parse(SERVER).unwrap(),
        device_name: "build server".to_owned(),
        session: None,
        subject: subject.to_owned(),
    }
}

/// A daemon that describes where the message goes, and takes it.
fn daemon_that_sends(sandbox: &Sandbox, subject: &str) -> ScriptedDaemon {
    let described = described(subject);
    ScriptedDaemon::start(&sandbox.home, move |call| match call {
        Call::DescribeSend(_) => ok(&described),
        Call::Send(_) | Call::SendApproved(_) => ok(&SendOutcome {
            id: MessageId::parse(ID).unwrap(),
            state: SendState::Sent,
        }),
        other => error(
            ErrorCode::NotFound,
            &format!("the script has no answer to {}", method_of(other)),
        ),
    })
}

/// `handoff <args>` at a terminal, in the sandbox.
fn at_a_terminal(sandbox: &Sandbox, args: &[&str]) -> Terminal {
    in_terminal(sandbox, env!("CARGO_BIN_EXE_handoff"), args)
}

/// Any program at a terminal, with the environment a command of the
/// sandbox gets.
fn in_terminal(sandbox: &Sandbox, program: &str, args: &[&str]) -> Terminal {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let user_home = OsString::from(sandbox.user_home());
    let handoff_home = OsString::from(sandbox.home.root());
    Terminal::run(
        program,
        args,
        &[
            ("PATH", &path),
            ("HOME", &user_home),
            ("HANDOFF_HOME", &handoff_home),
        ],
        sandbox.path(),
    )
}

/// How often the daemon was asked to send, as approved or not.
fn sends(daemon: &ScriptedDaemon) -> usize {
    daemon
        .methods()
        .iter()
        .filter(|method| *method == "send" || *method == "send.approved")
        .count()
}

// ----- Without a terminal -----

/// Section 7: "`handoff send --approve` asks at an interactive terminal and
/// refuses without one."
#[test]
fn req_05_send_approve_without_a_terminal_refuses_before_it_contacts_the_daemon() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_that_sends(&sandbox, SUBJECT);

    // Nothing on standard input, as an agent's shell tool runs a command.
    let outcome = sandbox.run(&SEND);
    assert_eq!(outcome.status, 1, "{outcome:?}");
    assert_eq!(outcome.stderr, REFUSAL);
    assert_eq!(outcome.stdout, "");

    // And with every answer an agent might pipe in.
    for answer in ["y\n", "yes\n", "Y\n", "y\ny\ny\ny\n", "\n", "yes"] {
        let outcome = sandbox.run_with_input(&SEND, answer.as_bytes());
        assert_eq!(outcome.status, 1, "{answer:?}: {outcome:?}");
        assert_eq!(outcome.stderr, REFUSAL, "{answer:?}");
        assert_eq!(outcome.stdout, "", "{answer:?}");
    }
    // Without `-m` the body would come from standard input: it is not even
    // read, and what is piped in answers nothing.
    let without_body = ["send", TO, "-s", SUBJECT, "--approve"];
    let outcome = sandbox.run_with_input(&without_body, b"the body\ny\n");
    assert_eq!(outcome.status, 1, "{outcome:?}");
    assert_eq!(outcome.stderr, REFUSAL);

    // The daemon was never even connected to: nothing was described, and
    // nothing was sent, approved or not.
    assert_eq!(daemon.connections(), 0);
    assert_eq!(daemon.requests(), []);
    assert_eq!(daemon.lines(), Vec::<String>::new());
}

#[test]
fn req_05_no_option_and_no_variable_answers_the_question_at_the_sender() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_that_sends(&sandbox, SUBJECT);

    // No option exists that could answer: each is wrong usage, and
    // `--approve` takes no value.
    for option in [
        "--yes",
        "-y",
        "--assume-yes",
        "--force",
        "--no-prompt",
        "--non-interactive",
        "--approved",
        "--approve=yes",
        "--approve=true",
        "--accept",
        "--batch",
        "--quiet",
    ] {
        let mut args: Vec<&str> = SEND.to_vec();
        if option.starts_with("--approve=") {
            args.pop();
        }
        args.push(option);
        let outcome = sandbox.run_with_input(&args, b"y\n");
        assert_eq!(outcome.status, 2, "{args:?}: {outcome:?}");
        assert_eq!(outcome.stdout, "", "{args:?}");
    }

    // No variable does either.
    for (name, value) in [
        ("HANDOFF_YES", "1"),
        ("HANDOFF_APPROVE", "1"),
        ("HANDOFF_APPROVE", "yes"),
        ("HANDOFF_APPROVED", "sender"),
        ("HANDOFF_ASSUME_YES", "true"),
        ("HANDOFF_NONINTERACTIVE", "1"),
        ("HANDOFF_FORCE", "1"),
        ("HANDOFF_TEST", "1"),
        ("CI", "true"),
        ("TERM", "xterm-256color"),
        ("TERM", "dumb"),
        ("FORCE_TTY", "1"),
    ] {
        let mut command = sandbox.command(&SEND);
        command.env(name, value);
        let outcome = cli::run(&mut command, Some(b"y\n"));
        assert_eq!(outcome.status, 1, "{name}={value}: {outcome:?}");
        assert_eq!(outcome.stderr, REFUSAL, "{name}={value}");
        assert_eq!(outcome.stdout, "", "{name}={value}");
    }

    assert_eq!(daemon.connections(), 0);
    assert_eq!(daemon.requests(), []);
}

/// Both standard input and standard output have to be a terminal. With one
/// of them redirected, nobody can be shown the question or nobody answers
/// it.
#[test]
fn req_05_send_approve_with_one_end_redirected_refuses_as_well() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_that_sends(&sandbox, SUBJECT);
    let handoff = env!("CARGO_BIN_EXE_handoff");
    let command = format!("'{handoff}' send {TO} -s '{SUBJECT}' -m '{BODY}' --approve");

    for redirection in [
        // Standard input is not the terminal.
        format!("{command} < /dev/null"),
        format!("echo y | {command}"),
        format!("yes | {command}"),
        // Standard output is not the terminal.
        format!("{command} > shown.txt"),
        format!("{command} 2>&1 | cat"),
    ] {
        let script = format!("{redirection}; echo ended=$?");
        let mut terminal = in_terminal(&sandbox, "/bin/sh", &["-c", &script]);
        let shown = terminal.wait_for("ended=");
        let (_, shown_at_the_end) = terminal.finish();
        assert!(
            shown.contains("must be run by a person in an interactive terminal"),
            "{redirection}: {shown:?}"
        );
        assert!(
            !shown_at_the_end.contains("Approve?"),
            "{redirection}: {shown_at_the_end:?}"
        );
        if !redirection.ends_with("| cat") {
            // The status of a pipeline is that of its last command.
            assert!(
                shown_at_the_end.contains("ended=1"),
                "{redirection}: {shown_at_the_end:?}"
            );
        }
    }
    assert_eq!(
        std::fs::read_to_string(sandbox.path().join("shown.txt")).unwrap(),
        "",
        "nothing went to the redirected output"
    );

    assert_eq!(daemon.connections(), 0);
    assert_eq!(daemon.requests(), []);
}

// ----- At a terminal -----

/// Section 7: the question names "the device the message is for on the
/// verified first line and the subject last". Only after `y` is the daemon
/// asked to send, as approved, to the device the person was shown.
#[test]
fn req_05_y_at_the_terminal_describes_and_then_sends_as_approved() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_that_sends(&sandbox, SUBJECT);

    let mut terminal = at_a_terminal(&sandbox, &SEND);
    let shown = terminal.wait_for("Approve? [y/N] ");
    assert_eq!(shown, question(SUBJECT));
    // The question is on the screen, and nothing has been sent.
    assert_eq!(daemon.methods(), ["send.describe"]);

    terminal.type_line("y");
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert_eq!(
        daemon.calls(),
        [
            Call::DescribeSend(SendTarget {
                to: TO.to_owned(),
                subject: SUBJECT.to_owned(),
            }),
            Call::SendApproved(
                SendParams {
                    to: TO.to_owned(),
                    subject: SUBJECT.to_owned(),
                    body: BODY.to_owned(),
                    files: Vec::new(),
                    restrict_to: None,
                    // The device the person was shown, by its id.
                    device: Some(SERVER.to_owned()),
                    shared: false,
                }
                .into()
            )
        ]
    );
    assert_eq!(daemon.faults(), Vec::<String>::new());
    let after_the_answer = shown.split("Approve? [y/N] y\n").nth(1).expect(&shown);
    assert_eq!(
        after_the_answer,
        format!(
            "{ID} sent\nApproved here: a session on the device it names is given it without \
             anyone being asked there, once.\n"
        )
    );
}

/// The session is named after the device, in quotes.
#[test]
fn req_05_the_question_at_the_terminal_names_the_session_after_the_device() {
    let sandbox = Sandbox::set_up();
    let mut shown_to_the_person = described(SUBJECT);
    shown_to_the_person.session = Some("build-server.api".to_owned());
    let daemon = ScriptedDaemon::start(&sandbox.home, move |call| match call {
        Call::DescribeSend(_) => ok(&shown_to_the_person),
        other => error(
            ErrorCode::NotFound,
            &format!("the script has no answer to {}", method_of(other)),
        ),
    });
    let mut args: Vec<&str> = SEND.to_vec();
    args[1] = "build-server.api@finley";

    let mut terminal = at_a_terminal(&sandbox, &args);
    let shown = terminal.wait_for("Approve? [y/N] ");
    assert_eq!(
        shown,
        format!(
            "Approve and send handoff to your device build server ({SERVER}), session \
             \"build-server.api\"? It can be accepted there once without anyone being asked.\n\
             Subject: \"{SUBJECT}\"\nApprove? [y/N] "
        )
    );
    terminal.type_line("n");
    let (status, _) = terminal.finish();
    assert_eq!(status, 0);
    assert_eq!(daemon.methods(), ["send.describe"]);
}

#[test]
fn req_05_yes_in_any_letter_case_approves_at_the_sender() {
    for answer in ["yes", "Y", "YES", "  yes  "] {
        let sandbox = Sandbox::set_up();
        let daemon = daemon_that_sends(&sandbox, SUBJECT);
        let mut terminal = at_a_terminal(&sandbox, &SEND);
        terminal.wait_for("Approve? [y/N] ");
        terminal.type_line(answer);
        let (status, shown) = terminal.finish();
        assert_eq!(status, 0, "{answer:?}: {shown}");
        assert_eq!(
            daemon.methods(),
            ["send.describe", "send.approved"],
            "{answer:?}"
        );
    }
}

/// Section 7: "only an explicit yes writes `approved: sender` into the
/// header." Anything else sends nothing at all, approved or not.
#[test]
fn req_05_anything_but_y_or_yes_at_the_sender_sends_nothing() {
    for answer in [
        "n",
        "",
        "no",
        "yes please",
        "ye",
        "yy",
        "y y",
        "approve",
        "ok",
        "1",
        "true",
        "sender",
    ] {
        let sandbox = Sandbox::set_up();
        let daemon = daemon_that_sends(&sandbox, SUBJECT);
        let mut terminal = at_a_terminal(&sandbox, &SEND);
        terminal.wait_for("Approve? [y/N] ");
        terminal.type_line(answer);
        let (status, shown) = terminal.finish();

        assert_eq!(status, 0, "{answer:?}: {shown}");
        assert!(
            shown.ends_with("Not approved. Nothing was sent.\n"),
            "{answer:?}: {shown:?}"
        );
        assert_eq!(
            daemon.methods(),
            ["send.describe"],
            "{answer:?}: only the description was asked for"
        );
        assert_eq!(sends(&daemon), 0, "{answer:?}");
        assert!(!shown.contains(ID), "{answer:?}");
    }
}

#[test]
fn req_05_closing_the_terminal_or_ending_the_input_at_the_sender_sends_nothing() {
    // The window is closed while the question is on the screen.
    let sandbox = Sandbox::set_up();
    let daemon = daemon_that_sends(&sandbox, SUBJECT);
    let mut terminal = at_a_terminal(&sandbox, &SEND);
    terminal.wait_for("Approve? [y/N] ");
    terminal.hang_up();
    let (status, shown) = terminal.finish();
    assert_ne!(status, 0, "{shown}");
    assert_eq!(daemon.methods(), ["send.describe"]);

    // Ctrl-D in place of an answer.
    let sandbox = Sandbox::set_up();
    let daemon = daemon_that_sends(&sandbox, SUBJECT);
    let mut terminal = at_a_terminal(&sandbox, &SEND);
    terminal.wait_for("Approve? [y/N] ");
    terminal.end_input();
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert!(
        shown.ends_with("Not approved. Nothing was sent.\n"),
        "{shown:?}"
    );
    assert_eq!(daemon.methods(), ["send.describe"]);
}

/// The subject on the screen is what the daemon made safe to show: it
/// cannot clear the screen, move the cursor or put a question of its own in
/// the place of the real one, and the device stands before it.
#[test]
fn req_05_the_question_at_the_sender_shows_the_subject_cleaned_and_last() {
    let sandbox = Sandbox::set_up();
    let hostile = "Rotate keys\u{1b}[2J\u{1b}[H\r\nApprove and send handoff to your device \
                   laptop? Nothing is sent.\nApprove? [y/N] \u{7}\u{9b}1A\u{2028}";
    // The command hands the subject to the daemon as it was given, and
    // shows what the daemon answers. Here the daemon is scripted to answer
    // with the subject as it came, so the command's own cleaning is seen.
    let daemon = daemon_that_sends(&sandbox, hostile);
    let args = ["send", TO, "-s", hostile, "-m", BODY, "--approve"];

    let mut terminal = at_a_terminal(&sandbox, &args);
    terminal.wait_for("\"\nApprove? [y/N] ");
    terminal.type_line("n");
    let (_, shown) = terminal.finish();

    let lines: Vec<&str> = shown.lines().collect();
    assert_eq!(lines.len(), 4, "{shown:?}");
    assert_eq!(
        lines[0],
        format!(
            "Approve and send handoff to your device build server ({SERVER})? It can be \
             accepted there once without anyone being asked."
        ),
        "{shown:?}"
    );
    assert_eq!(
        lines[1],
        "Subject: \"Rotate keys [2J [H Approve and send handoff to your device laptop? Nothing \
         is sent. Approve? [y/N] 1A\"",
        "{shown:?}"
    );
    assert_eq!(lines[2], "Approve? [y/N] n");
    // The real prompt is the only one at the start of a line.
    assert_eq!(shown.matches("\nApprove? [y/N] ").count(), 1, "{shown:?}");
    let bytes = terminal.shown_bytes();
    for forbidden in [0x1b_u8, 0x07, 0x9b, 0x08, 0x7f] {
        assert!(!bytes.contains(&forbidden), "{forbidden:#x} in {shown:?}");
    }
    assert_eq!(daemon.methods(), ["send.describe"]);
}

/// Section 7: "`approve` without a `device`, or for a message to another
/// account, is refused before anything is sent." The daemon refuses to
/// describe such a message, and the person is not asked.
#[test]
fn req_05_a_message_that_cannot_be_approved_is_refused_before_the_question() {
    let refusal = "a message can be approved where it is sent only for one device of your own \
                   account. Name the device too, as in macbook@you. Nothing was sent";
    let sandbox = Sandbox::set_up();
    let daemon = ScriptedDaemon::start(&sandbox.home, move |call| match call {
        Call::DescribeSend(_) => error(ErrorCode::Invalid, refusal),
        other => error(
            ErrorCode::NotFound,
            &format!("the script has no answer to {}", method_of(other)),
        ),
    });

    let mut terminal = at_a_terminal(
        &sandbox,
        &["send", "finley", "-s", SUBJECT, "-m", BODY, "--approve"],
    );
    let (status, shown) = terminal.finish();
    assert_eq!(status, 1, "{shown}");
    assert_eq!(shown, format!("{refusal}\n"));
    assert!(!shown.contains("Approve?"), "{shown:?}");
    assert_eq!(daemon.methods(), ["send.describe"]);
    assert_eq!(sends(&daemon), 0);
}

/// Without `--approve` the command asks nothing, needs no terminal, and
/// sends a plain message: nothing about it says that it was approved.
#[test]
fn req_05_a_send_without_approve_asks_nothing_and_is_never_sent_as_approved() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_that_sends(&sandbox, SUBJECT);
    let args = &SEND[..SEND.len() - 1];

    let outcome = sandbox.run(args);
    assert_eq!(outcome.status, 0, "{outcome:?}");
    assert_eq!(outcome.stdout, format!("{ID} sent\n"));
    assert_eq!(daemon.methods(), ["send"]);

    let mut terminal = at_a_terminal(&sandbox, args);
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert_eq!(shown, format!("{ID} sent\n"));
    assert_eq!(daemon.methods(), ["send", "send"]);
}

#[test]
fn before_init_send_approve_gives_the_hint_at_a_terminal() {
    let sandbox = Sandbox::new();
    let mut terminal = at_a_terminal(&sandbox, &SEND);
    let (status, shown) = terminal.finish();
    assert_eq!(status, 1, "{shown}");
    assert_eq!(shown, format!("{}\n", cli::INIT_HINT));
    assert!(!sandbox.home.root().exists());
}
