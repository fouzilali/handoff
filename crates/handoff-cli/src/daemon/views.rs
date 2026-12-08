//! What the daemon answers about itself and its messages: `status`,
//! `inbox`, `devices.list` and its part of `doctor` (section 9, Commands).
//!
//! `inbox` is answered from the store alone, without the network, and never
//! holds a body. The other three ask the hub where the hub is the one that
//! knows, and say so when it cannot be reached.

use std::collections::BTreeMap;

use handoff_core::api::MessageState;
use handoff_core::ids::{Handle, MessageId, SessionId};
use handoff_core::time::Timestamp;

use crate::daemon::contacts::{self, store_failed};
use crate::daemon::ipc::Role;
use crate::daemon::lists::{self, ListError, Verified};
use crate::daemon::log::{hub_code, list_code};
use crate::daemon::protocol::{
    Check, DeviceInfo, DeviceList, DoctorReport, ErrorCode, InboxView, IpcError, LineState,
    MessageLine, StatusInfo,
};
use crate::daemon::send::{self, Progress};
use crate::daemon::sync::{self, Failure};
use crate::daemon::{Shared, accept, named, notices, targets, threads};
use crate::framing::notice_subject;
use crate::paths::Home;
use crate::store::{Holder, Message, Phase, StoreError, Tx};

/// Section 9, `inbox`: a sent message is listed for 7 days.
const SENT_LISTED_FOR_SECONDS: i64 = 7 * 24 * 60 * 60;

/// Section 6: the hub refuses a request whose time is more than this many
/// seconds off.
const MAX_CLOCK_SKEW_SECONDS: i64 = 120;

/// True for a message someone on this device holds right now: accepted
/// here, claimed on the hub and not expired.
///
/// Only an accept that a person approved on this device makes a holder
/// (section 9, Daemon), and it records the holder and the acceptance
/// together. A row that names a holder for a message that is not accepted
/// here can only be left from before that rule, and counts for nothing.
fn is_held(message: &Message, now: Timestamp) -> bool {
    message.holder != Holder::Nobody
        && message.phase == Phase::Accepted
        && message.hub_state == MessageState::Claimed
        && message.expires_at > now
}

/// Where each message that is still in the outbox stands: queued, or given
/// up and never sent. A message that is not in the map is on the hub.
async fn outbox(tx: &mut Tx) -> Result<BTreeMap<MessageId, Progress>, StoreError> {
    // Every entry is due by the time that never comes, also one that was
    // given up.
    let entries = tx.outbox_due(send::NEVER).await?;
    Ok(entries
        .iter()
        .map(|entry| (entry.id.clone(), send::progress_of(Some(entry))))
        .collect())
}

/// The messages of `waiting` that the asker is shown as waiting (section 7,
/// Targets).
///
/// - A command is shown all of them: a person at the terminal sees also a
///   message that is for another device or for one session, with what it is
///   for (section 9, `inbox`).
/// - A session is shown those that are offered to it: not one that names
///   another device, not one that names another label than its own, and
///   not one to the own account that it sent itself (section 7, "Own
///   sessions").
fn shown_as_waiting(shared: &Shared, role: &Role, waiting: Vec<Message>) -> Vec<Message> {
    // A chat of the web device is a session here (section 14, Sessions).
    let Some(session) = role.session() else {
        return waiting;
    };
    let device = shared.core.device_id();
    let named = shared.sessions.named(session);
    notices::offered_here(waiting, device)
        .into_iter()
        .filter(|message| message.sent_by_session.as_ref() != Some(session))
        .filter(|message| match &named {
            Some(named) => targets::is_offered_to(message, device, named.as_str()),
            // A session that is not in the list has no named session, and
            // is offered nothing that names one.
            None => message.offered_session().is_none(),
        })
        .collect()
}

/// True for a message the device holds that a chat of the web device may
/// read, answer and give back (section 14, Sessions): the chat did not send
/// it itself, and it is offered to a session with the chat's label.
fn chat_works_on(shared: &Shared, chat: &SessionId, message: &Message) -> bool {
    let device = shared.core.device_id();
    message.sent_by_session.as_ref() != Some(chat)
        && match shared.sessions.named(chat) {
            Some(named) => targets::is_offered_to(message, device, named.as_str()),
            None => {
                targets::is_offered_here(message, device) && message.offered_session().is_none()
            }
        }
}

