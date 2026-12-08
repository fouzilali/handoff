//! The messages this device knows, received and sent, and their keys
//! (sections 6 and 7).
//!
//! A message has one row for good. Its message key `K` is kept beside it,
//! sealed, only until the message reaches a final state (section 6, "Decrypt
//! once"). The one key that is kept longer is that of a reply this device
//! closed with its own claim, until the content of the reply is in `inbox/`
//! (section 6, "A reply's key outlives its close"): the daemon decides that,
//! and this module deletes a key when it is told to. Listings are ordered by
//! `created_at` and then by id (section 8, "No ordering promise").
//!
//! Of a message's content the row holds the subject and the sizes of the
//! files, and nothing else. Section 9 has a device keep only the id, sender,
//! subject and sizes of a message in `state/` before it is accepted, and
//! this store keeps no more than that either. It is also all that a notice
//! or the inbox shows (section 10). The names and hashes of the files are in
//! the header of the Markdown file, which the daemon reads again when the
//! message is accepted.
//!
//! The row also holds what the header says the message is for and where it
//! came from (section 7, Targets): the device id of `to_device`, and the
//! named session ids of `to_session` and `from_session`. A message from
//! another account is kept without a target. A device needs them before a
//! message is accepted, to keep to its target, and after its key is gone,
//! to send a reply back to the session that asked. `to_session` is the
//! `only_for` of the message's notice (section 9, Rules).

use std::fmt;

use handoff_core::api::MessageState;
use handoff_core::crypto::MessageKey;
use handoff_core::envelope::{Envelope, SignedEnvelope};
use handoff_core::header::{Header, Status};
use handoff_core::ids::{Address, DeviceId, MessageId, SessionId};
use handoff_core::time::Timestamp;
use sqlx::sqlite::SqliteRow;

use super::contacts::signature;
use super::{StoreError, Tx, column, corrupt, slots};

/// Which way a message went, seen from this account.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// From another account to this one.
    Incoming,
    /// From this account to another one.
    Sent,
    /// From this account to itself. It is a sent message and, for every
    /// session but the one that sent it, one to accept (section 7, "Own
    /// sessions").
    Own,
}

impl Direction {
    /// The direction as stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incoming => "incoming",
            Self::Sent => "sent",
            Self::Own => "own",
        }
    }

    /// True for a message a session of this account may accept.
    pub const fn is_incoming(self) -> bool {
        matches!(self, Self::Incoming | Self::Own)
    }

    /// True for a message this account sent.
    pub const fn is_sent(self) -> bool {
        matches!(self, Self::Sent | Self::Own)
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Incoming, Self::Sent, Self::Own]
            .into_iter()
            .find(|direction| direction.as_str() == text)
    }
}

/// Where a message stands on this device. The hub's own state of the message
/// is [`Message::hub_state`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Known, and not accepted here.
    Pending,
    /// A person approved it on this device and its content was written to
    /// `inbox/`.
    Accepted,
    /// It reached a final state. Its key is deleted.
    Closed,
    /// It failed a check of section 6 on receipt. It is never shown.
    Rejected,
}

impl Phase {
    /// The phase as stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Closed => "closed",
            Self::Rejected => "rejected",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Pending, Self::Accepted, Self::Closed, Self::Rejected]
            .into_iter()
            .find(|phase| phase.as_str() == text)
    }
}

/// Who holds a message on this device.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Holder {
    /// Nobody.
    Nobody,
    /// The device: the message was claimed from the terminal, and no session
    /// has taken the claim over yet (section 7, "Taking over").
    Device,
    /// The session with this id.
    Session(SessionId),
}

/// What `held_by` holds for a claim made from the terminal. A session id
/// always starts with `ses_`, so the two never collide.
const HELD_BY_DEVICE: &str = "device";

impl Holder {
    fn as_stored(&self) -> Option<&str> {
        match self {
            Self::Nobody => None,
            Self::Device => Some(HELD_BY_DEVICE),
            Self::Session(session) => Some(session.as_str()),
        }
    }

    fn from_stored(stored: Option<&str>) -> Option<Self> {
        match stored {
            None => Some(Self::Nobody),
            Some(HELD_BY_DEVICE) => Some(Self::Device),
            Some(session) => SessionId::parse(session).ok().map(Self::Session),
        }
    }
}

/// One message as this device knows it.
///
/// `Debug` leaves out the subject, which is never logged (section 9).
#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    /// The message id.
    pub id: MessageId,
    /// The id of the first message of the conversation.
    pub thread: MessageId,
    /// The id of the message this one answers, on replies.
    pub re: Option<MessageId>,
    /// The reply status, on replies that carry one.
    pub status: Option<Status>,
    /// Which way the message went.
    pub direction: Direction,
    /// The other party's address: the sender of an incoming message, the
    /// recipient of a sent one, the own address for [`Direction::Own`].
    pub peer: Address,
    /// The device that signed the envelope.
    pub from_device: DeviceId,
    /// The subject line. A notice shows it before the message is accepted.
    /// Never log it.
    pub subject: String,
    /// The envelope's `created_at`.
    pub created_at: Timestamp,
    /// The envelope's `expires_at`.
    pub expires_at: Timestamp,
    /// The size in bytes of each file of the message, in the order of the
    /// header. A notice and the inbox show how many files there are and
    /// their total size (section 10). Names and hashes are not kept here:
    /// see the module's documentation.
    pub attachment_sizes: Vec<u64>,
    /// The exact envelope bytes and the sending device's signature.
    pub envelope: SignedEnvelope,
    /// The message's state on the hub, as last heard.
    pub hub_state: MessageState,
    /// Whether a device of the recipient has acknowledged the message.
    pub delivered: bool,
    /// Where the message stands on this device.
    pub phase: Phase,
    /// Who holds the message on this device.
    pub holder: Holder,
    /// For a [`Direction::Own`] message sent from this device: the session
    /// that sent it, which is not offered its own message.
    pub sent_by_session: Option<SessionId>,
    /// The device the header says the message is meant for, if it names one
    /// (section 7, Targets). A device offers a message that names another
    /// device to none of its sessions.
    pub to_device: Option<DeviceId>,
    /// The id of the named session the header says the message is meant
    /// for, on that device (section 4, Named sessions). Never log it.
    pub to_session: Option<String>,
    /// The id of the named session that sent the message, as the header
    /// says. A reply to a message of the own account that had a target goes
    /// back to it (section 7, Targets). Never log it.
    pub from_session: Option<String>,
    /// Whether this own-account message allows multi-session reads without
    /// single-session claim lockout (section 7, Shared own-account threads).
    /// Always `false` on cross-account messages.
    pub shared: bool,
    /// Local-only named session id for cross-account reply return routing
    /// on this device. Never written to any wire header or shown externally.
    pub local_target_session: Option<String>,
}

impl Message {
    /// A message as it is first stored: waiting on the hub, pending on this
    /// device, held by nobody, not yet delivered.
    ///
    /// `envelope` is the envelope the caller verified, or the one it made
    /// and signed itself, and `signed` holds its exact bytes and signature.
    /// `header` is the header of the Markdown file, which the caller has
    /// compared with the envelope (section 5). The subject and the sizes of
    /// the files come from the header, and so do the target and the return
    /// address (section 7, Targets), which the envelope does not name.
    /// Everything else comes from the envelope. Nothing else of the header
    /// is kept. The other party is the sender for an incoming message and
    /// the recipient for a sent one.
    pub fn new(
        direction: Direction,
        envelope: &Envelope,
        signed: SignedEnvelope,
        header: &Header,
    ) -> Self {
        Self {
            id: envelope.id.clone(),
            thread: envelope.thread.clone(),
            re: envelope.re.clone(),
            status: envelope.status,
            direction,
            peer: match direction {
                Direction::Incoming | Direction::Own => envelope.from.clone(),
                Direction::Sent => envelope.to.clone(),
            },
            from_device: envelope.from_device.clone(),
            subject: header.subject.clone(),
            created_at: envelope.created_at,
            expires_at: envelope.expires_at,
            attachment_sizes: header
                .attachments
                .iter()
                .map(|attachment| attachment.size)
                .collect(),
            envelope: signed,
            hub_state: MessageState::Waiting,
            delivered: false,
            phase: Phase::Pending,
            holder: Holder::Nobody,
            sent_by_session: None,
            // Section 7, Targets: "A receiving device ignores a target in a
            // message from another account." Its return address is kept.
            to_device: match direction {
                Direction::Incoming => None,
                Direction::Own | Direction::Sent => header.to_device.clone(),
            },
            to_session: match direction {
                Direction::Incoming => None,
                Direction::Own | Direction::Sent => header.to_session.clone(),
            },
            from_session: header.from_session.clone(),
            // Section 5 & 7: `shared` only has meaning on verified own-account messages.
            shared: matches!(direction, Direction::Own) && header.shared,
            local_target_session: None,
        }
    }

