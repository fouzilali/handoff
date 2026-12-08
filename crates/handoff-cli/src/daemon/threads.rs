//! Threads as shown (section 7).
//!
//! A message's `thread` and `re` are what its sender wrote. A device shows
//! them only when it knows the messages they name as ones between the same
//! two accounts: one it sent to or received from that account, or, for the
//! own account, one of the account's own. Otherwise the message is shown as
//! one that starts a conversation of its own: its thread is its own id, and
//! it answers no message. So a sender cannot put a message into a
//! conversation with someone else.
//!
//! This is about what is shown: the framed layout's first line (section
//! 10), what `handoff_inbox` and `handoff inbox` say a reply answers. Nothing
//! that is signed or stored changes, and a reply still carries the `thread`
//! of the message it answers.

use std::collections::BTreeSet;
use std::fs;

use handoff_core::api::MessageState;
use handoff_core::header::parse_message;
use handoff_core::ids::{DeviceId, MessageId};

use crate::daemon::ipc::Role;
use crate::daemon::protocol::{
    ErrorCode, IpcError, LineState, ThreadBodySource, ThreadContent, ThreadEntry, ThreadView,
    WaitNotice,
};
use crate::daemon::receive::{blocking, ipc_store};
use crate::daemon::{Shared, accept, lists, send, targets};
use crate::framing::{Notice, marked_notice_line, notice_subject};
use crate::paths::Home;
use crate::store::{Direction, Message, Phase, StoreError, Tx};

/// A message's thread and the message it answers, as the device shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    /// The thread shown: the message's own, or its own id.
    pub(crate) thread: MessageId,
    /// The message it is shown to answer, if any.
    pub(crate) re: Option<MessageId>,
}

impl Shown {
    /// A message shown as one that starts a conversation of its own.
    fn on_its_own(message: &Message) -> Self {
        Self {
            thread: message.id.clone(),
            re: None,
        }
    }
}

/// True when `named` is a message this device knows as one between the
/// same two accounts as `message`: sent to or received from the same other
/// account, or, for a message of the own account to itself, another one of
/// those. A message the device dropped on receipt is none it knows.
pub(crate) fn between_the_same_accounts(message: &Message, named: &Message) -> bool {
    named.phase != Phase::Rejected
        && named.peer == message.peer
        && (named.direction == Direction::Own) == (message.direction == Direction::Own)
}

/// The thread and the answered message of `message`, as section 7, "Threads
/// as shown", lets the device show them: as written when every message they
/// name is one this device knows between the same two accounts, and else as
/// a conversation of its own.
pub(crate) async fn shown(tx: &mut Tx, message: &Message) -> Result<Shown, StoreError> {
    let named = (message.thread != message.id)
        .then_some(&message.thread)
        .into_iter()
        .chain(message.re.as_ref());
    for id in named {
        if *id == message.id {
            return Ok(Shown::on_its_own(message));
        }
        match tx.message(id).await? {
            Some(known) if between_the_same_accounts(message, &known) => {}
            _ => return Ok(Shown::on_its_own(message)),
        }
    }
    Ok(Shown {
        thread: message.thread.clone(),
        re: message.re.clone(),
    })
}

/// Checks whether `message` may be shown to `role` in thread / wait views.
pub(crate) fn visible_to_role(
    message: &Message,
    this_device: &DeviceId,
    role: &Role,
    session_named: Option<&str>,
    own_list: Option<&handoff_core::devicelist::DeviceList>,
) -> bool {
    let Some(session) = role.session() else {
        return true;
    };
    if message.sent_by_session.as_ref() == Some(session) || !message.direction.is_incoming() {
        return true;
    }
    targets::refusal_for_session(message, this_device, session_named, own_list).is_none()
}

/// True when `role` may be shown the body of the accepted copy of `message`
/// in `inbox/` (section 10, "Reading already-approved messages and
/// threads").
///
/// The terminal and a session on the stdio front are shown it. A chat of the
/// web device is shown it only when the device's own record of an approval
/// that requirement 13 names stands for the message, which is
/// `device_accepted_last` ([`accept::device_accepted_last`]), or, for a
/// message of the own account, while local `trust own-account` is on. So a
/// message that only a session on the stdio front of that machine accepted,
/// or took over, is a notice to a chat.
fn shows_inbox_copy(
    role: &Role,
    message: &Message,
    device_accepted_last: bool,
    trust_own_account: bool,
) -> bool {
    match role {
        Role::Cli | Role::Session(_) => true,
        Role::Web(_) => {
            device_accepted_last || (message.direction == Direction::Own && trust_own_account)
        }
    }
}

