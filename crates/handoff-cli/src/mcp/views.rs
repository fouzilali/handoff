//! What a card is given to show: the `structuredContent` of a tool's result
//! (section 10, Cards).
//!
//! `handoff_inbox`, `handoff_send`, `handoff_reply`, `handoff_accept` and
//! `handoff_status` return it beside their text, which is unchanged. It is
//! an object with the member `view`, which says which of the six views it
//! is, and facts the text holds. This file is the one place where the
//! JSON of each view is written down and built.
//!
//! # The rules
//!
//! - **Nothing is in it that the text may not hold.** Before a person
//!   approved a message, that is what a notice may hold (section 10,
//!   Notices): the sender, the subject, the number and size of the files,
//!   and the id.
//! - **No view holds a body, before or after acceptance.** An accepted
//!   message's body is in the result's text, between the markers of section
//!   10, "Framing accepted content", and nowhere else. A host may give its
//!   model what stands beside the text, and a second copy of the body there
//!   would stand outside the markers and the words that say who wrote it.
//!   The card reads the body from between the markers of the text.
//! - **What a sender wrote is cleaned as the text cleans it.** A subject
//!   goes through [`notice_subject`], and what a message is for through
//!   [`target_name`]. A device's name and a session's label and client go
//!   through `plain`, as in `handoff status`. A subject stands in a member
//!   of its own here, and not inside quotes: a `"` in it stays a `"`, and
//!   the card writes it as `'` where it puts the subject in quotes.
//! - **A member that is left out is absent**, never `null`, but for
//!   `sessions` of the `status` view, where `null` says that the hub could
//!   not be asked.
//! - **An error result has no structured content.** Its text is all there
//!   is of it, and the card shows that text.
//!
//! # The views
//!
//! `inbox`, from `handoff_inbox`. Three lists, each in the order of the
//! text, each possibly empty:
//!
//! ```json
//! {
//!   "view": "inbox",
//!   "waiting": [
//!     { "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "from": "elena",
//!       "state": "waiting", "age": "3m", "files": 1, "bytes": 2048,
//!       "subject": "Point api at the new load balancer" }
//!   ],
//!   "held": [],
//!   "sent": [
//!     { "id": "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV", "to": "elena",
//!       "state": "waiting, delivered", "age": "2h", "files": 0, "bytes": 0,
//!       "subject": "Done", "re": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
//!       "status": "done" }
//!   ]
//! }
//! ```
//!
//! An item is one line of the text. `from` is the sender, in `waiting` and
//! `held`; in `sent` the member is `to`, the recipient. `state` and `age`
//! are the words of the text. `files` is how many files the message
//! carries and `bytes` their total size. `re` is there for a reply, and
//! `status` for a reply that carries one. `for` is there when the listing
//! says what the message is for, which a session's listing never does.
//! `"approved": true` is there for a waiting message that the daemon's
//! listing marks as approved where it was sent (section 7), where the text
//! says `approved where it was sent`. The mark comes from that listing and
//! from nothing else: it is what this device recorded itself.
//!
//! `sent`, from `handoff_send` and `handoff_reply`:
//!
//! ```json
//! { "view": "sent", "id": "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV",
//!   "to": "build-server.api@finley", "state": "sent", "for": "build-server.api" }
//! ```
//!
//! `state` is `sent` or `queued`. `to` is the recipient's address as the
//! device recorded it for the message. When the device's listing could not
//! be read, it is what the call named as `to`, and for a reply it is left
//! out. `for` is there when the call named a target: the label when it
//! named a session, and otherwise the device as the call named it.
//!
//! `accepted`, from `handoff_accept` after an approval:
//!
//! ```json
//! { "view": "accepted", "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
//!   "from": "elena@hub.example", "files": 1 }
//! ```
//!
//! Never the body: see the rules above. `files` is how many files were
//! saved, never a name. `"own_account": true` is there when the sender is
//! this account itself, where the text says `(your own account)`.
//! `"cut": true` is there when the text holds only the first part of the
//! body between its markers.
//!
//! `approval`, from `handoff_accept` when a person has yet to approve. On
//! the stdio front it holds nothing of the message but its id:
//!
//! ```json
//! { "view": "approval", "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV" }
//! ```
//!
//! On a web device it also holds the address of the approval page and what
//! a notice may hold before acceptance (section 14):
//!
//! ```json
//! { "view": "approval", "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
//!   "url": "https://handoff.example.com/approve/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
//!   "from": "elena@hub.example", "subject": "Point api at the new load balancer",
//!   "files": 1, "bytes": 2048 }
//! ```
//!
//! `send_approval`, from `handoff_send` with `approve` on a web device,
//! which keeps the message unsent until its owner has answered (section 14,
//! "Approving where a chat sends"):
//!
//! ```json
//! { "view": "send_approval", "id": "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV",
//!   "url": "https://handoff.example.com/send/msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV",
//!   "device": { "id": "dev_a1b2c3d4e5f6", "name": "build server" },
//!   "session": "build server/api", "subject": "Run the nightly import" }
//! ```
//!
//! `device` is the device the message is for, by the id and the name the
//! account's own verified device list has for it: the question of section 7
//! names both. `session` is the label the call named, and is left out when
//! it named none. The card builds the two lines of the question from these
//! members, in the words of `framing::send_approval_question`.
//!
//! `status`, from `handoff_status`:
//!
//! ```json
//! { "view": "status", "address": "finley@hub.example",
//!   "devices": [
//!     { "id": "dev_7k2m9q4x1c8p", "name": "macbook", "this_device": true },
//!     { "id": "dev_a1b2c3d4e5f6", "name": "server", "this_device": false }
//!   ],
//!   "sessions": [
//!     { "label": "server/api", "client": "codex", "device": "dev_a1b2c3d4e5f6",
//!       "since": "2026-11-23T10:00:00Z" }
//!   ] }
//! ```
//!
//! `devices` is empty when this device holds no device list of its account.
//! `sessions` is `null` when the hub could not be asked.

