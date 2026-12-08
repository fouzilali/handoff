//! The agent sessions connected to this daemon (sections 7 and 9).
//!
//! A session is one MCP server process (section 4). It connects to the
//! daemon, says `hello` with its id, and from then on the daemon reports it
//! to the hub, sends its heartbeat, and pushes notices to it. [`Sessions`]
//! is the list of the sessions that are connected now. It is kept in memory:
//! a session exists only while it runs.
//!
//! The hub's limits apply here already (section 8, Live events), because the
//! hub closes the whole stream on a `hello` it refuses, and that stream is
//! the heartbeat of every other session:
//!
//! - A label is at most 128 characters and a client name at most 64, and
//!   neither holds a control character. `clean` cuts and cleans them
//!   before they are kept or sent.
//! - A stream announces at most 64 sessions, so the 65th is refused here.
//! - A session id is connected once.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use handoff_core::api::SessionActivity;
use handoff_core::ids::{DeviceId, MessageId, NamedSessionId, SessionId};
use tokio::sync::mpsc;

use crate::daemon::protocol::{NoticeKind, Push};
use crate::daemon::targets;
use crate::framing::{Notice, marked_notice_line};
use crate::store::Message;

/// Section 8, Limits: sessions announced on one stream.
pub(crate) const MAX_SESSIONS: usize = 64;
/// Section 8, Live events: the most characters of a label.
pub(crate) const MAX_LABEL_CHARS: usize = 128;
/// Section 8, Live events: the most characters of a client name.
pub(crate) const MAX_CLIENT_CHARS: usize = 64;

/// How many pushes may wait for a session that is slow to read them. A
/// push beyond that is dropped: a notice is a hint, and the session sees
/// what waits whenever it asks for its inbox.
const PUSH_QUEUE: usize = 256;

/// What the hub is told about a session: the `hello` frame of section 8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Announcement {
    /// The session id.
    pub(crate) session: SessionId,
    /// The session's address form without the account,
    /// `<device>.<session>` (section 8, Live events), cleaned.
    pub(crate) label: String,
    /// The agent tool's name, cleaned.
    pub(crate) client: String,
    /// Its named session (section 4, Named sessions).
    pub(crate) named: NamedSessionId,
    /// What the session is currently doing, if set via presence updates.
    pub(crate) activity: Option<SessionActivity>,
    /// Short presence summary (<= 120 chars), if set.
    pub(crate) summary: Option<String>,
}

/// Why a session was not taken into the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegisterError {
    /// A session with this id is connected already.
    AlreadyConnected,
    /// 64 sessions are connected, and a stream announces no more.
    TooMany,
}

struct Entry {
    label: String,
    client: String,
    named: NamedSessionId,
    cwd: PathBuf,
    activity: Option<SessionActivity>,
    summary: Option<String>,
    pushes: mpsc::Sender<Push>,
    /// The waiting messages this session was given a `new` notice of. A
    /// session hears that a message waits from two sides, the list of what
    /// waits when it connects and the announcement when the message
    /// arrives, and one that connects while a message arrives hears it
    /// from both. It is told once for each time the message waits.
    told: BTreeSet<MessageId>,
}

impl Entry {
    /// Gives the session the `new` notice of a message, unless it has it
    /// already. Returns whether it was given. A notice that does not fit
    /// into the queue is dropped, and the session has then not been told.
    fn tell(&mut self, message: &Message, push: &Push) -> bool {
        if self.told.contains(&message.id) || self.pushes.try_send(push.clone()).is_err() {
            return false;
        }
        self.told.insert(message.id.clone());
        true
    }
}