/// True when `role` may be shown the body of the copy of `message` in
/// `outbox/` (section 10, "Reading already-approved messages and threads").
///
/// What this account sent to another account is shown. What it sent to
/// itself is a message that other sessions are to accept (section 7, "Own
/// sessions"), so its copy is shown only to the session that sent it, or
/// while local `trust own-account` is on. Everyone else, the terminal too,
/// is shown that message only once it is accepted on this device, from its
/// copy in `inbox/`.
fn shows_outbox_copy(role: &Role, message: &Message, trust_own_account: bool) -> bool {
    match message.direction {
        Direction::Sent => true,
        Direction::Own => {
            trust_own_account
                || role
                    .session()
                    .is_some_and(|session| message.sent_by_session.as_ref() == Some(session))
        }
        Direction::Incoming => false,
    }
}

/// Computes the [`LineState`] of `message` given an optional outbox entry.
pub(crate) fn line_state_of(
    message: &Message,
    outbox: Option<&crate::store::OutboxEntry>,
    now: handoff_core::time::Timestamp,
) -> LineState {
    match send::progress_of(outbox) {
        send::Progress::Queued => LineState::Queued,
        send::Progress::Unsent { .. } => LineState::Unsent,
        send::Progress::OnHub => {
            let hub = if !message.hub_state.is_final() && message.expires_at <= now {
                MessageState::Expired
            } else {
                message.hub_state
            };
            LineState::Hub(hub)
        }
    }
}

/// Builds a metadata-only [`WaitNotice`] for `message` (never a body).
pub(crate) fn wait_notice_of(
    own_address: &handoff_core::ids::Address,
    message: &Message,
    shown_thread: &Shown,
    outbox: Option<&crate::store::OutboxEntry>,
    approved_where_sent: bool,
    now: handoff_core::time::Timestamp,
) -> WaitNotice {
    let from = match message.direction {
        Direction::Sent | Direction::Own => own_address.clone(),
        Direction::Incoming => message.peer.clone(),
    };
    let bytes = message
        .attachment_sizes
        .iter()
        .fold(0u64, |acc, s| acc.saturating_add(*s));
    let subject = notice_subject(&message.subject);
    let line = marked_notice_line(
        &Notice {
            id: &message.id,
            from: &from,
            subject: &subject,
            files: message.attachment_sizes.len(),
            bytes,
        },
        approved_where_sent,
    );
    WaitNotice {
        id: message.id.clone(),
        thread: shown_thread.thread.clone(),
        re: shown_thread.re.clone(),
        status: message.status,
        from,
        subject,
        state: line_state_of(message, outbox, now),
        created: message.created_at,
        files: message.attachment_sizes.len(),
        bytes,
        approved_where_sent,
        line,
    }
}

