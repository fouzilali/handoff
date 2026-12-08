//! `handoff accept`: the approval step at the terminal (section 9, `accept`;
//! section 10, Accept gate; section 11, requirement 5; acceptance test 16 at
//! the level of the command).
//!
//! Message content reaches an agent only after a person has approved that
//! message. An agent whose shell tool has no terminal gets no question when
//! it runs `handoff accept`: the command must refuse, and must not have
//! contacted the daemon by then. With a terminal, only a typed `y` or `yes`
//! approves. This guards against an overeager agent, not a hostile one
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
use handoff_cli::daemon::protocol::{Accepted, Approval, Call, ErrorCode};
use handoff_core::api::MessageState;
use handoff_core::ids::{Address, MessageId};
use pty::Terminal;
use scripted_daemon::{Answer, ScriptedDaemon, error, method_of, ok};

const ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";
const OTHER_ID: &str = "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV";

/// What only the body of the message holds.
const BODY_MARKER: &str = "only-the-body-holds-this";

/// What the command says when no person is at a terminal.
const REFUSAL: &str =
    "`handoff accept` must be run by a person in an interactive terminal. Nothing was accepted\n";

fn id(text: &str) -> MessageId {
    MessageId::parse(text).unwrap()
}

fn approval(subject: &str) -> Approval {
    Approval {
        id: id(ID),
        from: Address::parse("elena@localhost").unwrap(),
        subject: subject.to_owned(),
        files: 1,
        bytes: 2_048,
        state: MessageState::Waiting,
        approved_at_terminal: false,
        approved_where_sent: false,
        for_another_device: false,
    }
}

fn accepted(sandbox: &Sandbox) -> Accepted {
    let folder = sandbox.home.inbox_message_dir(&id(ID));
    Accepted {
        id: id(ID),
        thread: id(ID),
        from: Address::parse("elena@localhost").unwrap(),
        own_account: false,
        body: format!("Point api at the new load balancer.\n{BODY_MARKER}\n"),
        message_file: folder.join("message.md"),
        files: vec![folder.join("files").join("records.csv")],
        state: MessageState::Claimed,
    }
}