/// The sessions that are connected to this daemon now.
#[derive(Default)]
pub struct Sessions {
    inner: Mutex<BTreeMap<SessionId, Entry>>,
    /// The waiting messages this device recorded as approved where they
    /// were sent, as the store had them when the notices were last brought
    /// up to date (section 7, "Approved where it was sent"). A notice of
    /// such a message says so.
    approved_where_sent: Mutex<BTreeSet<MessageId>>,
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<SessionId, Entry>> {
        // The list holds plain data, so it stays usable after a panic
        // elsewhere.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes which waiting messages the device recorded as approved where
    /// they were sent: `approved` is what the store says now
    /// (`accept::approved_where_sent_among`). The notices that are pushed
    /// from here on say it for these messages, and for no other.
    pub(crate) fn these_are_approved_where_sent(&self, approved: BTreeSet<MessageId>) {
        *self
            .approved_where_sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = approved;
    }

    /// Whether the notice of a message says `approved where it was sent`.
    fn is_approved_where_sent(&self, id: &MessageId) -> bool {
        self.approved_where_sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(id)
    }

    /// Takes a session into the list. Returns what the hub is to be told
    /// about it, and the pushes meant for it, to be written to its
    /// connection.
    ///
    /// The label and the client name are cut and cleaned first.
    pub(crate) fn register(
        &self,
        session: SessionId,
        label: &str,
        client: &str,
        cwd: PathBuf,
        named: NamedSessionId,
    ) -> Result<(Announcement, mpsc::Receiver<Push>), RegisterError> {
        let mut sessions = self.lock();
        if sessions.contains_key(&session) {
            return Err(RegisterError::AlreadyConnected);
        }
        if sessions.len() >= MAX_SESSIONS {
            return Err(RegisterError::TooMany);
        }
        let announcement = Announcement {
            session: session.clone(),
            label: clean(label, MAX_LABEL_CHARS),
            client: clean(client, MAX_CLIENT_CHARS),
            named,
            activity: None,
            summary: None,
        };
        let (pushes, receiver) = mpsc::channel(PUSH_QUEUE);
        sessions.insert(
            session,
            Entry {
                label: announcement.label.clone(),
                client: announcement.client.clone(),
                named: announcement.named.clone(),
                cwd,
                activity: None,
                summary: None,
                pushes,
                told: BTreeSet::new(),
            },
        );
        Ok((announcement, receiver))
    }

    /// Takes a session out of the list. Returns whether it was in it.
    pub(crate) fn remove(&self, session: &SessionId) -> bool {
        self.lock().remove(session).is_some()
    }

    /// What the hub is to be told about every connected session: sent on
    /// each new stream (section 8, Live events).
    pub(crate) fn announcements(&self) -> Vec<Announcement> {
        self.lock()
            .iter()
            .map(|(session, entry)| Announcement {
                session: session.clone(),
                label: entry.label.clone(),
                client: entry.client.clone(),
                named: entry.named.clone(),
                activity: entry.activity,
                summary: entry.summary.clone(),
            })
            .collect()
    }

    /// Updates a connected session's live `activity` and `summary` in memory so
    /// reconnecting hub streams re-announce it accurately.
    pub(crate) fn set_presence(
        &self,
        session: &SessionId,
        activity: Option<SessionActivity>,
        summary: Option<String>,
    ) -> bool {
        let mut sessions = self.lock();
        let Some(entry) = sessions.get_mut(session) else {
            return false;
        };
        entry.activity = activity;
        entry.summary = summary;
        true
    }

    /// True while a session with this id is connected.
    pub fn is_connected(&self, session: &SessionId) -> bool {
        self.lock().contains_key(session)
    }

    /// How many sessions are connected.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// True when no session is connected.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// The working directory a session gave when it connected. The files it
    /// sends must be inside it (section 10, Other rules).
    pub fn working_directory(&self, session: &SessionId) -> Option<PathBuf> {
        self.lock().get(session).map(|entry| entry.cwd.clone())
    }

    /// The label of a connected session, cleaned as the hub was told it.
    pub fn label(&self, session: &SessionId) -> Option<String> {
        self.lock().get(session).map(|entry| entry.label.clone())
    }

    /// The named session of a connected session: what a message names to be
    /// offered to the sessions of that named session and no other (section
    /// 7, Targets), and what a message from it carries as `from_session`
    /// ("A client writes `from_session` whenever a session sends").
    pub fn named(&self, session: &SessionId) -> Option<NamedSessionId> {
        self.lock().get(session).map(|entry| entry.named.clone())
    }

    /// Sends a push to one session. Returns whether it was handed on: false
    /// for a session that is not connected, or one that has 256 pushes
    /// waiting.
    pub(crate) fn push(&self, session: &SessionId, push: Push) -> bool {
        self.lock()
            .get(session)
            .is_some_and(|entry| entry.pushes.try_send(push).is_ok())
    }

    /// Tells the sessions that a message is waiting: a notice of kind `new`
    /// to every connected session that is offered the message, but the one
    /// that sent the message itself (section 7, "Own sessions"), and but
    /// those that were told already that it waits. Returns how many sessions
    /// were told.
    ///
    /// `this_device` is the device the daemon runs on. A message that names
    /// another device is told to no session, and one that names a session
    /// only to the sessions of that named session (section 7, Targets).
    pub(crate) fn announce(&self, message: &Message, this_device: &DeviceId) -> usize {
        self.announce_except(message, this_device, None)
    }

    /// [`Sessions::announce`], but `except` is not told either: the session
    /// that has just given the message back knows that it waits again.
    pub(crate) fn announce_except(
        &self,
        message: &Message,
        this_device: &DeviceId,
        except: Option<&SessionId>,
    ) -> usize {
        if !targets::is_offered_here(message, this_device) {
            return 0;
        }
        let push = notice(
            NoticeKind::New,
            message,
            self.is_approved_where_sent(&message.id),
        );
        let mut told = 0;
        for (session, entry) in self.lock().iter_mut() {
            let not_for = message.sent_by_session.as_ref() == Some(session)
                || except == Some(session)
                || !targets::is_offered_to(message, this_device, entry.named.as_str());
            if !not_for && entry.tell(message, &push) {
                told += 1;
            }
        }
        told
    }

    /// Tells one session, which has just connected, of the messages that
    /// wait (section 7: the sessions "have been notified, or will be when
    /// one starts"): a notice of kind `new` for each that is offered to it,
    /// that it did not send itself and was not told of meanwhile. Returns
    /// how many notices it was given.
    ///
    /// So a message that names a session waits until a session with that
    /// named session opens, and that session is told of it (section 7, Targets).
    pub(crate) fn tell_of_waiting(
        &self,
        session: &SessionId,
        this_device: &DeviceId,
        waiting: &[Message],
    ) -> usize {
        let approved = self
            .approved_where_sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut sessions = self.lock();
        let Some(entry) = sessions.get_mut(session) else {
            return 0;
        };
        let mut told = 0;
        for message in waiting {
            if message.sent_by_session.as_ref() != Some(session)
                && targets::is_offered_to(message, this_device, entry.named.as_str())
                && entry.tell(
                    message,
                    &notice(NoticeKind::New, message, approved.contains(&message.id)),
                )
            {
                told += 1;
            }
        }
        told
    }

    /// Forgets that the sessions were told of every message that waits no
    /// more: `waiting` names the ones that still do. A message that returns
    /// to `waiting` later is then announced again (section 7, Lease and
    /// Release).
    ///
    /// The caller read `waiting` from the store a moment ago. When a message
    /// arrived since, a session may be told of it a second time. That is
    /// rare and harmless, and nobody misses a notice for it.
    pub(crate) fn only_these_wait(&self, waiting: &BTreeSet<MessageId>) {
        for entry in self.lock().values_mut() {
            entry.told.retain(|id| waiting.contains(id));
        }
    }
}

/// The notice of a message, as a push (section 10, Notices). The line is
/// built from verified data and the subject, which is sanitised.
///
/// `approved_where_sent` is whether this device recorded the message as
/// approved where it was sent, and still does: the line then says so
/// (section 7, "Approved where it was sent").
pub(crate) fn notice(kind: NoticeKind, message: &Message, approved_where_sent: bool) -> Push {
    let bytes = message
        .attachment_sizes
        .iter()
        .fold(0u64, |total, size| total.saturating_add(*size));
    let line = marked_notice_line(
        &Notice {
            id: &message.id,
            // The sender: for a message to the own account, the own address.
            from: &message.peer,
            subject: &message.subject,
            files: message.attachment_sizes.len(),
            bytes,
        },
        approved_where_sent,
    );
    Push::Notice {
        kind,
        id: message.id.clone(),
        from: message.peer.clone(),
        line,
    }
}

/// Text made fit for a `hello` frame: without control characters and line
/// separators, and at most `max_chars` characters long.
pub(crate) fn clean(text: &str, max_chars: usize) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}'))
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The named session the sessions of a test with this label belong to:
    /// one for each label.
    fn named(label: &str) -> NamedSessionId {
        let mut id: String = label
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        id.push_str("000000000000");
        id.truncate(12);
        NamedSessionId::parse(&format!("sid_{id}")).unwrap()
    }

    fn session(n: usize) -> SessionId {
        SessionId::parse(&format!("ses_{n:012}")).unwrap()
    }

    /// Waiting message number `n`, from a contact.
    fn waiting(n: u64) -> Message {
        use crate::store::testing::{Party, message};
        let (sender, me) = (Party::new("elena"), Party::new("finley"));
        message(
            &sender,
            &me,
            crate::store::Direction::Incoming,
            n,
            "2026-11-23T10:15:00Z",
        )
    }

    /// The device the daemon of these tests runs on.
    fn here() -> DeviceId {
        DeviceId::parse("dev_here00000000").unwrap()
    }

    /// Another device of the same account.
    fn elsewhere() -> DeviceId {
        DeviceId::parse("dev_elsewhere000").unwrap()
    }

    /// The ids of the `new` notices that wait for a session, in order.
    fn told(pushes: &mut mpsc::Receiver<Push>) -> Vec<MessageId> {
        let mut ids = Vec::new();
        while let Ok(Push::Notice { kind, id, .. }) = pushes.try_recv() {
            assert_eq!(kind, NoticeKind::New);
            ids.push(id);
        }
        ids
    }

    /// Section 7, "Approved where it was sent": the notice of a message
    /// says `approved where it was sent` while the device's record of that
    /// approval stands, which the sessions are told from the store, and for
    /// no other message. A notice that a message was cancelled never says
    /// it.
    #[test]
    fn a_notice_says_approved_where_it_was_sent_only_for_what_the_store_recorded() {
        let sessions = Sessions::default();
        let (_, mut first) = sessions
            .register(session(1), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let (one, two) = (waiting(1), waiting(2));
        let lines = |pushes: &mut mpsc::Receiver<Push>| {
            let mut lines = Vec::new();
            while let Ok(Push::Notice { line, .. }) = pushes.try_recv() {
                lines.push(line);
            }
            lines
        };

        sessions.these_are_approved_where_sent(BTreeSet::from([one.id.clone()]));
        assert_eq!(sessions.announce(&one, &here()), 1);
        assert_eq!(sessions.announce(&two, &here()), 1);
        let told = lines(&mut first);
        assert!(told[0].ends_with(&format!("{} approved where it was sent", one.id)));
        assert!(told[1].ends_with(two.id.as_str()), "{told:?}");

        // A session that connects later is told in the same words, and
        // once the record is gone, no notice says it.
        let (_, mut second) = sessions
            .register(session(2), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        assert_eq!(
            sessions.tell_of_waiting(&session(2), &here(), &[one.clone(), two.clone()]),
            2
        );
        let told = lines(&mut second);
        assert!(told[0].ends_with("approved where it was sent"), "{told:?}");
        assert!(!told[1].contains("approved"), "{told:?}");
        sessions.these_are_approved_where_sent(BTreeSet::new());
        let (_, mut third) = sessions
            .register(session(3), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        assert_eq!(
            sessions.tell_of_waiting(&session(3), &here(), std::slice::from_ref(&one)),
            1
        );
        assert!(!lines(&mut third)[0].contains("approved"));

        let Push::Notice { line, .. } = notice(NoticeKind::Cancelled, &one, false);
        assert!(!line.contains("approved"), "{line}");
        let Push::Notice { line, .. } = notice(NoticeKind::New, &one, true);
        assert!(line.ends_with("approved where it was sent"), "{line}");
    }

    /// Section 7: a session is notified that a message waits. A session
    /// that connects while the message arrives hears of it twice, from the
    /// list of what waits and from the announcement, in either order. It is
    /// told once.
    #[test]
    fn a_session_is_told_once_that_a_message_waits() {
        let sessions = Sessions::default();
        let (_, mut first) = sessions
            .register(session(1), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let (_, mut second) = sessions
            .register(session(2), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let (one, two) = (waiting(1), waiting(2));

        // Announced, and then in the list of what waits.
        assert_eq!(sessions.announce(&one, &here()), 2);
        assert_eq!(
            sessions.tell_of_waiting(&session(1), &here(), &[one.clone(), two.clone()]),
            1
        );
        assert_eq!(told(&mut first), [one.id.clone(), two.id.clone()]);
        // In the list of what waits, and then announced.
        assert_eq!(sessions.announce(&two, &here()), 1);
        assert_eq!(told(&mut second), [one.id.clone(), two.id.clone()]);
        assert!(told(&mut first).is_empty());

        // Nobody is told a second time, however often it is said.
        assert_eq!(sessions.announce(&one, &here()), 0);
        assert_eq!(
            sessions.announce_except(&two, &here(), Some(&session(2))),
            0
        );
        assert_eq!(
            sessions.tell_of_waiting(&session(2), &here(), &[one, two]),
            0
        );
        assert!(told(&mut first).is_empty() && told(&mut second).is_empty());
        // A session that is not connected is told nothing.
        assert_eq!(
            sessions.tell_of_waiting(&session(3), &here(), &[waiting(3)]),
            0
        );
    }

    /// Section 7, Lease and Release: when a message returns to `waiting`,
    /// the sessions are notified again.
    #[test]
    fn a_message_that_waits_again_is_announced_again() {
        let sessions = Sessions::default();
        let (_, mut pushes) = sessions
            .register(session(1), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let (one, two) = (waiting(1), waiting(2));
        assert_eq!(sessions.announce(&one, &here()), 1);
        assert_eq!(sessions.announce(&two, &here()), 1);
        assert_eq!(told(&mut pushes), [one.id.clone(), two.id.clone()]);

        // The first one was claimed: only the second still waits.
        sessions.only_these_wait(&[two.id.clone()].into());
        // It was given back.
        assert_eq!(sessions.announce(&one, &here()), 1);
        assert_eq!(sessions.announce(&two, &here()), 0);
        assert_eq!(told(&mut pushes), [one.id]);
    }

    /// The session that sent a message to its own account is not offered
    /// it, and neither is the one that has just given it back (section 7,
    /// "Own sessions").
    #[test]
    fn a_session_is_not_told_of_what_it_sent_or_gave_back_itself() {
        let sessions = Sessions::default();
        let (_, mut first) = sessions
            .register(session(1), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let (_, mut second) = sessions
            .register(session(2), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let mut own = waiting(1);
        own.sent_by_session = Some(session(1));
        let given_back = waiting(2);

        assert_eq!(sessions.announce(&own, &here()), 1);
        assert_eq!(
            sessions.tell_of_waiting(&session(1), &here(), &[own.clone()]),
            0
        );
        assert_eq!(
            sessions.announce_except(&given_back, &here(), Some(&session(2))),
            1
        );
        assert_eq!(told(&mut first), std::slice::from_ref(&given_back.id));
        assert_eq!(told(&mut second), std::slice::from_ref(&own.id));
        // The one that gave it back is told when it waits once more after
        // somebody else held it.
        sessions.only_these_wait(&[own.id.clone()].into());
        assert_eq!(sessions.announce(&given_back, &here()), 2);
    }

    /// Section 7, Targets: a message with `to_device` is offered on that
    /// device alone. On every other device the sessions "get no notice of
    /// it", neither when it arrives nor when they open.
    #[test]
    fn a_message_for_another_device_is_told_to_no_session() {
        let sessions = Sessions::default();
        let (_, mut first) = sessions
            .register(
                session(1),
                "macbook/api",
                "c",
                PathBuf::new(),
                named("macbook/api"),
            )
            .unwrap();
        let mut elsewhere_only = waiting(1);
        elsewhere_only.to_device = Some(elsewhere());
        let mut here_only = waiting(2);
        here_only.to_device = Some(here());

        assert_eq!(sessions.announce(&elsewhere_only, &here()), 0);
        assert_eq!(sessions.announce_except(&elsewhere_only, &here(), None), 0);
        assert_eq!(
            sessions.tell_of_waiting(&session(1), &here(), std::slice::from_ref(&elsewhere_only)),
            0
        );
        assert!(told(&mut first).is_empty());

        // The device it names tells every session it has.
        assert_eq!(sessions.announce(&here_only, &here()), 1);
        assert_eq!(told(&mut first), std::slice::from_ref(&here_only.id));
        // The daemon of the device it names tells the sessions there.
        assert_eq!(sessions.announce(&elsewhere_only, &elsewhere()), 1);
    }

    /// Section 7, Targets: a message that also has `to_session` is offered,
    /// on that device, only to the sessions of that named session.
    #[test]
    fn a_message_for_a_named_session_is_told_only_to_its_sessions() {
        let sessions = Sessions::default();
        let (_, mut api) = sessions
            .register(
                session(1),
                "macbook/api",
                "c",
                PathBuf::new(),
                named("macbook/api"),
            )
            .unwrap();
        let (_, mut web) = sessions
            .register(
                session(2),
                "macbook/web",
                "c",
                PathBuf::new(),
                named("macbook/web"),
            )
            .unwrap();
        // Two sessions in one folder have one label, and both are told.
        let (_, mut api_too) = sessions
            .register(
                session(3),
                "macbook/api",
                "c",
                PathBuf::new(),
                named("macbook/api"),
            )
            .unwrap();
        let mut for_api = waiting(1);
        for_api.to_device = Some(here());
        for_api.to_session = Some(named("macbook/api").to_string());

        assert_eq!(sessions.announce(&for_api, &here()), 2);
        assert_eq!(told(&mut api), std::slice::from_ref(&for_api.id));
        assert_eq!(told(&mut api_too), std::slice::from_ref(&for_api.id));
        assert!(told(&mut web).is_empty());
        assert_eq!(
            sessions.tell_of_waiting(&session(2), &here(), std::slice::from_ref(&for_api)),
            0
        );
        assert!(told(&mut web).is_empty());

        // On another device the label counts for nothing.
        let mut for_api_elsewhere = waiting(2);
        for_api_elsewhere.to_device = Some(elsewhere());
        for_api_elsewhere.to_session = Some(named("macbook/api").to_string());
        assert_eq!(sessions.announce(&for_api_elsewhere, &here()), 0);
        assert!(told(&mut api).is_empty());
    }

    /// Section 7, Targets: "When none is open it waits, and a session that
    /// opens with that label is told of it."
    #[test]
    fn a_session_that_opens_in_the_named_session_is_told_of_what_waits_for_it() {
        let sessions = Sessions::default();
        let (_, mut web) = sessions
            .register(
                session(1),
                "macbook/web",
                "c",
                PathBuf::new(),
                named("macbook/web"),
            )
            .unwrap();
        let mut for_api = waiting(1);
        for_api.to_device = Some(here());
        for_api.to_session = Some(named("macbook/api").to_string());
        let plain = waiting(2);

        // Nobody with that label is open: nobody is told.
        assert_eq!(sessions.announce(&for_api, &here()), 0);
        assert!(told(&mut web).is_empty());

        let (_, mut api) = sessions
            .register(
                session(2),
                "macbook/api",
                "c",
                PathBuf::new(),
                named("macbook/api"),
            )
            .unwrap();
        let waits = [for_api.clone(), plain.clone()];
        assert_eq!(sessions.tell_of_waiting(&session(2), &here(), &waits), 2);
        assert_eq!(told(&mut api), [for_api.id.clone(), plain.id.clone()]);
        // A session that opens with another label is told of the rest only.
        let (_, mut other) = sessions
            .register(
                session(3),
                "macbook/other",
                "c",
                PathBuf::new(),
                named("macbook/other"),
            )
            .unwrap();
        assert_eq!(sessions.tell_of_waiting(&session(3), &here(), &waits), 1);
        assert_eq!(told(&mut other), [plain.id]);
    }

    /// Section 7, "Own sessions", still holds for a message with a target:
    /// the session that sent it is not offered it, also when the message
    /// names its own label.
    #[test]
    fn the_sending_session_is_not_told_of_its_own_message_with_a_target() {
        let sessions = Sessions::default();
        let (_, mut sender) = sessions
            .register(
                session(1),
                "macbook/api",
                "c",
                PathBuf::new(),
                named("macbook/api"),
            )
            .unwrap();
        let (_, mut sibling) = sessions
            .register(
                session(2),
                "macbook/api",
                "c",
                PathBuf::new(),
                named("macbook/api"),
            )
            .unwrap();
        let mut own = waiting(1);
        own.sent_by_session = Some(session(1));
        own.to_device = Some(here());
        own.to_session = Some(named("macbook/api").to_string());

        assert_eq!(sessions.announce(&own, &here()), 1);
        assert_eq!(
            sessions.tell_of_waiting(&session(1), &here(), std::slice::from_ref(&own)),
            0
        );
        assert!(told(&mut sender).is_empty());
        assert_eq!(told(&mut sibling), [own.id]);
    }

    /// Section 7, Targets: "A client writes `from_session` whenever a
    /// session sends": the id of its named session.
    #[test]
    fn a_session_returns_its_named_session() {
        let sessions = Sessions::default();
        let _one = sessions
            .register(session(1), "macbook.api", "c", PathBuf::new(), named("api"))
            .unwrap();
        assert_eq!(sessions.named(&session(1)), Some(named("api")));
        assert_eq!(sessions.label(&session(1)).as_deref(), Some("macbook.api"));
        assert_eq!(sessions.named(&session(2)), None);
    }

    /// A notice that did not fit into a session's queue was not given, so
    /// the session is told when it is said again.
    #[test]
    fn a_notice_that_was_dropped_is_given_the_next_time() {
        let sessions = Sessions::default();
        let (_, mut pushes) = sessions
            .register(session(1), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let cancelled = Push::Notice {
            kind: NoticeKind::Cancelled,
            id: MessageId::generate(0),
            from: handoff_core::ids::Address::parse("finley@hub.example").unwrap(),
            line: "a line".to_owned(),
        };
        for _ in 0..PUSH_QUEUE {
            assert!(sessions.push(&session(1), cancelled.clone()));
        }
        let one = waiting(1);
        assert_eq!(sessions.announce(&one, &here()), 0);
        while pushes.try_recv().is_ok() {}
        assert_eq!(sessions.announce(&one, &here()), 1);
        assert_eq!(told(&mut pushes), [one.id]);
    }

    #[test]
    fn a_label_and_a_client_name_are_cut_and_cleaned() {
        assert_eq!(clean("macbook/api", 128), "macbook/api");
        assert_eq!(clean("a\nb\tc\u{1b}[31md\u{7f}", 128), "abc[31md");
        assert_eq!(clean("one\u{2028}two\u{2029}three", 128), "onetwothree");
        assert_eq!(clean("", 128), "");
        // Characters are counted, not bytes, as the hub counts them.
        let long = "\u{e9}".repeat(200);
        assert_eq!(clean(&long, 128).chars().count(), 128);
        assert_eq!(clean(&"x".repeat(65), 64), "x".repeat(64));
        // Control characters do not count towards the limit.
        let mixed = format!("{}\n{}", "a".repeat(64), "b".repeat(64));
        assert_eq!(clean(&mixed, 128).chars().count(), 128);
    }

    #[test]
    fn a_session_is_listed_with_its_cleaned_label_until_it_is_removed() {
        let sessions = Sessions::default();
        let (announcement, _pushes) = sessions
            .register(
                session(1),
                "mac\nbook/api",
                &"c".repeat(100),
                PathBuf::from("/work/api"),
                named("l"),
            )
            .unwrap();
        assert_eq!(announcement.session, session(1));
        assert_eq!(announcement.label, "macbook/api");
        assert_eq!(announcement.named, named("l"));
        assert_eq!(announcement.client, "c".repeat(64));

        assert!(sessions.is_connected(&session(1)));
        assert!(!sessions.is_connected(&session(2)));
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions.announcements(), [announcement]);
        assert_eq!(
            sessions.working_directory(&session(1)),
            Some(PathBuf::from("/work/api"))
        );
        assert_eq!(sessions.working_directory(&session(2)), None);

        assert!(sessions.remove(&session(1)));
        assert!(!sessions.remove(&session(1)));
        assert!(!sessions.is_connected(&session(1)));
        assert!(sessions.announcements().is_empty());
    }

    #[test]
    fn a_session_id_is_connected_once() {
        let sessions = Sessions::default();
        let _first = sessions
            .register(session(1), "a", "b", PathBuf::new(), named("l"))
            .unwrap();
        assert_eq!(
            sessions
                .register(session(1), "other", "b", PathBuf::new(), named("l"))
                .unwrap_err(),
            RegisterError::AlreadyConnected
        );
        // Once it has gone, the id can connect again.
        sessions.remove(&session(1));
        assert!(
            sessions
                .register(session(1), "a", "b", PathBuf::new(), named("l"))
                .is_ok()
        );
    }

    #[test]
    fn the_65th_session_is_refused() {
        let sessions = Sessions::default();
        let mut kept = Vec::new();
        for n in 0..MAX_SESSIONS {
            kept.push(
                sessions
                    .register(session(n), "l", "c", PathBuf::new(), named("l"))
                    .unwrap(),
            );
        }
        assert_eq!(sessions.len(), 64);
        assert_eq!(
            sessions
                .register(session(64), "l", "c", PathBuf::new(), named("l"))
                .unwrap_err(),
            RegisterError::TooMany
        );
        // One of the 64 leaves, and there is room for one again.
        sessions.remove(&session(7));
        assert!(
            sessions
                .register(session(64), "l", "c", PathBuf::new(), named("l"))
                .is_ok()
        );
    }

    #[test]
    fn a_push_reaches_the_session_it_is_for_and_no_other() {
        let sessions = Sessions::default();
        let (_, mut first) = sessions
            .register(session(1), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let (_, mut second) = sessions
            .register(session(2), "l", "c", PathBuf::new(), named("l"))
            .unwrap();
        let push = Push::Notice {
            kind: NoticeKind::Cancelled,
            id: handoff_core::ids::MessageId::generate(0),
            from: handoff_core::ids::Address::parse("finley@hub.example").unwrap(),
            line: "a line".to_owned(),
        };

        assert!(sessions.push(&session(1), push.clone()));
        assert_eq!(first.try_recv().unwrap(), push);
        assert!(second.try_recv().is_err());
        assert!(!sessions.push(&session(3), push.clone()));

        // A session that does not read loses what does not fit, and the
        // others are not held up by it.
        for _ in 0..PUSH_QUEUE {
            assert!(sessions.push(&session(2), push.clone()));
        }
        assert!(!sessions.push(&session(2), push.clone()));
        assert!(sessions.push(&session(1), push));
    }
}