/// The account's devices, from the last device list of the account that
/// this device verified: no request is made (section 10, `handoff_status`).
async fn own_devices(shared: &Shared) -> Vec<DeviceInfo> {
    let core = &shared.core;
    let own = lists::stored(core, core.handle()).await.ok().flatten();
    own.map(|own| {
        own.list()
            .devices
            .iter()
            .map(|device| DeviceInfo {
                id: device.id.clone(),
                name: device.name.clone(),
                added_at: device.added_at,
                this_device: device.id == *core.device_id(),
            })
            .collect()
    })
    .unwrap_or_default()
}

/// `status`: identity, hub, the account's devices, its live sessions and
/// pending counts. The count of waiting messages is of those the asker is
/// shown as waiting.
pub(crate) async fn status(shared: &Shared, role: &Role) -> Result<StatusInfo, IpcError> {
    let core = &shared.core;
    let now = shared.now();
    let counts = async {
        let mut tx = core.store().begin().await?;
        let contacts = tx.contacts().await?;
        let waiting = notices::waiting(&mut tx, now).await?;
        let held = tx
            .messages_held()
            .await?
            .iter()
            .filter(|message| is_held(message, now))
            .count();
        // What the daemon is still trying to send. A message that was given
        // up is not among them.
        let queued = outbox(&mut tx)
            .await?
            .values()
            .filter(|progress| **progress == Progress::Queued)
            .count();
        Ok::<_, StoreError>((contacts, waiting, held, queued))
    };
    let (contacts, waiting, held, queued) = counts.await.map_err(store_failed)?;
    let waiting = shown_as_waiting(shared, role, waiting).len();
    let devices = own_devices(shared).await;

    // Only the hub knows the account's live sessions. It is asked while
    // the stream is up, which is when it can be reached.
    let list = if shared.link.is_connected() {
        core.hub().sessions().await.ok()
    } else {
        None
    };
    // Section 4, Named sessions: what the account's live sessions and known
    // persisted sessions show of its other devices is kept.
    if let Some(list) = &list {
        let listed: Vec<_> = devices.iter().map(|device| device.id.clone()).collect();
        if !listed.is_empty() {
            let _ = named::remember_live(core, &list.sessions, &list.known_sessions, &listed).await;
        }
    }
    let sessions = list.map(|list| list.sessions);
    Ok(StatusInfo {
        address: core.address().clone(),
        hub: core.hub_url().as_str().to_owned(),
        device: core.device_id().clone(),
        device_name: core.device_name().to_owned(),
        connected: shared.link.is_connected(),
        reachable: shared.link.is_reachable(),
        removed: shared.link.is_revoked(),
        contacts: contacts.into_iter().map(|contact| contact.handle).collect(),
        devices,
        sessions,
        waiting,
        held,
        queued,
    })
}

