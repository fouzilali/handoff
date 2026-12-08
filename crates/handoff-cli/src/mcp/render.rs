//! What the tools return, as text (section 10, Tools, Notices and "Framing
//! accepted content").
//!
//! A result is one text. Listings and one-line answers are the words the
//! commands of section 9 print, so an agent and a person read the same. An
//! accepted message is the framed layout. The lines of section 10, Notices,
//! item 1, come last.

use std::path::Path;

use handoff_core::api::{MessageState, SessionActivity};
use handoff_core::ids::MessageId;

use crate::cli;
use crate::daemon::protocol::{
    Accepted, InboxView, LineState, Released, SendOutcome, StatusInfo, ThreadBodySource,
    ThreadEntry, ThreadView, WaitResult,
};
use crate::framing::{self, Framed, Marker, Notice, SavedFiles, SenderKind};

/// Section 10: a result is at most this many characters. Claude Code saves
/// a text result of more than 50,000 characters to a file.
pub const MAX_RESULT_CHARS: usize = 48_000;

/// Section 10: a result is at most this many bytes, which is 20,000 tokens
/// at a cautious 3 bytes a token.
pub const MAX_RESULT_BYTES: usize = 60_000;

/// `handoff_send` and `handoff_reply`: the id, and `sent` or `queued`.
pub(crate) fn sent(outcome: &SendOutcome) -> String {
    without_last_line_feed(cli::send::render(outcome))
}

/// `handoff_release`: the message, and its state afterwards.
pub(crate) fn released(released: &Released) -> String {
    without_last_line_feed(cli::release::render(released))
}

/// `handoff_inbox`: the waiting messages that are offered to this session,
/// the messages it holds, and recently sent ones with their states. Never a
/// body.
pub(crate) fn inbox(view: &InboxView, now: i64) -> String {
    let mut text = cli::inbox::render(view, now);
    // Section 10, `handoff_inbox`: connections that wait on this device,
    // with the id, the address of the account that used the invite, and
    // how long it has been waiting.
    if !view.connections.is_empty() {
        text.push_str("Waiting for your approval to connect:\n");
        for connection in &view.connections {
            text.push_str(&format!(
                "  {}  {} used your invite  {}\n",
                connection.id.as_str(),
                connection.address,
                cli::age(connection.at, now),
            ));
        }
    }
    without_last_line_feed(text)
}

/// What `handoff_invite` returns (section 10, Connecting): the link, which
/// holds the invite's secret, and what to do with it.
pub(crate) fn invite_made(link: &str) -> String {
    format!(
        "Invite link, one use, valid for 7 days: {link}\nSend it to the person you want to \
         connect with. They give it to their agent, and you approve them when they have used it."
    )
}

/// The line a result ends with when connections wait on this device
/// (section 10, Notices, item 1). `None` when none wait.
pub fn connections_line(waiting: usize) -> Option<String> {
    match waiting {
        0 => None,
        1 => Some(format!(
            "Handoff: 1 connection waits for your approval. {CALL_INBOX}"
        )),
        n => Some(format!(
            "Handoff: {n} connections wait for your approval. {CALL_INBOX}"
        )),
    }
}

/// `handoff_status`: the sign-in state, the address, the contacts, the
/// account's devices and its live sessions, each with its label, which is
/// what `session` takes. Only a device that is signed in gets this far: one
/// that is not is answered with the hint of section 9.
pub(crate) fn status(status: &StatusInfo) -> String {
    without_last_line_feed(format!("Signed in: yes\n{}", cli::status::render(status)))
}

fn without_last_line_feed(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
    }
    text
}

/// The last sentence of the line that says how many messages wait: what
/// the agent does to learn the rest (section 10, Notices, item 1).
pub const CALL_INBOX: &str = "Call handoff_inbox.";

/// The line a result ends with when messages wait (section 10, Notices,
/// item 1). `None` when none wait.
pub fn waiting_line(waiting: usize) -> Option<String> {
    waiting_line_ending(waiting, CALL_INBOX)
}

/// [`waiting_line`], with `last` as its last sentence in the place of
/// `Call handoff_inbox.`, for an agent that learns the rest another way
/// (section 10, Notices, item 6). `None` when none wait.
pub fn waiting_line_ending(waiting: usize, last: &str) -> Option<String> {
    match waiting {
        0 => None,
        1 => Some(format!("Handoff: 1 message is waiting. {last}")),
        n => Some(format!("Handoff: {n} messages are waiting. {last}")),
    }
}

/// The line that says, once, that a message this session holds was
/// cancelled by its sender (section 10, Notices, item 1).
pub fn cancelled_line(id: &MessageId) -> String {
    format!("Handoff: {id} was cancelled by its sender. Stop work on it.")
}

/// The lines a result ends with: one for each message that was cancelled,
/// then the one that says how many connections wait, then the one that
/// says how many messages wait, so that it is the last.
pub(crate) fn last_lines(
    waiting: usize,
    connections: usize,
    cancelled: &[MessageId],
) -> Vec<String> {
    cancelled
        .iter()
        .map(cancelled_line)
        .chain(connections_line(connections))
        .chain(waiting_line(waiting))
        .collect()
}