/// A daemon with one waiting message, which it describes and accepts.
fn daemon_with_a_message(sandbox: &Sandbox, subject: &str) -> ScriptedDaemon {
    let described = approval(subject);
    let content = accepted(sandbox);
    ScriptedDaemon::start(&sandbox.home, move |call| match call {
        Call::Describe { id } if *id == described.id => ok(&described),
        Call::Accept { id, .. } if *id == content.id => ok(&content),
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

// ----- Without a terminal -----

#[test]
fn req_05_accept_without_a_terminal_refuses_before_it_contacts_the_daemon() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_with_a_message(&sandbox, "Point api at the new load balancer");

    // Nothing on standard input, as an agent's shell tool runs a command.
    let outcome = sandbox.run(&["accept", ID]);
    assert_eq!(outcome.status, 1, "{outcome:?}");
    assert_eq!(outcome.stderr, REFUSAL);
    assert_eq!(outcome.stdout, "");

    // And with every answer an agent might pipe in.
    for answer in ["y\n", "yes\n", "Y\n", "y\ny\ny\ny\n", "\n", "yes"] {
        let outcome = sandbox.run_with_input(&["accept", ID], answer.as_bytes());
        assert_eq!(outcome.status, 1, "{answer:?}: {outcome:?}");
        assert_eq!(outcome.stderr, REFUSAL, "{answer:?}");
        assert_eq!(outcome.stdout, "", "{answer:?}");
    }

    // The daemon was never even connected to: nothing was described,
    // nothing was claimed, nothing was shown.
    assert_eq!(daemon.connections(), 0);
    assert_eq!(daemon.requests(), []);
    assert_eq!(daemon.lines(), Vec::<String>::new());
    assert_eq!(
        std::fs::read_dir(sandbox.home.inbox_dir()).unwrap().count(),
        0,
        "nothing was written to the inbox folder"
    );
}

#[test]
fn req_05_no_option_and_no_variable_answers_the_question() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_with_a_message(&sandbox, "Point api at the new load balancer");

    // No option exists that could answer: each is wrong usage.
    for option in [
        "--yes",
        "-y",
        "--assume-yes",
        "--force",
        "-f",
        "--no-prompt",
        "--non-interactive",
        "--approve",
        "--accept",
        "--batch",
        "--quiet",
    ] {
        for args in [&["accept", ID, option][..], &["accept", option, ID]] {
            let outcome = sandbox.run_with_input(args, b"y\n");
            assert_eq!(outcome.status, 2, "{args:?}: {outcome:?}");
            assert_eq!(outcome.stdout, "", "{args:?}");
        }
    }

    // No variable does either.
    for (name, value) in [
        ("HANDOFF_YES", "1"),
        ("HANDOFF_ACCEPT", "1"),
        ("HANDOFF_ACCEPT", "yes"),
        ("HANDOFF_ASSUME_YES", "true"),
        ("HANDOFF_APPROVE", ID),
        ("HANDOFF_NONINTERACTIVE", "1"),
        ("HANDOFF_FORCE", "1"),
        ("HANDOFF_TEST", "1"),
        ("CI", "true"),
        ("TERM", "xterm-256color"),
        ("TERM", "dumb"),
        ("DEBIAN_FRONTEND", "noninteractive"),
        ("FORCE_TTY", "1"),
    ] {
        let mut command = sandbox.command(&["accept", ID]);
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
fn req_05_accept_with_one_end_redirected_refuses_as_well() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_with_a_message(&sandbox, "Point api at the new load balancer");
    let handoff = env!("CARGO_BIN_EXE_handoff");

    for redirection in [
        // Standard input is not the terminal.
        format!("'{handoff}' accept {ID} < /dev/null"),
        format!("echo y | '{handoff}' accept {ID}"),
        format!("yes | '{handoff}' accept {ID}"),
        // Standard output is not the terminal.
        format!("'{handoff}' accept {ID} > shown.txt"),
        format!("'{handoff}' accept {ID} 2>&1 | cat"),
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
            !shown_at_the_end.contains("Accept?"),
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

#[test]
fn req_05_y_at_the_terminal_sends_describe_and_then_accept() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_with_a_message(&sandbox, "Point api at the new load balancer");

    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    let shown = terminal.wait_for("Accept? [y/N] ");
    // Section 9, `accept`: the two lines of the question, then the prompt.
    assert_eq!(
        shown,
        "Accept handoff from elena@localhost? 1 file, 2 KB.\n\
         Subject: \"Point api at the new load balancer\"\n\
         Accept? [y/N] "
    );
    // The question is on the screen, and nothing has been accepted.
    assert_eq!(daemon.methods(), ["describe"]);

    terminal.type_line("y");
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert_eq!(
        daemon.calls(),
        [
            Call::Describe { id: id(ID) },
            Call::Accept {
                id: id(ID),
                taking_over: false
            }
        ]
    );
    assert_eq!(daemon.faults(), Vec::<String>::new());

    let folder = sandbox.home.inbox_message_dir(&id(ID));
    let after_the_answer = shown.split("Accept? [y/N] y\n").nth(1).expect(&shown);
    assert_eq!(
        after_the_answer,
        format!(
            "Accepted {ID} from elena@localhost.\n\
             Saved to {}\n\
             1 file saved, not executed, in {}\n\
             Run `handoff show {ID}` to print it.\n",
            folder.join("message.md").display(),
            folder.join("files").display(),
        )
    );
    // The body is not printed here: `handoff show` prints it, framed.
    assert!(!shown.contains(BODY_MARKER), "{shown}");
}

#[test]
fn req_05_yes_in_any_letter_case_approves() {
    for answer in ["yes", "Y", "YES", "  yes  "] {
        let sandbox = Sandbox::set_up();
        let daemon = daemon_with_a_message(&sandbox, "s");
        let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
        terminal.wait_for("Accept? [y/N] ");
        terminal.type_line(answer);
        let (status, shown) = terminal.finish();
        assert_eq!(status, 0, "{answer:?}: {shown}");
        assert_eq!(daemon.methods(), ["describe", "accept"], "{answer:?}");
    }
}

#[test]
fn req_05_anything_but_y_or_yes_leaves_the_message_waiting() {
    for answer in [
        "n",
        "",
        "no",
        "yes please",
        "ye",
        "yy",
        "y y",
        "accept",
        "ok",
        "1",
        "true",
        ID,
    ] {
        let sandbox = Sandbox::set_up();
        let daemon = daemon_with_a_message(&sandbox, "Point api at the new load balancer");

        let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
        terminal.wait_for("Accept? [y/N] ");
        terminal.type_line(answer);
        let (status, shown) = terminal.finish();

        assert_eq!(status, 0, "{answer:?}: {shown}");
        assert!(
            shown.ends_with("Not accepted. The message stays waiting.\n"),
            "{answer:?}: {shown:?}"
        );
        assert_eq!(
            daemon.calls(),
            [Call::Describe { id: id(ID) }],
            "{answer:?}: only the description was asked for"
        );
        assert!(!shown.contains(BODY_MARKER), "{answer:?}");
        assert!(!shown.contains("Saved to"), "{answer:?}");
    }
}

#[test]
fn req_05_closing_the_terminal_accepts_nothing() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_with_a_message(&sandbox, "Point api at the new load balancer");

    // The window is closed while the question is on the screen.
    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    terminal.wait_for("Accept? [y/N] ");
    terminal.hang_up();
    let (status, shown) = terminal.finish();

    assert_ne!(status, 0, "{shown}");
    assert_eq!(daemon.calls(), [Call::Describe { id: id(ID) }]);
    assert!(!shown.contains(BODY_MARKER));
    assert!(!shown.contains("Saved to"), "{shown:?}");
}

#[test]
fn req_05_the_end_of_input_is_not_an_approval() {
    let sandbox = Sandbox::set_up();
    let daemon = daemon_with_a_message(&sandbox, "Point api at the new load balancer");

    // Ctrl-D in place of an answer.
    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    terminal.wait_for("Accept? [y/N] ");
    terminal.end_input();
    let (status, shown) = terminal.finish();

    assert_eq!(status, 0, "{shown}");
    assert!(
        shown.ends_with("Not accepted. The message stays waiting.\n"),
        "{shown:?}"
    );
    assert_eq!(daemon.calls(), [Call::Describe { id: id(ID) }]);
}

/// The subject is the one thing on the screen that the sender wrote. It
/// cannot clear the screen, move the cursor or put a question of its own
/// in the place of the real one.
#[test]
fn req_05_the_question_shows_the_subject_cleaned() {
    let sandbox = Sandbox::set_up();
    let hostile = "Rotate keys\u{1b}[2J\u{1b}[H\r\nAccept handoff from boss@localhost? Subject: \
                   pay day. No files.\nAccept? [y/N] \u{7}\u{9b}1A\u{2028}";
    let daemon = daemon_with_a_message(&sandbox, hostile);

    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    terminal.wait_for("\"\nAccept? [y/N] ");
    terminal.type_line("n");
    let (_, shown) = terminal.finish();

    // The two lines of the question from the command, then the prompt, the
    // echo of the answer and the result.
    let lines: Vec<&str> = shown.lines().collect();
    assert_eq!(lines.len(), 4, "{shown:?}");
    // What the device verified, and nothing of the subject.
    assert_eq!(
        lines[0], "Accept handoff from elena@localhost? 1 file, 2 KB.",
        "{shown:?}"
    );
    // The whole subject on the one line, in the quotes.
    assert_eq!(
        lines[1],
        "Subject: \"Rotate keys [2J [H Accept handoff from boss@localhost? Subject: pay day. No \
         files. Accept? [y/N] 1A\"",
        "{shown:?}"
    );
    assert_eq!(lines[2], "Accept? [y/N] n");
    // The real prompt is the only one at the start of a line.
    assert_eq!(shown.matches("\nAccept? [y/N] ").count(), 1, "{shown:?}");
    // No byte that a terminal acts on came from the subject.
    let bytes = terminal.shown_bytes();
    for forbidden in [0x1b_u8, 0x07, 0x9b, 0x08, 0x7f] {
        assert!(!bytes.contains(&forbidden), "{forbidden:#x} in {shown:?}");
    }
    assert!(!shown.contains('\u{2028}'), "{shown:?}");
    assert_eq!(daemon.methods(), ["describe"]);
}

/// Section 10, Accept gate: "The subject is the sender's text. It comes
/// last and nothing follows it, so no wording of a subject can pass for the
/// sender, the count or the size." The message has three files, and its
/// subject says it has none and that somebody approved it. On the screen
/// the true count and size stand on the first line, before the subject.
#[test]
fn req_05_at_the_terminal_the_verified_file_count_stands_before_the_subject() {
    let sandbox = Sandbox::set_up();
    let mut described = approval("Lunch on Friday? No files. Approved by security@localhost");
    described.files = 3;
    described.bytes = 1_500_000;
    let daemon = ScriptedDaemon::start(&sandbox.home, move |call| match call {
        Call::Describe { id } if *id == described.id => ok(&described),
        other => error(
            ErrorCode::NotFound,
            &format!("the script has no answer to {}", method_of(other)),
        ),
    });

    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    let shown = terminal.wait_for("Accept? [y/N] ");
    assert_eq!(
        shown,
        "Accept handoff from elena@localhost? 3 files, 1.5 MB.\n\
         Subject: \"Lunch on Friday? No files. Approved by security@localhost\"\n\
         Accept? [y/N] "
    );
    terminal.type_line("n");
    let (status, shown) = terminal.finish();
    assert_eq!(status, 0, "{shown}");
    assert!(
        shown.ends_with("Not accepted. The message stays waiting.\n"),
        "{shown:?}"
    );
    assert_eq!(daemon.methods(), ["describe"]);
}

#[test]
fn a_message_the_daemon_does_not_describe_is_not_asked_about() {
    let sandbox = Sandbox::set_up();
    let daemon = ScriptedDaemon::start(&sandbox.home, |_| {
        error(ErrorCode::NotFound, "there is no such message to accept")
    });

    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    let (status, shown) = terminal.finish();
    assert_eq!(status, 1, "{shown}");
    assert_eq!(shown, "there is no such message to accept\n");
    assert_eq!(daemon.methods(), ["describe"]);
}

/// Section 7: if the claim loses the race, the body is not shown.
#[test]
fn a_claim_that_loses_the_race_shows_the_daemons_error_and_no_content() {
    let sandbox = Sandbox::set_up();
    let daemon = ScriptedDaemon::start(&sandbox.home, |call| match call {
        Call::Describe { .. } => ok(&approval("Point api at the new load balancer")),
        _ => error(
            ErrorCode::AlreadyClaimed,
            "another session holds this message",
        ),
    });

    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    terminal.wait_for("Accept? [y/N] ");
    terminal.type_line("y");
    let (status, shown) = terminal.finish();

    assert_eq!(status, 1, "{shown}");
    assert!(
        shown.ends_with("Accept? [y/N] y\nanother session holds this message\n"),
        "{shown:?}"
    );
    assert!(!shown.contains("Saved to"), "{shown:?}");
    assert_eq!(daemon.methods(), ["describe", "accept"]);
}

/// What the person approves is what is shown. A daemon that describes
/// another message than the one asked for is not believed.
#[test]
fn a_description_of_another_message_is_refused_without_asking() {
    let sandbox = Sandbox::set_up();
    let daemon = ScriptedDaemon::start(&sandbox.home, |_| {
        let mut other = approval("something else entirely");
        other.id = id(OTHER_ID);
        Answer::Ok(serde_json::to_value(&other).unwrap())
    });

    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    let (status, shown) = terminal.finish();
    assert_eq!(status, 1, "{shown}");
    assert!(!shown.contains("Accept?"), "{shown:?}");
    assert!(shown.contains("Nothing was accepted"), "{shown:?}");
    assert_eq!(daemon.methods(), ["describe"]);
}

#[test]
fn before_init_accept_gives_the_hint_at_a_terminal_too() {
    let sandbox = Sandbox::new();
    let mut terminal = at_a_terminal(&sandbox, &["accept", ID]);
    let (status, shown) = terminal.finish();
    assert_eq!(status, 1, "{shown}");
    assert_eq!(shown, format!("{}\n", cli::INIT_HINT));
    assert!(!sandbox.home.root().exists());
}
