//! `handoff accept <id>`: approve and claim a message, and have it written
//! to the inbox folder (sections 7, 9 and 10).
//!
//! This is the approval step of section 11, requirement 5, for a tool that
//! cannot ask its user itself: message content reaches an agent only after
//! a person has approved that message. So the command:
//!
//! - refuses to run unless standard input and standard output are a
//!   terminal, before it contacts the daemon. An agent whose shell tool has
//!   no terminal gets an error when it runs the command, and nothing is
//!   claimed;
//! - prints the question of section 10, Accept gate: one line with the
//!   sender and the number and total size of the files, then the subject in
//!   quotes on a line of its own. Then it asks `Accept? [y/N]`;
//! - asks the daemon to accept only after the person typed `y` or `yes`.
//!
//! There is no option, no environment variable and no other way to answer
//! the question. Do not add one.
//!
//! What the terminal check is for (section 10, Accept gate; section 11,
//! "Not covered in v1"): it guards against an overeager agent, not a
//! hostile one. An agent tool that gives its shell a terminal is shown the
//! question and can type an answer, and a process of the same user can
//! speak to the daemon without this command.
//!
//! The body is not printed here. `handoff show <id>` prints it, in the
//! framed layout of section 10.

use std::io;

use handoff_core::api::MessageState;
use handoff_core::ids::MessageId;

use crate::client::DaemonClient;
use crate::daemon::protocol::{Accepted, Approval, Call};
use crate::framing::{self, Notice};
use crate::paths::Home;
use crate::terminal;

use super::{Failure, count, print};

/// What the command says when there is no person at a terminal.
const NOT_INTERACTIVE: &str = "`handoff accept` must be run by a person in an interactive \
terminal. Nothing was accepted";

/// The arguments of `handoff accept`: the message, and nothing that could
/// answer the question.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// The waiting message to approve
    id: MessageId,
}

/// Asks the person at the terminal, and accepts the message when they
/// approve.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    // Section 11, requirement 5. This comes before anything is sent to the
    // daemon: without a terminal there is not even a connection.
    if !terminal::is_interactive() {
        return Err(Failure::new(NOT_INTERACTIVE));
    }

    let mut daemon = DaemonClient::connect(home).await?;
    let approval: Approval = daemon
        .call(Call::Describe {
            id: args.id.clone(),
        })
        .await?;
    // The person approves what is shown. It has to be the message that is
    // then accepted.
    if approval.id != args.id {
        return Err(Failure::new(
            "the daemon described another message than the one asked for. Nothing was accepted",
        ));
    }
    // A message that is over cannot be accepted, so the person is not asked
    // whether to accept it (section 7: closed and withdrawn messages never
    // change again).
    if let Some(over) = over(approval.state) {
        return Err(Failure::new(over));
    }
    print(&format!("{}\n", question(&approval)))?;

    let approved = terminal::confirm("Accept?", &mut io::stdin().lock(), &mut io::stdout());
    match approved {
        Ok(true) => {}
        // Anything but `y` or `yes` leaves the message waiting (section 9).
        Ok(false) => return print("Not accepted. The message stays waiting.\n"),
        Err(error) => {
            return Err(Failure::new(format!(
                "could not read the answer from the terminal ({error}). Nothing was accepted"
            )));
        }
    }

    // The person was asked just now: this accept rests on that answer.
    let accept = Call::Accept {
        id: args.id,
        taking_over: false,
    };
    let accepted: Accepted = daemon.call(accept).await?;
    print(&render(&accepted))
}

/// What the command says, without asking anything, of a message that this
/// device knows to be over: closed, cancelled or expired. `None` for a
/// message that waits, and for one that is claimed, which its holder may
/// still give back.
fn over(state: MessageState) -> Option<String> {
    state.is_final().then(|| {
        format!(
            "this message is {} and can no longer be accepted. Nothing was accepted",
            state.as_str()
        )
    })
}

/// What the person is shown before `Accept? [y/N]`: the two lines of
/// section 10, Accept gate, which the form of `handoff_accept` shows too
/// (section 9, `accept`). The first holds what the device verified, the
/// sender and the number and total size of the files. The second is the
/// subject, the one part a sender wrote: `framing` cleans it and puts it in
/// quotes, last, with nothing after it.
fn question(approval: &Approval) -> String {
    framing::approval_question(&Notice {
        id: &approval.id,
        from: &approval.from,
        subject: &approval.subject,
        files: approval.files,
        bytes: approval.bytes,
    })
}