/// `inbox`: waiting, held and sent messages, from the store.
///
/// - Waiting: incoming messages, also those to the own account, that are
///   pending here, `waiting` on the hub and not expired. A message this
///   device sent to its own account is not among them before the hub has
///   it. A session is shown only those that are offered to it
///   ([`shown_as_waiting`]): not a message to the own account that it sent
///   itself, and not one that is for another device or another session's
///   label. A command is shown every one, with what it is for.
/// - Held: what this session holds, or, for a command, everything that is
///   held on this device. For a chat of the web device it is what the device
///   itself holds and a session with the chat's label is offered, which is
///   what the chat may read, answer and give back (section 14).
/// - Sent: what this account sent in the last 7 days. One that is still in
///   the outbox is `queued`, and one the daemon gave up is `unsent`.
pub(crate) async fn inbox(shared: &Shared, role: &Role) -> Result<InboxView, IpcError> {
    let core = &shared.core;
    let now = shared.now();
    let since = now
        .plus_seconds(-SENT_LISTED_FOR_SECONDS)
        .unwrap_or_else(|_| Timestamp::from_unix(0).expect("0 is a time"));
    let read = async {
        let mut tx = core.store().begin().await?;
        let waiting = notices::waiting(&mut tx, now).await?;
        // Section 7, "Approved where it was sent": a listing says so for a
        // message the device itself recorded as approved there.
        let approved =
            accept::approved_where_sent_among(&mut tx, &waiting, core.device_id()).await?;
        let held = match role {
            Role::Cli => tx.messages_held().await?,
            Role::Session(_) | Role::Web(_) => tx.messages_held_by(&role.holder()).await?,
        };
        let sent = tx.messages_sent_since(since).await?;
        let outbox = outbox(&mut tx).await?;
        // Section 7, "Threads as shown": what a reply is shown to answer.
        let mut shown = BTreeMap::new();
        for message in waiting.iter().chain(&held).chain(&sent) {
            if !shown.contains_key(&message.id) {
                shown.insert(message.id.clone(), threads::shown(&mut tx, message).await?);
            }
        }
        Ok::<_, StoreError>((waiting, approved, held, sent, outbox, shown))
    };
    let (waiting, approved, held, sent, outbox, shown) = read.await.map_err(store_failed)?;
    let waiting = shown_as_waiting(shared, role, waiting);
    let names = match role {
        Role::Cli => Names::of(shared, waiting.iter().chain(&held).chain(&sent)).await,
        // Section 10, `handoff_inbox`: a session's listing does not say
        // what a message is for. The label a message names is its sender's
        // text, and a session is shown nothing a sender wrote but the
        // subject before a person approves.
        Role::Session(_) | Role::Web(_) => Names::default(),
    };

    let line = |message: &Message| {
        let target = match role {
            Role::Cli => names.shown_as(shared, message),
            Role::Session(_) | Role::Web(_) => None,
        };
        line(
            core.home(),
            role,
            message,
            shown.get(&message.id),
            outbox.get(&message.id),
            now,
            target,
        )
    };
    // Only a message that waits is marked: one that is held or was sent is
    // approved this way no more, or never was on this device.
    let waiting_line = |message: &Message| MessageLine {
        approved_where_sent: approved.contains(&message.id),
        ..line(message)
    };
    Ok(InboxView {
        waiting: waiting.iter().map(waiting_line).collect(),
        held: held
            .iter()
            .filter(|message| is_held(message, now))
            // Of what the device holds, a chat works on what a session with
            // its label is offered: not what it sent to its own account, and
            // not what is for another label or another device.
            .filter(|message| match role {
                Role::Web(chat) => chat_works_on(shared, chat, message),
                Role::Cli | Role::Session(_) => true,
            })
            .map(line)
            .collect(),
        sent: sent.iter().map(line).collect(),
        // Section 14: a chat connects nobody, and is told of no connection.
        connections: match role {
            Role::Cli | Role::Session(_) => contacts::waiting(core, now),
            Role::Web(_) => Vec::new(),
        },
    })
}

/// The verified device lists a listing reads the names of devices from:
/// the last one this device stored for the own account and for each
/// contact a listed message with a target is to. Nothing is fetched.
#[derive(Default)]
struct Names {
    lists: BTreeMap<Handle, handoff_core::devicelist::DeviceList>,
    /// The names of the named sessions the messages name, by id.
    sessions: BTreeMap<String, String>,
}

impl Names {
    /// The lists that the messages with a target among `messages` need.
    async fn of(shared: &Shared, messages: impl Iterator<Item = &Message>) -> Self {
        let core = &shared.core;
        let mut names = Self::default();
        for message in messages {
            if message.to_device.is_none() && message.local_target_session.is_none() {
                continue;
            }
            if let Some(id) = message.offered_session()
                && !names.sessions.contains_key(id)
                && let Some(name) = named::name_of(core, id).await
            {
                names.sessions.insert(id.to_owned(), name);
            }
            let handle = Self::recipient(shared, message);
            if names.lists.contains_key(&handle) {
                continue;
            }
            if let Ok(Some(list)) = lists::stored(core, &handle).await {
                names.lists.insert(handle, list.list().clone());
            }
        }
        names
    }

