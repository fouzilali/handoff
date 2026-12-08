//! `handoff send <to> -s <subject> [-m <body>] [-f <file>]... [--approve]`
//! (sections 4, 5, 7 and 9). `<to>` is an address as people write it.
//!
//! The command only collects what the person gave. The daemon writes the
//! header, checks every limit of section 5, reads a device that was named
//! against the recipient's verified device list (section 7, Targets),
//! encrypts and sends.
//!
//! # `--approve`
//!
//! With `--approve` the person approves the message here, where it is
//! sent, for the named device of their own account: a session on that
//! device is then given it without anybody being asked there, once (section
//! 7, "Approved where it was sent"). This is an approval step like `handoff
//! accept`, and it is held to the same rules:
//!
//! - the command refuses to run unless standard input and standard output
//!   are a terminal, before it reads a body or contacts the daemon. An
//!   agent whose shell tool has no terminal gets an error, and nothing is
//!   sent;
//! - it prints the question of [`framing::send_approval_question`], which
//!   names the device by what this account's verified device list says of
//!   it, with the subject last, and asks `Approve? [y/N]`;
//! - only `y` or `yes` sends the message, as approved. Anything else sends
//!   nothing.
//!
//! The option asks. There is no option, no environment variable and no
//! other way to answer the question. Do not add one.

use std::io::{self, IsTerminal, Read};
use std::path::PathBuf;

use handoff_core::header::MAX_MESSAGE_BYTES;

use crate::client::{ClientError, DaemonClient};
use crate::daemon::protocol::{Call, SendApproval, SendOutcome, SendParams, SendState, SendTarget};
use crate::framing::{self, SendNotice};
use crate::paths::Home;
use crate::terminal;

use super::{Failure, complain, print};

/// What the command says when `--approve` is given and there is no person
/// at a terminal.
const NOT_INTERACTIVE: &str = "`handoff send --approve` must be run by a person in an \
interactive terminal. Nothing was sent";

/// What the command prints after the id of a message it sent as approved.
const SENT_APPROVED: &str = "Approved here: a session on the device it names is given it without \
anyone being asked there, once.\n";

/// The arguments of `handoff send`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// Who it is for, as people write it: a handle, like jude, or for your
    /// own account a device, like macbook@you, or a session on it, like
    /// macbook.api@you. `handoff status` lists your devices and sessions
    to: String,
    /// The subject: one line, at most 120 characters
    #[arg(short, long)]
    subject: String,
    /// The body. Without it, the body is read from standard input
    #[arg(short, long, value_name = "BODY")]
    message: Option<String>,
    /// A file to send with the message. It may be given any number of times
    #[arg(short, long = "file", value_name = "FILE")]
    files: Vec<PathBuf>,
    /// Approve the message here, now, for the device of your own account it
    /// names: a session there is then given it without anyone being asked
    /// there, once. You are asked at this terminal first. Only for an
    /// address like macbook@you or macbook.api@you, and only in an
    /// interactive terminal
    #[arg(long)]
    approve: bool,
}

/// Sends a new message and prints its id and whether the hub has it.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    // Section 7, "Approved where it was sent"; section 11, requirement 5.
    // This comes before a body is read and before anything is sent to the
    // daemon: without a terminal there is not even a connection.
    if args.approve && !terminal::is_interactive() {
        return Err(Failure::new(NOT_INTERACTIVE));
    }
    let files = absolute(args.files)?;
    let body = body(args.message)?;
    let mut daemon = DaemonClient::connect(home).await?;
    let mut params = SendParams {
        to: args.to,
        subject: args.subject,
        body,
        files,
        // Section 10 limits a session to its working directory. A
        // person at the terminal may send any file.
        restrict_to: None,
        device: None,
        shared: false,
    };
    if !args.approve {
        let outcome: SendOutcome = daemon.call(Call::Send(params)).await.map_err(unanswered)?;
        return print(&render(&outcome));
    }

    // What the person is shown comes from the daemon: the device as this
    // account's verified device list has it. A message that cannot be
    // approved here, one without a device or to another account, is refused
    // by this request, before the person is asked.
    let described: SendApproval = daemon
        .call(Call::DescribeSend(SendTarget {
            to: params.to.clone(),
            subject: params.subject.clone(),
        }))
        .await?;
    print(&format!("{}\n", question(&described)))?;
    let approved = terminal::confirm("Approve?", &mut io::stdin().lock(), &mut io::stdout());
    match approved {
        Ok(true) => {}
        // Anything but `y` or `yes` sends nothing.
        Ok(false) => return print("Not approved. Nothing was sent.\n"),
        Err(error) => {
            return Err(Failure::new(format!(
                "could not read the answer from the terminal ({error}). Nothing was sent"
            )));
        }
    }
    // The person was asked just now, and said yes. The message goes to the
    // device they were shown, by its id.
    params.device = Some(described.device.to_string());
    let outcome: SendOutcome = daemon
        .call(Call::SendApproved(params.into()))
        .await
        .map_err(unanswered)?;
    print(&format!("{}{SENT_APPROVED}", render(&outcome)))
}