use handoff_core::ids::MessageId;
use serde_json::{Map, Value, json};

use crate::cli;
use crate::daemon::protocol::{
    Accepted, Approval, InboxView, MessageLine, SendApproval, SendOutcome, SendState, StatusInfo,
};
use crate::framing::{notice_subject, target_name};

/// The name of the member that says which view it is.
pub(crate) const VIEW: &str = "view";

/// `view` of what `handoff_inbox` returns.
pub(crate) const INBOX: &str = "inbox";

/// `view` of what `handoff_send` and `handoff_reply` return.
pub(crate) const SENT: &str = "sent";

/// `view` of what `handoff_accept` returns after an approval.
pub(crate) const ACCEPTED: &str = "accepted";

/// `view` of an "Approval needed" result.
pub(crate) const APPROVAL: &str = "approval";

/// `view` of the result of a `handoff_send` with `approve` on a web device.
pub(crate) const SEND_APPROVAL: &str = "send_approval";

/// `view` of what `handoff_status` returns.
pub(crate) const STATUS: &str = "status";

/// The lists of a listing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    Waiting,
    Held,
    Sent,
}

/// One line of a listing. Never a body. `list` says which list it stands
/// in: in `sent` the other party is the recipient.
fn item(line: &MessageLine, list: List, now: i64) -> Value {
    let sent = list == List::Sent;
    let mut item = Map::new();
    item.insert("id".to_owned(), json!(line.id.to_string()));
    item.insert(
        // Section 9, `inbox`: the other party as people write it.
        if sent { "to" } else { "from" }.to_owned(),
        json!(line.peer.handle().to_string()),
    );
    item.insert("state".to_owned(), json!(cli::inbox::state(line, sent)));
    item.insert("age".to_owned(), json!(cli::age(line.created, now)));
    item.insert("files".to_owned(), json!(line.files));
    item.insert("bytes".to_owned(), json!(line.bytes));
    item.insert("subject".to_owned(), json!(notice_subject(&line.subject)));
    if let Some(answered) = &line.re {
        item.insert("re".to_owned(), json!(answered.to_string()));
        if let Some(status) = line.status {
            item.insert("status".to_owned(), json!(status.as_str()));
        }
    }
    if let Some(target) = &line.target {
        item.insert("for".to_owned(), json!(target_name(target)));
    }
    // Section 7, "Approved where it was sent": what the daemon's listing
    // says of a waiting message, and nothing else, makes the mark.
    if list == List::Waiting && line.approved_where_sent {
        item.insert("approved".to_owned(), json!(true));
    }
    Value::Object(item)
}

