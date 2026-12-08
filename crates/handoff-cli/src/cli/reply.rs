//! `handoff reply <id> [--status <status>] [-m <body>] [-f <file>]...`
//! (sections 7 and 9).
//!
//! The reply goes to the other party of the message, in its thread, with
//! the subject of the message it answers. The daemon works all of that out:
//! the command gives the id, the body, the files and the status. A reply to
//! a message that had a target goes back to the device and the session that
//! sent it, unless the command names another (section 7, Targets).

use std::path::PathBuf;

use handoff_core::header::Status;
use handoff_core::ids::MessageId;

use crate::client::DaemonClient;
use crate::daemon::protocol::{Call, ReplyParams, SendOutcome};
use crate::paths::Home;

use super::{Failure, print, send};

/// The arguments of `handoff reply`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// The message to answer
    id: MessageId,
    /// done, declined or failed close the message. cancelled withdraws one
    /// you sent. working reports progress
    #[arg(long, value_enum)]
    status: Option<StatusWord>,
    /// The body. Without it, the body is read from standard input
    #[arg(short, long, value_name = "BODY")]
    message: Option<String>,
    /// A file to send with the reply. It may be given any number of times
    #[arg(short, long = "file", value_name = "FILE")]
    files: Vec<PathBuf>,
}

/// The statuses of section 5, as the words of the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
enum StatusWord {
    Working,
    Done,
    Declined,
    Failed,
    Cancelled,
}

impl From<StatusWord> for Status {
    fn from(word: StatusWord) -> Self {
        match word {
            StatusWord::Working => Self::Working,
            StatusWord::Done => Self::Done,
            StatusWord::Declined => Self::Declined,
            StatusWord::Failed => Self::Failed,
            StatusWord::Cancelled => Self::Cancelled,
        }
    }
}

/// Sends a reply and prints its id and whether the hub has it.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    let files = send::absolute(args.files)?;
    let body = send::body(args.message)?;
    let mut daemon = DaemonClient::connect(home).await?;
    let outcome: SendOutcome = daemon
        .call(Call::Reply(ReplyParams {
            id: args.id,
            body,
            status: args.status.map(Status::from),
            files,
            restrict_to: None,
            shared: None,
        }))
        .await
        // A reply is a message too: it may be in the outbox already.
        .map_err(send::unanswered)?;
    print(&send::render(&outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::ValueEnum;

    #[test]
    fn the_words_of_the_command_line_are_the_statuses_of_section_5() {
        let words: Vec<(String, Status)> = StatusWord::value_variants()
            .iter()
            .map(|word| {
                (
                    word.to_possible_value().unwrap().get_name().to_owned(),
                    Status::from(*word),
                )
            })
            .collect();
        assert_eq!(words.len(), 5);
        for (word, status) in words {
            assert_eq!(word, status.as_str());
            assert_eq!(Status::parse(&word).unwrap(), status);
        }
    }
}