    /// The account a message is to: the other party of a message this
    /// account sent to someone else, and this account otherwise.
    fn recipient(shared: &Shared, message: &Message) -> Handle {
        if message.direction.is_incoming() {
            shared.core.handle().clone()
        } else {
            message.peer.handle().clone()
        }
    }

    /// What a listing says the message is for (section 9, `inbox`).
    fn shown_as(&self, shared: &Shared, message: &Message) -> Option<String> {
        let list = self.lists.get(&Self::recipient(shared, message));
        let session = message
            .offered_session()
            .and_then(|id| self.sessions.get(id))
            .map(String::as_str);
        targets::shown_as_on(message, Some(shared.core.device_id()), list, session)
    }
}

/// One message as a listing shows it. Never its body. `shown` is its thread
/// and the message it answers as the device shows them (section 7, "Threads
/// as shown"), and without it the message is shown as a conversation of its
/// own. `in_outbox` is where the message stands in the outbox, when it is
/// still there, and `target` what the message is for, when the listing says
/// so.
fn line(
    home: &Home,
    role: &Role,
    message: &Message,
    shown: Option<&threads::Shown>,
    in_outbox: Option<&Progress>,
    now: Timestamp,
    target: Option<String>,
) -> MessageLine {
    let state = line_state(message.hub_state, message.expires_at <= now, in_outbox);
    MessageLine {
        id: message.id.clone(),
        thread: shown.map_or_else(|| message.id.clone(), |shown| shown.thread.clone()),
        re: shown.and_then(|shown| shown.re.clone()),
        status: message.status,
        peer: message.peer.clone(),
        subject: notice_subject(&message.subject),
        state,
        created: message.created_at,
        files: message.attachment_sizes.len(),
        bytes: message
            .attachment_sizes
            .iter()
            .fold(0u64, |total, size| total.saturating_add(*size)),
        delivered: message.delivered,
        held_here: is_held(message, now) && message.holder == role.holder(),
        // `show` prints what is under `inbox/`, for a message that is still
        // accepted here or was closed while it was (section 7, "An approval
        // ends with its claim").
        accepted: message.direction.is_incoming()
            && accept::copy_counts(message)
            && home.inbox_message_file(&message.id).is_file(),
        target,
        approved_where_sent: false,
    }
}

/// Where a message stands for the person who looks at it, from the state
/// the hub last gave it, whether its `expires_at` has passed, and where it
/// stands in the outbox when it is still there.
///
/// - A message the daemon gave up was never on the hub, whatever else its
///   row says: `unsent`.
/// - A message that is over stays what it ended as.
/// - A message is `expired` from the moment its `expires_at` passes (section
///   7), also while it is still in the outbox.
/// - A message the hub does not have yet is `queued`.
/// - Otherwise it is in the state the hub last gave it.
fn line_state(hub_state: MessageState, expired: bool, in_outbox: Option<&Progress>) -> LineState {
    if matches!(in_outbox, Some(Progress::Unsent { .. })) {
        LineState::Unsent
    } else if hub_state.is_final() {
        LineState::Hub(hub_state)
    } else if expired {
        LineState::Hub(MessageState::Expired)
    } else if matches!(in_outbox, Some(Progress::Queued)) {
        LineState::Queued
    } else {
        LineState::Hub(hub_state)
    }
}

/// `devices.list`: the own device list, fresh from the hub, or the one the
/// store holds when the hub cannot give a list that verifies.
pub(crate) async fn devices(shared: &Shared) -> Result<DeviceList, IpcError> {
    let core = &shared.core;
    let own = match current_own_list(shared).await {
        Some(own) => own,
        None => lists::stored(core, core.handle())
            .await
            .ok()
            .flatten()
            .ok_or_else(|| {
                IpcError::new(
                    ErrorCode::Internal,
                    "this device holds no verified device list of its account",
                )
            })?,
    };
    Ok(DeviceList {
        handle: core.handle().clone(),
        version: own.version(),
        devices: own
            .list()
            .devices
            .iter()
            .map(|device| DeviceInfo {
                id: device.id.clone(),
                name: device.name.clone(),
                added_at: device.added_at,
                this_device: device.id == *core.device_id(),
            })
            .collect(),
        signed: own.signed().clone(),
    })
}