/// A result's text with its last lines, each on a line of its own. Nothing
/// follows the last of them, so the result ends with it.
pub(crate) fn with_last_lines(mut text: String, lines: &[String]) -> String {
    if lines.is_empty() {
        return text;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&lines.join("\n"));
    text
}

/// How long a text is, in characters and in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Size {
    chars: usize,
    bytes: usize,
}

impl Size {
    fn of(text: &str) -> Self {
        Self {
            chars: text.chars().count(),
            bytes: text.len(),
        }
    }

    fn plus(self, other: Self) -> Self {
        Self {
            chars: self.chars + other.chars,
            bytes: self.bytes + other.bytes,
        }
    }

    fn fits(self) -> bool {
        self.chars <= MAX_RESULT_CHARS && self.bytes <= MAX_RESULT_BYTES
    }
}

/// The line after the closing marker of a body that was cut: that it was
/// cut, and where the whole message is (omitting local host paths on web).
fn cut_note(chars: usize, message_file: &Path, omit_paths: bool) -> String {
    if omit_paths {
        format!(
            "The body was cut: it has {chars} characters, and only its first part is between the \
             markers. Full message saved on your web device"
        )
    } else {
        format!(
            "The body was cut: it has {chars} characters, and only its first part is between the \
             markers. The whole message is in {}",
            message_file.display()
        )
    }
}

/// Target and rendering flags for [`framed_message`].
struct FrameSpec<'a> {
    id: &'a MessageId,
    thread: &'a MessageId,
    from: &'a handoff_core::ids::Address,
    sender: SenderKind,
    files: &'a [std::path::PathBuf],
    message_file: &'a Path,
    omit_paths: bool,
    /// The marker of a result that frames several messages. `None`: the
    /// message is the only one, and gets a marker of its own.
    marker: Option<&'a Marker>,
}

/// Formats one framed message, either keeping host filesystem paths (stdio)
/// or replacing them with `"saved on your web device"` statements (web).
fn framed_message(spec: &FrameSpec<'_>, body: &str, note: Option<&str>) -> String {
    let laid_out = |framed: &Framed<'_>| match (spec.marker, note) {
        (Some(marker), note) => framing::framed_under(framed, note, marker),
        (None, Some(note)) => framing::framed_with_note(framed, note),
        (None, None) => framing::framed(framed),
    };
    if !spec.omit_paths {
        let framed = Framed {
            id: spec.id,
            thread: spec.thread,
            from: spec.from,
            sender: spec.sender,
            body,
            files: SavedFiles::of(spec.files),
            message_file: spec.message_file,
        };
        return laid_out(&framed);
    }

    let empty = Path::new("");
    let framed = Framed {
        id: spec.id,
        thread: spec.thread,
        from: spec.from,
        sender: spec.sender,
        body,
        files: None,
        message_file: empty,
    };
    let mut text = laid_out(&framed);
    if let Some(stripped) = text.strip_suffix("Full message: \n") {
        text.truncate(stripped.len());
    }
    if !spec.files.is_empty() {
        let count = spec.files.len();
        let noun = if count == 1 { "file" } else { "files" };
        text.push_str(&format!(
            "Files saved, not executed: {count} {noun} saved on your web device\n"
        ));
    }
    text.push_str("Full message saved on your web device\n");
    text
}

/// The longest start of `text` that has at most `max_chars` characters and
/// at most `max_bytes` bytes. It ends between two characters.
fn first_part(text: &str, max_chars: usize, max_bytes: usize) -> &str {
    let mut end = 0;
    for (count, (at, ch)) in text.char_indices().enumerate() {
        let after = at + ch.len_utf8();
        if count >= max_chars || after > max_bytes {
            break;
        }
        end = after;
    }
    &text[..end]
}

/// `handoff_accept`: the framed layout of section 10, with the folder the
/// files were saved in, how many there are, and the path of `message.md`.
/// Never the name of a file: a sender chose it.
#[cfg(test)]
pub(crate) fn accepted(message: &Accepted, last_lines: &[String]) -> String {
    accepted_laid_out(message, last_lines).text
}

/// An accepted message as its result holds it.
pub(crate) struct LaidOut {
    /// The framed layout of section 10. The body is in it, between its
    /// markers, and nowhere else in a result (section 10, Cards).
    pub(crate) text: String,
    /// True when the text holds only the first part of the body.
    pub(crate) cut: bool,
}

/// The text of [`accepted`], and whether the body had to be cut for it,
/// which the card of an accepted message is told (section 10, Cards).
#[cfg(test)]
pub(crate) fn accepted_laid_out(message: &Accepted, last_lines: &[String]) -> LaidOut {
    accepted_laid_out_for(message, last_lines, false)
}