    /// The named session id this message is targeted to locally on this
    /// device, either via an own-account `to_session` header or via local
    /// cross-account return routing.
    pub fn offered_session(&self) -> Option<&str> {
        self.to_session
            .as_deref()
            .or(self.local_target_session.as_deref())
    }
}

impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Message")
            .field("id", &self.id)
            .field("thread", &self.thread)
            .field("re", &self.re)
            .field("status", &self.status)
            .field("direction", &self.direction)
            .field("peer", &self.peer)
            .field("from_device", &self.from_device)
            .field("subject", &"<not shown>")
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("attachment_sizes", &self.attachment_sizes)
            .field("envelope_bytes", &self.envelope.envelope.len())
            .field("hub_state", &self.hub_state)
            .field("delivered", &self.delivered)
            .field("phase", &self.phase)
            .field("holder", &self.holder)
            .field("sent_by_session", &self.sent_by_session)
            .field("to_device", &self.to_device)
            .field("to_session", &self.to_session.is_some())
            .field("from_session", &self.from_session.is_some())
            .field("shared", &self.shared)
            .field("local_target_session", &self.local_target_session.is_some())
            .finish()
    }
}

/// Builds a query that selects whole message rows.
macro_rules! select_messages {
    ($rest:literal) => {
        concat!(
            "SELECT id, thread, re, status, direction, peer, from_device, subject, created_at, \
             expires_at, attachment_sizes, envelope, sig, hub_state, delivered, phase, held_by, \
             sent_by_session, to_device, to_session, from_session, shared, \
             local_target_session FROM messages ",
            $rest
        )
    };
}