/// The `inbox` view: what waits, what is held and what was sent. Never a
/// body.
pub(crate) fn inbox(view: &InboxView, now: i64) -> Value {
    let items = |lines: &[MessageLine], list: List| -> Vec<Value> {
        lines.iter().map(|line| item(line, list, now)).collect()
    };
    let connections: Vec<Value> = view
        .connections
        .iter()
        .map(|connection| {
            json!({
                "id": connection.id.to_string(),
                "address": connection.address.to_string(),
                "age": cli::age(connection.at, now),
            })
        })
        .collect();
    json!({
        VIEW: INBOX,
        "waiting": items(&view.waiting, List::Waiting),
        "held": items(&view.held, List::Held),
        "sent": items(&view.sent, List::Sent),
        "connections": connections,
    })
}

/// A target or a recipient as a call named it, made safe to show. `None`
/// for one that names nothing.
pub(crate) fn named(text: Option<&str>) -> Option<String> {
    text.map(target_name).filter(|name| !name.is_empty())
}

/// The `sent` view. `to` is whom the message went to, when that is known,
/// and `target` what the call named it for.
pub(crate) fn sent(outcome: &SendOutcome, to: Option<&str>, target: Option<&str>) -> Value {
    let mut view = Map::new();
    view.insert(VIEW.to_owned(), json!(SENT));
    view.insert("id".to_owned(), json!(outcome.id.to_string()));
    if let Some(to) = to {
        view.insert("to".to_owned(), json!(to));
    }
    let state = match outcome.state {
        SendState::Sent => "sent",
        SendState::Queued => "queued",
    };
    view.insert("state".to_owned(), json!(state));
    if let Some(target) = target {
        view.insert("for".to_owned(), json!(target));
    }
    Value::Object(view)
}

/// The `accepted` view, of a message the daemon gave out after an approval.
/// `cut` says whether the text holds less than all of the body.
///
/// It takes nothing from the message's body. The body reaches a client in
/// the framed text alone (section 10, "Framing accepted content").
pub(crate) fn accepted(message: &Accepted, cut: bool) -> Value {
    let mut view = Map::new();
    view.insert(VIEW.to_owned(), json!(ACCEPTED));
    view.insert("id".to_owned(), json!(message.id.to_string()));
    view.insert("from".to_owned(), json!(message.from.to_string()));
    view.insert("files".to_owned(), json!(message.files.len()));
    if message.own_account {
        view.insert("own_account".to_owned(), json!(true));
    }
    if cut {
        view.insert("cut".to_owned(), json!(true));
    }
    Value::Object(view)
}

/// The `approval` view of the stdio front: the id, and nothing else of the
/// message (section 10, Accept gate: "holds nothing of the message but its
/// id").
pub(crate) fn approval(id: &MessageId) -> Value {
    json!({ VIEW: APPROVAL, "id": id.to_string() })
}