/// [`accepted_laid_out`], optionally omitting local host filesystem paths
/// when answering a web device chat (`omit_paths = true`, section 14).
pub(crate) fn accepted_laid_out_for(
    message: &Accepted,
    last_lines: &[String],
    omit_paths: bool,
) -> LaidOut {
    let sender = if message.own_account {
        SenderKind::OwnAccount
    } else {
        SenderKind::Contact
    };
    let spec = FrameSpec {
        id: &message.id,
        thread: &message.thread,
        from: &message.from,
        sender,
        files: &message.files,
        message_file: &message.message_file,
        omit_paths,
        marker: None,
    };
    let around = |body: &str, note: Option<&str>| framed_message(&spec, body, note);
    // What the last lines add to a text that ends with a line feed, as the
    // framed layout does.
    let ending = Size::of(&last_lines.join("\n"));

    let whole = around(&message.body, None);
    if Size::of(&whole).plus(ending).fits() {
        return LaidOut {
            text: whole,
            cut: false,
        };
    }
    let note = cut_note(
        message.body.chars().count(),
        &message.message_file,
        omit_paths,
    );
    // Everything but the body. An empty body is laid out with a line feed
    // of its own, as a body is that does not end with one, so this is never
    // less than what stands around the part that is kept.
    let fixed = Size::of(&around("", Some(&note))).plus(ending);
    let kept = first_part(
        &message.body,
        MAX_RESULT_CHARS.saturating_sub(fixed.chars),
        MAX_RESULT_BYTES.saturating_sub(fixed.bytes),
    );
    LaidOut {
        text: around(kept, Some(&note)),
        cut: true,
    }
}