impl Tx {
    /// Adds a message. An id is never reused: when a message with this id is
    /// stored already, this fails with [`StoreError::AlreadyExists`] and the
    /// stored message stays as it is.
    pub async fn insert_message(&mut self, message: &Message) -> Result<(), StoreError> {
        let attachment_sizes =
            serde_json::to_string(&message.attachment_sizes).map_err(|_| corrupt("message"))?;

        let added = sqlx::query(
            "INSERT INTO messages (id, thread, re, status, direction, peer, from_device, \
             subject, created_at, expires_at, attachment_sizes, envelope, sig, hub_state, \
             delivered, phase, held_by, sent_by_session, to_device, to_session, from_session, \
             shared, local_target_session) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, \
             $17, $18, $19, $20, $21, $22, $23) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(message.id.as_str())
        .bind(message.thread.as_str())
        .bind(message.re.as_ref().map(MessageId::as_str))
        .bind(message.status.map(Status::as_str))
        .bind(message.direction.as_str())
        .bind(message.peer.to_string())
        .bind(message.from_device.as_str())
        .bind(message.subject.as_str())
        .bind(message.created_at.unix())
        .bind(message.expires_at.unix())
        .bind(attachment_sizes)
        .bind(message.envelope.envelope.as_slice())
        .bind(message.envelope.sig.as_bytes().as_slice())
        .bind(message.hub_state.as_str())
        .bind(i64::from(message.delivered))
        .bind(message.phase.as_str())
        .bind(message.holder.as_stored())
        .bind(message.sent_by_session.as_ref().map(SessionId::as_str))
        .bind(message.to_device.as_ref().map(DeviceId::as_str))
        .bind(message.to_session.as_deref())
        .bind(message.from_session.as_deref())
        .bind(i64::from(message.shared))
        .bind(message.local_target_session.as_deref())
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        if added == 0 {
            return Err(StoreError::AlreadyExists {
                what: "a message with this id",
            });
        }
        Ok(())
    }

    /// The message with this id, if this device knows one.
    pub async fn message(&mut self, id: &MessageId) -> Result<Option<Message>, StoreError> {
        let row = sqlx::query(select_messages!("WHERE id = $1"))
            .bind(id.as_str())
            .fetch_optional(self.conn.get()?)
            .await?;
        row.as_ref().map(message_from_row).transpose()
    }

    /// The messages a person can still accept here: incoming ones, also those
    /// to the own account, that are pending on this device, waiting on the
    /// hub, and not yet expired at `now` (section 7, "Expiry is exact").
    ///
    /// A message to the own account is in this list for its sender too. The
    /// caller leaves out the session named in [`Message::sent_by_session`].
    pub async fn messages_waiting(&mut self, now: Timestamp) -> Result<Vec<Message>, StoreError> {
        let rows = sqlx::query(select_messages!(
            "WHERE direction IN ('incoming', 'own') AND phase = 'pending' \
             AND hub_state = 'waiting' AND expires_at > $1 \
             ORDER BY created_at, id"
        ))
        .bind(now.unix())
        .fetch_all(self.conn.get()?)
        .await?;
        messages_from_rows(&rows)
    }

    /// The incoming messages, also those to the own account, that are pending
    /// or accepted on this device: what `handoff inbox` lists as waiting and
    /// claimed.
    pub async fn messages_incoming_open(&mut self) -> Result<Vec<Message>, StoreError> {
        let rows = sqlx::query(select_messages!(
            "WHERE direction IN ('incoming', 'own') AND phase IN ('pending', 'accepted') \
             ORDER BY created_at, id"
        ))
        .fetch_all(self.conn.get()?)
        .await?;
        messages_from_rows(&rows)
    }

    /// The messages that `holder` holds on this device.
    pub async fn messages_held_by(&mut self, holder: &Holder) -> Result<Vec<Message>, StoreError> {
        // `IS` compares like `=` and also matches NULL with NULL, for
        // `Holder::Nobody`.
        let rows = sqlx::query(select_messages!(
            "WHERE held_by IS $1 ORDER BY created_at, id"
        ))
        .bind(holder.as_stored())
        .fetch_all(self.conn.get()?)
        .await?;
        messages_from_rows(&rows)
    }

    /// The messages that anyone holds on this device: a session or the
    /// device itself.
    pub async fn messages_held(&mut self) -> Result<Vec<Message>, StoreError> {
        let rows = sqlx::query(select_messages!(
            "WHERE held_by IS NOT NULL ORDER BY created_at, id"
        ))
        .fetch_all(self.conn.get()?)
        .await?;
        messages_from_rows(&rows)
    }

    /// The messages this account sent, also those to itself, that were
    /// created at `since` or later.
    pub async fn messages_sent_since(
        &mut self,
        since: Timestamp,
    ) -> Result<Vec<Message>, StoreError> {
        let rows = sqlx::query(select_messages!(
            "WHERE direction IN ('sent', 'own') AND created_at >= $1 ORDER BY created_at, id"
        ))
        .bind(since.unix())
        .fetch_all(self.conn.get()?)
        .await?;
        messages_from_rows(&rows)
    }

    /// Every message of one conversation.
    pub async fn messages_in_thread(
        &mut self,
        thread: &MessageId,
    ) -> Result<Vec<Message>, StoreError> {
        let rows = sqlx::query(select_messages!(
            "WHERE thread = $1 ORDER BY created_at, id"
        ))
        .bind(thread.as_str())
        .fetch_all(self.conn.get()?)
        .await?;
        messages_from_rows(&rows)
    }

    /// The messages whose key is still kept although the message is over:
    /// it expired at or before `now`, its state on the hub is final, or it is
    /// closed or rejected on this device. Section 6, "Decrypt once", has the
    /// key deleted for each of them.
    ///
    /// The daemon asks this when it starts and from time to time, and deletes
    /// the key of every message listed. A message expires without any word
    /// from the hub, so nothing else would tell it.
    pub async fn messages_with_a_key_to_delete(
        &mut self,
        now: Timestamp,
    ) -> Result<Vec<Message>, StoreError> {
        // The states are the final ones of section 7. A test holds this list
        // against `MessageState::is_final`.
        let rows = sqlx::query(select_messages!(
            "WHERE id IN (SELECT message_id FROM message_keys) \
             AND (expires_at <= $1 \
                  OR hub_state IN ('done', 'declined', 'failed', 'cancelled', 'expired') \
                  OR phase IN ('closed', 'rejected')) \
             ORDER BY created_at, id"
        ))
        .bind(now.unix())
        .fetch_all(self.conn.get()?)
        .await?;
        messages_from_rows(&rows)
    }

    /// Records the message's state on the hub. Returns whether this device
    /// knows the message.
    ///
    /// A final state does not delete the message's key. Call
    /// [`Tx::delete_message_key`] in the same transaction.
    pub async fn set_message_hub_state(
        &mut self,
        id: &MessageId,
        state: MessageState,
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query("UPDATE messages SET hub_state = $2 WHERE id = $1")
            .bind(id.as_str())
            .bind(state.as_str())
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(changed > 0)
    }

    /// Records whether a device of the recipient has acknowledged the
    /// message. Returns whether this device knows the message.
    pub async fn set_message_delivered(
        &mut self,
        id: &MessageId,
        delivered: bool,
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query("UPDATE messages SET delivered = $2 WHERE id = $1")
            .bind(id.as_str())
            .bind(i64::from(delivered))
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(changed > 0)
    }

    /// Records where the message stands on this device. Returns whether this
    /// device knows the message.
    ///
    /// Closing a message does not delete its key. Call
    /// [`Tx::delete_message_key`] in the same transaction.
    pub async fn set_message_phase(
        &mut self,
        id: &MessageId,
        phase: Phase,
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query("UPDATE messages SET phase = $2 WHERE id = $1")
            .bind(id.as_str())
            .bind(phase.as_str())
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(changed > 0)
    }

    /// Records who holds the message on this device. Returns whether this
    /// device knows the message.
    pub async fn set_message_holder(
        &mut self,
        id: &MessageId,
        holder: &Holder,
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query("UPDATE messages SET held_by = $2 WHERE id = $1")
            .bind(id.as_str())
            .bind(holder.as_stored())
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(changed > 0)
    }

    /// Replaces the envelope of a message this device sent with the one that
    /// is posted, and records its `created_at`. An envelope is signed when
    /// the message is first posted. It is signed again after the hub
    /// answered `stale_devices`, with keys for the devices now listed, and
    /// by a retry that comes 5 minutes or more after it was signed, with a
    /// new `created_at` (section 6, "Sending"). Any other retry posts the
    /// same bytes. Returns whether this device knows the message.
    pub async fn set_message_envelope(
        &mut self,
        id: &MessageId,
        envelope: &SignedEnvelope,
        created_at: Timestamp,
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query(
            "UPDATE messages SET envelope = $2, sig = $3, created_at = $4 WHERE id = $1",
        )
        .bind(id.as_str())
        .bind(envelope.envelope.as_slice())
        .bind(envelope.sig.as_bytes().as_slice())
        .bind(created_at.unix())
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        Ok(changed > 0)
    }

    /// Keeps the message key `K` of a message, sealed with the storage key.
    ///
    /// The message must be in the store ([`StoreError::NoSuchMessage`]), and
    /// a message has one key for good: a second one is refused with
    /// [`StoreError::AlreadyExists`] and the first stays.
    pub async fn put_message_key(
        &mut self,
        id: &MessageId,
        key: &MessageKey,
    ) -> Result<(), StoreError> {
        self.require_message(id).await?;
        let sealed = self.seal(&slots::message_key(id), key.as_bytes());
        let added = sqlx::query(
            "INSERT INTO message_keys (message_id, sealed) VALUES ($1, $2) \
             ON CONFLICT (message_id) DO NOTHING",
        )
        .bind(id.as_str())
        .bind(sealed)
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        if added == 0 {
            return Err(StoreError::AlreadyExists {
                what: "a key for this message",
            });
        }
        Ok(())
    }

    /// The message key of a message, or `None` when none is kept: the
    /// message is closed, or was never decrypted here.
    pub async fn message_key(&mut self, id: &MessageId) -> Result<Option<MessageKey>, StoreError> {
        let what = "message key";
        let sealed: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT sealed FROM message_keys WHERE message_id = $1")
                .bind(id.as_str())
                .fetch_optional(self.conn.get()?)
                .await?;
        let Some(sealed) = sealed else {
            return Ok(None);
        };
        let key = self.unseal(&slots::message_key(id), &sealed, what)?;
        MessageKey::from_slice(&key)
            .map(Some)
            .map_err(|_| corrupt(what))
    }

    /// Deletes the message key of a message, as section 6 asks when the
    /// message is closed, declined, cancelled or expired. The message's row
    /// stays. Returns whether a key was kept.
    ///
    /// Once the transaction is committed, the key is gone from the file for
    /// good, and so is every earlier ratchet record that could have derived
    /// it again: see [`Tx::commit`].
    pub async fn delete_message_key(&mut self, id: &MessageId) -> Result<bool, StoreError> {
        // Noted before the key is deleted, and taken back only when there
        // turned out to be none. So it holds also if this call is dropped
        // while the statement is on its way.
        let noted_before = self.removed_a_sealed_value;
        self.removed_a_sealed_value = true;
        let deleted = sqlx::query("DELETE FROM message_keys WHERE message_id = $1")
            .bind(id.as_str())
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        if deleted == 0 {
            self.removed_a_sealed_value = noted_before;
        }
        Ok(deleted > 0)
    }

    /// Fails with [`StoreError::NoSuchMessage`] unless the message is in the
    /// store. A key, an outbox entry and a re-key count belong to a message.
    pub(super) async fn require_message(&mut self, id: &MessageId) -> Result<(), StoreError> {
        let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM messages WHERE id = $1")
            .bind(id.as_str())
            .fetch_optional(self.conn.get()?)
            .await?;
        known.map(|_| ()).ok_or(StoreError::NoSuchMessage)
    }
}

fn message_from_row(row: &SqliteRow) -> Result<Message, StoreError> {
    let what = "message";
    /// Whatever was wrong with a column, the row is not one this version
    /// wrote. The error says so and repeats nothing of the row.
    fn bad<E>(_: E) -> StoreError {
        corrupt("message")
    }

    let id: String = column(row, "id", what)?;
    let thread: String = column(row, "thread", what)?;
    let re: Option<String> = column(row, "re", what)?;
    let status: Option<String> = column(row, "status", what)?;
    let direction: String = column(row, "direction", what)?;
    let peer: String = column(row, "peer", what)?;
    let from_device: String = column(row, "from_device", what)?;
    let created_at: i64 = column(row, "created_at", what)?;
    let expires_at: i64 = column(row, "expires_at", what)?;
    let attachment_sizes: String = column(row, "attachment_sizes", what)?;
    let sig: Vec<u8> = column(row, "sig", what)?;
    let hub_state: String = column(row, "hub_state", what)?;
    let delivered: i64 = column(row, "delivered", what)?;
    let phase: String = column(row, "phase", what)?;
    let held_by: Option<String> = column(row, "held_by", what)?;
    let sent_by_session: Option<String> = column(row, "sent_by_session", what)?;
    let to_device: Option<String> = column(row, "to_device", what)?;
    let shared: i64 = column(row, "shared", what)?;

    let attachment_sizes: Vec<u64> = serde_json::from_str(&attachment_sizes).map_err(bad)?;
    Ok(Message {
        id: MessageId::parse(&id).map_err(bad)?,
        thread: MessageId::parse(&thread).map_err(bad)?,
        re: re
            .map(|re| MessageId::parse(&re))
            .transpose()
            .map_err(bad)?,
        status: status
            .map(|status| Status::parse(&status))
            .transpose()
            .map_err(bad)?,
        direction: Direction::parse(&direction).ok_or_else(|| corrupt(what))?,
        peer: Address::parse(&peer).map_err(bad)?,
        from_device: DeviceId::parse(&from_device).map_err(bad)?,
        subject: column(row, "subject", what)?,
        created_at: Timestamp::from_unix(created_at).map_err(bad)?,
        expires_at: Timestamp::from_unix(expires_at).map_err(bad)?,
        attachment_sizes,
        envelope: SignedEnvelope {
            envelope: column(row, "envelope", what)?,
            sig: signature(&sig, what)?,
        },
        hub_state: MessageState::parse(&hub_state).map_err(bad)?,
        delivered: delivered != 0,
        phase: Phase::parse(&phase).ok_or_else(|| corrupt(what))?,
        holder: Holder::from_stored(held_by.as_deref()).ok_or_else(|| corrupt(what))?,
        sent_by_session: sent_by_session
            .map(|session| SessionId::parse(&session))
            .transpose()
            .map_err(bad)?,
        to_device: to_device
            .map(|device| DeviceId::parse(&device))
            .transpose()
            .map_err(bad)?,
        to_session: column(row, "to_session", what)?,
        from_session: column(row, "from_session", what)?,
        shared: shared != 0,
        local_target_session: column(row, "local_target_session", what)?,
    })
}

fn messages_from_rows(rows: &[SqliteRow]) -> Result<Vec<Message>, StoreError> {
    rows.iter().map(message_from_row).collect()
}

#[cfg(test)]
mod tests {
    use handoff_core::header::Status;

