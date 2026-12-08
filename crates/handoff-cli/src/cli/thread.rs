//! `handoff thread <id>`: print a conversation chronologically from local
//! verified copies and metadata-only notices (sections 9 and 10).

use std::io::{self, IsTerminal};

use handoff_core::api::MessageState;
use handoff_core::ids::MessageId;

use crate::client::DaemonClient;
use crate::daemon::protocol::{Call, LineState, ThreadBodySource, ThreadEntry, ThreadView};
use crate::framing::{
    self, Framed, MAX_RESULT_BYTES, MAX_RESULT_CHARS, Marker, Notice, SavedFiles, SenderKind,
};
use crate::paths::Home;

use super::{Failure, print};

/// The arguments of `handoff thread`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// A message id or thread id in the conversation
    id: MessageId,
}

/// Asks the daemon for the thread and prints it chronologically.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    let mut daemon = DaemonClient::connect(home).await?;
    let view: ThreadView = daemon.call(Call::Thread { id: args.id }).await?;
    print(&render(&view, Output::of_this_command()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    Terminal,
    NotATerminal,
}

impl Output {
    fn of_this_command() -> Self {
        if io::stdout().is_terminal() {
            Self::Terminal
        } else {
            Self::NotATerminal
        }
    }
}

/// Renders a [`ThreadView`] chronologically within the 48,000 char / 60,000 byte
/// budget, framing bodies cleanly, escaping control chars for terminals, and
/// keeping all unaccepted waiting notices metadata-only.
fn render(view: &ThreadView, output: Output) -> String {
    if view.entries.is_empty() {
        return format!("Thread {}: empty\n", view.thread);
    }

    // First reserve space for the metadata-only entries (waiting notices,
    // cleaned/unaccepted summaries) so they are never pushed out by long bodies.
    let mut trailing_reserved_chars = 0usize;
    let mut trailing_reserved_bytes = 0usize;
    let meta_lines: Vec<Option<String>> = view
        .entries
        .iter()
        .map(|entry| {
            if entry.content.is_some() {
                None
            } else {
                let line = metadata_line(entry);
                trailing_reserved_chars += line.chars().count();
                trailing_reserved_bytes += line.len();
                Some(line)
            }
        })
        .collect();

    let header = format!("Thread {} ({} messages)\n", view.thread, view.entries.len());
    let mut out = header;

    // Each body as it is shown: a terminal is shown its control characters
    // written out (section 9, `thread`).
    let shown: Vec<Option<std::borrow::Cow<'_, str>>> = view
        .entries
        .iter()
        .map(|entry| {
            entry.content.as_ref().map(|content| match output {
                Output::Terminal => framing::body_for_terminal(&content.body),
                Output::NotATerminal => content.body.as_str().into(),
            })
        })
        .collect();
    // Section 10, "Framing accepted content": one marker for every body of
    // the result, named before the first message.
    let marker = Marker::for_bodies(shown.iter().flatten().map(|body| body.as_ref()));
    if shown.iter().any(Option::is_some) {
        out.push_str(&marker.named());
    }

    let mut used_reserve_chars = 0usize;
    let mut used_reserve_bytes = 0usize;
    let mut budget_exhausted = false;

    for (index, entry) in view.entries.iter().enumerate() {
        if let Some(meta) = &meta_lines[index] {
            used_reserve_chars += meta.chars().count();
            used_reserve_bytes += meta.len();
            if out.chars().count() + meta.chars().count() <= MAX_RESULT_CHARS
                && out.len() + meta.len() <= MAX_RESULT_BYTES
            {
                out.push_str(meta);
            }
            continue;
        }

        let Some(content) = &entry.content else {
            continue;
        };

        let rem_reserved_chars = trailing_reserved_chars.saturating_sub(used_reserve_chars);
        let rem_reserved_bytes = trailing_reserved_bytes.saturating_sub(used_reserve_bytes);
        let avail_chars = MAX_RESULT_CHARS
            .saturating_sub(out.chars().count())
            .saturating_sub(rem_reserved_chars);
        let avail_bytes = MAX_RESULT_BYTES
            .saturating_sub(out.len())
            .saturating_sub(rem_reserved_bytes);

        let prefix = entry_prefix(entry, content.source);
        let compact_fallback = format!(
            "{prefix}[body omitted at display limit; full message: {}]\n",
            content.message_file.display()
        );

        if budget_exhausted
            || avail_chars < compact_fallback.chars().count()
            || avail_bytes < compact_fallback.len()
        {
            budget_exhausted = true;
            if out.chars().count() + compact_fallback.chars().count()
                <= MAX_RESULT_CHARS.saturating_sub(rem_reserved_chars)
                && out.len() + compact_fallback.len()
                    <= MAX_RESULT_BYTES.saturating_sub(rem_reserved_bytes)
            {
                out.push_str(&compact_fallback);
            }
            continue;
        }

        let Some(display_body) = &shown[index] else {
            continue;
        };
        let files = SavedFiles::of(&content.files);
        let sender = if entry.own_account || entry.direction_sent {
            SenderKind::OwnAccount
        } else {
            SenderKind::Contact
        };
        let build_framed = |body: &str, note: Option<&str>| -> String {
            let framed = Framed {
                id: &entry.id,
                thread: &view.thread,
                from: &entry.from,
                sender,
                body,
                files,
                message_file: &content.message_file,
            };
            framing::framed_under(&framed, note, &marker)
        };

        let full = format!("{prefix}{}", build_framed(display_body, None));
        if full.chars().count() <= avail_chars && full.len() <= avail_bytes {
            out.push_str(&full);
            continue;
        }

        let note = format!(
            "Body cut; full message is in {}",
            content.message_file.display()
        );
        let skeleton = format!("{prefix}{}", build_framed("", Some(&note)));
        let skel_chars = skeleton.chars().count();
        let skel_bytes = skeleton.len();
        if skel_chars <= avail_chars && skel_bytes <= avail_bytes {
            let kept = framing::cut_to_size(
                display_body,
                avail_chars.saturating_sub(skel_chars),
                avail_bytes.saturating_sub(skel_bytes),
            );
            out.push_str(&format!("{prefix}{}", build_framed(kept, Some(&note))));
            budget_exhausted = true;
        } else if out.chars().count() + compact_fallback.chars().count()
            <= MAX_RESULT_CHARS.saturating_sub(rem_reserved_chars)
            && out.len() + compact_fallback.len()
                <= MAX_RESULT_BYTES.saturating_sub(rem_reserved_bytes)
        {
            out.push_str(&compact_fallback);
            budget_exhausted = true;
        } else {
            budget_exhausted = true;
        }
    }
    out
}

fn entry_prefix(entry: &ThreadEntry, source: ThreadBodySource) -> String {
    let dir = match (source, entry.direction_sent) {
        (ThreadBodySource::Outbox, _) => format!("Sent to {}", entry.to),
        (ThreadBodySource::Inbox, _) => format!("From {}", entry.from),
    };
    let mut line = format!("-- {}  {}  {}", entry.created, entry.id, dir);
    if let Some(re) = &entry.re {
        line.push_str(&format!("  re {re}"));
    }
    if let Some(status) = entry.status {
        line.push_str(&format!("  [{}]", status.as_str()));
    }
    line.push('\n');
    line
}

fn metadata_line(entry: &ThreadEntry) -> String {
    if entry.cleaned {
        return format!(
            "-- {}  {}  ({})  [cleaned: folder deleted]\n",
            entry.created,
            entry.id,
            line_state_name(entry.state)
        );
    }
    let notice = framing::marked_notice_line(
        &Notice {
            id: &entry.id,
            from: &entry.from,
            subject: &entry.subject,
            files: entry.files_count,
            bytes: entry.bytes,
        },
        entry.approved_where_sent,
    );
    match entry.state {
        LineState::Hub(MessageState::Waiting) => format!("{notice}\n"),
        other => format!("{notice} [unaccepted: {}]\n", line_state_name(other)),
    }
}

fn line_state_name(state: LineState) -> &'static str {
    match state {
        LineState::Queued => "queued",
        LineState::Unsent => "unsent",
        LineState::Hub(s) => s.as_str(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::ThreadContent;
    use handoff_core::header::Status;
    use handoff_core::ids::Address;
    use handoff_core::time::Timestamp;
    use std::path::PathBuf;

    /// Section 10, "Framing accepted content": one marker for every body of
    /// a thread, named before the first message, at the terminal and
    /// through a pipe alike.
    #[test]
    fn a_thread_has_one_marker_for_all_its_bodies_and_names_it_first() {
        use crate::framing::several;
        let me = Address::parse("alice@hub.example").unwrap();
        let bob = Address::parse("bob@hub.example").unwrap();
        let entry = |n: u64, body: &str| ThreadEntry {
            id: MessageId::generate(n),
            re: None,
            status: None,
            from: bob.clone(),
            to: me.clone(),
            own_account: false,
            direction_sent: false,
            created: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
            subject: "Ask".to_owned(),
            state: LineState::Hub(MessageState::Claimed),
            files_count: 0,
            bytes: 0,
            approved_where_sent: false,
            cleaned: false,
            content: Some(ThreadContent {
                body: body.to_owned(),
                message_file: PathBuf::from("/h/inbox/msg_1/message.md"),
                files: Vec::new(),
                source: ThreadBodySource::Inbox,
            }),
        };
        let id1 = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let view = ThreadView {
            id: id1.clone(),
            thread: id1,
            entries: vec![
                entry(1, several::FORGED),
                // A control character, which a terminal is shown written out.
                entry(2, "An honest answer.\u{1b}[2J\n"),
            ],
        };
        for output in [Output::NotATerminal, Output::Terminal] {
            let text = render(&view, output);
            several::assert_one_marker(&text, 2);
            assert!(text.contains("An honest answer."), "{text}");
        }
    }

    #[test]
    fn thread_render_frames_bodies_keeps_waiting_metadata_only_and_enforces_cap() {
        let id1 = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let id2 = MessageId::parse("msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let me = Address::parse("alice@hub.example").unwrap();
        let bob = Address::parse("bob@hub.example").unwrap();
        let big_body = "x".repeat(70_000);
        let view = ThreadView {
            id: id1.clone(),
            thread: id1.clone(),
            entries: vec![
                ThreadEntry {
                    id: id1.clone(),
                    re: None,
                    status: None,
                    from: me.clone(),
                    to: bob.clone(),
                    own_account: false,
                    direction_sent: true,
                    created: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
                    subject: "Huge body".to_owned(),
                    state: LineState::Hub(MessageState::Waiting),
                    files_count: 0,
                    bytes: 0,
                    approved_where_sent: false,
                    cleaned: false,
                    content: Some(ThreadContent {
                        body: big_body,
                        message_file: PathBuf::from("/h/outbox/msg_1/message.md"),
                        files: Vec::new(),
                        source: ThreadBodySource::Outbox,
                    }),
                },
                ThreadEntry {
                    id: id2.clone(),
                    re: Some(id1),
                    status: Some(Status::Done),
                    from: bob,
                    to: me,
                    own_account: false,
                    direction_sent: false,
                    created: Timestamp::parse("2026-11-23T10:05:00Z").unwrap(),
                    subject: "Unaccepted reply".to_owned(),
                    state: LineState::Hub(MessageState::Waiting),
                    files_count: 1,
                    bytes: 512,
                    approved_where_sent: false,
                    cleaned: false,
                    content: None,
                },
            ],
        };
        let rendered = render(&view, Output::NotATerminal);
        assert!(rendered.chars().count() <= MAX_RESULT_CHARS);
        assert!(rendered.len() <= MAX_RESULT_BYTES);
        assert!(rendered.contains("<<<handoff-"));
        assert!(rendered.contains(">>>\nBody cut; full message is in /h/outbox/msg_1/message.md"));
        assert!(rendered.contains(&format!(
            "Handoff from bob@hub.example: \"Unaccepted reply\" (1 file, 512 B) {id2}"
        )));
    }
}