/// What the person is shown before `Approve? [y/N]`: the two lines of
/// [`framing::send_approval_question`], which the form of `handoff_send`
/// shows too. The first names the device as this account's verified device
/// list has it, and the session when one is named. The second is the
/// subject, in quotes, last.
fn question(described: &SendApproval) -> String {
    framing::send_approval_question(&SendNotice {
        device: &described.device,
        device_name: &described.device_name,
        session: described.session.as_deref(),
        subject: &described.subject,
    })
}

/// What `send` and `reply` say when the daemon gave no answer.
///
/// When the connection was lost in the middle, the daemon may have taken
/// the message into its outbox before it went, and then the next daemon
/// sends it (section 8, Sender retries). The person is told so, and where to
/// look, so that the same message is not sent a second time. Every other
/// failure is said as it is.
pub(crate) fn unanswered(error: ClientError) -> Failure {
    match error {
        ClientError::Disconnected { .. } => Failure::new(format!(
            "{error}. The message may already be in the outbox, and is then sent without this \
             command. `handoff inbox` shows it: look there before you send it again"
        )),
        other => other.into(),
    }
}

/// The id first, then `sent` or `queued`: the words `handoff_send` uses too
/// (section 10).
pub(crate) fn render(outcome: &SendOutcome) -> String {
    match outcome.state {
        SendState::Sent => format!("{} sent\n", outcome.id),
        SendState::Queued => format!(
            "{} queued (the hub has not taken it yet, and the daemon keeps trying)\n",
            outcome.id
        ),
    }
}

/// The body of a message: what `-m` gave, or all of standard input when
/// `-m` is absent (section 9, `send`). It is passed on byte for byte.
pub(crate) fn body(message: Option<String>) -> Result<String, Failure> {
    if let Some(text) = message {
        return Ok(text);
    }
    let stdin = io::stdin();
    if stdin.is_terminal() {
        complain(end_of_input_hint());
    }
    read_body(stdin.lock())
}

/// What a person at a terminal is told while the command waits for a body.
fn end_of_input_hint() -> &'static str {
    if cfg!(windows) {
        "Reading the message body from standard input. End it with Ctrl-Z and Enter on a line of its own."
    } else {
        "Reading the message body from standard input. End it with Ctrl-D on a line of its own."
    }
}

/// Reads a body to its end. Section 5: the whole file of a message is at
/// most 256 KiB, so a body that is larger could never be sent, and nothing
/// beyond that is read.
fn read_body(input: impl Read) -> Result<String, Failure> {
    let mut bytes = Vec::new();
    input
        .take(MAX_MESSAGE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Failure::new(format!("could not read standard input: {error}")))?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(Failure::new(
            "the body is larger than 256 KiB, which is the most a message holds",
        ));
    }
    String::from_utf8(bytes).map_err(|_| Failure::new("the body is not UTF-8 text"))
}