/// The `approval` view of a web device: the id, the address of the approval
/// page, and what a notice may hold before acceptance. Never a body.
pub(crate) fn approval_on_the_web(approval: &Approval, page: &str) -> Value {
    json!({
        VIEW: APPROVAL,
        "id": approval.id.to_string(),
        "url": page,
        "from": approval.from.to_string(),
        "subject": notice_subject(&approval.subject),
        "files": approval.files,
        "bytes": approval.bytes,
    })
}

/// The `send_approval` view of a web device: the id the device made for the
/// kept message, the address of the page, and what the question of section
/// 7 is built from, as the daemon described it from the account's verified
/// device list. Never a body.
pub(crate) fn send_approval(id: &MessageId, page: &str, described: &SendApproval) -> Value {
    let mut view = Map::new();
    view.insert(VIEW.to_owned(), json!(SEND_APPROVAL));
    view.insert("id".to_owned(), json!(id.to_string()));
    view.insert("url".to_owned(), json!(page));
    view.insert(
        "device".to_owned(),
        json!({
            "id": described.device.to_string(),
            "name": target_name(&described.device_name),
        }),
    );
    if let Some(label) = &described.session {
        view.insert("session".to_owned(), json!(target_name(label)));
    }
    view.insert(
        "subject".to_owned(),
        json!(notice_subject(&described.subject)),
    );
    Value::Object(view)
}