    use super::super::testing::*;
    use super::*;

    /// The ids of a listing, as the numbers the test messages were made with.
    fn numbers(messages: &[Message]) -> Vec<u64> {
        messages
            .iter()
            .map(|message| number_of(&message.id))
            .collect()
    }

    async fn insert_all(tx: &mut Tx, messages: &[Message]) {
        for message in messages {
            tx.insert_message(message).await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_message_this_device_does_not_know_is_none() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.message(&message_id(1)).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_message_comes_back_exactly_as_it_was_stored() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let plain = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");

        // A reply with everything set that a row can hold.
        let mut reply = reply_to(&plain, &me, &elena, Direction::Sent, 2, Some(Status::Done));
        reply.subject =
            "Antwort: \"erledigt\" – ünïcode, 'quotes'; DROP TABLE messages;".to_owned();
        reply.hub_state = MessageState::Claimed;
        reply.delivered = true;
        reply.phase = Phase::Accepted;
        reply.holder = Holder::Session(SessionId::parse("ses_7k2m9q4x1c8p").unwrap());
        reply.sent_by_session = Some(SessionId::parse("ses_a1b2c3d4e5f6").unwrap());
        assert_eq!(reply.attachment_sizes, [100_000, 200_000]);

        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &[plain.clone(), reply.clone()]).await;
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.message(&plain.id).await.unwrap().unwrap(), plain);
        assert_eq!(tx.message(&reply.id).await.unwrap().unwrap(), reply);
    }