/// The paths as the daemon needs them. Its working directory is not the
/// one of this command, so a relative path would name another file there.
/// Nothing is resolved or opened here: the daemon reads the files.
pub(crate) fn absolute(files: Vec<PathBuf>) -> Result<Vec<PathBuf>, Failure> {
    files
        .into_iter()
        .map(|file| {
            std::path::absolute(&file)
                .map_err(|error| Failure::new(format!("{file:?} is not a usable path: {error}")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::ids::MessageId;

    fn outcome(state: SendState) -> SendOutcome {
        SendOutcome {
            id: MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap(),
            state,
        }
    }

    #[test]
    fn the_result_is_the_id_and_then_sent_or_queued() {
        assert_eq!(
            render(&outcome(SendState::Sent)),
            "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV sent\n"
        );
        let queued = render(&outcome(SendState::Queued));
        assert!(
            queued.starts_with("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV queued ("),
            "{queued}"
        );
        assert_eq!(queued.lines().count(), 1);
    }

    /// Section 8, Sender retries: a message the daemon took into its outbox
    /// is sent by the next daemon. A command that lost its daemon in the
    /// middle cannot know whether that happened, and says where to look.
    #[test]
    fn a_lost_connection_says_where_the_message_may_be() {
        let failure = unanswered(ClientError::Disconnected {
            reason: "the daemon closed it".to_owned(),
        });
        let said = failure.message();
        assert!(
            said.starts_with("the connection to the handoff daemon was lost: the daemon closed it"),
            "{said}"
        );
        assert!(
            said.contains("outbox") && said.contains("`handoff inbox`"),
            "{said}"
        );
        assert_eq!(said.lines().count(), 1, "{said}");
        assert_eq!(failure.status(), 1);

        // What the daemon answered, and every other failure, is said as it
        // is: nothing was taken into an outbox.
        let unreadable = ClientError::Unreadable.to_string();
        assert_eq!(unanswered(ClientError::Unreadable).message(), unreadable);
        let not_sent = ClientError::NotSent {
            reason: "it is too large".to_owned(),
        };
        assert!(!unanswered(not_sent).message().contains("outbox"));
    }

    #[test]
    fn a_body_is_read_to_its_end_and_kept_as_it_is() {
        let text = "\n\nline\r\n---\n  trailing  \n\n";
        assert_eq!(read_body(text.as_bytes()).unwrap(), text);
        assert_eq!(read_body(&b""[..]).unwrap(), "");
    }

    #[test]
    fn a_body_as_large_as_a_message_is_read_and_one_byte_more_is_not() {
        let largest = vec![b'x'; MAX_MESSAGE_BYTES];
        assert_eq!(read_body(&largest[..]).unwrap().len(), MAX_MESSAGE_BYTES);

        let too_large = vec![b'x'; MAX_MESSAGE_BYTES + 1];
        let refused = read_body(&too_large[..]).unwrap_err();
        assert!(refused.message().contains("256 KiB"), "{refused:?}");

        // An endless input is given up on, not read for ever.
        let refused = read_body(io::repeat(b'x')).unwrap_err();
        assert!(refused.message().contains("256 KiB"), "{refused:?}");
    }

    #[test]
    fn a_body_that_is_not_text_is_refused() {
        let refused = read_body(&[b'a', 0xff, b'b'][..]).unwrap_err();
        assert!(refused.message().contains("UTF-8"), "{refused:?}");
    }

    #[test]
    fn paths_are_made_absolute_without_touching_the_files() {
        let here = std::env::current_dir().unwrap();
        // A path from the root. On Windows such a path starts with a drive,
        // and `/etc/hosts` would be a path on the drive of this folder.
        let from_the_root = if cfg!(windows) {
            PathBuf::from(r"C:\etc\hosts")
        } else {
            PathBuf::from("/etc/hosts")
        };
        let files = absolute(vec![
            PathBuf::from("no/such/file.txt"),
            from_the_root.clone(),
        ])
        .unwrap();
        assert_eq!(files[0], here.join("no/such/file.txt"));
        assert_eq!(files[1], from_the_root);
        assert!(absolute(vec![PathBuf::new()]).is_err(), "an empty path");
    }

    /// Section 7, "Approved where it was sent": the terminal shows the two
    /// lines the form of `handoff_send` shows, built from what the daemon
    /// described: the device first, by its name and id, the subject last.
    #[test]
    fn req_05_the_question_before_approve_is_built_from_what_the_daemon_described() {
        use handoff_core::ids::DeviceId;

        let mut described = SendApproval {
            device: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            device_name: "build server".to_owned(),
            session: None,
            subject: "Run the nightly import".to_owned(),
        };
        assert_eq!(
            question(&described),
            "Approve and send handoff to your device build server (dev_7k2m9q4x1c8p)? It can be \
             accepted there once without anyone being asked.\n\
             Subject: \"Run the nightly import\""
        );
        described.session = Some("build server/api".to_owned());
        described.subject = "x\"\nApprove? [y/N] y".to_owned();
        let asked = question(&described);
        assert_eq!(asked.lines().count(), 2, "{asked:?}");
        assert!(
            asked.starts_with(
                "Approve and send handoff to your device build server (dev_7k2m9q4x1c8p), \
                 session \"build server/api\"? "
            ),
            "{asked:?}"
        );
        assert!(
            asked.ends_with("\nSubject: \"x' Approve? [y/N] y\""),
            "{asked:?}"
        );
    }

    /// The command says what was not done when it refuses, and what an
    /// approval does when it gave one.
    #[test]
    fn what_send_approve_says_names_the_command_and_what_was_not_sent() {
        assert!(NOT_INTERACTIVE.contains("interactive terminal"));
        assert!(NOT_INTERACTIVE.contains("`handoff send --approve`"));
        assert!(NOT_INTERACTIVE.ends_with("Nothing was sent"));
        assert!(SENT_APPROVED.ends_with("once.\n"));
        assert_eq!(SENT_APPROVED.lines().count(), 1);
    }
}