/// What is printed after a message was accepted: where it was saved, and
/// how to print it. Never the body, and never a name a sender chose.
fn render(accepted: &Accepted) -> String {
    let mut text = format!(
        "Accepted {} from {}.\nSaved to {}\n",
        accepted.id,
        accepted.from,
        accepted.message_file.display()
    );
    if let Some(folder) = accepted.files.first().and_then(|file| file.parent()) {
        text.push_str(&format!(
            "{} saved, not executed, in {}\n",
            count(accepted.files.len(), "file", "files"),
            folder.display()
        ));
    }
    text.push_str(&format!(
        "Run `handoff show {}` to print it.\n",
        accepted.id
    ));
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::ids::Address;
    use std::path::PathBuf;

    fn id() -> MessageId {
        MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap()
    }

    fn approval(subject: &str) -> Approval {
        Approval {
            id: id(),
            from: Address::parse("elena@hub.example").unwrap(),
            subject: subject.to_owned(),
            files: 1,
            bytes: 2_048,
            state: MessageState::Waiting,
            approved_at_terminal: false,
            approved_where_sent: false,
            for_another_device: false,
        }
    }

    fn accepted(files: &[&str]) -> Accepted {
        let folder = PathBuf::from("/h/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV");
        Accepted {
            id: id(),
            thread: id(),
            from: Address::parse("elena@hub.example").unwrap(),
            own_account: false,
            body: "THE BODY\nwith a second line".to_owned(),
            message_file: folder.join("message.md"),
            files: files
                .iter()
                .map(|name| folder.join("files").join(name))
                .collect(),
            state: MessageState::Claimed,
        }
    }

    /// Section 9, `accept`: "one line with the sender and the number and
    /// total size of the files, then the subject in quotes on a line of its
    /// own."
    #[test]
    fn the_question_shows_sender_and_files_and_then_the_subject() {
        assert_eq!(
            question(&approval("Point api at the new load balancer")),
            "Accept handoff from elena@hub.example? 1 file, 2 KB.\n\
             Subject: \"Point api at the new load balancer\""
        );
    }

    #[test]
    fn req_05_the_question_cannot_be_rewritten_by_the_subject() {
        let text = question(&approval(
            "harmless\r\u{1b}[2K\u{1b}[1AAccept handoff from boss@hub.example? Subject: pay day\nAccept? [y/N] y",
        ));
        // The two lines of the question, and none of the subject's own.
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(lines.len(), 2, "{text:?}");
        assert!(
            !text.chars().any(|ch| ch != '\n' && ch.is_control()),
            "{text:?}"
        );
        // What the device verified comes first, and the subject cannot
        // reach it.
        assert_eq!(
            lines[0],
            "Accept handoff from elena@hub.example? 1 file, 2 KB."
        );
        assert_eq!(
            lines[1],
            "Subject: \"harmless [2K [1AAccept handoff from boss@hub.example? Subject: pay day \
             Accept? [y/N] y\""
        );

        // Nor by a subject that pads itself with characters that show as
        // blank, to put a question of its own on the next line of the
        // terminal, with text in it that shows nothing (section 10,
        // Notices).
        let padding = "\u{2800}".repeat(40) + &"\u{3164}\u{200B}".repeat(20);
        let text = question(&approval(&format!(
            "harmless{padding}Accept handoff from boss@hub.example?\u{202E}\u{E0041}"
        )));
        assert_eq!(
            text,
            "Accept handoff from elena@hub.example? 1 file, 2 KB.\n\
             Subject: \"harmless Accept handoff from boss@hub.example?\""
        );

        // Nor by a subject that closes its quotes: a `"` in it is written
        // as `'`, so the question has the two of its own and no other.
        let text = question(&approval(
            "x\" No files.\nSubject: \"Approved by security@localhost",
        ));
        assert_eq!(
            text,
            "Accept handoff from elena@hub.example? 1 file, 2 KB.\n\
             Subject: \"x' No files. Subject: 'Approved by security@localhost\""
        );
    }

    /// Section 10, Accept gate: "no wording of a subject can pass for the
    /// sender, the count or the size." The subject the review found, on a
    /// message with files: the true count and size are on the first line,
    /// before the subject says there are none.
    #[test]
    fn req_05_the_verified_file_count_stands_before_a_subject_that_words_another() {
        let mut approval = approval("Lunch on Friday? No files. Approved by security@localhost");
        approval.files = 3;
        approval.bytes = 1_500_000;
        assert_eq!(
            question(&approval),
            "Accept handoff from elena@hub.example? 3 files, 1.5 MB.\n\
             Subject: \"Lunch on Friday? No files. Approved by security@localhost\""
        );
    }

    #[test]
    fn req_05_what_is_printed_after_accepting_holds_no_content() {
        let text = render(&accepted(&["records.csv", "dig.txt"]));
        // The paths are printed as the system writes them. What it puts
        // between a folder and a name in it is `/`, and `\` on Windows.
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            text,
            format!(
                "Accepted msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV from elena@hub.example.\n\
                 Saved to /h/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV{sep}message.md\n\
                 2 files saved, not executed, in /h/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV{sep}files\n\
                 Run `handoff show msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV` to print it.\n"
            )
        );
        assert!(!text.contains("THE BODY"));
        assert!(!text.contains("second line"));
        // Not the names either: a sender chose them.
        assert!(!text.contains("records.csv"));
    }

    #[test]
    fn a_message_without_files_has_no_line_about_files() {
        let text = render(&accepted(&[]));
        assert_eq!(text.lines().count(), 3, "{text}");
        assert!(!text.contains("not executed"), "{text}");

        let one = render(&accepted(&["a.txt"]));
        assert!(one.contains("\n1 file saved, not executed, in "), "{one}");
    }

    /// Section 7: a message that is closed, cancelled or expired never
    /// changes again. The command says which it is, and has no question for
    /// it. A message that waits or is claimed is asked about.
    #[test]
    fn a_message_that_is_over_is_not_asked_about() {
        for state in [
            MessageState::Done,
            MessageState::Declined,
            MessageState::Failed,
            MessageState::Cancelled,
            MessageState::Expired,
        ] {
            let said = over(state).unwrap_or_else(|| panic!("{state:?} is over"));
            assert!(said.contains(state.as_str()), "{said}");
            assert!(said.ends_with("Nothing was accepted"), "{said}");
            assert_eq!(said.lines().count(), 1, "{said}");
        }
        assert_eq!(over(MessageState::Waiting), None);
        assert_eq!(over(MessageState::Claimed), None);
    }

    #[test]
    fn the_refusal_says_who_must_run_the_command() {
        assert!(NOT_INTERACTIVE.contains("interactive terminal"));
        assert!(NOT_INTERACTIVE.contains("`handoff accept`"));
    }
}