/// `handoff_thread`: chronological thread view within 48,000 chars / 60,000
/// bytes (including `last_lines`), reserving metadata-only notices and
/// omitting local host filesystem paths on a web device (`omit_paths = true`).
pub(crate) fn thread(view: &ThreadView, last_lines: &[String], omit_paths: bool) -> String {
    if view.entries.is_empty() {
        return format!("Thread {}: empty", view.thread);
    }

    let ending = Size::of(&last_lines.join("\n"));
    let budget_chars = MAX_RESULT_CHARS.saturating_sub(ending.chars);
    let budget_bytes = MAX_RESULT_BYTES.saturating_sub(ending.bytes);

    let mut trailing_reserved_chars = 0usize;
    let mut trailing_reserved_bytes = 0usize;
    let meta_lines: Vec<Option<String>> = view
        .entries
        .iter()
        .map(|entry| {
            if entry.content.is_some() {
                None
            } else {
                let line = thread_metadata_line(entry);
                trailing_reserved_chars += line.chars().count();
                trailing_reserved_bytes += line.len();
                Some(line)
            }
        })
        .collect();

    let mut out = format!("Thread {} ({} messages)\n", view.thread, view.entries.len());
    // Section 10, "Framing accepted content": one marker for every body of
    // the result, named before the first message.
    let shown = || {
        view.entries
            .iter()
            .filter_map(|entry| entry.content.as_ref())
            .map(|content| content.body.as_str())
    };
    let marker = Marker::for_bodies(shown());
    if shown().next().is_some() {
        out.push_str(&marker.named());
    }
    let mut used_reserve_chars = 0usize;
    let mut used_reserve_bytes = 0usize;
    let mut budget_exhausted = false;

    for (index, entry) in view.entries.iter().enumerate() {
        if let Some(meta) = &meta_lines[index] {
            used_reserve_chars += meta.chars().count();
            used_reserve_bytes += meta.len();
            if out.chars().count() + meta.chars().count() <= budget_chars
                && out.len() + meta.len() <= budget_bytes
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
        let avail_chars = budget_chars
            .saturating_sub(out.chars().count())
            .saturating_sub(rem_reserved_chars);
        let avail_bytes = budget_bytes
            .saturating_sub(out.len())
            .saturating_sub(rem_reserved_bytes);

        let prefix = thread_entry_prefix(entry, content.source);
        let compact_fallback = if omit_paths {
            format!(
                "{prefix}[body omitted at display limit; full message saved on your web device]\n"
            )
        } else {
            format!(
                "{prefix}[body omitted at display limit; full message: {}]\n",
                content.message_file.display()
            )
        };

        if budget_exhausted
            || avail_chars < compact_fallback.chars().count()
            || avail_bytes < compact_fallback.len()
        {
            budget_exhausted = true;
            if out.chars().count() + compact_fallback.chars().count()
                <= budget_chars.saturating_sub(rem_reserved_chars)
                && out.len() + compact_fallback.len()
                    <= budget_bytes.saturating_sub(rem_reserved_bytes)
            {
                out.push_str(&compact_fallback);
            }
            continue;
        }

        let sender = if entry.own_account || entry.direction_sent {
            SenderKind::OwnAccount
        } else {
            SenderKind::Contact
        };
        let spec = FrameSpec {
            id: &entry.id,
            thread: &view.thread,
            from: &entry.from,
            sender,
            files: &content.files,
            message_file: &content.message_file,
            omit_paths,
            marker: Some(&marker),
        };
        let build_framed = |body: &str, note: Option<&str>| framed_message(&spec, body, note);

        let full = format!("{prefix}{}", build_framed(&content.body, None));
        if full.chars().count() <= avail_chars && full.len() <= avail_bytes {
            out.push_str(&full);
            continue;
        }

        let note = cut_note(
            content.body.chars().count(),
            &content.message_file,
            omit_paths,
        );
        let skeleton = format!("{prefix}{}", build_framed("", Some(&note)));
        let skel_chars = skeleton.chars().count();
        let skel_bytes = skeleton.len();
        if skel_chars <= avail_chars && skel_bytes <= avail_bytes {
            let kept = first_part(
                &content.body,
                avail_chars.saturating_sub(skel_chars),
                avail_bytes.saturating_sub(skel_bytes),
            );
            out.push_str(&format!("{prefix}{}", build_framed(kept, Some(&note))));
            budget_exhausted = true;
        } else if out.chars().count() + compact_fallback.chars().count()
            <= budget_chars.saturating_sub(rem_reserved_chars)
            && out.len() + compact_fallback.len() <= budget_bytes.saturating_sub(rem_reserved_bytes)
        {
            out.push_str(&compact_fallback);
            budget_exhausted = true;
        } else {
            budget_exhausted = true;
        }
    }
    without_last_line_feed(out)
}

fn thread_entry_prefix(entry: &ThreadEntry, source: ThreadBodySource) -> String {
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

fn thread_metadata_line(entry: &ThreadEntry) -> String {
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

/// `handoff_wait`: metadata/state-change notices or a non-error timeout notice.
pub(crate) fn wait(result: &WaitResult) -> String {
    if result.notices.is_empty() {
        return "Timed out waiting for matching messages. No matching message, reply, or state \
                change arrived."
            .to_owned();
    }
    let mut out = String::new();
    for notice in &result.notices {
        out.push_str(&notice.line);
        out.push_str(&format!("  [{}]", line_state_name(notice.state)));
        if notice.thread != notice.id {
            out.push_str(&format!("  thread {}", notice.thread));
        }
        if let Some(re) = &notice.re {
            out.push_str(&format!("  re {re}"));
        }
        if let Some(status) = notice.status {
            out.push_str(&format!("  status: {}", status.as_str()));
        }
        out.push('\n');
    }
    without_last_line_feed(out)
}

/// `handoff_presence`: confirmation of updated session activity/summary.
pub(crate) fn presence(activity: SessionActivity, summary: Option<&str>) -> String {
    match summary.filter(|s| !s.is_empty()) {
        Some(summary) => format!("Presence updated: {} ({summary})", activity.as_str()),
        None => format!("Presence updated: {}", activity.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handoff_core::api::MessageState;
    use handoff_core::ids::Address;
    use std::path::PathBuf;

    fn id() -> MessageId {
        MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap()
    }

    fn message(body: &str) -> Accepted {
        let folder = PathBuf::from("/home/me/.handoff/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV");
        Accepted {
            id: id(),
            thread: id(),
            from: Address::parse("elena@hub.example").unwrap(),
            own_account: false,
            body: body.to_owned(),
            message_file: folder.join("message.md"),
            files: vec![folder.join("files").join("records.csv")],
            state: MessageState::Claimed,
        }
    }

    /// What stands between the markers of a framed text, and what follows
    /// the closing marker.
    fn parts(text: &str) -> (String, String) {
        let (_, rest) = text.split_once("\n<<<handoff-").expect("an opening marker");
        let (suffix, rest) = rest.split_once('\n').unwrap();
        assert_eq!(suffix.len(), 8, "{suffix}");
        let closing = format!("handoff-{suffix}>>>\n");
        let (body, after) = rest.split_once(&closing).expect("a closing marker");
        assert!(!after.contains(&closing));
        (body.to_owned(), after.to_owned())
    }

    #[test]
    fn the_waiting_line_is_the_sentence_of_section_10() {
        assert_eq!(waiting_line(0), None);
        assert_eq!(
            waiting_line(1).unwrap(),
            "Handoff: 1 message is waiting. Call handoff_inbox."
        );
        assert_eq!(
            waiting_line(3).unwrap(),
            "Handoff: 3 messages are waiting. Call handoff_inbox."
        );
        assert_eq!(
            waiting_line(2).unwrap(),
            "Handoff: 2 messages are waiting. Call handoff_inbox."
        );
    }

    /// Section 10, Notices, item 6: the same line with another last
    /// sentence, for Pi. With `Call handoff_inbox.` it is the line of item
    /// 1.
    #[test]
    fn the_waiting_line_can_end_with_another_sentence() {
        let last = "Run handoff inbox.";
        assert_eq!(waiting_line_ending(0, last), None);
        assert_eq!(
            waiting_line_ending(1, last).unwrap(),
            "Handoff: 1 message is waiting. Run handoff inbox."
        );
        assert_eq!(
            waiting_line_ending(3, last).unwrap(),
            "Handoff: 3 messages are waiting. Run handoff inbox."
        );
        for waiting in [0, 1, 2, 3, 12, usize::MAX] {
            assert_eq!(
                waiting_line_ending(waiting, CALL_INBOX),
                waiting_line(waiting)
            );
        }
    }

    #[test]
    fn the_cancelled_line_is_the_sentence_of_section_10() {
        assert_eq!(
            cancelled_line(&id()),
            "Handoff: msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV was cancelled by its sender. Stop work on it."
        );
    }

    #[test]
    fn a_result_ends_with_the_line_that_says_how_many_wait() {
        let other = MessageId::parse("msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        assert!(last_lines(0, 0, &[]).is_empty());
        assert_eq!(last_lines(1, 0, &[]), [waiting_line(1).unwrap()]);
        assert_eq!(
            last_lines(2, 0, &[id(), other.clone()]),
            [
                cancelled_line(&id()),
                cancelled_line(&other),
                waiting_line(2).unwrap()
            ]
        );
        assert_eq!(last_lines(0, 0, &[id()]), [cancelled_line(&id())]);

        // Each on a line of its own, and nothing after the last.
        let lines = last_lines(1, 0, &[id()]);
        for text in ["msg_x sent", "two\nlines\n", ""] {
            let whole = with_last_lines(text.to_owned(), &lines);
            assert!(whole.ends_with(&waiting_line(1).unwrap()), "{whole:?}");
            assert!(whole.starts_with(text), "{whole:?}");
            assert_eq!(whole.lines().count(), text.lines().count() + 2, "{whole:?}");
        }
        // Without such lines a result is what the tool made it.
        assert_eq!(with_last_lines("as it is\n".to_owned(), &[]), "as it is\n");
        assert_eq!(with_last_lines("as it is".to_owned(), &[]), "as it is");
    }

    #[test]
    fn an_accepted_message_is_the_framed_layout_of_section_10() {
        let text = accepted(&message("Point api at the new LB.\n"), &[]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "Handoff msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV from elena@hub.example (verified contact), \
             thread msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"
        );
        assert_eq!(lines[1], framing::UNTRUSTED_WARNING);
        let (body, after) = parts(&text);
        assert_eq!(body, "Point api at the new LB.\n");
        assert_eq!(
            after,
            "Files saved, not executed: 1 file in \
             /home/me/.handoff/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/files\n\
             Full message: /home/me/.handoff/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/message.md\n"
        );

        let mut own = message("x");
        own.own_account = true;
        assert!(accepted(&own, &[]).contains("(your own account)"));
    }

    /// The folder the files of [`message`] are saved in.
    fn files_folder() -> PathBuf {
        PathBuf::from("/home/me/.handoff/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/files")
    }

    /// What follows the closing marker when no line says that the body was
    /// cut, in a message from elena with files of these names saved beside
    /// it.
    fn after_the_marker(names: &[String]) -> String {
        let mut message = message("Read what I attached.\n");
        message.files = names.iter().map(|name| files_folder().join(name)).collect();
        let text = accepted(&message, &[]);
        let (body, after) = parts(&text);
        assert_eq!(body, "Read what I attached.\n");
        // Nothing of a file's name is before the markers either.
        let before = text.split_once("\n<<<handoff-").unwrap().0;
        crate::framing::hostile::assert_absent(before);
        after
    }

    /// Section 10, "Framing accepted content": "The line about the files
    /// names their folder and how many there are, never a file. The sender
    /// chose the names, and nothing a sender wrote stands outside the
    /// markers. A message without files has no such line."
    #[test]
    fn section_10_the_result_names_the_folder_of_the_files_and_never_a_file() {
        let message_line = format!("Full message: {}\n", message("").message_file.display());
        let folder = files_folder().display().to_string();
        let [sentence, invisible] = crate::framing::hostile::names();

        let after = after_the_marker(std::slice::from_ref(&sentence));
        assert_eq!(
            after,
            format!("Files saved, not executed: 1 file in {folder}\n{message_line}")
        );
        let after = after_the_marker(&[sentence, invisible, "records.csv".to_owned()]);
        assert_eq!(
            after,
            format!("Files saved, not executed: 3 files in {folder}\n{message_line}")
        );
        crate::framing::hostile::assert_absent(&after);
        assert_eq!(after_the_marker(&[]), message_line);
    }

    /// The same when the body is cut: the lines after the marker hold the
    /// folder and the number, and no name, and the result is as long as it
    /// may be (section 10: "The closing marker and the lines after it
    /// always arrive").
    #[test]
    fn section_10_a_cut_result_names_no_file_either() {
        let mut message = message(&"x".repeat(100_000));
        message.files = crate::framing::hostile::names()
            .iter()
            .map(|name| files_folder().join(name))
            .collect();
        let lines = last_lines(1, 0, &[]);
        let text = with_last_lines(accepted(&message, &lines), &lines);
        assert_eq!(text.chars().count(), MAX_RESULT_CHARS);
        let (_, after) = parts(&text);
        assert!(after.starts_with("The body was cut: "), "{after}");
        assert!(
            after.contains(&format!(
                "\nFiles saved, not executed: 2 files in {}\nFull message: ",
                files_folder().display()
            )),
            "{after}"
        );
        assert!(after.ends_with(&lines[0]), "{after}");
        crate::framing::hostile::assert_absent(&after);
    }

    #[test]
    fn the_first_part_of_a_text_ends_between_two_characters() {
        assert_eq!(first_part("abcdef", 3, 100), "abc");
        assert_eq!(first_part("abcdef", 100, 4), "abcd");
        assert_eq!(first_part("abcdef", 100, 100), "abcdef");
        assert_eq!(first_part("abcdef", 0, 100), "");
        assert_eq!(first_part("abcdef", 100, 0), "");
        assert_eq!(first_part("", 5, 5), "");
        // "é" is two bytes, "€" three, "😀" four.
        assert_eq!(first_part("éé€", 2, 100), "éé");
        assert_eq!(first_part("éé€", 100, 3), "é");
        assert_eq!(first_part("éé€", 100, 6), "éé");
        assert_eq!(first_part("éé€", 100, 7), "éé€");
        assert_eq!(first_part("a😀b", 100, 4), "a");
        assert_eq!(first_part("a😀b", 100, 5), "a😀");
    }

    /// Section 10: the body is cut when the whole result would be longer
    /// than 48,000 characters or 60,000 bytes, and a body just under the
    /// rule arrives whole.
    #[test]
    fn a_body_is_cut_only_when_the_whole_result_would_be_too_long() {
        let lines = last_lines(2, 0, &[id()]);
        let ending = lines.join("\n");
        let around = with_last_lines(accepted(&message(""), &[]), &lines);
        // An empty body is laid out with a line feed of its own.
        let room = MAX_RESULT_CHARS - (around.chars().count() - 1);

        // Exactly as long as a result may be: whole.
        let fits = "x".repeat(room - 1) + "\n";
        let text = with_last_lines(accepted(&message(&fits), &lines), &lines);
        assert_eq!(text.chars().count(), MAX_RESULT_CHARS);
        let (body, after) = parts(&text);
        assert_eq!(body, fits);
        assert!(!text.contains("was cut"), "{after}");
        assert!(text.ends_with(&ending));

        // One character more: cut.
        let too_long = "x".repeat(room) + "\n";
        let text = with_last_lines(accepted(&message(&too_long), &lines), &lines);
        assert!(text.chars().count() <= MAX_RESULT_CHARS);
        assert!(text.len() <= MAX_RESULT_BYTES);
        let (body, after) = parts(&text);
        assert!(too_long.starts_with(body.trim_end_matches('\n')));
        assert!(body.len() < too_long.len());
        // The line that says so comes first after the closing marker, and
        // the paths and the last lines still arrive.
        assert_eq!(
            after,
            format!(
                "The body was cut: it has {} characters, and only its first part is between \
                 the markers. The whole message is in \
                 /home/me/.handoff/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/message.md\n\
                 Files saved, not executed: 1 file in \
                 /home/me/.handoff/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/files\n\
                 Full message: \
                 /home/me/.handoff/inbox/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV/message.md\n{ending}",
                too_long.chars().count()
            )
        );
        // As much of the body arrives as fits.
        assert!(
            text.chars().count() > MAX_RESULT_CHARS - 200,
            "{}",
            text.len()
        );
    }

    /// The limit in bytes cuts a body whose characters are several bytes
    /// each, between two of them.
    #[test]
    fn a_body_of_long_characters_is_cut_by_the_limit_in_bytes() {
        // 25,000 characters of three bytes: within the characters, over the
        // bytes.
        let body = "€".repeat(25_000);
        let text = accepted(&message(&body), &[]);
        assert!(text.len() <= MAX_RESULT_BYTES, "{}", text.len());
        assert!(text.len() > MAX_RESULT_BYTES - 200, "{}", text.len());
        assert!(text.chars().count() < MAX_RESULT_CHARS);
        let (kept, after) = parts(&text);
        let kept = kept.trim_end_matches('\n');
        assert!(!kept.is_empty() && kept.chars().all(|ch| ch == '€'));
        assert!(after.starts_with("The body was cut: it has 25000 characters, "));

        // 19,000 of them fit: 57,000 bytes and what stands around them.
        let body = "€".repeat(19_000);
        let text = accepted(&message(&body), &[]);
        assert_eq!(parts(&text).0, format!("{body}\n"));
        assert!(!text.contains("was cut"));
    }

    /// The largest body there is, a message file of 256 KiB, in every
    /// script: the result holds the limits, and its markers and paths are
    /// whole.
    #[test]
    fn the_largest_body_arrives_cut_with_its_markers_and_paths() {
        let lines = last_lines(12, 0, &[id()]);
        for unit in ["x", "é", "€", "😀", "line of text\n", "a😀\n"] {
            let body = unit.repeat(256 * 1024 / unit.len());
            let text = with_last_lines(accepted(&message(&body), &lines), &lines);
            assert!(text.chars().count() <= MAX_RESULT_CHARS, "{unit:?}");
            assert!(text.len() <= MAX_RESULT_BYTES, "{unit:?}");
            let (kept, after) = parts(&text);
            assert!(body.starts_with(kept.trim_end_matches('\n')), "{unit:?}");
            assert!(after.starts_with("The body was cut: "), "{unit:?}");
            assert!(after.contains("\nFull message: /home/me/.handoff/inbox/"));
            assert!(text.ends_with("Handoff: 12 messages are waiting. Call handoff_inbox."));
        }
    }

    /// Section 10, Cards: the card of an accepted message is told whether
    /// the text holds the whole body between its markers or its first part.
    /// The body itself is in the text and nowhere else.
    #[test]
    fn a_laid_out_message_says_whether_its_body_was_cut() {
        let whole = message("Point api at the new LB.\n");
        let laid = accepted_laid_out(&whole, &[]);
        assert!(!laid.cut);
        assert_eq!(parts(&laid.text).0, whole.body);
        assert!(!laid.text.contains("was cut"));

        let lines = last_lines(2, 0, &[id()]);
        for unit in ["x", "€", "line of text\n", "a😀\n"] {
            let long = message(&unit.repeat(256 * 1024 / unit.len()));
            let laid = accepted_laid_out(&long, &lines);
            assert!(laid.cut, "{unit:?}");
            let (between, after) = parts(&laid.text);
            assert!(between.len() < long.body.len(), "{unit:?}");
            assert!(long.body.starts_with(between.trim_end_matches('\n')));
            assert!(after.starts_with("The body was cut: "), "{unit:?}");
        }
    }

    /// A body that ends at the cut without a line feed still closes on a
    /// line of its own, within the limits.
    #[test]
    fn a_cut_body_still_closes_on_its_own_line() {
        let body = "y".repeat(100_000);
        let text = accepted(&message(&body), &[]);
        assert!(text.chars().count() <= MAX_RESULT_CHARS);
        let (kept, _) = parts(&text);
        assert!(kept.ends_with("y\n"));
        assert_eq!(text.chars().count(), MAX_RESULT_CHARS);
    }

    #[test]
    fn inbox_lists_waiting_connections_with_their_age() {
        let at = handoff_core::time::Timestamp::from_unix(1_700_000_000).unwrap();
        let invite =
            handoff_core::invite::InviteId::parse("fedcba9876543210fedcba9876543210").unwrap();
        let view = InboxView {
            connections: vec![crate::daemon::protocol::WaitingConnection {
                id: invite.clone(),
                handle: handoff_core::ids::Handle::parse("bobby").unwrap(),
                address: Address::parse("bobby@hub.example").unwrap(),
                at,
            }],
            ..InboxView::default()
        };
        let rendered = inbox(&view, at.unix() + 180);
        assert!(
            rendered.contains("Waiting for your approval to connect:\n"),
            "{rendered}"
        );
        assert!(
            rendered.contains(&format!(
                "  {invite}  bobby@hub.example used your invite  3m"
            )),
            "{rendered}"
        );
    }

    #[test]
    fn web_layout_omits_all_host_filesystem_paths_whole_and_cut() {
        let m = message("hello from contact\n");
        let whole = accepted_laid_out_for(&m, &[], true);
        assert!(!whole.cut);
        assert!(
            whole
                .text
                .contains("Files saved, not executed: 1 file saved on your web device\n"),
            "{}",
            whole.text
        );
        assert!(
            whole
                .text
                .contains("Full message saved on your web device\n"),
            "{}",
            whole.text
        );
        assert!(!whole.text.contains("/home/me/"), "{}", whole.text);
        assert!(!whole.text.contains("message.md"), "{}", whole.text);
        assert!(!whole.text.contains("/files"), "{}", whole.text);

        let lines = last_lines(1, 0, &[]);
        let long = message(&"w".repeat(80_000));
        let cut = accepted_laid_out_for(&long, &lines, true);
        assert!(cut.cut);
        assert!(cut.text.chars().count() <= MAX_RESULT_CHARS);
        assert!(cut.text.len() <= MAX_RESULT_BYTES);
        assert!(
            cut.text
                .contains("The body was cut: it has 80000 characters"),
            "{}",
            cut.text
        );
        assert!(!cut.text.contains("/home/me/"), "{}", cut.text);
        assert!(!cut.text.contains("message.md"), "{}", cut.text);
    }

    /// Section 10, "Framing accepted content": "A result that frames
    /// several messages, as `handoff_thread` and `handoff thread` do, has
    /// one suffix for all of them, which none of their bodies contains, and
    /// names the marker pair in a line before the first message. So text in
    /// a body cannot pass for the end of its message or for a further
    /// message."
    #[test]
    fn a_thread_has_one_marker_for_all_its_bodies_and_names_it_first() {
        use crate::daemon::protocol::ThreadContent;
        use crate::framing::several;
        let t = handoff_core::time::Timestamp::from_unix(1_700_000_000).unwrap();
        let entry = |n: u64, body: &str| ThreadEntry {
            id: MessageId::generate(n),
            re: None,
            status: None,
            from: Address::parse("elena@hub.example").unwrap(),
            to: Address::parse("alice@hub.example").unwrap(),
            own_account: false,
            direction_sent: false,
            created: t,
            subject: "Ask".to_owned(),
            state: LineState::Hub(MessageState::Claimed),
            files_count: 0,
            bytes: 0,
            approved_where_sent: false,
            cleaned: false,
            content: Some(ThreadContent {
                source: ThreadBodySource::Inbox,
                body: body.to_owned(),
                files: Vec::new(),
                message_file: PathBuf::from("/home/me/.handoff/inbox/message.md"),
            }),
        };
        let view = ThreadView {
            id: id(),
            thread: id(),
            entries: vec![
                entry(1, several::FORGED),
                entry(2, "An honest answer.\n"),
                entry(3, "And one more.\n"),
            ],
        };
        for omit_paths in [false, true] {
            let text = thread(&view, &[], omit_paths);
            several::assert_one_marker(&text, 3);
            assert!(text.contains("An honest answer."), "{text}");
        }
        // A body that is cut keeps the result's marker too.
        let mut long = view.clone();
        long.entries[1].content.as_mut().unwrap().body = "y".repeat(80_000);
        let text = thread(&long, &[], false);
        assert!(text.chars().count() <= MAX_RESULT_CHARS, "{}", text.len());
        let (opening, closing) = several::markers(&text);
        assert!(
            opening.len() >= 2 && opening.len() == closing.len(),
            "{opening:?} {closing:?}"
        );
        assert!(
            opening
                .iter()
                .chain(&closing)
                .filter(|s| **s != "0badc0de")
                .all(|s| *s == opening[0]),
            "{opening:?} {closing:?}"
        );
    }

    #[test]
    fn thread_renders_chronologically_hides_unaccepted_and_omits_paths_on_web() {
        use crate::daemon::protocol::ThreadContent;
        let t = handoff_core::time::Timestamp::from_unix(1_700_000_000).unwrap();
        let root_id = id();
        let wait_id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CW").unwrap();
        let view = ThreadView {
            id: root_id.clone(),
            thread: root_id.clone(),
            entries: vec![
                ThreadEntry {
                    id: root_id.clone(),
                    re: None,
                    status: None,
                    from: Address::parse("alice@hub.example").unwrap(),
                    to: Address::parse("elena@hub.example").unwrap(),
                    own_account: false,
                    direction_sent: true,
                    created: t,
                    subject: "Ask".to_owned(),
                    state: LineState::Hub(MessageState::Waiting),
                    files_count: 1,
                    bytes: 12,
                    approved_where_sent: false,
                    cleaned: false,
                    content: Some(ThreadContent {
                        source: ThreadBodySource::Outbox,
                        body: "SENT_BODY_SECRET\n".to_owned(),
                        files: vec![PathBuf::from("/home/me/.handoff/outbox/f.txt")],
                        message_file: PathBuf::from("/home/me/.handoff/outbox/message.md"),
                    }),
                },
                ThreadEntry {
                    id: wait_id.clone(),
                    re: Some(root_id.clone()),
                    status: None,
                    from: Address::parse("elena@hub.example").unwrap(),
                    to: Address::parse("alice@hub.example").unwrap(),
                    own_account: false,
                    direction_sent: false,
                    created: t,
                    subject: "Reply subject".to_owned(),
                    state: LineState::Hub(MessageState::Waiting),
                    files_count: 0,
                    bytes: 0,
                    approved_where_sent: true,
                    cleaned: false,
                    content: None,
                },
            ],
        };
        let stdio = thread(&view, &[], false);
        assert!(stdio.contains("SENT_BODY_SECRET"), "{stdio}");
        assert!(
            stdio.contains("/home/me/.handoff/outbox/message.md"),
            "{stdio}"
        );
        assert!(stdio.contains(&wait_id.to_string()), "{stdio}");
        assert!(stdio.contains("approved where it was sent"), "{stdio}");

        let web = thread(&view, &[], true);
        assert!(web.contains("SENT_BODY_SECRET"), "{web}");
        assert!(web.contains("1 file saved on your web device"), "{web}");
        assert!(
            web.contains("Full message saved on your web device"),
            "{web}"
        );
        assert!(!web.contains("/home/me/"), "{web}");
        assert!(!web.contains("message.md"), "{web}");
        assert!(web.contains(&wait_id.to_string()), "{web}");

        let w = wait(&WaitResult {
            matched: false,
            notices: Vec::new(),
        });
        assert!(w.starts_with("Timed out"), "{w}");
    }
}