/// Loads the chronological thread containing `id` (`Call::Thread`), using
/// verified local `outbox/` and SHA-256-verified accepted `inbox/` copies, and
/// keeping all unaccepted messages metadata-only (section 9, section 10).
///
/// A body is read only for an asker that may be shown it
/// ([`shows_inbox_copy`], [`shows_outbox_copy`]). Every other entry is
/// metadata only: it has no content, and so no path of a file.
pub(crate) async fn load(
    shared: &Shared,
    role: &Role,
    id: &MessageId,
) -> Result<ThreadView, IpcError> {
    let core = &shared.core;
    let session_named = role
        .session()
        .and_then(|s| shared.sessions.named(s))
        .map(|n| n.to_string());
    let own_list = lists::stored(core, core.handle())
        .await
        .ok()
        .flatten()
        .map(|v| v.list().clone());

    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    let Some(seed) = tx.message(id).await.map_err(ipc_store)? else {
        return Err(IpcError::new(
            ErrorCode::NotFound,
            "there is no such message or thread on this device",
        ));
    };
    if seed.phase == Phase::Rejected {
        return Err(IpcError::new(
            ErrorCode::NotFound,
            "there is no such message or thread on this device",
        ));
    }
    if let Some(session) = role.session()
        && seed.direction.is_incoming()
        && seed.sent_by_session.as_ref() != Some(session)
        && let Some(refusal) = targets::refusal_for_session(
            &seed,
            core.device_id(),
            session_named.as_deref(),
            own_list.as_ref(),
        )
    {
        return Err(refusal);
    }

    let seed_shown = shown(&mut tx, &seed).await.map_err(ipc_store)?;
    let thread_id = seed_shown.thread.clone();
    let mut candidates = tx.messages_in_thread(&thread_id).await.map_err(ipc_store)?;
    if !candidates.iter().any(|m| m.id == seed.id) {
        candidates.push(seed.clone());
    }

    let mut kept = Vec::new();
    let mut seen = BTreeSet::new();
    for m in candidates {
        if !seen.insert(m.id.clone()) || m.phase == Phase::Rejected {
            continue;
        }
        if !between_the_same_accounts(&seed, &m) {
            continue;
        }
        let s = shown(&mut tx, &m).await.map_err(ipc_store)?;
        if s.thread != thread_id {
            continue;
        }
        if !visible_to_role(
            &m,
            core.device_id(),
            role,
            session_named.as_deref(),
            own_list.as_ref(),
        ) {
            continue;
        }
        kept.push((m, s));
    }
    kept.sort_by(|(a, _), (b, _)| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });

    let just_messages: Vec<Message> = kept.iter().map(|(m, _)| m.clone()).collect();
    let approved_where_sent =
        accept::approved_where_sent_among(&mut tx, &just_messages, core.device_id())
            .await
            .map_err(ipc_store)?;
    let now_ts = shared.now();
    let trust_own_account = core.trust_own_account();

    struct RawEntry {
        message: Message,
        shown: Shown,
        state: LineState,
        approved: bool,
        inbox_copy: Option<crate::store::InboxCopy>,
        /// [`accept::device_accepted_last`] for the message.
        device_accepted_last: bool,
    }

    let mut raw_entries = Vec::with_capacity(kept.len());
    for (m, s) in kept {
        let outbox = tx.outbox_entry(&m.id).await.map_err(ipc_store)?;
        let state = line_state_of(&m, outbox.as_ref(), now_ts);
        let approved =
            state == LineState::Hub(MessageState::Waiting) && approved_where_sent.contains(&m.id);
        let inbox_copy = tx.inbox_copy(&m.id).await.map_err(ipc_store)?;
        let marked = accept::marked_at_terminal(&mut tx, &m.id)
            .await
            .map_err(ipc_store)?;
        let device_accepted_last = accept::device_accepted_last(&m, marked);
        raw_entries.push(RawEntry {
            message: m,
            shown: s,
            state,
            approved,
            inbox_copy,
            device_accepted_last,
        });
    }
    drop(tx);

    let home = core.home().clone();
    let this_device = core.device_id().clone();
    let own_address = core.address().clone();
    let role = role.clone();

    let entries = blocking(move || -> Result<Vec<ThreadEntry>, IpcError> {
        let mut entries = Vec::with_capacity(raw_entries.len());
        for raw in raw_entries {
            let m = &raw.message;
            let (from, to, own_account, direction_sent) = match m.direction {
                Direction::Sent => (own_address.clone(), m.peer.clone(), false, true),
                Direction::Incoming => (m.peer.clone(), own_address.clone(), false, false),
                Direction::Own => (
                    own_address.clone(),
                    own_address.clone(),
                    true,
                    m.from_device == this_device,
                ),
            };
            let bytes = m
                .attachment_sizes
                .iter()
                .fold(0u64, |acc, s| acc.saturating_add(*s));

            // Section 10: a body is shown only to an asker that may read
            // it. A copy the asker may not be shown is not read at all.
            let from_inbox = accept::copy_counts(m)
                && shows_inbox_copy(&role, m, raw.device_accepted_last, trust_own_account);
            let from_outbox = shows_outbox_copy(&role, m, trust_own_account);
            let (content, cleaned) = match m.direction {
                Direction::Sent => match read_outbox_saved(&home, &m.id) {
                    Some(c) => (Some(c), false),
                    None => (None, !matches!(raw.state, LineState::Queued)),
                },
                Direction::Incoming => {
                    if from_inbox {
                        read_verified_inbox(&home, &m.id, raw.inbox_copy.as_ref())?
                    } else {
                        (None, false)
                    }
                }
                Direction::Own => {
                    let from_outbox = from_outbox && m.from_device == this_device;
                    if accept::copy_counts(m) {
                        let (inbox_content, inbox_cleaned) = if from_inbox {
                            read_verified_inbox(&home, &m.id, raw.inbox_copy.as_ref())?
                        } else {
                            (None, false)
                        };
                        if inbox_content.is_some() {
                            (inbox_content, false)
                        } else if !inbox_cleaned && from_outbox {
                            (read_outbox_saved(&home, &m.id), false)
                        } else {
                            (None, inbox_cleaned)
                        }
                    } else if from_outbox {
                        match read_outbox_saved(&home, &m.id) {
                            Some(c) => (Some(c), false),
                            None => (None, !matches!(raw.state, LineState::Queued)),
                        }
                    } else {
                        (None, false)
                    }
                }
            };

            entries.push(ThreadEntry {
                id: m.id.clone(),
                re: raw.shown.re,
                status: m.status,
                from,
                to,
                own_account,
                direction_sent,
                created: m.created_at,
                subject: notice_subject(&m.subject),
                state: raw.state,
                files_count: m.attachment_sizes.len(),
                bytes,
                approved_where_sent: raw.approved,
                cleaned,
                content,
            });
        }
        Ok(entries)
    })
    .await
    .map_err(|_| IpcError::new(ErrorCode::Internal, "reading the thread was interrupted"))??;

    Ok(ThreadView {
        id: id.clone(),
        thread: thread_id,
        entries,
    })
}