/// The own list from the hub, verified, when it can be had now.
async fn current_own_list(shared: &Shared) -> Option<Verified> {
    if shared.link.is_revoked() {
        return None;
    }
    match lists::refresh_own(&shared.core).await {
        Ok(own) => {
            if own.has_device(shared.core.device_id()) {
                // A pin is valid only while its signer is on this list.
                let _contacts = shared.contacts.lock().await;
                let _ = crate::daemon::contacts::drop_pins_of_unlisted_signers(&shared.core, &own)
                    .await;
            } else {
                sync::revoke(shared);
            }
            Some(own)
        }
        Err(error) => {
            if !error.is_in_the_log_already() {
                tracing::warn!(
                    reason = list_code(&error),
                    "the own device list was not refreshed"
                );
            }
            None
        }
    }
}

/// What `doctor` says of a clock that differs from the hub's by `skew`
/// seconds, which is little enough. The difference is measured to about a
/// second, so less than one is said as one.
fn clock_agrees(skew: i64) -> String {
    match skew.abs().max(1) {
        1 => "this machine's clock is within 1 second of the hub's".to_owned(),
        seconds => format!("this machine's clock is within {seconds} seconds of the hub's"),
    }
}

/// What `doctor` says when the hub serves another list of the own account
/// than the one this device holds, under the same version (section 4). The
/// hub takes each version once, so there are only two ways this can come
/// about, and the line names both.
fn another_list_is_served(version: u64) -> String {
    format!(
        "the hub serves another device list for this account than the one this device has seen \
         at version {version}: either the hub lied, or the account key was used somewhere else. \
         This device keeps the list it has seen, which `handoff devices` shows"
    )
}

/// What `doctor` says when the hub serves a later list of the own account
/// that does not link to the one this device holds (section 4): a version in
/// between is missing, or does not name the one before it.
fn an_unlinked_list_is_served(held: u64, got: u64) -> String {
    format!(
        "the hub serves device list version {got} for this account, which does not link to \
         version {held}, the one this device has seen: either the hub lied or does not have the \
         versions in between, or the account key was used somewhere else. This device keeps \
         the list it has seen, which `handoff devices` shows"
    )
}