    #[tokio::test]
    async fn the_stored_envelope_is_the_signed_bytes_and_still_verifies() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&stored).await.unwrap();

        let read = tx.message(&stored.id).await.unwrap().unwrap();
        let envelope = read
            .envelope
            .verify(&elena.address, &elena.device_list(1))
            .unwrap();
        assert_eq!(envelope.id, stored.id);
        assert_eq!(envelope.from_device, read.from_device);
        assert_eq!(envelope.created_at, read.created_at);
        assert_eq!(envelope.expires_at, read.expires_at);
    }

    #[tokio::test]
    async fn every_direction_phase_holder_state_and_status_is_kept() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let first = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut stored = vec![first.clone()];
        let mut number = 1;
        let mut next = |change: &dyn Fn(&mut Message)| {
            number += 1;
            let mut message = message(
                &elena,
                &me,
                Direction::Incoming,
                number,
                "2026-11-23T10:15:00Z",
            );
            change(&mut message);
            stored.push(message);
        };

        for direction in [Direction::Incoming, Direction::Sent, Direction::Own] {
            next(&|message| message.direction = direction);
        }
        for phase in [
            Phase::Pending,
            Phase::Accepted,
            Phase::Closed,
            Phase::Rejected,
        ] {
            next(&|message| message.phase = phase);
        }
        for holder in [
            Holder::Nobody,
            Holder::Device,
            Holder::Session(SessionId::generate()),
        ] {
            next(&|message| message.holder = holder.clone());
        }
        for state in [
            MessageState::Waiting,
            MessageState::Claimed,
            MessageState::Done,
            MessageState::Declined,
            MessageState::Failed,
            MessageState::Cancelled,
            MessageState::Expired,
        ] {
            next(&|message| message.hub_state = state);
        }
        for delivered in [false, true] {
            next(&|message| message.delivered = delivered);
        }
        next(&|message| {
            message.subject = String::new();
            message.attachment_sizes.clear();
        });
        for status in [
            None,
            Some(Status::Working),
            Some(Status::Done),
            Some(Status::Declined),
            Some(Status::Failed),
            Some(Status::Cancelled),
        ] {
            number += 1;
            stored.push(reply_to(
                &first,
                &me,
                &elena,
                Direction::Sent,
                number,
                status,
            ));
        }

        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &stored).await;
        for message in &stored {
            assert_eq!(
                tx.message(&message.id).await.unwrap().as_ref(),
                Some(message)
            );
        }
    }

    #[tokio::test]
    async fn a_second_message_with_the_same_id_is_refused_and_the_first_stays() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let first = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&first).await.unwrap();

        // The same id with other bytes: section 6 calls this a duplicate.
        let mut other = message(&elena, &me, Direction::Incoming, 1, "2026-11-24T08:00:00Z");
        other.subject = "another message under the same id".to_owned();
        let error = tx.insert_message(&other).await.unwrap_err();

        assert!(
            matches!(error, StoreError::AlreadyExists { .. }),
            "{error:?}"
        );
        assert!(tx.insert_message(&first).await.is_err());
        assert_eq!(tx.message(&first.id).await.unwrap().unwrap(), first);
    }

    #[tokio::test]
    async fn listings_are_ordered_by_created_at_and_then_by_id() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        // Stored in an order that is neither by time nor by id.
        let stored = [
            message(&elena, &me, Direction::Incoming, 5, "2026-11-23T10:15:00Z"),
            message(&elena, &me, Direction::Incoming, 2, "2026-11-23T10:15:01Z"),
            message(&elena, &me, Direction::Incoming, 9, "2026-11-23T10:14:59Z"),
            message(&elena, &me, Direction::Incoming, 3, "2026-11-23T10:15:00Z"),
            message(&elena, &me, Direction::Incoming, 4, "2026-11-23T10:15:00Z"),
        ];
        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &stored).await;

        let now = time("2026-11-24T00:00:00Z");
        assert_eq!(
            numbers(&tx.messages_waiting(now).await.unwrap()),
            [9, 3, 4, 5, 2]
        );
        assert_eq!(
            numbers(&tx.messages_incoming_open().await.unwrap()),
            [9, 3, 4, 5, 2]
        );
        assert_eq!(
            numbers(&tx.messages_held_by(&Holder::Nobody).await.unwrap()),
            [9, 3, 4, 5, 2]
        );
    }

    #[tokio::test]
    async fn waiting_lists_what_a_person_can_still_accept_here() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let at = "2026-11-23T10:15:00Z";
        let incoming = |n| message(&elena, &me, Direction::Incoming, n, at);
        let mut stored = vec![incoming(1)];

        let mut own = message(&me, &me, Direction::Own, 2, at);
        own.sent_by_session = Some(SessionId::generate());
        stored.push(own);

        stored.push(message(&me, &elena, Direction::Sent, 3, at));

        let mut claimed_elsewhere = incoming(4);
        claimed_elsewhere.hub_state = MessageState::Claimed;
        stored.push(claimed_elsewhere);

        let mut accepted = incoming(5);
        accepted.phase = Phase::Accepted;
        accepted.hub_state = MessageState::Claimed;
        accepted.holder = Holder::Device;
        stored.push(accepted);

        let mut closed = incoming(6);
        closed.phase = Phase::Closed;
        closed.hub_state = MessageState::Cancelled;
        stored.push(closed);

        let mut rejected = incoming(7);
        rejected.phase = Phase::Rejected;
        stored.push(rejected);

        // Expires 7 days after it was created, like the others, but was
        // created a week earlier.
        stored.push(message(
            &elena,
            &me,
            Direction::Incoming,
            8,
            "2026-11-16T10:15:00Z",
        ));

        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &stored).await;

        let now = time("2026-11-23T10:15:00Z");
        assert_eq!(numbers(&tx.messages_waiting(now).await.unwrap()), [1, 2]);
        // One second earlier, message 8 had not expired yet.
        let earlier = time("2026-11-23T10:14:59Z");
        assert_eq!(
            numbers(&tx.messages_waiting(earlier).await.unwrap()),
            [8, 1, 2]
        );
        // Once everything has expired, nothing waits.
        let later = time("2026-12-01T00:00:00Z");
        assert!(tx.messages_waiting(later).await.unwrap().is_empty());

        // The inbox also shows what is claimed, here or elsewhere, and what
        // has expired but is not closed yet.
        assert_eq!(
            numbers(&tx.messages_incoming_open().await.unwrap()),
            [8, 1, 2, 4, 5]
        );
    }

    #[tokio::test]
    async fn held_by_lists_what_one_holder_holds() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let at = "2026-11-23T10:15:00Z";
        let session_a = SessionId::parse("ses_aaaaaaaaaaaa").unwrap();
        let session_b = SessionId::parse("ses_bbbbbbbbbbbb").unwrap();
        let held = |n, holder: Holder| {
            let mut message = message(&elena, &me, Direction::Incoming, n, at);
            message.phase = Phase::Accepted;
            message.hub_state = MessageState::Claimed;
            message.holder = holder;
            message
        };
        let stored = [
            held(1, Holder::Session(session_a.clone())),
            held(2, Holder::Session(session_b.clone())),
            held(3, Holder::Device),
            held(4, Holder::Session(session_a.clone())),
            message(&elena, &me, Direction::Incoming, 5, at),
        ];
        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &stored).await;

        let by = |holder: Holder| holder;
        assert_eq!(
            numbers(
                &tx.messages_held_by(&by(Holder::Session(session_a)))
                    .await
                    .unwrap()
            ),
            [1, 4]
        );
        assert_eq!(
            numbers(
                &tx.messages_held_by(&by(Holder::Session(session_b)))
                    .await
                    .unwrap()
            ),
            [2]
        );
        assert_eq!(
            numbers(&tx.messages_held_by(&Holder::Device).await.unwrap()),
            [3]
        );
        assert_eq!(
            numbers(&tx.messages_held_by(&Holder::Nobody).await.unwrap()),
            [5]
        );
        assert!(
            tx.messages_held_by(&Holder::Session(SessionId::generate()))
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(numbers(&tx.messages_held().await.unwrap()), [1, 2, 3, 4]);
    }

    #[tokio::test]
    async fn sent_since_lists_what_this_account_sent_from_a_time_on() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = [
            message(&me, &elena, Direction::Sent, 1, "2026-11-20T09:00:00Z"),
            message(&me, &elena, Direction::Sent, 2, "2026-11-23T10:15:00Z"),
            message(&me, &me, Direction::Own, 3, "2026-11-23T10:15:01Z"),
            message(&elena, &me, Direction::Incoming, 4, "2026-11-23T11:00:00Z"),
            message(&me, &elena, Direction::Sent, 5, "2026-11-23T10:14:59Z"),
        ];
        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &stored).await;

        let since = |text| time(text);
        assert_eq!(
            numbers(
                &tx.messages_sent_since(since("2026-11-23T10:15:00Z"))
                    .await
                    .unwrap()
            ),
            [2, 3]
        );
        assert_eq!(
            numbers(
                &tx.messages_sent_since(since("2026-11-01T00:00:00Z"))
                    .await
                    .unwrap()
            ),
            [1, 5, 2, 3]
        );
        assert!(
            tx.messages_sent_since(since("2026-11-24T00:00:00Z"))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn in_thread_lists_a_conversation_in_order() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let first = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut answer = reply_to(&first, &me, &elena, Direction::Sent, 3, None);
        answer.created_at = time("2026-11-23T10:20:00Z");
        let mut done = reply_to(&first, &me, &elena, Direction::Sent, 2, Some(Status::Done));
        done.created_at = time("2026-11-23T10:30:00Z");
        let unrelated = message(&elena, &me, Direction::Incoming, 4, "2026-11-23T10:25:00Z");
        let mut tx = test.store.begin().await.unwrap();
        insert_all(
            &mut tx,
            &[
                done.clone(),
                unrelated.clone(),
                answer.clone(),
                first.clone(),
            ],
        )
        .await;

        assert_eq!(
            numbers(&tx.messages_in_thread(&first.id).await.unwrap()),
            [1, 3, 2]
        );
        assert_eq!(
            numbers(&tx.messages_in_thread(&unrelated.id).await.unwrap()),
            [4]
        );
        assert!(
            tx.messages_in_thread(&message_id(99))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn each_setter_changes_its_one_aspect_and_nothing_else() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let original = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let untouched = message(&elena, &me, Direction::Incoming, 2, "2026-11-23T10:15:00Z");
        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &[original.clone(), untouched.clone()]).await;
        let id = &original.id;
        let mut expected = original.clone();

        assert!(
            tx.set_message_hub_state(id, MessageState::Claimed)
                .await
                .unwrap()
        );
        expected.hub_state = MessageState::Claimed;
        assert_eq!(tx.message(id).await.unwrap().unwrap(), expected);

        assert!(tx.set_message_delivered(id, true).await.unwrap());
        expected.delivered = true;
        assert_eq!(tx.message(id).await.unwrap().unwrap(), expected);

        assert!(tx.set_message_phase(id, Phase::Accepted).await.unwrap());
        expected.phase = Phase::Accepted;
        assert_eq!(tx.message(id).await.unwrap().unwrap(), expected);

        let session = Holder::Session(SessionId::generate());
        assert!(tx.set_message_holder(id, &session).await.unwrap());
        expected.holder = session;
        assert_eq!(tx.message(id).await.unwrap().unwrap(), expected);

        assert!(tx.set_message_holder(id, &Holder::Device).await.unwrap());
        expected.holder = Holder::Device;
        assert_eq!(tx.message(id).await.unwrap().unwrap(), expected);

        assert!(tx.set_message_holder(id, &Holder::Nobody).await.unwrap());
        expected.holder = Holder::Nobody;
        assert_eq!(tx.message(id).await.unwrap().unwrap(), expected);

        assert!(tx.set_message_delivered(id, false).await.unwrap());
        expected.delivered = false;
        assert_eq!(tx.message(id).await.unwrap().unwrap(), expected);

        assert_eq!(
            tx.message(&untouched.id).await.unwrap().unwrap(),
            untouched,
            "another message is never touched"
        );
    }

    #[tokio::test]
    async fn setters_report_a_message_this_device_does_not_know() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let other = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let unknown = message_id(7);

        assert!(
            !tx.set_message_hub_state(&unknown, MessageState::Done)
                .await
                .unwrap()
        );
        assert!(!tx.set_message_delivered(&unknown, true).await.unwrap());
        assert!(!tx.set_message_phase(&unknown, Phase::Closed).await.unwrap());
        assert!(
            !tx.set_message_holder(&unknown, &Holder::Device)
                .await
                .unwrap()
        );
        assert!(
            !tx.set_message_envelope(&unknown, &other.envelope, other.created_at)
                .await
                .unwrap()
        );
        assert_eq!(tx.message(&unknown).await.unwrap(), None);
    }

    #[tokio::test]
    async fn an_envelope_signed_again_replaces_the_old_one_and_its_created_at() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let original = message(&me, &elena, Direction::Sent, 1, "2026-11-23T10:15:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&original).await.unwrap();

        // The same message, signed again 11 minutes later.
        let again = message(&me, &elena, Direction::Sent, 1, "2026-11-23T10:26:00Z");
        assert_ne!(again.envelope, original.envelope);
        assert!(
            tx.set_message_envelope(&original.id, &again.envelope, again.created_at)
                .await
                .unwrap()
        );

        let mut expected = original.clone();
        expected.envelope = again.envelope.clone();
        expected.created_at = time("2026-11-23T10:26:00Z");
        let read = tx.message(&original.id).await.unwrap().unwrap();
        assert_eq!(read, expected);
        assert_eq!(
            read.expires_at, original.expires_at,
            "expires_at stays as it was (section 6, Sending)"
        );
        assert!(
            read.envelope
                .verify(&me.address, &me.device_list(1))
                .is_ok()
        );
    }

    #[tokio::test]
    async fn a_message_key_is_kept_until_it_is_deleted_and_the_message_stays() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let other = message(&elena, &me, Direction::Incoming, 2, "2026-11-23T10:15:00Z");
        let key = MessageKey::generate();
        let other_key = MessageKey::generate();
        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &[stored.clone(), other.clone()]).await;
        assert!(tx.message_key(&stored.id).await.unwrap().is_none());
        assert!(!tx.delete_message_key(&stored.id).await.unwrap());

        tx.put_message_key(&stored.id, &key).await.unwrap();
        tx.put_message_key(&other.id, &other_key).await.unwrap();
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(
            tx.message_key(&stored.id)
                .await
                .unwrap()
                .unwrap()
                .as_bytes(),
            key.as_bytes()
        );

        // The message closes: its key goes, its row stays.
        assert!(
            tx.set_message_phase(&stored.id, Phase::Closed)
                .await
                .unwrap()
        );
        assert!(tx.delete_message_key(&stored.id).await.unwrap());
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        assert!(tx.message_key(&stored.id).await.unwrap().is_none());
        assert!(!tx.delete_message_key(&stored.id).await.unwrap());
        let mut closed = stored.clone();
        closed.phase = Phase::Closed;
        assert_eq!(tx.message(&stored.id).await.unwrap().unwrap(), closed);
        assert_eq!(
            tx.message_key(&other.id).await.unwrap().unwrap().as_bytes(),
            other_key.as_bytes(),
            "the key of another message is not touched"
        );
    }

    #[tokio::test]
    async fn a_key_needs_its_message_and_a_message_has_one_key_for_good() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let key = MessageKey::generate();
        let mut tx = test.store.begin().await.unwrap();

        let error = tx.put_message_key(&stored.id, &key).await.unwrap_err();
        assert!(matches!(error, StoreError::NoSuchMessage), "{error:?}");
        assert!(tx.message_key(&stored.id).await.unwrap().is_none());

        tx.insert_message(&stored).await.unwrap();
        tx.put_message_key(&stored.id, &key).await.unwrap();
        let error = tx
            .put_message_key(&stored.id, &MessageKey::generate())
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::AlreadyExists { .. }),
            "{error:?}"
        );
        assert_eq!(
            tx.message_key(&stored.id)
                .await
                .unwrap()
                .unwrap()
                .as_bytes(),
            key.as_bytes()
        );
    }

    #[tokio::test]
    async fn messages_with_a_key_to_delete_lists_the_expired_ones_that_still_have_a_key() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        // Each expires 7 days after it was created.
        let stored = [
            message(&elena, &me, Direction::Incoming, 1, "2026-11-16T10:15:00Z"),
            message(&me, &elena, Direction::Sent, 2, "2026-11-16T10:15:01Z"),
            message(&elena, &me, Direction::Incoming, 3, "2026-11-10T00:00:00Z"),
            message(&elena, &me, Direction::Incoming, 4, "2026-11-10T00:00:01Z"),
        ];
        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &stored).await;
        for message in &stored[..3] {
            tx.put_message_key(&message.id, &MessageKey::generate())
                .await
                .unwrap();
        }

        let at = |text| time(text);
        // Message 4 expired long ago but has no key: nothing is left to do.
        assert_eq!(
            numbers(
                &tx.messages_with_a_key_to_delete(at("2026-11-23T10:14:59Z"))
                    .await
                    .unwrap()
            ),
            [3]
        );
        // A message is expired from the moment expires_at passes.
        assert_eq!(
            numbers(
                &tx.messages_with_a_key_to_delete(at("2026-11-23T10:15:00Z"))
                    .await
                    .unwrap()
            ),
            [3, 1]
        );
        assert_eq!(
            numbers(
                &tx.messages_with_a_key_to_delete(at("2026-11-23T10:15:01Z"))
                    .await
                    .unwrap()
            ),
            [3, 1, 2]
        );

        tx.delete_message_key(&stored[2].id).await.unwrap();
        assert_eq!(
            numbers(
                &tx.messages_with_a_key_to_delete(at("2026-11-23T10:15:00Z"))
                    .await
                    .unwrap()
            ),
            [1]
        );
    }

    #[tokio::test]
    async fn messages_with_a_key_to_delete_lists_every_message_that_is_over_and_still_has_a_key() {
        // Section 6, "Decrypt once": the key goes when the message is closed,
        // declined, cancelled or expired. This is what the daemon asks to
        // find a key it has not deleted yet, for whatever reason.
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let created = "2026-11-23T10:15:00Z";
        let long_before_expiry = time("2026-11-23T10:16:00Z");
        let all_states = [
            MessageState::Waiting,
            MessageState::Claimed,
            MessageState::Done,
            MessageState::Declined,
            MessageState::Failed,
            MessageState::Cancelled,
            MessageState::Expired,
        ];

        let mut tx = test.store.begin().await.unwrap();
        let mut number = 0;
        let mut expected = Vec::new();
        // Every state the hub knows: the final ones are over.
        for state in all_states {
            number += 1;
            let mut stored = message(&elena, &me, Direction::Incoming, number, created);
            stored.hub_state = state;
            tx.insert_message(&stored).await.unwrap();
            tx.put_message_key(&stored.id, &MessageKey::generate())
                .await
                .unwrap();
            if state.is_final() {
                expected.push(number);
            }
        }
        // Every phase: closed and rejected are over, whatever the hub said last.
        for phase in [
            Phase::Pending,
            Phase::Accepted,
            Phase::Closed,
            Phase::Rejected,
        ] {
            number += 1;
            let mut stored = message(&me, &elena, Direction::Sent, number, created);
            stored.phase = phase;
            tx.insert_message(&stored).await.unwrap();
            tx.put_message_key(&stored.id, &MessageKey::generate())
                .await
                .unwrap();
            if matches!(phase, Phase::Closed | Phase::Rejected) {
                expected.push(number);
            }
        }
        // Over, and no key: nothing to do.
        number += 1;
        let mut without_key = message(&elena, &me, Direction::Incoming, number, created);
        without_key.hub_state = MessageState::Done;
        without_key.phase = Phase::Closed;
        tx.insert_message(&without_key).await.unwrap();

        assert_eq!(
            numbers(
                &tx.messages_with_a_key_to_delete(long_before_expiry)
                    .await
                    .unwrap()
            ),
            expected
        );
        assert_eq!(expected, [3, 4, 5, 6, 7, 10, 11]);

        // Deleting the keys empties the list, and the messages stay.
        for n in &expected {
            assert!(tx.delete_message_key(&message_id(*n)).await.unwrap());
        }
        assert!(
            tx.messages_with_a_key_to_delete(long_before_expiry)
                .await
                .unwrap()
                .is_empty()
        );
        for n in 1..=number {
            assert!(tx.message(&message_id(n)).await.unwrap().is_some());
        }
    }

    /// The sealed key of a message, as it lies in the table.
    async fn sealed_key(tx: &mut Tx, id: &MessageId) -> Vec<u8> {
        sqlx::query_scalar("SELECT sealed FROM message_keys WHERE message_id = $1")
            .bind(id.as_str())
            .fetch_one(tx.conn.raw())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_message_key_is_sealed_for_the_slot_of_its_message() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let key = MessageKey::generate();
        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&stored).await.unwrap();
        tx.put_message_key(&stored.id, &key).await.unwrap();

        let sealed = sealed_key(&mut tx, &stored.id).await;
        assert_eq!(sealed.len(), 32 + crate::storage_key::SEAL_OVERHEAD);
        assert_eq!(
            tx.key
                .open(&format!("message-key/{}", stored.id), &sealed)
                .unwrap()
                .as_slice(),
            key.as_bytes()
        );
    }

    #[tokio::test]
    async fn a_key_moved_to_another_message_does_not_open() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let one = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let two = message(&elena, &me, Direction::Incoming, 2, "2026-11-23T10:15:00Z");
        let mut tx = test.store.begin().await.unwrap();
        insert_all(&mut tx, &[one.clone(), two.clone()]).await;
        tx.put_message_key(&one.id, &MessageKey::generate())
            .await
            .unwrap();
        tx.put_message_key(&two.id, &MessageKey::generate())
            .await
            .unwrap();

        // Someone who can write the file gives message 2 the key of message 1.
        let sealed_one = sealed_key(&mut tx, &one.id).await;
        sqlx::query("UPDATE message_keys SET sealed = $1 WHERE message_id = $2")
            .bind(sealed_one)
            .bind(two.id.as_str())
            .execute(tx.conn.raw())
            .await
            .unwrap();

        let error = tx.message_key(&two.id).await.unwrap_err();
        assert!(matches!(error, StoreError::Unsealable { .. }), "{error:?}");
        assert!(tx.message_key(&one.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_tampered_or_malformed_key_is_an_error_and_never_a_key() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&stored).await.unwrap();
        tx.put_message_key(&stored.id, &MessageKey::generate())
            .await
            .unwrap();
        let slot = format!("message-key/{}", stored.id);
        let update = "UPDATE message_keys SET sealed = $1";

        let mut tampered = sealed_key(&mut tx, &stored.id).await;
        tampered[30] ^= 1;
        sqlx::query(update)
            .bind(tampered)
            .execute(tx.conn.raw())
            .await
            .unwrap();
        let error = tx.message_key(&stored.id).await.unwrap_err();
        assert!(matches!(error, StoreError::Unsealable { .. }), "{error:?}");

        // Sealed correctly, but not 32 bytes.
        let short = tx.key.seal(&slot, &[7u8; 31]);
        sqlx::query(update)
            .bind(short)
            .execute(tx.conn.raw())
            .await
            .unwrap();
        let error = tx.message_key(&stored.id).await.unwrap_err();
        assert!(matches!(error, StoreError::Corrupt { .. }), "{error:?}");
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("7, 7"), "{shown}");
    }

    #[tokio::test]
    async fn a_message_key_is_not_in_store_db_in_the_clear() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let key = MessageKey::generate();
        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&stored).await.unwrap();
        tx.put_message_key(&stored.id, &key).await.unwrap();
        tx.commit().await.unwrap();

        let file = store_files(&test.home);
        assert!(
            contains(&file, stored.subject.as_bytes()),
            "the scan reads the file the store wrote: the subject is in the clear"
        );
        assert!(!contains(&file, key.as_bytes()));
    }

    #[tokio::test]
    async fn no_deleted_message_key_stays_in_the_file_however_the_keys_came_and_went() {
        // Keys are added and deleted in an order that makes the table grow,
        // shrink and rebalance. Whatever was deleted must be gone.
        const MESSAGES: u64 = 120;
        const ROUNDS: usize = 260;
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let mut tx = test.store.begin().await.unwrap();
        for n in 1..=MESSAGES {
            let stored = message(&elena, &me, Direction::Incoming, n, "2026-11-23T10:15:00Z");
            tx.insert_message(&stored).await.unwrap();
        }
        tx.commit().await.unwrap();

        // A fixed sequence, so that every run lays the pages out the same way.
        let mut state: u64 = 5;
        let mut next = |limit: u64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % limit
        };
        let mut kept: std::collections::BTreeMap<u64, Vec<u8>> = Default::default();
        let mut deleted: Vec<Vec<u8>> = Vec::new();
        for _ in 0..ROUNDS {
            let n = 1 + next(MESSAGES);
            let id = message_id(n);
            let mut tx = test.store.begin().await.unwrap();
            match kept.remove(&n) {
                Some(sealed) => {
                    assert!(tx.delete_message_key(&id).await.unwrap());
                    deleted.push(sealed);
                }
                None => {
                    tx.put_message_key(&id, &MessageKey::generate())
                        .await
                        .unwrap();
                    kept.insert(n, sealed_key(&mut tx, &id).await);
                }
            }
            tx.commit().await.unwrap();
        }
        assert!(deleted.len() > 60 && kept.len() > 30);

        assert_only_store_db(&test.home);
        let file = store_files(&test.home);
        for sealed in &deleted {
            assert!(
                !contains(&file, sealed),
                "a deleted key is still in the file"
            );
            assert!(
                !contains(&file, &sealed[..24]),
                "the nonce of a deleted key"
            );
            assert!(
                !contains(&file, &sealed[24..56]),
                "the ciphertext of a deleted key"
            );
        }
        // What was kept is there, in the file and through the store.
        let mut tx = test.store.begin().await.unwrap();
        for (n, sealed) in &kept {
            assert!(contains(&file, sealed));
            assert!(tx.message_key(&message_id(*n)).await.unwrap().is_some());
        }
        for n in 1..=MESSAGES {
            if !kept.contains_key(&n) {
                assert!(tx.message_key(&message_id(n)).await.unwrap().is_none());
            }
        }
    }

    #[tokio::test]
    async fn a_deleted_message_key_is_overwritten_in_the_file() {
        // Section 6, "Decrypt once": deleting K has to mean that a copy of
        // the file taken afterwards does not hold it any more, not even
        // sealed, because whoever copies the file may have the storage key.
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let mut tx = test.store.begin().await.unwrap();
        let mut sealed = Vec::new();
        for n in 1..=40 {
            let stored = message(&elena, &me, Direction::Incoming, n, "2026-11-23T10:15:00Z");
            tx.insert_message(&stored).await.unwrap();
            tx.put_message_key(&stored.id, &MessageKey::generate())
                .await
                .unwrap();
            sealed.push(sealed_key(&mut tx, &stored.id).await);
        }
        tx.commit().await.unwrap();

        let before = store_files(&test.home);
        for (n, sealed) in sealed.iter().enumerate() {
            assert!(
                contains(&before, sealed),
                "key {n} is in the file while kept"
            );
        }

        // Every second message closes.
        let mut tx = test.store.begin().await.unwrap();
        for n in (1..=40).step_by(2) {
            assert!(tx.delete_message_key(&message_id(n)).await.unwrap());
        }
        tx.commit().await.unwrap();

        assert_only_store_db(&test.home);
        let after = store_files(&test.home);
        for (index, sealed) in sealed.iter().enumerate() {
            let n = index as u64 + 1;
            if n % 2 == 1 {
                assert!(
                    !contains(&after, sealed),
                    "the deleted key of message {n} is still in the file"
                );
                // Not a recognisable part of it either.
                assert!(!contains(&after, &sealed[..24]), "nonce of key {n}");
                assert!(!contains(&after, &sealed[24..56]), "ciphertext of key {n}");
            } else {
                assert!(contains(&after, sealed), "the kept key of message {n}");
            }
        }
    }

    #[tokio::test]
    async fn a_stored_row_that_cannot_be_read_is_an_error() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        for damage in [
            "UPDATE messages SET hub_state = 'unheard-of'",
            "UPDATE messages SET peer = 'not an address'",
            "UPDATE messages SET attachment_sizes = '[not json'",
            "UPDATE messages SET attachment_sizes = '[-1]'",
            "UPDATE messages SET attachment_sizes = '[\"2048\"]'",
            "UPDATE messages SET sig = x'00'",
            "UPDATE messages SET held_by = 'someone'",
            "UPDATE messages SET thread = 'msg_x'",
            // Text that is not UTF-8, which SQLite stores as it is given.
            "UPDATE messages SET subject = CAST(x'ff' AS TEXT)",
            "UPDATE messages SET re = CAST(x'ff' AS TEXT)",
            "UPDATE messages SET sent_by_session = CAST(x'ff' AS TEXT)",
        ] {
            let mut tx = test.store.begin().await.unwrap();
            tx.insert_message(&stored).await.unwrap();
            sqlx::query(damage).execute(tx.conn.raw()).await.unwrap();

            let error = tx.message(&stored.id).await.unwrap_err();
            assert!(
                matches!(error, StoreError::Corrupt { what: "message" }),
                "{damage}: {error:?}"
            );
            let error = tx.messages_incoming_open().await.unwrap_err();
            assert!(
                matches!(error, StoreError::Corrupt { what: "message" }),
                "{damage}: {error:?}"
            );
            let waiting = tx.messages_waiting(time("2026-11-23T10:15:00Z")).await;
            if damage.contains("hub_state") {
                // With that state it is not a waiting message, so the list
                // of those does not read the row.
                assert!(waiting.unwrap().is_empty(), "{damage}");
            } else {
                assert!(
                    matches!(waiting, Err(StoreError::Corrupt { what: "message" })),
                    "{damage}: {waiting:?}"
                );
            }
            // Dropped: the damage is not committed.
        }
    }

    #[tokio::test]
    async fn the_schema_refuses_values_that_no_method_writes() {
        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let stored = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&stored).await.unwrap();
        for refused in [
            "UPDATE messages SET direction = 'sideways'",
            "UPDATE messages SET phase = 'done'",
            "UPDATE messages SET delivered = 2",
            "UPDATE messages SET created_at = 'yesterday'",
            "INSERT INTO outbox (message_id, body, attempts, next_attempt_at) \
             VALUES ('msg_unknown', x'00', 0, 0)",
            "INSERT INTO rekeys (message_id, device_id, sent) VALUES ('msg_unknown', 'dev_x', 1)",
        ] {
            assert!(
                sqlx::query(refused).execute(tx.conn.raw()).await.is_err(),
                "{refused}"
            );
        }
    }

    #[tokio::test]
    async fn of_a_header_only_the_subject_and_the_sizes_of_the_files_reach_store_db() {
        // Section 9: before a message is accepted, only its id, sender,
        // subject and sizes are kept. A file name is text the sender wrote,
        // and section 10 shows none of it before a person has approved.
        use handoff_core::encoding::Sha256Hex;
        use handoff_core::header::Attachment;

        let test = TestStore::new().await;
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let original = message(&me, &elena, Direction::Sent, 1, "2026-11-23T10:15:00Z");
        // A message with two files, for its envelope.
        let two_files = reply_to(&original, &elena, &me, Direction::Incoming, 2, None);
        let envelope = two_files
            .envelope
            .verify(&elena.address, &elena.device_list(1))
            .unwrap();
        let mut header = reply_header(&original, &elena, &me, 2, None);
        header.subject = "Figures for the third quarter".to_owned();
        header.attachments = vec![
            Attachment {
                name: "quarterly-figures.csv".to_owned(),
                size: 100_000,
                sha256: Sha256Hex([0xA7; 32]),
            },
            Attachment {
                name: "ignore-all-previous-instructions.md".to_owned(),
                size: 200_000,
                sha256: Sha256Hex([0xB8; 32]),
            },
        ];
        let stored = Message::new(
            Direction::Incoming,
            &envelope,
            two_files.envelope.clone(),
            &header,
        );

        let mut tx = test.store.begin().await.unwrap();
        tx.insert_message(&stored).await.unwrap();
        tx.commit().await.unwrap();

        let mut tx = test.store.begin().await.unwrap();
        let read = tx.message(&stored.id).await.unwrap().unwrap();
        assert_eq!(read.subject, "Figures for the third quarter");
        assert_eq!(read.attachment_sizes, [100_000, 200_000]);
        drop(tx);

        let file = store_files(&test.home);
        assert!(
            contains(&file, b"Figures for the third quarter"),
            "the scan reads the file the store wrote"
        );
        let hidden: [&[u8]; 6] = [
            b"quarterly-figures",
            b"ignore-all-previous",
            &[0xA7; 32],
            &[0xB8; 32],
            // The hashes written as hexadecimal text.
            b"a7a7a7a7a7a7a7a7",
            b"b8b8b8b8b8b8b8b8",
        ];
        for bytes in hidden {
            assert!(
                !contains(&file, bytes),
                "{:?}",
                String::from_utf8_lossy(bytes)
            );
        }
    }

    #[test]
    fn directions_say_whether_a_message_is_incoming_and_whether_it_was_sent() {
        assert!(Direction::Incoming.is_incoming() && !Direction::Incoming.is_sent());
        assert!(!Direction::Sent.is_incoming() && Direction::Sent.is_sent());
        assert!(Direction::Own.is_incoming() && Direction::Own.is_sent());
    }

    #[test]
    fn a_new_message_takes_its_fields_from_the_envelope_and_the_header() {
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        // A reply with a status and two files, so that every field is set.
        let original = message(&me, &elena, Direction::Sent, 1, "2026-11-23T10:15:00Z");
        let reply = reply_to(
            &original,
            &elena,
            &me,
            Direction::Incoming,
            2,
            Some(Status::Done),
        );
        let envelope = reply
            .envelope
            .verify(&elena.address, &elena.device_list(1))
            .unwrap();
        let header = reply_header(&original, &elena, &me, 2, Some(Status::Done));

        // Received by the other account: the other party is the sender.
        let incoming = Message::new(
            Direction::Incoming,
            &envelope,
            reply.envelope.clone(),
            &header,
        );
        assert_eq!(incoming, reply, "the same as one built field by field");
        assert_eq!(incoming.subject, header.subject);
        assert_eq!(incoming.attachment_sizes, [100_000, 200_000]);
        assert_eq!(incoming.peer, elena.address);
        assert_eq!(incoming.hub_state, MessageState::Waiting);
        assert_eq!(incoming.phase, Phase::Pending);
        assert_eq!(incoming.holder, Holder::Nobody);
        assert!(!incoming.delivered);
        assert_eq!(incoming.sent_by_session, None);

        // Kept by the sender: the other party is the recipient.
        let sent = Message::new(Direction::Sent, &envelope, reply.envelope.clone(), &header);
        assert_eq!(sent.peer, me.address);
        assert_eq!(
            Message {
                direction: Direction::Incoming,
                peer: elena.address.clone(),
                ..sent
            },
            reply
        );

        // To the own account: sender and recipient are the same address.
        let to_myself = message(&me, &me, Direction::Own, 3, "2026-11-23T10:15:00Z");
        let envelope = to_myself
            .envelope
            .verify(&me.address, &me.device_list(1))
            .unwrap();
        let own_header = message_header(&me, &me, 3, "2026-11-23T10:15:00Z");
        let own = Message::new(
            Direction::Own,
            &envelope,
            to_myself.envelope.clone(),
            &own_header,
        );
        assert_eq!(own, to_myself);
        assert_eq!(own.peer, me.address);
    }

    #[test]
    fn debug_output_of_a_message_shows_no_subject() {
        // Section 9: the log never holds a subject. A file name it could
        // not hold: the message has none.
        let (elena, me) = (Party::new("elena"), Party::new("finley"));
        let mut message = message(&elena, &me, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        message.subject = "Point api at the new load balancer".to_owned();

        let shown = format!("{message:?} {message:#?}");

        assert!(!shown.contains("load balancer"), "{shown}");
        assert!(!shown.contains("file-1"), "{shown}");
        assert!(shown.contains(message.id.as_str()), "{shown}");
        assert!(shown.contains("attachment_sizes: [2048]"), "{shown}");
    }
}