fn read_verified_inbox(
    home: &Home,
    id: &MessageId,
    recorded: Option<&crate::store::InboxCopy>,
) -> Result<(Option<ThreadContent>, bool), IpcError> {
    let expected = recorded.and_then(|copy| copy.sha256);
    let saved = accept::read_saved_checked(home, id, |found| match &expected {
        Some(expected) if expected == found => Ok(()),
        Some(_) => Err(accept::changed_since_accepted(id)),
        None => Err(accept::never_hashed(id)),
    })?;
    Ok(match saved {
        Some(saved) => (
            Some(ThreadContent {
                body: saved.body,
                message_file: saved.message_file,
                files: saved.files,
                source: ThreadBodySource::Inbox,
            }),
            false,
        ),
        None => (None, recorded.is_some_and(|copy| copy.cleaned)),
    })
}

fn read_outbox_saved(home: &Home, id: &MessageId) -> Option<ThreadContent> {
    let message_file = home.outbox_message_file(id);
    if !fs::symlink_metadata(&message_file).is_ok_and(|m| m.is_file()) {
        return None;
    }
    let bytes = fs::read(&message_file).ok()?;
    let (header, body) = parse_message(&bytes).ok()?;
    if header.id != *id {
        return None;
    }
    let files_dir = home.outbox_files_dir(id);
    let files = header
        .attachments
        .iter()
        .filter_map(|attachment| accept::file_path_in(&files_dir, &attachment.name))
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|m| m.is_file()))
        .collect();
    Some(ThreadContent {
        body,
        message_file,
        files,
        source: ThreadBodySource::Outbox,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Holder;
    use crate::store::testing::*;
    use handoff_core::ids::SessionId;

    fn session(n: usize) -> SessionId {
        SessionId::parse(&format!("ses_{n:012}")).unwrap()
    }

    /// Section 10, "Reading already-approved messages and threads": "The
    /// `outbox/` copy of a message to the own account is shown only to the
    /// session that sent it, or while local `trust own-account` is `on`."
    #[test]
    fn req_05_the_copy_of_an_own_account_message_in_the_outbox_is_for_the_session_that_sent_it() {
        let me = Party::new("alice");
        let bob = Party::new("bobby");
        let at = "2026-11-23T10:15:00Z";
        let (sender, other) = (session(1), session(2));
        let mut own = message(&me, &me, Direction::Own, 1, at);
        own.sent_by_session = Some(sender.clone());
        let mut from_the_terminal = message(&me, &me, Direction::Own, 2, at);
        from_the_terminal.sent_by_session = None;
        let mut to_bob = message(&me, &bob, Direction::Sent, 3, at);
        to_bob.sent_by_session = Some(sender.clone());

        let askers = [
            Role::Cli,
            Role::Session(sender.clone()),
            Role::Session(other.clone()),
            Role::Web(sender.clone()),
            Role::Web(other.clone()),
        ];
        for role in &askers {
            let sent_it = role.session() == Some(&sender);
            // Trust off: the session that sent it, a chat too, and nobody
            // else. Whatever became of the message makes no difference.
            for phase in [Phase::Pending, Phase::Accepted, Phase::Closed] {
                let mut own = own.clone();
                own.phase = phase;
                assert_eq!(shows_outbox_copy(role, &own, false), sent_it, "{role:?}");
            }
            // What the terminal sent has no session that sent it: nobody is
            // shown it from the outbox, the terminal neither.
            assert!(
                !shows_outbox_copy(role, &from_the_terminal, false),
                "{role:?}"
            );
            // Trust on: everyone the entry is listed for.
            assert!(shows_outbox_copy(role, &own, true), "{role:?}");
            assert!(
                shows_outbox_copy(role, &from_the_terminal, true),
                "{role:?}"
            );
            // What went to another account is shown, as before.
            assert!(shows_outbox_copy(role, &to_bob, false), "{role:?}");
            // A message from another account has no copy in the outbox.
            let from_bob = message(&bob, &me, Direction::Incoming, 4, at);
            assert!(!shows_outbox_copy(role, &from_bob, true), "{role:?}");
        }
    }

    /// Section 10, the same place, and section 11, requirement 13: "To a
    /// chat on a web device it is shown only when the device's own record of
    /// an approval that requirement 13 names stands for that message [...],
    /// or, for a message of the own account, while local `trust own-account`
    /// is `on`."
    #[test]
    fn req_13_an_accepted_copy_is_for_a_chat_only_on_the_devices_own_record_of_an_approval() {
        let me = Party::new("alice");
        let bob = Party::new("bobby");
        let at = "2026-11-23T10:15:00Z";
        let chat = Role::Web(session(1));
        let from_bob = message(&bob, &me, Direction::Incoming, 1, at);
        let own = message(&me, &me, Direction::Own, 2, at);

        // The terminal and a session on the stdio front are shown what is
        // accepted on the device, whoever accepted it.
        for role in [Role::Cli, Role::Session(session(2))] {
            for message in [&from_bob, &own] {
                assert!(shows_inbox_copy(&role, message, false, false), "{role:?}");
            }
        }
        // A chat: only with the device's own record.
        assert!(!shows_inbox_copy(&chat, &from_bob, false, false));
        assert!(shows_inbox_copy(&chat, &from_bob, true, false));
        // Trust is about the own account, and never opens a message from
        // another account.
        assert!(!shows_inbox_copy(&chat, &from_bob, false, true));
        assert!(!shows_inbox_copy(&chat, &own, false, false));
        assert!(shows_inbox_copy(&chat, &own, false, true));
        assert!(shows_inbox_copy(&chat, &own, true, false));
    }

    /// What `handoff_thread` goes by for a chat: the last accept the device
    /// recorded was its own, and what it saved still counts.
    #[test]
    fn the_devices_own_accept_counts_while_the_device_holds_the_message_or_it_was_closed_then() {
        let me = Party::new("alice");
        let bob = Party::new("bobby");
        let mut held = message(&bob, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        held.phase = Phase::Accepted;
        held.holder = Holder::Device;
        assert!(accept::device_accepted_last(&held, true));
        // Without the mark, the device's hold is no record of an approval:
        // a session that accepted a shared message leaves the device as its
        // holder, and no mark.
        assert!(!accept::device_accepted_last(&held, false));
        // A session holds it: it accepted the message, or took it over.
        let mut taken = held.clone();
        taken.holder = Holder::Session(session(1));
        assert!(!accept::device_accepted_last(&taken, true));
        // Closed while the device's accept stood.
        let mut closed = held.clone();
        closed.phase = Phase::Closed;
        closed.holder = Holder::Nobody;
        assert!(accept::device_accepted_last(&closed, true));
        assert!(!accept::device_accepted_last(&closed, false));
        // Given back: the approval ended with its claim.
        for phase in [Phase::Pending, Phase::Rejected] {
            let mut over = held.clone();
            over.phase = phase;
            over.holder = Holder::Nobody;
            assert!(!accept::device_accepted_last(&over, true), "{phase:?}");
        }
    }

    #[tokio::test]
    async fn a_thread_and_an_answered_message_are_shown_only_between_the_same_two_accounts() {
        let test = TestStore::new().await;
        let (me, bob, carol) = (
            Party::new("alice"),
            Party::new("bobby"),
            Party::new("carol"),
        );
        let mut tx = test.store.begin().await.unwrap();
        let at = "2026-11-23T10:15:00Z";

        // A conversation with Carol, started by her and answered by me.
        let from_carol = message(&carol, &me, Direction::Incoming, 1, at);
        let to_carol = reply_to(&from_carol, &me, &carol, Direction::Sent, 2, None);
        // A conversation with Bob, which I started.
        let to_bob = message(&me, &bob, Direction::Sent, 3, at);
        // One of my own account's, to itself.
        let own = message(&me, &me, Direction::Own, 4, at);
        for stored in [&from_carol, &to_carol, &to_bob, &own] {
            tx.insert_message(stored).await.unwrap();
        }
        let as_written = |message: &Message| Shown {
            thread: message.thread.clone(),
            re: message.re.clone(),
        };

        // A message that starts its own conversation is shown as it is.
        for message in [&from_carol, &to_bob, &own] {
            assert_eq!(shown(&mut tx, message).await.unwrap(), as_written(message));
        }
        // Replies between the same two accounts: in either direction, and
        // for the own account.
        let from_bob = reply_to(&to_bob, &bob, &me, Direction::Incoming, 5, None);
        let carol_again = reply_to(&to_carol, &carol, &me, Direction::Incoming, 6, None);
        let own_again = reply_to(&own, &me, &me, Direction::Own, 7, None);
        for message in [&to_carol, &from_bob, &carol_again, &own_again] {
            assert_eq!(shown(&mut tx, message).await.unwrap(), as_written(message));
            assert!(message.re.is_some());
        }

        // Bob names Carol's conversation, the own account's, or a message
        // this device does not know: shown as a conversation of its own.
        let on_its_own = |message: &Message| Shown {
            thread: message.id.clone(),
            re: None,
        };
        let mut into_carols = reply_to(&from_carol, &bob, &me, Direction::Incoming, 8, None);
        into_carols.peer = bob.address.clone();
        let mut into_own = reply_to(&own, &bob, &me, Direction::Incoming, 9, None);
        into_own.peer = bob.address.clone();
        let unknown = reply_to(
            &message(&bob, &me, Direction::Incoming, 10, at),
            &bob,
            &me,
            Direction::Incoming,
            11,
            None,
        );
        // Carol's thread with one of Bob's messages as `re`, and Bob's
        // thread with one of Carol's.
        let mut mixed = from_bob.clone();
        mixed.id = message_id(12);
        mixed.re = Some(from_carol.id.clone());
        let mut mixed_too = from_bob.clone();
        mixed_too.id = message_id(13);
        mixed_too.thread = from_carol.id.clone();
        // The own account naming a message with Bob.
        let mut own_into_bobs = reply_to(&to_bob, &me, &me, Direction::Own, 14, None);
        own_into_bobs.peer = me.address.clone();
        for message in [
            &into_carols,
            &into_own,
            &unknown,
            &mixed,
            &mixed_too,
            &own_into_bobs,
        ] {
            assert_eq!(
                shown(&mut tx, message).await.unwrap(),
                on_its_own(message),
                "{}",
                message.id
            );
        }

        // A message Bob sent that this device dropped on receipt is none it
        // knows.
        let mut dropped = message(&bob, &me, Direction::Incoming, 15, at);
        dropped.phase = Phase::Rejected;
        tx.insert_message(&dropped).await.unwrap();
        let answers_dropped = reply_to(&dropped, &bob, &me, Direction::Incoming, 16, None);
        assert_eq!(
            shown(&mut tx, &answers_dropped).await.unwrap(),
            on_its_own(&answers_dropped)
        );
        // Nor is a message that names itself as what it answers.
        let mut itself = message(&bob, &me, Direction::Incoming, 17, at);
        itself.re = Some(itself.id.clone());
        assert_eq!(shown(&mut tx, &itself).await.unwrap(), on_its_own(&itself));
    }
}