/// `doctor`: the checks only the daemon can make, in this order: the
/// stream, the clock, this device on its account's list, and the pre-keys.
pub(crate) async fn doctor(shared: &Shared) -> DoctorReport {
    let core = &shared.core;
    let mut checks = Vec::new();
    let mut check = |name: &str, ok: bool, detail: String| {
        checks.push(Check {
            name: name.to_owned(),
            ok,
            detail,
        });
    };

    let connected = shared.link.is_connected();
    check(
        "stream",
        connected,
        if connected {
            "the stream to the hub is open".to_owned()
        } else {
            match shared.link.last_error() {
                Some(reason) => format!("the stream to the hub is not open ({reason})"),
                None => "the stream to the hub is not open yet".to_owned(),
            }
        },
    );

    if shared.link.is_revoked() {
        check(
            "device",
            false,
            "this device was removed from its account's device list".to_owned(),
        );
        return DoctorReport { checks };
    }

    // The clock can be measured also when the hub refuses the request.
    match core.hub().clock_skew().await {
        Ok(skew) if skew.abs() <= MAX_CLOCK_SKEW_SECONDS => {
            check("clock", true, clock_agrees(skew));
        }
        Ok(skew) => check(
            "clock",
            false,
            format!(
                "this machine's clock is {} seconds {} the hub's, and the hub refuses requests \
                 that are more than {MAX_CLOCK_SKEW_SECONDS} seconds off. Set the clock",
                skew.abs(),
                if skew > 0 { "behind" } else { "ahead of" }
            ),
        ),
        Err(error) => {
            check(
                "clock",
                false,
                format!("the hub's clock could not be read ({})", hub_code(&error)),
            );
            if error.is_unreachable() {
                // The two checks below would only wait for the same hub.
                for name in ["device", "pre-keys"] {
                    check(
                        name,
                        false,
                        "not checked: the hub could not be reached".to_owned(),
                    );
                }
                return DoctorReport { checks };
            }
        }
    }

    let refreshed = lists::refresh_own(core).await;
    if let Err(ListError::VersionReused { version }) = &refreshed {
        // Only a device that holds the real list can notice this lie, so it
        // is said here in so many words (section 4).
        check("device", false, another_list_is_served(*version));
    } else if let Err(ListError::NotLinked { held, got }) = &refreshed {
        // The same holds for a later list that does not link to the held one.
        check("device", false, an_unlinked_list_is_served(*held, *got));
    } else {
        let listed = refreshed.map_err(Failure::from).and_then(|own| {
            if own.has_device(core.device_id()) {
                Ok(own)
            } else {
                Err(Failure::Revoked)
            }
        });
        match listed {
            Ok(own) => check(
                "device",
                true,
                format!(
                    "this device is on its account's device list, version {}",
                    own.version()
                ),
            ),
            Err(Failure::Revoked) => {
                sync::revoke(shared);
                check(
                    "device",
                    false,
                    "this device was removed from its account's device list".to_owned(),
                );
            }
            Err(Failure::Unauthorized) => check(
                "device",
                false,
                "the hub does not accept this device: it is not on its account's device list, \
                 or this machine's clock is off"
                    .to_owned(),
            ),
            Err(failure) => check(
                "device",
                false,
                format!(
                    "the account's device list could not be fetched and verified ({})",
                    failure.code()
                ),
            ),
        }
    }

    match core.hub().prekey_count().await {
        Ok(count) => {
            let reachable = count.prekeys > 0 || count.pq_prekeys > 0 || shared.link.is_reachable();
            check(
                "pre-keys",
                reachable,
                if reachable {
                    format!(
                        "the hub holds {} and {} one-time pre-keys for this device",
                        count.prekeys, count.pq_prekeys
                    )
                } else {
                    "the hub holds no pre-keys for this device yet, so nobody can send to it"
                        .to_owned()
                },
            );
        }
        Err(error) => check(
            "pre-keys",
            false,
            format!(
                "the pre-keys on the hub could not be counted ({})",
                hub_code(&error)
            ),
        ),
    }

    DoctorReport { checks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_that_agrees_is_within_one_second_or_within_so_many_seconds() {
        let one = "this machine's clock is within 1 second of the hub's";
        for skew in [0, 1, -1] {
            assert_eq!(clock_agrees(skew), one, "{skew}");
        }
        assert_eq!(
            clock_agrees(2),
            "this machine's clock is within 2 seconds of the hub's"
        );
        assert_eq!(
            clock_agrees(-45),
            "this machine's clock is within 45 seconds of the hub's"
        );
    }

    #[test]
    fn a_line_shows_unsent_before_a_final_state_before_expired_before_queued() {
        let queued = Progress::Queued;
        let unsent = Progress::Unsent {
            reason: "not_contacts".to_owned(),
        };
        let hub = LineState::Hub;
        let open = [MessageState::Waiting, MessageState::Claimed];
        let over = [
            MessageState::Done,
            MessageState::Declined,
            MessageState::Failed,
            MessageState::Cancelled,
            MessageState::Expired,
        ];

        for state in open.into_iter().chain(over) {
            for expired in [false, true] {
                // Given up: it was never on the hub, whatever else is said.
                assert_eq!(
                    line_state(state, expired, Some(&unsent)),
                    LineState::Unsent,
                    "{state:?}"
                );
            }
        }
        for state in over {
            for expired in [false, true] {
                // What is over stays what it ended as.
                for in_outbox in [None, Some(&queued)] {
                    assert_eq!(line_state(state, expired, in_outbox), hub(state));
                }
            }
        }
        for state in open {
            // Section 7: expired from the moment `expires_at` passes, also
            // in the outbox.
            for in_outbox in [None, Some(&queued)] {
                assert_eq!(
                    line_state(state, true, in_outbox),
                    hub(MessageState::Expired)
                );
            }
            assert_eq!(line_state(state, false, Some(&queued)), LineState::Queued);
            assert_eq!(line_state(state, false, None), hub(state));
        }
    }
}