/// The `status` view: the address, the account's devices and its live
/// sessions.
pub(crate) fn status(status: &StatusInfo) -> Value {
    let devices: Vec<Value> = status
        .devices
        .iter()
        .map(|device| {
            json!({
                "id": device.id.to_string(),
                "name": cli::plain(&device.name),
                "address": cli::status::device_address(device, status.address.handle()),
                "this_device": device.this_device,
            })
        })
        .collect();
    let sessions = status.sessions.as_ref().map(|sessions| {
        sessions
            .iter()
            .map(|session| {
                let mut map = Map::new();
                map.insert(
                    "address".to_owned(),
                    Value::String(cli::status::session_address(
                        session,
                        status.address.handle(),
                    )),
                );
                map.insert(
                    "client".to_owned(),
                    Value::String(cli::plain(&session.client)),
                );
                map.insert(
                    "device".to_owned(),
                    Value::String(session.device.to_string()),
                );
                map.insert("since".to_owned(), Value::String(session.since.to_string()));
                if let Some(activity) = session.activity {
                    map.insert(
                        "activity".to_owned(),
                        Value::String(activity.as_str().to_owned()),
                    );
                }
                if let Some(summary) = named(session.summary.as_deref()) {
                    map.insert("summary".to_owned(), Value::String(summary));
                }
                Value::Object(map)
            })
            .collect::<Vec<Value>>()
    });
    json!({
        VIEW: STATUS,
        // Section 10, Cards: the account as people write it.
        "address": status.address.handle().to_string(),
        "devices": devices,
        "sessions": sessions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::{DeviceInfo, LineState};
    use handoff_core::api::{MessageState, SessionInfo};
    use handoff_core::header::Status;
    use handoff_core::ids::{Address, DeviceId, Handle, SessionId};
    use handoff_core::time::Timestamp;
    use std::path::PathBuf;

    const NOW: i64 = 1_800_000_000;
    const ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";
    const OTHER: &str = "msg_01JDK6Z8Q4T7W9X2R6M3N0B1CV";

    fn id(text: &str) -> MessageId {
        MessageId::parse(text).unwrap()
    }

    fn line(subject: &str) -> MessageLine {
        MessageLine {
            id: id(ID),
            thread: id(ID),
            re: None,
            status: None,
            peer: Address::parse("elena@hub.example").unwrap(),
            subject: subject.to_owned(),
            state: LineState::Hub(MessageState::Waiting),
            created: Timestamp::from_unix(NOW - 185).unwrap(),
            files: 1,
            bytes: 2_048,
            delivered: false,
            held_here: false,
            accepted: false,
            target: None,
            approved_where_sent: false,
        }
    }

    /// The members of an object, in the order of their names.
    fn members(value: &Value) -> Vec<&str> {
        let mut names: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        names
    }

    /// Section 10, Cards: "`inbox` (`waiting`, `held` and `sent`, each a
    /// list)", with the same facts as the text.
    #[test]
    fn the_inbox_view_is_three_lists_of_the_lines_of_the_text() {
        let mut reply = line("Done");
        reply.id = id(OTHER);
        reply.re = Some(id(ID));
        reply.status = Some(Status::Done);
        reply.delivered = true;
        reply.files = 0;
        reply.bytes = 0;
        let mut targeted = line("For one device");
        targeted.target = Some("build  server".to_owned());
        let view = InboxView {
            waiting: vec![line("Point api at the new load balancer")],
            held: vec![targeted],
            sent: vec![reply],
            connections: Vec::new(),
        };
        assert_eq!(
            inbox(&view, NOW),
            json!({
                "view": "inbox",
                "waiting": [{
                    "id": ID, "from": "elena", "state": "waiting", "age": "3m",
                    "files": 1, "bytes": 2048,
                    "subject": "Point api at the new load balancer"
                }],
                "held": [{
                    "id": ID, "from": "elena", "state": "waiting", "age": "3m",
                    "files": 1, "bytes": 2048, "subject": "For one device",
                    "for": "build server"
                }],
                "sent": [{
                    "id": OTHER, "to": "elena", "state": "waiting, delivered",
                    "age": "3m", "files": 0, "bytes": 0, "subject": "Done",
                    "re": ID, "status": "done"
                }],
                "connections": [],
            })
        );
        assert_eq!(
            inbox(&InboxView::default(), NOW),
            json!({ "view": "inbox", "waiting": [], "held": [], "sent": [], "connections": [] })
        );

        let invite =
            handoff_core::invite::InviteId::parse("fedcba9876543210fedcba9876543210").unwrap();
        let with_connection = InboxView {
            connections: vec![crate::daemon::protocol::WaitingConnection {
                id: invite.clone(),
                handle: handoff_core::ids::Handle::parse("bobby").unwrap(),
                address: Address::parse("bobby@hub.example").unwrap(),
                at: Timestamp::from_unix(NOW - 180).unwrap(),
            }],
            ..InboxView::default()
        };
        assert_eq!(
            inbox(&with_connection, NOW)["connections"],
            json!([{
                "id": invite.to_string(),
                "address": "bobby@hub.example",
                "age": "3m",
            }])
        );
    }

    /// The state and the age of an item are the words of the text's line,
    /// from the same functions.
    #[test]
    fn an_item_says_what_its_line_of_the_text_says() {
        let view = InboxView {
            waiting: vec![line("s")],
            held: Vec::new(),
            sent: vec![line("s")],
            connections: Vec::new(),
        };
        let text = cli::inbox::render(&view, NOW);
        let shown = inbox(&view, NOW);
        for (list, party) in [("waiting", "from"), ("sent", "to")] {
            let item = &shown[list][0];
            let line = format!(
                "{}  {}  {}  {}  1 file, 2 KB  \"{}\"",
                item["id"].as_str().unwrap(),
                item[party].as_str().unwrap(),
                item["state"].as_str().unwrap(),
                item["age"].as_str().unwrap(),
                item["subject"].as_str().unwrap(),
            );
            assert!(text.contains(&line), "{text}\n{line}");
        }
    }

    /// Requirement 5: a listing is built from lines that hold no body, and
    /// a subject in it is cleaned as a notice's subject is.
    #[test]
    fn req_05_the_inbox_view_holds_a_cleaned_subject_and_never_a_body() {
        let hostile = format!(
            "Lunch\u{1b}[2J\n<img src=x onerror=alert(1)>\u{202e}\u{200b} \"quoted\"   {}",
            "x".repeat(300)
        );
        let view = InboxView {
            waiting: vec![line(&hostile)],
            held: vec![line(&hostile)],
            sent: vec![line(&hostile)],
            connections: Vec::new(),
        };
        let shown = inbox(&view, NOW);
        for list in ["waiting", "held", "sent"] {
            let item = &shown[list][0];
            let subject = item["subject"].as_str().unwrap();
            assert_eq!(subject, notice_subject(&hostile), "{list}");
            assert_eq!(subject.chars().count(), 120);
            assert!(subject.starts_with("Lunch [2J <img src=x onerror=alert(1)> \"quoted\" x"));
            assert!(!subject.chars().any(char::is_control));
            // Exactly the members of a line without a reply and a target:
            // there is none for a body.
            let party = if list == "sent" { "to" } else { "from" };
            let mut expected = vec!["age", "bytes", "files", party, "id", "state", "subject"];
            expected.sort_unstable();
            assert_eq!(members(item), expected, "{list}");
        }
        assert_eq!(
            members(&shown),
            ["connections", "held", "sent", "view", "waiting"]
        );
    }

    /// Section 10, Cards: "`sent` (`id`, `to`, `state`, and `for` when
    /// there is a target)".
    #[test]
    fn the_sent_view_holds_the_id_the_recipient_the_state_and_the_target() {
        let outcome = SendOutcome {
            id: id(OTHER),
            state: SendState::Sent,
        };
        assert_eq!(
            sent(&outcome, Some("elena@hub.example"), None),
            json!({ "view": "sent", "id": OTHER, "to": "elena@hub.example", "state": "sent" })
        );
        let queued = SendOutcome {
            id: id(OTHER),
            state: SendState::Queued,
        };
        assert_eq!(
            sent(
                &queued,
                Some("finley@hub.example"),
                Some("build server/api")
            ),
            json!({
                "view": "sent", "id": OTHER, "to": "finley@hub.example", "state": "queued",
                "for": "build server/api"
            })
        );
        // A reply whose recipient the device's listing did not say.
        assert_eq!(
            sent(&outcome, None, None),
            json!({ "view": "sent", "id": OTHER, "state": "sent" })
        );
    }

    #[test]
    fn what_a_call_named_is_cleaned_before_it_is_shown() {
        assert_eq!(named(None), None);
        assert_eq!(named(Some("")), None);
        assert_eq!(named(Some(" \u{200b}\n")), None);
        assert_eq!(named(Some("elena")).as_deref(), Some("elena"));
        assert_eq!(
            named(Some(" build\u{1b}[2J \n server\u{202e} ")).as_deref(),
            Some("build [2J server")
        );
    }

    fn message(body: &str) -> Accepted {
        let folder = PathBuf::from("/home/me/.handoff/inbox").join(ID);
        Accepted {
            id: id(ID),
            thread: id(ID),
            from: Address::parse("elena@hub.example").unwrap(),
            own_account: false,
            body: body.to_owned(),
            message_file: folder.join("message.md"),
            files: vec![
                folder.join("files").join("records.csv"),
                folder.join("files").join("only-a-name-holds-this.txt"),
            ],
            state: MessageState::Claimed,
        }
    }

    /// Section 10, Cards: the `accepted` view holds the id, the sender and
    /// how many files, and `own_account` and `cut` when they are true. The
    /// files are a number: "never a file" (section 10, "Framing accepted
    /// content"). Requirement 5: it never holds the body, which reaches a
    /// client in the framed text alone.
    #[test]
    fn req_05_the_accepted_view_never_holds_the_body() {
        let accepted_message = message("Point api at the new LB.\nonly-the-body-holds-this\n");
        let view = accepted(&accepted_message, false);
        assert_eq!(
            view,
            json!({ "view": "accepted", "id": ID, "from": "elena@hub.example", "files": 2 })
        );
        // Nothing of the body, no file's name and no path of this machine.
        let written = view.to_string();
        for absent in [
            "body",
            "Point api",
            "only-the-body-holds-this",
            "records.csv",
            "only-a-name-holds-this",
            "/home/me",
            "message.md",
        ] {
            assert!(!written.contains(absent), "{written}");
        }

        let mut own = message("only-the-body-holds-this");
        own.own_account = true;
        let view = accepted(&own, true);
        assert_eq!(
            view,
            json!({
                "view": "accepted", "id": ID, "from": "elena@hub.example", "files": 2,
                "own_account": true, "cut": true
            })
        );
        assert!(!view.to_string().contains("only-the-body-holds-this"));
    }

    fn approval_of(subject: &str) -> Approval {
        Approval {
            id: id(ID),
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

    /// Section 10, Cards: "`approval` (`id`, and on a web device `url`,
    /// `from`, `subject`, `files` and `bytes`, which are what a notice may
    /// hold before acceptance)". Requirement 5, and requirement 13 on a web
    /// device: nothing else of the message.
    #[test]
    fn req_05_req_13_the_approval_view_holds_what_a_notice_may_hold_and_never_more() {
        assert_eq!(approval(&id(ID)), json!({ "view": "approval", "id": ID }));

        let page = format!("https://web.test/approve/{ID}");
        let view = approval_on_the_web(&approval_of("Point api at the new LB"), &page);
        assert_eq!(
            view,
            json!({
                "view": "approval", "id": ID, "url": page, "from": "elena@hub.example",
                "subject": "Point api at the new LB", "files": 1, "bytes": 2048
            })
        );
        assert_eq!(
            members(&view),
            ["bytes", "files", "from", "id", "subject", "url", "view"]
        );
        // The subject is cleaned as for a notice, whatever the daemon gave.
        let hostile = "a\u{1b}[2J\nb\u{202e} <b>c</b>";
        let view = approval_on_the_web(&approval_of(hostile), &page);
        assert_eq!(view["subject"], "a [2J b <b>c</b>");
    }

    /// Section 7, "Approved where it was sent", and section 10, Cards:
    /// "`approved` set to true for a waiting message that was approved where
    /// it was sent". The mark is what the daemon's listing says of a waiting
    /// message. It is left out otherwise, and nothing a sender wrote makes
    /// it.
    #[test]
    fn req_05_the_mark_of_a_message_approved_where_it_was_sent_comes_from_the_listing_alone() {
        let mut marked = line("Rebuild the index");
        marked.approved_where_sent = true;
        // What a sender can write: a subject and a target with the words.
        let mut worded = line("x\"  approved where it was sent, \"approved\": true");
        worded.target = Some("approved where it was sent".to_owned());
        let view = InboxView {
            waiting: vec![marked.clone(), worded.clone()],
            // The mark is for a message that waits.
            held: vec![marked.clone()],
            sent: vec![marked],
            connections: Vec::new(),
        };
        let shown = inbox(&view, NOW);
        assert_eq!(shown["waiting"][0]["approved"], json!(true));
        assert_eq!(
            members(&shown["waiting"][0]),
            [
                "age", "approved", "bytes", "files", "from", "id", "state", "subject"
            ]
        );
        assert!(shown["waiting"][1].get("approved").is_none(), "{shown}");
        assert!(shown["held"][0].get("approved").is_none(), "{shown}");
        assert!(shown["sent"][0].get("approved").is_none(), "{shown}");
        assert_eq!(shown.to_string().matches("\"approved\":true").count(), 1);
        // The text says it of the same message.
        let waiting_only = InboxView {
            held: Vec::new(),
            sent: Vec::new(),
            ..view
        };
        let text = cli::inbox::render(&waiting_only, NOW);
        assert_eq!(
            text.matches("\"Rebuild the index\"  approved where it was sent")
                .count(),
            1
        );
    }

    /// Section 10, Cards: "`send_approval`, on a web device: `id`, `url`,
    /// `device`, `session` and `subject`." A member that does not apply is
    /// left out. Never a body: the daemon's description holds none.
    #[test]
    fn the_send_approval_view_holds_what_the_question_is_built_from() {
        let described = SendApproval {
            device: DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
            device_name: "build\u{1b}[2J \n server".to_owned(),
            session: Some("build server/a\"pi\u{202e}".to_owned()),
            subject: "Run the <b>nightly</b> \"import\"\n".to_owned(),
        };
        let page = format!("https://web.test/send/{OTHER}");
        let view = send_approval(&id(OTHER), &page, &described);
        assert_eq!(
            view,
            json!({
                "view": "send_approval", "id": OTHER, "url": page,
                "device": { "id": "dev_a1b2c3d4e5f6", "name": "build [2J server" },
                "session": "build server/a\"pi",
                "subject": "Run the <b>nightly</b> \"import\"",
            })
        );
        assert_eq!(
            members(&view),
            ["device", "id", "session", "subject", "url", "view"]
        );

        let unnamed = SendApproval {
            session: None,
            ..described
        };
        let view = send_approval(&id(OTHER), &page, &unnamed);
        assert_eq!(members(&view), ["device", "id", "subject", "url", "view"]);
    }

    /// Section 10, Cards: "`status` (`address`, `devices`, `sessions`)".
    #[test]
    fn the_status_view_holds_the_address_the_devices_and_the_sessions() {
        let device = |id: &str, name: &str, this_device: bool| DeviceInfo {
            id: DeviceId::parse(id).unwrap(),
            name: name.to_owned(),
            added_at: Timestamp::parse("2026-11-23T09:00:00Z").unwrap(),
            this_device,
        };
        let mut info = StatusInfo {
            address: Address::parse("finley@hub.example").unwrap(),
            hub: "https://hub.example".to_owned(),
            device: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            device_name: "macbook".to_owned(),
            connected: true,
            reachable: true,
            removed: false,
            contacts: vec![Handle::parse("elena").unwrap()],
            devices: vec![
                device("dev_7k2m9q4x1c8p", "macbook", true),
                device("dev_a1b2c3d4e5f6", "build\u{1b}[2J \n server", false),
            ],
            sessions: Some(vec![SessionInfo {
                id: SessionId::parse("ses_7k2m9q4x1c8p").unwrap(),
                device: DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
                label: "server.api".to_owned(),
                client: "codex\n".to_owned(),
                named: handoff_core::ids::NamedSessionId::parse("sid_7k2m9q4x1c8p").unwrap(),
                since: Timestamp::parse("2026-11-23T10:00:00Z").unwrap(),
                activity: Some(handoff_core::api::SessionActivity::Working),
                summary: Some(" reviewing\u{1b}[2J PR ".to_owned()),
            }]),
            waiting: 2,
            held: 1,
            queued: 0,
        };
        let view = status(&info);
        assert_eq!(
            view,
            json!({
                "view": "status",
                "address": "finley",
                "devices": [
                    {
                        "id": "dev_7k2m9q4x1c8p", "name": "macbook", "address": "macbook@finley",
                        "this_device": true
                    },
                    {
                        "id": "dev_a1b2c3d4e5f6", "name": "build [2J server",
                        "address": "build-2j-server@finley", "this_device": false
                    }
                ],
                "sessions": [{
                    "address": "server.api@finley", "client": "codex", "device": "dev_a1b2c3d4e5f6",
                    "since": "2026-11-23T10:00:00Z", "activity": "working", "summary": "reviewing [2J PR"
                }],
            })
        );
        assert_eq!(members(&view), ["address", "devices", "sessions", "view"]);

        // What is not known is said: no list of devices, and a hub that
        // could not be asked.
        info.devices.clear();
        info.sessions = None;
        assert_eq!(
            status(&info),
            json!({
                "view": "status", "address": "finley", "devices": [],
                "sessions": null
            })
        );
        info.sessions = Some(Vec::new());
        assert_eq!(status(&info)["sessions"], json!([]));
    }
}
