//! Describing, accepting, showing and releasing a message (sections 7 and
//! 10; section 9, Rules).
//!
//! Message content reaches an agent only after a person has approved that
//! message (section 11, requirement 5). Obtaining the approval is the
//! caller's work: the CLI asks at an interactive terminal, and the MCP
//! server goes through its accept gate. Nothing here asks, and nothing here
//! can be told that approval was given or is not needed. What this module
//! guarantees is the rest of "accepting is approval plus claim" (section 7):
//!
//! - [`describe`] gives the caller what to show the person, from verified
//!   data.
//! - [`take_over`] is [`accept`] for a session that asked nobody, because a
//!   person approved the message at the terminal of this device. It gives
//!   the message only while that approval still stands, which it looks at
//!   in one step with the claim.
//! - [`accept_approved_where_sent`] is [`accept`] for a session that asked
//!   nobody, because a person of this account approved the message where it
//!   was sent, for this device. It gives the message only while the device
//!   itself holds a record of that, which it looks at in one step with the
//!   claim. See "Approved where it was sent" below.
//!   [`accept_approved_where_sent_for_a_chat`] is the same on a web device,
//!   where the device makes the claim and its chats read what it holds.
//! - [`accept`] claims the message on the hub, fetches, verifies and
//!   decrypts its content, saves it under `inbox/<id>/` and returns it. A
//!   claim that is lost returns nothing of the message and writes nothing:
//!   nothing that was decrypted is written before the claim is won (section
//!   9, Rules: "Write a message to `inbox/` only after it is accepted"). For
//!   most messages the claim comes first, and what is fetched after it goes
//!   to the disk one file at a time. A reply that carries a status is
//!   fetched into memory before it is claimed, because its claim cannot be
//!   given back, and reaches the disk only when that claim is won.
//! - [`settle_closing_claims`] finishes what an accept of such a reply left
//!   undone: see "A reply's key outlives its close" below.
//! - [`show`] returns a message again from `inbox/<id>/` alone, while it is
//!   still accepted on this device, or was closed while it was.
//! - [`release`] gives a claimed message back.
//!
//! # What is written, and where
//!
//! An accepted message is `inbox/<id>/message.md` and its files under
//! `inbox/<id>/files/`, and nothing else anywhere (section 11, requirement
//! 7). The folder is built under a temporary name beside it, `inbox/.tmp-`
//! and 32 hex characters, and renamed into place when everything in it is
//! written and verified, so a message is in the inbox whole or not at all.
//! Files are created with mode 0600 and folders with 0700, never executable,
//! and nothing is ever overwritten or run. A daemon that is killed in the
//! middle can leave a `.tmp-` folder behind: the runtime removes those it
//! finds in `inbox/` when it starts.
//!
//! # A reply's key outlives its close
//!
//! A reply that carries a status closes on the claim that accepts it, and
//! that claim cannot be given back (section 7, "Replies are messages"). A
//! closed message has its key deleted (section 6, "Decrypt once"). So an
//! accept that was cut short between its claim and its write would lose the
//! reply for good: the hub has closed it, and the key is gone.
//!
//! Section 6, "A reply's key outlives its close", closes that gap. Before
//! [`accept`] claims such a reply for a person who approved it, it notes in
//! the store that it is about to, and for whom ([`closing_claim_name`]).
//! While the note stands, nothing deletes the reply's key and nothing closes
//! its row: not the hub's word (`sync::apply_state`), not the sweep of
//! expired messages (`sync::close_what_is_over`). The note is taken away,
//! with the key, in the transaction that records that the content is in
//! `inbox/`.
//!
//! A note that is found without saved content is what an accept left that
//! was killed, whose write failed, or whose claim got no answer.
//! [`settle_closing_claims`] asks the hub who made the claim:
//!
//! - This device, with the session the note names or none: the body and the
//!   files are fetched again, verified as in [`accept`], saved, and the
//!   accept is recorded as it would have been. The key is deleted.
//! - Another, or nobody: the note is deleted. A reply that still waits keeps
//!   its key and can be accepted again. One that is over is closed, and its
//!   key deleted, like any message that is over.
//! - The hub no longer holds the body, or serves content that fails its
//!   checks: the content is lost. The note and the key are deleted.
//! - The hub cannot be asked, or the content cannot be written: the note and
//!   the key stay, and it is tried again.
//!
//! The daemon does this on every new stream and whenever the hub says that a
//! message changed (`sync`), and [`accept`] does it first when it is asked
//! for a reply that has a note.
//!
//! A note is written only by an accept, which runs only after a person has
//! approved exactly that message on this device. So content reaches `inbox/`
//! this way only for a message a person approved here (section 11,
//! requirement 5). A claim the hub attributes to this device for a reply
//! that has no note opens nothing, as before.
//!
//! # An approval ends with its claim
//!
//! When a message returns to `waiting`, the approval that led to its claim
//! is used up (section 7). Its copy in `inbox/` is removed then, by
//! [`forget_copy`]: when it is given back here, and when the hub says that
//! it waits again or that another device holds it (`sync`). So a copy is in
//! `inbox/` only for a message that is still accepted here, or that was
//! closed while it was accepted, and only such a message is shown or handed
//! out again. A copy that is found for any other message, for example one a
//! daemon left that was killed before it recorded its accept, counts for
//! nothing: [`show`] does not read it, and [`accept`] removes it and
//! fetches the message again.
//!
//! # Approved where it was sent
//!
//! A person may approve a message to their own account at the moment they
//! send it, for a machine nobody is at (section 7, "Approved where it was
//! sent"). The sending client then writes `approved: sender` into the
//! header. That field is the sender's text, and by itself it opens nothing.
//!
//! What opens something is a record this device makes itself, the
//! [`senders_mark`], and it makes it in two places only, each in the
//! transaction that stores the message:
//!
//! - when a message arrives whose envelope this device verified as signed
//!   by a device of its **own** account's verified device list, to that
//!   same account, and whose header names **this** device as `to_device`
//!   and says `approved: sender` (`receive`);
//! - when this device itself composes such a message for itself, after its
//!   client asked the person (`send::compose_approved`).
//!
//! [`honours_senders_approval`] is the one test both go by. A message from
//! another account never passes it, whatever its header says: it needs an
//! approval where it arrives, as every message from another person does.
//! Nothing the hub says can put the record there: the hub cannot sign as a
//! device of this account, cannot read or change a header, and a message
//! that arrives a second time is never stored a second time.
//!
//! The approval counts once. The record is taken away as soon as a claim of
//! the message is won here ([`accept`]), in every transaction that records
//! an accept, when the hub refuses a claim because somebody holds the
//! message, and when the hub says that the message is claimed or over
//! (`sync::apply_state`). So once the message has been claimed, by this
//! approval or by any other, accepting it again needs a person where it
//! arrives. The hub's word can only end the approval, never make one.
//!
//! While the record stands and the message still waits, [`describe`] says
//! so, and [`accept_approved_where_sent`] gives the message to a session it
//! is offered to without anybody being asked there. Like [`take_over`], it
//! looks at the record again under the processing lock, in one step with
//! the claim. A person at the terminal is still asked: `handoff accept`
//! asks whatever the header says.

#![warn(missing_docs)]

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use handoff_core::api::{MessageAccepted, MessageState};
use handoff_core::crypto::{MessageKey, decrypt_body, decrypt_file};
use handoff_core::encoding::{Sha256Hex, hex_encode};
use handoff_core::envelope::{BlobRef, Envelope};
use handoff_core::header::{
    Approved as HeaderApproved, Attachment, Header, Status, parse_message, validate_attachment_name,
};
use handoff_core::ids::{DeviceId, MessageId, SessionId};
use handoff_core::sodium;
use zeroize::Zeroizing;

use crate::daemon::clean::remove_message_folder;
use crate::daemon::core::{Core, Exclusive};
use crate::daemon::protocol::{Accepted, Approval, ErrorCode, IpcError, Released};
pub use crate::daemon::receive::Now;
use crate::daemon::receive::{blocking, ipc_hub, ipc_store, is_passing};
use crate::daemon::threads;
use crate::framing::notice_subject;
use crate::hub::{HubError, codes};
use crate::paths::{Home, create_private_dir, write_private_new};
use crate::store::{Direction, Holder, Message, Phase, StoreError, Tx};

fn refuse(code: ErrorCode, text: impl Into<String>) -> IpcError {
    IpcError::new(code, text)
}

/// The answer for a message the caller may not see, or that is not there:
/// the two look alike.
pub(crate) fn not_found() -> IpcError {
    refuse(
        ErrorCode::NotFound,
        "there is no such message to accept on this device",
    )
}

fn internal(text: &'static str) -> IpcError {
    refuse(ErrorCode::Internal, text)
}

/// The answer to a session that counted on an approval at the terminal of
/// this device that does not stand. It names nothing of the message.
fn approval_used_up() -> IpcError {
    refuse(
        ErrorCode::ApprovalNeeded,
        "no approval given at the terminal of this device stands for this message: it was given \
         back or taken over since, or it was never approved there. Nothing of it was returned, \
         and nothing was claimed. A person has to approve it",
    )
}

/// Standing approval bases that [`accept_approved`] checks under the lock.
fn approval_needed() -> IpcError {
    refuse(
        ErrorCode::ApprovalNeeded,
        "no standing approval stands on this device for this message. Nothing of it was \
         returned, and nothing was claimed. A person has to approve it",
    )
}

/// The answer to a session that counted on an approval given where the
/// message was sent, when this device holds no record of one that still
/// stands. It names nothing of the message.
fn senders_approval_used_up() -> IpcError {
    refuse(
        ErrorCode::ApprovalNeeded,
        "no approval given where this message was sent stands for it on this device: the message \
         was claimed since, or it was never approved there for this device by a device of this \
         account. Nothing of it was returned, and nothing was claimed. A person has to approve it \
         here",
    )
}

/// What is wrong with content that does not pass its checks. Nothing of the
/// content is in the text.
fn bad_content(text: &'static str) -> IpcError {
    refuse(ErrorCode::Invalid, text)
}

/// The session id a claim is made with: none for the device itself.
fn session_of(holder: &Holder) -> Option<&SessionId> {
    match holder {
        Holder::Session(session) => Some(session),
        Holder::Device | Holder::Nobody => None,
    }
}

/// The hub's state for a message as this device knows it. Section 7: a
/// message is `expired` from the moment `expires_at` passes, also before
/// the hub has said so.
fn state_at(message: &Message, now: Now) -> MessageState {
    if !message.hub_state.is_final() && message.expires_at.unix() <= now.unix_seconds() {
        MessageState::Expired
    } else {
        message.hub_state
    }
}

/// True for a message `asker` may be shown and may accept: one to this
/// account, also from the account itself, but then not for the session that
/// sent it (section 7, "Own sessions").
fn is_for(message: &Message, asker: &Holder) -> bool {
    let own_send = match (&message.sent_by_session, asker) {
        (Some(sender), Holder::Session(session)) => sender == session,
        _ => false,
    };
    message.direction.is_incoming() && message.phase != Phase::Rejected && !own_send
}

/// What the store holds for a message.
struct Loaded {
    message: Message,
    key: Option<MessageKey>,
    /// True while the message is still in this device's outbox: the hub does
    /// not have it yet.
    queued: bool,
    /// True when the last accept this device recorded for the message was
    /// made at its terminal: see [`terminal_mark`].
    marked_at_terminal: bool,
    /// True when this device recorded that a person approved the message
    /// where it was sent, and no claim has used that up: see
    /// [`senders_mark`].
    marked_by_sender: bool,
    /// For whom this device noted that it was about to claim the message,
    /// when its claim would close it: see [`closing_claim_name`].
    closing_claim: Option<Holder>,
}

async fn load(core: &Core, id: &MessageId) -> Result<Option<Loaded>, IpcError> {
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    let Some(message) = tx.message(id).await.map_err(ipc_store)? else {
        return Ok(None);
    };
    Ok(Some(Loaded {
        message,
        key: tx.message_key(id).await.map_err(ipc_store)?,
        queued: tx.outbox_entry(id).await.map_err(ipc_store)?.is_some(),
        marked_at_terminal: tx
            .meta(&terminal_mark(id))
            .await
            .map_err(ipc_store)?
            .is_some(),
        marked_by_sender: tx
            .meta(&senders_mark(id))
            .await
            .map_err(ipc_store)?
            .is_some(),
        closing_claim: closing_claim(&mut tx, id).await.map_err(ipc_store)?,
    }))
}

/// Where the store notes the claims of replies that their claim closes.
const CLOSING_CLAIMS: &str = "closing-claim/";

/// What the note of a claim made from the terminal says. A session id
/// always starts with `ses_`, so the two never collide.
const CLAIMED_FOR_THE_DEVICE: &str = "device";

/// The name of the note the store keeps for a reply that carries a status,
/// from before this device claims it until its content is in `inbox/`
/// (section 6, "A reply's key outlives its close").
///
/// The note says for whom the claim is made: the device, for an accept at
/// its terminal, or a session. It holds nothing of the message. See "A
/// reply's key outlives its close" in the module's documentation.
fn closing_claim_name(id: &MessageId) -> String {
    format!("{CLOSING_CLAIMS}{id}")
}

/// For whom a note of a closing claim says the claim is made. `None` for a
/// value no version of this daemon wrote.
fn claimed_for(noted: &str) -> Option<Holder> {
    if noted == CLAIMED_FOR_THE_DEVICE {
        return Some(Holder::Device);
    }
    SessionId::parse(noted).ok().map(Holder::Session)
}

/// For whom this device noted that it was about to claim a reply that its
/// claim closes, or `None` when the store holds no such note for the
/// message.
///
/// While there is one, the key of the message is not deleted and its row is
/// not closed by anyone but this module (section 6, "A reply's key outlives
/// its close").
pub(crate) async fn closing_claim(
    tx: &mut Tx,
    id: &MessageId,
) -> Result<Option<Holder>, StoreError> {
    let noted = tx.meta(&closing_claim_name(id)).await?;
    // A note that cannot be read is still a note: the key stays. It is read
    // as a claim for nobody, which no claim on the hub agrees with.
    Ok(noted.map(|noted| claimed_for(&noted).unwrap_or(Holder::Nobody)))
}

/// Every message the store holds such a note for, with whom the claim was
/// made for.
pub(crate) async fn closing_claims(tx: &mut Tx) -> Result<Vec<(MessageId, Holder)>, StoreError> {
    let noted = tx.metas_starting_with(CLOSING_CLAIMS).await?;
    Ok(noted
        .into_iter()
        .filter_map(|(name, value)| {
            let id = MessageId::parse(name.strip_prefix(CLOSING_CLAIMS)?).ok()?;
            Some((id, claimed_for(&value).unwrap_or(Holder::Nobody)))
        })
        .collect())
}

/// Notes, before the claim, that this device is about to claim a reply that
/// its claim closes, for `holder` (section 6, "A reply's key outlives its
/// close"). Committed before the hub is asked.
async fn note_closing_claim(core: &Core, id: &MessageId, holder: &Holder) -> Result<(), IpcError> {
    let noted = match holder {
        Holder::Device => CLAIMED_FOR_THE_DEVICE,
        Holder::Session(session) => session.as_str(),
        Holder::Nobody => return Err(internal("a claim is made for the device or a session")),
    };
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    tx.set_meta(&closing_claim_name(id), noted)
        .await
        .map_err(ipc_store)?;
    tx.commit().await.map_err(ipc_store)
}

/// Takes the note of a closing claim away: the claim was not made, or was
/// another's. The message and its key stay as they are. When the store
/// fails, the note stays, and [`settle_closing_claims`] deals with it.
async fn forget_closing_claim(core: &Core, id: &MessageId) {
    let Ok(mut tx) = core.store().begin().await else {
        return;
    };
    if matches!(tx.remove_meta(&closing_claim_name(id)).await, Ok(true)) {
        let _ = tx.commit().await;
    }
}

/// Closes a reply whose content this device will not have: the hub's state
/// is recorded when there is one, nobody holds the reply, its row is closed,
/// and its key and the note of its claim are deleted, all in one
/// transaction (section 6, "Decrypt once" and "A reply's key outlives its
/// close").
async fn close_unread(
    core: &Core,
    id: &MessageId,
    state: Option<MessageState>,
) -> Result<(), StoreError> {
    let mut tx = core.store().begin().await?;
    if let Some(state) = state {
        tx.set_message_hub_state(id, state).await?;
    }
    tx.set_message_holder(id, &Holder::Nobody).await?;
    tx.set_message_phase(id, Phase::Closed).await?;
    tx.delete_message_key(id).await?;
    tx.remove_meta(&closing_claim_name(id)).await?;
    tx.commit().await
}

/// The name of the mark the store keeps for a message whose accept was made
/// at the terminal of this device (section 10, Accept gate: "something the
/// device itself recorded when a person approved at its terminal").
///
/// [`record`] is the one place that writes it, in the transaction that
/// records the accept: it sets the mark when the device accepted, and takes
/// it away when a session did. So the mark says who made the last accept
/// this device recorded for the message, and nothing the hub says can put
/// it there. It holds nothing of the message.
fn terminal_mark(id: &MessageId) -> String {
    format!("accepted_at_terminal:{id}")
}

/// True when a person approved this message at the terminal of this device
/// and that approval still stands (section 10, Accept gate). `marked` is
/// whether the store holds the [`terminal_mark`] of the message.
///
/// - A message that is accepted here: the device still holds the claim it
///   made at the terminal. A session may take that claim over (section 7).
/// - A reply that carried a status, which that accept closed as `done`
///   (section 7, "Replies are messages"). There is no claim left, and the
///   content that accept saved is in the inbox.
/// - A message that waits again is not approved: the approval ended with
///   its claim (section 7, "An approval ends with its claim").
fn approved_at_terminal(message: &Message, marked: bool) -> bool {
    marked
        && match message.phase {
            Phase::Accepted => message.holder == Holder::Device,
            Phase::Closed => message.status.is_some() && message.hub_state == MessageState::Done,
            Phase::Pending | Phase::Rejected => false,
        }
}

/// True when the last accept this device recorded for `message` was the
/// device's own, and what that accept saved still counts: `marked` is whether
/// the store holds the [`terminal_mark`] of the message.
///
/// It is what `handoff_thread` goes by for a chat of the web device (section
/// 10, "Reading already-approved messages and threads"; section 11,
/// requirement 13). The device accepts itself when its owner approves in the
/// card, on the page or at the terminal, and when it accepts for a chat on a
/// standing approval (section 14). A session on the stdio front that accepts
/// the message, or takes it over, takes the mark away, and so does nothing
/// else.
///
/// - Accepted: the device holds the message still.
/// - Closed: the message was closed while that accept stood. Its copy is in
///   `inbox/` only then, see [`copy_counts`].
/// - Pending or rejected: no. The approval ended with its claim.
pub(crate) fn device_accepted_last(message: &Message, marked: bool) -> bool {
    marked
        && match message.phase {
            Phase::Accepted => message.holder == Holder::Device,
            Phase::Closed => true,
            Phase::Pending | Phase::Rejected => false,
        }
}

/// Whether the store holds the [`terminal_mark`] of the message: the last
/// accept this device recorded for it was made by the device itself.
pub(crate) async fn marked_at_terminal(tx: &mut Tx, id: &MessageId) -> Result<bool, StoreError> {
    Ok(tx.meta(&terminal_mark(id)).await?.is_some())
}

/// The name of the mark the store keeps for a message that a person of this
/// account approved where it was sent, for this device (section 7, "Approved
/// where it was sent"). See "Approved where it was sent" in the module's
/// documentation.
///
/// [`note_senders_approval`] is the one place that writes it, and
/// [`end_senders_approval`] the one that takes it away. It holds nothing of
/// the message.
fn senders_mark(id: &MessageId) -> String {
    format!("{SENDERS_MARKS}{id}")
}

/// Where the store keeps the marks of [`senders_mark`].
const SENDERS_MARKS: &str = "approved_where_sent:";

/// The messages among `waiting` that this device would give to a session on
/// an approval given where they were sent: those for which its own record
/// of that approval stands (section 7, "Approved where it was sent").
///
/// It is what a notice, `handoff_inbox` and `handoff inbox` go by when they
/// say `approved where it was sent` for a message. Like [`describe`], it
/// reads the record this device made itself when it verified the message,
/// and the row once more: never the header of a message alone, and nothing
/// of a message from another account. `waiting` are messages that wait, as
/// `notices::waiting` lists them.
pub(crate) async fn approved_where_sent_among(
    tx: &mut Tx,
    waiting: &[Message],
    this_device: &DeviceId,
) -> Result<BTreeSet<MessageId>, StoreError> {
    let marked: BTreeSet<MessageId> = tx
        .metas_starting_with(SENDERS_MARKS)
        .await?
        .into_iter()
        .filter_map(|(name, _)| MessageId::parse(name.strip_prefix(SENDERS_MARKS)?).ok())
        .collect();
    Ok(waiting
        .iter()
        .filter(|message| {
            message.hub_state == MessageState::Waiting
                && approved_where_sent(message, marked.contains(&message.id), this_device)
        })
        .map(|message| message.id.clone())
        .collect())
}

/// True when this device honours the `approved: sender` of a message
/// (section 7, "Approved where it was sent": "only in a message whose
/// verified sender is a device of its own account and whose `to_device` is
/// this device").
///
/// - `direction` is what the device found when it verified the message:
///   [`Direction::Own`] is a message from this account to this account. On
///   receipt that is said only of an envelope whose signature verified
///   against the account's own verified device list (`receive`). A message
///   from another account is [`Direction::Incoming`], and is never
///   honoured, whatever its header says.
/// - The header must say `approved: sender`, and name this device, and no
///   other, as `to_device`.
pub(crate) fn honours_senders_approval(
    direction: Direction,
    header: &Header,
    this_device: &DeviceId,
) -> bool {
    direction == Direction::Own
        && header.approved == Some(HeaderApproved::Sender)
        && header.to_device.as_ref() == Some(this_device)
}

/// Records, in the transaction that stores a message, that a person of this
/// account approved it where it was sent, when this device honours that
/// ([`honours_senders_approval`]). Otherwise nothing is recorded. Returns
/// whether it was.
///
/// Call it only for a message this device has just verified and is storing
/// for the first time, or has just composed itself for a person who
/// approved it: a message that is known already is never recorded again, so
/// an approval that was used up cannot come back.
pub(crate) async fn note_senders_approval(
    tx: &mut Tx,
    direction: Direction,
    header: &Header,
    this_device: &DeviceId,
) -> Result<bool, StoreError> {
    if !honours_senders_approval(direction, header, this_device) {
        return Ok(false);
    }
    tx.set_meta(&senders_mark(&header.id), "1").await?;
    Ok(true)
}

/// Takes the record of an approval given where the message was sent away
/// (section 7, "Approved where it was sent": "It counts once"). Returns
/// whether there was one. The caller commits.
pub(crate) async fn end_senders_approval(tx: &mut Tx, id: &MessageId) -> Result<bool, StoreError> {
    tx.remove_meta(&senders_mark(id)).await
}

/// True when a person of this account approved this message where it was
/// sent, for this device, and that approval still stands (section 7,
/// "Approved where it was sent"). `marked` is whether the store holds the
/// [`senders_mark`] of the message.
///
/// The mark alone is not enough. The row has to say once more what the mark
/// was made for, a message from this account to this account that names
/// this device, and the message has to wait still with nobody holding it: a
/// message that is accepted, closed or rejected is not approved this way.
pub(crate) fn approved_where_sent(message: &Message, marked: bool, this_device: &DeviceId) -> bool {
    marked
        && message.direction == Direction::Own
        && message.to_device.as_ref() == Some(this_device)
        && message.phase == Phase::Pending
        && message.holder == Holder::Nobody
}

/// What a person is shown before approving a message (section 10, Accept
/// gate): the sender's address, the subject made safe to show, how many
/// files it carries and their total size, and the hub's state as this
/// device knows it. All of it is verified, stored data. The only argument
/// used is the id.
///
/// The caller builds its question from this, asks the person, and calls
/// [`accept`] only after an explicit yes.
///
/// The answer also says whether a person approved this message at the
/// terminal of this device already, and that approval still stands. That is
/// read from what this device recorded when `handoff accept` ran here, and
/// never from the hub's `claimed_by` (section 10, Accept gate). A session is
/// given such a message without a second question.
///
/// It says, too, whether a person of this account approved the message
/// where it was sent, for this device, and that approval still stands
/// (section 7, "Approved where it was sent"). That is read from what this
/// device recorded when it verified the message, and from nothing else. A
/// message that does not wait any more is not said to be approved so.
///
/// `asker` is who wants to accept. A message that `asker` could never
/// accept is `not_found`, like one that is not there: a message this account
/// sent to someone else, a message to the own account for the session that
/// sent it, and a message this device never stored. So the caller learns
/// nothing about messages it may not see.
pub async fn describe(
    core: &Core,
    id: &MessageId,
    asker: &Holder,
    now: Now,
) -> Result<Approval, IpcError> {
    let loaded = load(core, id).await?.ok_or_else(not_found)?;
    let message = loaded.message;
    if !is_for(&message, asker) {
        return Err(not_found());
    }
    let state = state_at(&message, now);
    Ok(Approval {
        id: message.id.clone(),
        from: message.peer.clone(),
        subject: notice_subject(&message.subject),
        files: message.attachment_sizes.len(),
        bytes: message.attachment_sizes.iter().sum(),
        state,
        approved_at_terminal: approved_at_terminal(&message, loaded.marked_at_terminal),
        approved_where_sent: state == MessageState::Waiting
            && approved_where_sent(&message, loaded.marked_by_sender, core.device_id()),
        for_another_device: !crate::daemon::targets::is_offered_here(&message, core.device_id()),
    })
}

/// Claims a message for `holder` and returns its content (section 7,
/// "Accepting is approval plus claim" and "Taking over"), under the
/// processing lock of the [`Core`].
///
/// **Call it only after a person has approved exactly this message.**
///
/// `holder` is `Holder::Device` for the terminal, and `Holder::Session` for
/// an agent session.
///
/// 1. The message must be one to this account that `holder` may accept,
///    known to this device, on the hub, not closed and not expired. This
///    device must be able to read it: its key is in the store, or the
///    message is in the inbox already. Otherwise the hub is not asked.
/// 2. It is claimed on the hub. When another session holds it, the answer is
///    `already_claimed`, and nothing of the message is returned or written.
///    The claim is won only when the hub answers `claimed` for this message,
///    or `done` for a reply that carries a status.
/// 3. Its envelope on the hub must be the stored, verified one, byte for
///    byte. The body is checked against it and decrypted with the stored
///    key, and the header is checked against it again.
/// 4. Each file is downloaded, checked against the envelope, decrypted, and
///    checked against the header.
/// 5. The message is written to `inbox/<id>/`, and the holder is recorded.
///
/// When anything fails after the claim, the claim is given back and nothing
/// is left in the inbox.
///
/// A session may accept what the device claimed from the terminal: the
/// claim then becomes the session's, and the content is the one already in
/// the inbox. A message that is still accepted here and in the inbox is not
/// fetched again. One that was given back since has no copy that counts,
/// and is fetched again (section 7, "An approval ends with its claim").
///
/// # A reply that carries a status
///
/// Such a reply is closed by the hub when it is claimed (section 7, "Replies
/// are messages"). The result then says `done`, nobody holds the message,
/// its row is closed and its key is deleted. That claim cannot be given
/// back, and a closed message cannot be claimed again. So for such a reply
/// the steps come in another order:
///
/// - Steps 3 and 4 come before the claim, and what they produce is kept in
///   memory and nowhere else. A reply's files are at most 100 MB each and
///   its sender holds at most 2 GB of them (section 8, Limits), and all of
///   them are held decrypted until the claim is answered. A failure in
///   these steps returns without a claim: the reply still waits on the hub,
///   and can be accepted later.
/// - Then the store notes that this device is about to claim the reply, and
///   for whom (section 6, "A reply's key outlives its close"). From here to
///   the moment the content is in `inbox/`, the key of the reply is kept,
///   whatever becomes of the claim.
/// - Then comes the claim. When the hub refuses it, what was fetched is
///   dropped and wiped, and the note is taken away. Nothing of the reply was
///   written anywhere, and nothing of it is returned (section 7: "If the
///   claim loses the race, the body is not shown").
/// - Only when the claim is won is the content written to `inbox/<id>/`
///   (section 9, Rules). The accept is recorded, and the key and the note
///   are deleted, in one transaction.
/// - A claim that gets no answer may have been applied all the same. The
///   hub is then asked for the message, three times within two seconds.
///   The hub goes on naming who claimed a reply that its claim closed
///   (section 8, `claimed_by`). When it says `done`, and that this device
///   claimed it with the session this claim was made with, the claim was
///   won. When it says `waiting`, the claim did not happen: the failure is
///   returned, the note is taken away and nothing is written. When it says
///   that the reply is over and does not name this claim, the claim is
///   lost: the answer is `closed`, the row is closed and the key deleted.
///
/// What an accept leaves that could not come to its end, and what
/// [`settle_closing_claims`] then does about it:
///
/// - When the hub can be asked neither for the claim nor for what became of
///   it, the answer is `hub_unreachable` and nothing is written. The note
///   and the key stay. The hub is asked again later, and if it then says
///   that this device's claim closed the reply, the reply is fetched again
///   and saved.
/// - When the claim is won and the content can then not be written to the
///   inbox, the note and the key stay too, and the reply is fetched and
///   saved later. The answer says so.
/// - The same holds for a daemon that is killed between the claim and the
///   write.
///
/// When this is called for a reply that has such a note from an earlier
/// call, that earlier claim is settled first.
///
/// One case is still left open: a claim that reaches the hub only after the
/// hub has said that the reply still waits. The note is gone by then, and
/// the hub's later word that this device closed the reply opens nothing.
pub async fn accept(
    core: &Core,
    id: &MessageId,
    holder: &Holder,
    now: Now,
) -> Result<Accepted, IpcError> {
    accept_on(core, id, holder, holder, now, Basis::Asked).await
}

/// [`accept`] for a session that asked nobody, because [`describe`] said
/// that a person approved the message at the terminal of this device
/// (section 10, Accept gate: "A message approved there is given to a session
/// without a second question"). The session takes over what the accept at
/// the terminal left: its claim, or, for a reply that carried a status, the
/// content it saved (section 7, "Taking over").
///
/// The session's word that the message was approved there is not taken for
/// it. That approval is looked at again here, from what this device
/// recorded, under the processing lock of the [`Core`], which [`release`]
/// takes too: so no release comes between this look and the claim. When the
/// approval stands no longer, because the message was given back since
/// `describe` answered, the answer is `approval_needed`. Nothing is claimed
/// then, and nothing of the message is returned (section 7, "An approval
/// ends with its claim": "Accepting the message again needs a person's
/// approval again").
///
/// `holder` is the session. The device itself has nothing to take over.
pub async fn take_over(
    core: &Core,
    id: &MessageId,
    holder: &Holder,
    now: Now,
) -> Result<Accepted, IpcError> {
    if !matches!(holder, Holder::Session(_)) {
        return Err(refuse(
            ErrorCode::Invalid,
            "only a session takes over a message that was approved at the terminal",
        ));
    }
    accept_on(core, id, holder, holder, now, Basis::Terminal).await
}

/// [`accept`] for a session that asked nobody, because [`describe`] said
/// that a person of this account approved the message where it was sent,
/// for this device (section 7, "Approved where it was sent":
/// "`handoff_accept` in a session the message is offered to then returns the
/// content without asking there").
///
/// The session's word that the message was approved so is not taken for it,
/// and neither is anything the hub says. The approval is looked at again
/// here, from what this device recorded itself when it verified the
/// message, under the processing lock of the [`Core`], in one step with the
/// claim. When no such record stands, because the message was never
/// approved so, comes from another account, is for another device, or was
/// claimed since, the answer is `approval_needed`. Nothing is claimed then,
/// and nothing of the message is returned.
///
/// "It counts once": the record is taken away as soon as the claim is won.
/// When the message returns to `waiting`, accepting it again needs a person
/// where it arrives.
///
/// `holder` is the session. A person at the terminal is asked, whatever the
/// header of a message says, so the device itself never accepts this way.
/// The caller has checked that the message is offered to the session
/// (section 7, Targets).
pub async fn accept_approved_where_sent(
    core: &Core,
    id: &MessageId,
    holder: &Holder,
    now: Now,
) -> Result<Accepted, IpcError> {
    if !matches!(holder, Holder::Session(_)) {
        return Err(refuse(
            ErrorCode::Invalid,
            "only a session accepts a message on the approval given where it was sent. A person \
             at the terminal is asked",
        ));
    }
    accept_on(core, id, holder, holder, now, Basis::Sender).await
}

/// [`accept`] for a session or web chat ONLY when standing approval already
/// exists on this device via ANY of:
/// 1. `approved_at_terminal` (already approved at terminal / card / page)
/// 2. `approved_where_sent` (`approved: sender` recorded for this device)
/// 3. Active bounded local `approved_threads` continuation lease (verified
///    own-account reply in that thread; consumes 1 turn and revokes on `done`)
/// 4. Local opt-in `trust own-account` on a verified own-account message
///
/// External-contact messages without explicit human approval (basis 1) are
/// strictly refused with [`ErrorCode::ApprovalNeeded`].
///
/// What the accept rests on is decided under the processing lock of the
/// [`Core`], and the lock is given up before anything is done about it:
/// [`read_approved`] and [`accept_on`] each take the lock themselves, and
/// each looks again, under it, whether the approval still stands. The lock is
/// not one a task may take twice, so nothing that takes it is called while
/// it is held here.
pub async fn accept_approved(
    core: &Core,
    id: &MessageId,
    holder: &Holder,
    asker: &Holder,
    now: Now,
) -> Result<Accepted, IpcError> {
    if !matches!(asker, Holder::Session(_)) {
        return Err(refuse(
            ErrorCode::Invalid,
            "only a session or web chat calls accept.approved",
        ));
    }
    /// What `accept_approved` does once it has looked.
    enum Resting {
        /// The device holds the message by an approval at this device, and
        /// a chat of the web device asks: it reads what the device holds
        /// ([`read_approved`]).
        HeldByTheDevice,
        /// The message is accepted on this basis ([`accept_on`]).
        On(Basis),
    }
    let resting = {
        let _exclusive = core.exclusive().await;
        let loaded = load(core, id).await?.ok_or_else(not_found)?;
        let message = &loaded.message;
        if !is_for(message, holder) || !is_for(message, asker) {
            return Err(not_found());
        }
        if approved_at_terminal(message, loaded.marked_at_terminal) {
            if *holder == Holder::Device {
                Resting::HeldByTheDevice
            } else {
                Resting::On(Basis::Terminal)
            }
        } else if approved_where_sent(message, loaded.marked_by_sender, core.device_id()) {
            Resting::On(Basis::Sender)
        } else if message.direction == Direction::Own && message.phase != Phase::Rejected {
            let mut tx = core.store().begin().await.map_err(ipc_store)?;
            let shown = threads::shown(&mut tx, message).await.map_err(ipc_store)?;
            let lease_active = shown.re.is_some()
                && matches!(
                    tx.approved_thread(&shown.thread).await.map_err(ipc_store)?,
                    Some(lease) if lease.is_active(now.unix_seconds())
                );
            if lease_active {
                Resting::On(Basis::ThreadLease {
                    thread: shown.thread,
                })
            } else if core.trust_own_account() {
                Resting::On(Basis::TrustOwnAccount)
            } else {
                return Err(approval_needed());
            }
        } else {
            return Err(approval_needed());
        }
    };
    match resting {
        Resting::HeldByTheDevice => read_approved(core, id, asker, now).await,
        Resting::On(basis) => accept_on(core, id, holder, asker, now, basis).await,
    }
}

/// [`accept_approved_where_sent`] on a web device, for one of its chats
/// (section 14; section 7, "Approved where it was sent").
///
/// A chat never claims: "The claim stays with the device and has no lease."
/// So for a message that a person of the account approved where it was
/// sent, for this web device, the device itself accepts, as it does when
/// its owner accepts on its page: it claims the message and saves it under
/// `inbox/`. What stands in the place of the owner's Accept is the record
/// this device made when it verified the message, looked at under the
/// processing lock, in one step with the claim. The chat is then given the
/// content, and from here on it is a message the device holds: each chat it
/// is offered to may read it, answer it and give it back ([`read_approved`]).
///
/// It counts once, as for a session: the record goes with the claim. When
/// the message is given back and waits again, it needs the owner's approval
/// on the device.
///
/// `chat` is the session of the chat that asks. A message to the own
/// account that the chat sent itself is none it is given (section 7, "Own
/// sessions"), and the caller has checked that the message is offered to
/// the chat (section 7, Targets). Without a record that stands, the answer
/// is `approval_needed`: nothing is claimed, and nothing is returned.
pub async fn accept_approved_where_sent_for_a_chat(
    core: &Core,
    id: &MessageId,
    chat: &Holder,
    now: Now,
) -> Result<Accepted, IpcError> {
    if !matches!(chat, Holder::Session(_)) {
        return Err(refuse(
            ErrorCode::Invalid,
            "only a chat of the web device has the device accept a message on the approval \
             given where it was sent",
        ));
    }
    accept_on(core, id, &Holder::Device, chat, now, Basis::Sender).await
}

/// [`accept`] for a chat connected to the web device (section 14, "Approving
/// on the web"): the content of a message the device holds by an approval of
/// its owner, read from `inbox/<id>/` alone.
///
/// Nothing is claimed, and the hub is not asked: "The claim stays with the
/// device and has no lease. Each session of the web device may read the
/// message". So this gives a message only while an approval at this device
/// stands for it, which is what this device recorded itself when its owner
/// accepted, in the card, on the device's page or at its terminal
/// ([`terminal_mark`]). It is looked at under the processing lock of the
/// [`Core`], which [`release`] takes too. Without such an approval the
/// answer is `approval_needed`, and nothing of the message is returned
/// (section 11, requirement 13).
///
/// `asker` is the chat's session: a message to the own account that the
/// chat sent itself is none it is given (section 7, "Own sessions").
pub async fn read_approved(
    core: &Core,
    id: &MessageId,
    asker: &Holder,
    now: Now,
) -> Result<Accepted, IpcError> {
    if !matches!(asker, Holder::Session(_)) {
        return Err(refuse(
            ErrorCode::Invalid,
            "only a chat of the web device reads a message the device holds",
        ));
    }
    let _exclusive = core.exclusive().await;
    let loaded = load(core, id).await?.ok_or_else(not_found)?;
    let message = loaded.message;
    if !is_for(&message, asker) {
        return Err(not_found());
    }
    let approved = approved_at_terminal(&message, loaded.marked_at_terminal);
    // A reply that carried a status was closed by the accept at this
    // device: what that accept saved is all there is.
    if message.phase == Phase::Closed && approved {
        return saved_at_the_terminal(core, &message).await;
    }
    if message.phase == Phase::Closed || state_at(&message, now).is_final() {
        return Err(refuse(
            ErrorCode::Closed,
            "this message is closed, cancelled or expired",
        ));
    }
    if !approved {
        return Err(approval_used_up());
    }
    let (home, saved_id) = (core.home().clone(), id.clone());
    let saved = blocking(move || read_saved(&home, &saved_id))
        .await
        .map_err(|_| internal("reading the inbox was interrupted"))??;
    match saved {
        Some(saved) => Ok(accepted(core, &message, saved, message.hub_state).await),
        None => Err(internal(
            "the device holds this message, and what it saved of it is no longer in the inbox",
        )),
    }
}

/// The approval an accept rests on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Basis {
    /// The caller asked a person, who said yes: [`accept`].
    Asked,
    /// The caller asked nobody. A person approved the message at the
    /// terminal of this device, and that has to hold still: [`take_over`].
    Terminal,
    /// The caller asked nobody. A person of this account approved the
    /// message where it was sent, for this device, and this device's own
    /// record of that has to stand still: [`accept_approved_where_sent`].
    Sender,
    /// Standing bounded own-account thread continuation lease (`approved_threads`).
    ThreadLease { thread: MessageId },
    /// Opt-in local own-account trust (`handoff trust own-account on`).
    TrustOwnAccount,
}

impl Basis {
    /// Checks whether this basis still stands for `message` and `core`.
    async fn still_stands(
        &self,
        core: &Core,
        message: &Message,
        marked_at_terminal: bool,
        marked_by_sender: bool,
        now: Now,
    ) -> Result<(), IpcError> {
        match self {
            Self::Asked => Ok(()),
            Self::Terminal => {
                if approved_at_terminal(message, marked_at_terminal) {
                    Ok(())
                } else {
                    Err(approval_used_up())
                }
            }
            Self::Sender => {
                if approved_where_sent(message, marked_by_sender, core.device_id()) {
                    Ok(())
                } else {
                    Err(senders_approval_used_up())
                }
            }
            Self::ThreadLease { thread } => {
                if message.direction != Direction::Own || message.phase == Phase::Rejected {
                    return Err(approval_needed());
                }
                let mut tx = core.store().begin().await.map_err(ipc_store)?;
                let active = matches!(
                    tx.approved_thread(thread).await.map_err(ipc_store)?,
                    Some(lease) if lease.is_active(now.unix_seconds())
                );
                if active {
                    Ok(())
                } else {
                    Err(approval_needed())
                }
            }
            Self::TrustOwnAccount => {
                if message.direction == Direction::Own
                    && message.phase != Phase::Rejected
                    && core.trust_own_account()
                {
                    Ok(())
                } else {
                    Err(approval_needed())
                }
            }
        }
    }
}

/// Applies one turn of an active [`Basis::ThreadLease`] inside `tx` if this
/// accept rested on a continuation lease, and revokes the lease immediately if
/// the consumed message carries `status: done` (section 7).
async fn finish_basis(
    tx: &mut Tx,
    basis: &Basis,
    status: Option<Status>,
    now: Now,
) -> Result<(), IpcError> {
    if let Basis::ThreadLease { thread } = basis {
        let _ = tx
            .consume_approved_thread_turn(thread, now.unix_seconds())
            .await
            .map_err(ipc_store)?;
        if status == Some(Status::Done) {
            tx.revoke_approved_thread(thread).await.map_err(ipc_store)?;
        }
    }
    Ok(())
}

/// [`accept`] and [`take_over`]: everything from the processing lock on.
///
/// `holder` is who makes the claim and holds the message afterwards.
/// `asker` is who the content is for, which is `holder` but for a chat of
/// the web device, where the device holds what a chat reads (section 14): a
/// message that `asker` could never be shown is `not_found`.
async fn accept_on(
    core: &Core,
    id: &MessageId,
    holder: &Holder,
    asker: &Holder,
    now: Now,
    basis: Basis,
) -> Result<Accepted, IpcError> {
    if *holder == Holder::Nobody {
        return Err(refuse(
            ErrorCode::Invalid,
            "a message is accepted by the device or by a session",
        ));
    }
    let mut exclusive = Some(core.exclusive().await);
    if core.is_accepting(id) {
        return Err(refuse(
            ErrorCode::AlreadyClaimed,
            "another session on this device is already accepting this message",
        ));
    }
    let mut loaded = load(core, id).await?.ok_or_else(not_found)?;
    if !is_for(&loaded.message, holder) || !is_for(&loaded.message, asker) {
        return Err(not_found());
    }
    // Section 6, "A reply's key outlives its close": an earlier accept of
    // this reply noted its claim and did not come to its end. What became
    // of that claim is settled before anything else is done about the
    // reply, so that a second claim is never made on top of an open one.
    let mut settled = None;
    if let Some(claimed_for) = loaded.closing_claim.take() {
        let outcome = settle(
            core,
            &loaded.message,
            &claimed_for,
            &[Duration::ZERO],
            &mut exclusive,
        )
        .await;
        if let Settled::Later(why) = outcome {
            return Err(not_settled(why));
        }
        settled = Some(outcome);
        loaded = load(core, id).await?.ok_or_else(not_found)?;
    }
    let Loaded {
        message,
        key,
        queued,
        marked_at_terminal,
        marked_by_sender,
        closing_claim: _,
    } = loaded;
    // Section 10, Accept gate: a reply that carried a status was closed by
    // the accept at this device's terminal, so there is no claim left for a
    // session to take over. The session is given what that accept saved.
    if matches!(holder, Holder::Session(_))
        && message.phase == Phase::Closed
        && approved_at_terminal(&message, marked_at_terminal)
    {
        return saved_at_the_terminal(core, &message).await;
    }
    if message.phase == Phase::Closed || state_at(&message, now).is_final() {
        return Err(refuse(
            ErrorCode::Closed,
            match settled {
                Some(Settled::Saved) => {
                    "this reply was closed by the claim this device made for it earlier. Its \
                     content is saved in the inbox of this device now: `handoff show` shows it."
                }
                Some(Settled::Lost) => {
                    "this reply was closed by the claim this device made for it earlier, and the \
                     hub no longer holds its content. It could not be saved. Ask its sender to \
                     send it again."
                }
                _ => "this message is closed, cancelled or expired",
            },
        ));
    }
    basis
        .still_stands(core, &message, marked_at_terminal, marked_by_sender, now)
        .await?;
    let is_shared_own = message.shared && message.direction == Direction::Own;
    let mark_terminal = (!is_shared_own && *holder == Holder::Device)
        || *asker == Holder::Device
        || (is_shared_own && basis == Basis::Terminal && marked_at_terminal);
    // A message to the own account that this device composed is in the
    // store before the hub has it, and a claim is made on the hub.
    if queued {
        return Err(refuse(
            ErrorCode::Invalid,
            "this message is still in the outbox: the hub does not have it yet",
        ));
    }

    // Where the content will come from is settled before the claim. A
    // message that is still accepted here is in the inbox: its claim holds,
    // and a session takes it over or its holder asks again. Any other needs
    // its key. With neither, this device cannot read the message, and does
    // not claim it: a claim would take it from the account's other devices
    // for nothing, and would close a reply that carries a status.
    let (home, saved_id) = (core.home().clone(), id.clone());
    let copy_counts = copy_counts(&message);
    let in_inbox = blocking(move || {
        if copy_counts {
            return read_saved(&home, &saved_id);
        }
        // Section 7, "An approval ends with its claim": the approval behind
        // a copy that is still there is used up. The copy is not handed out
        // again. It is removed, and the message is fetched anew.
        drop_stale_copy(&home, &saved_id);
        Ok(None)
    })
    .await
    .map_err(|_| internal("reading the inbox was interrupted"))??;
    let source = match (in_inbox, key) {
        (Some(saved), _) => Source::Inbox(saved),
        (None, Some(key)) => Source::Hub(key),
        (None, None) => {
            return Err(refuse(
                ErrorCode::Closed,
                "this device no longer has the key of this message",
            ));
        }
    };

    // A reply that carries a status is closed by its claim (section 7,
    // "Replies are messages"), and that claim cannot be given back. For such
    // a reply everything that can fail is done before the claim.
    if message.status.is_some() {
        return accept_closing(
            core,
            &message,
            holder,
            asker,
            now,
            &basis,
            mark_terminal,
            source,
            &mut exclusive,
        )
        .await;
    }

    // `shared: true` own-account messages already accepted on this device
    // (either held by `Device` or saved locally on a remote offered device)
    // can be read by additional offered sessions without re-claiming on the
    // hub (section 7). Similarly a non-shared message already held by the web
    // device can be read by web chats without another claim.
    if let Source::Inbox(saved) = &source
        && message.phase == Phase::Accepted
        && (is_shared_own || (*holder == Holder::Device && message.holder == Holder::Device))
    {
        if matches!(basis, Basis::ThreadLease { .. }) {
            let mut tx = core.store().begin().await.map_err(ipc_store)?;
            finish_basis(&mut tx, &basis, message.status, now).await?;
            tx.commit().await.map_err(ipc_store)?;
        }
        return Ok(accepted(core, &message, saved.clone(), message.hub_state).await);
    }

    // Section 7: the claim comes after the approval and before any content.
    // For `shared: true` own-account messages, the first offered device claims
    // with `session: null` (`Holder::Device`); another offered device when
    // already `Claimed` by the own account skips claiming on the hub and saves
    // locally without `already_claimed` lockout.
    let claim_holder = if is_shared_own {
        Holder::Device
    } else {
        holder.clone()
    };
    let (state, claimed_here, record_holder) =
        if is_shared_own && message.hub_state == MessageState::Claimed {
            (MessageState::Claimed, false, Holder::Nobody)
        } else {
            match core.hub().claim(id, session_of(&claim_holder)).await {
                Ok(claimed) => {
                    let state = won(&message, &claimed)?;
                    (state, true, claim_holder.clone())
                }
                Err(error) if is_shared_own && error.is_code(codes::ALREADY_CLAIMED) => {
                    match core.hub().message(id).await {
                        Ok(detail) if detail.state == MessageState::Claimed => {
                            (MessageState::Claimed, false, Holder::Nobody)
                        }
                        Ok(detail) if detail.state.is_final() => {
                            return Err(refuse(
                                ErrorCode::Closed,
                                "this message is closed, cancelled or expired",
                            ));
                        }
                        _ => return Err(claim_refused(&error)),
                    }
                }
                Err(error) => {
                    if marked_by_sender && error.is_code(codes::ALREADY_CLAIMED) {
                        let _ = use_up_senders_approval(core, id).await;
                    }
                    return Err(claim_refused(&error));
                }
            }
        };
    // Section 7, "Approved where it was sent": "It counts once." The
    // message is claimed, so the approval is used up, whoever asked and
    // whatever becomes of this accept. That is in the store before any
    // content is fetched.
    if marked_by_sender && use_up_senders_approval(core, id).await.is_err() {
        if claimed_here {
            give_back(core, &message, &claim_holder, state).await;
        }
        return Err(internal(
            "the store could not record that the approval given where this message was sent is \
             used up. Nothing of it was returned, and the claim was given back",
        ));
    }

    let home = core.home().clone();
    let saved = match source {
        Source::Inbox(saved) => saved,
        Source::Hub(key) => {
            let accepting = core.begin_accepting(id);
            let _ = exclusive.take();
            let fetched = fetch_staged(core, &message, &key).await;
            exclusive = Some(core.exclusive().await);
            debug_assert!(exclusive.is_some());
            let staged = match fetched {
                Ok(staged) => staged,
                Err(error) => {
                    if claimed_here {
                        give_back(core, &message, &claim_holder, state).await;
                    }
                    drop(accepting);
                    return Err(error.into());
                }
            };
            let reloaded = match load(core, id).await {
                Ok(Some(loaded)) => loaded,
                Ok(None) => {
                    if claimed_here {
                        give_back(core, &message, &claim_holder, state).await;
                    }
                    drop(accepting);
                    return Err(not_found());
                }
                Err(error) => {
                    if claimed_here {
                        give_back(core, &message, &claim_holder, state).await;
                    }
                    drop(accepting);
                    return Err(error);
                }
            };
            let still_open = reloaded.message.phase != Phase::Closed
                && !state_at(&reloaded.message, now).is_final();
            if !still_open {
                drop(staged);
                if claimed_here {
                    give_back(core, &message, &claim_holder, state).await;
                }
                drop(accepting);
                return Err(refuse(
                    ErrorCode::Closed,
                    "this message is closed, cancelled or expired",
                ));
            }
            if !matches!(basis, Basis::Sender)
                && let Err(error) = basis
                    .still_stands(
                        core,
                        &reloaded.message,
                        reloaded.marked_at_terminal,
                        reloaded.marked_by_sender,
                        now,
                    )
                    .await
            {
                drop(staged);
                if claimed_here {
                    give_back(core, &message, &claim_holder, state).await;
                }
                drop(accepting);
                return Err(error);
            }
            let saved = match finish_staged(core, staged).await {
                Ok(saved) => saved,
                Err(error) => {
                    if claimed_here {
                        give_back(core, &message, &claim_holder, state).await;
                    }
                    drop(accepting);
                    return Err(error);
                }
            };
            drop(accepting);
            saved
        }
    };

    let recorded = record_with_basis(
        core,
        id,
        &record_holder,
        state,
        mark_terminal,
        Some(&basis),
        message.status,
        now,
    )
    .await;
    if let Err(error) = recorded {
        if saved.written_now {
            let folder = home.inbox_message_dir(id);
            let _ = blocking(move || fs::remove_dir_all(folder)).await;
        }
        if claimed_here {
            give_back(core, &message, &claim_holder, state).await;
        }
        return Err(error);
    }
    Ok(accepted(core, &message, saved, state).await)
}

/// [`accept`] by a session, for a reply that carried a status and that a
/// person accepted at the terminal of this device (section 10, Accept gate:
/// "the tool then returns the content the terminal's accept saved").
///
/// The reply is closed and nobody holds it, so nothing is claimed and the
/// hub is not asked. The content comes from `inbox/<id>/` alone, where that
/// accept wrote it. When it is no longer there, the answer is `closed`, and
/// nothing of the reply is returned.
async fn saved_at_the_terminal(core: &Core, message: &Message) -> Result<Accepted, IpcError> {
    let (home, id) = (core.home().clone(), message.id.clone());
    let saved = blocking(move || read_saved(&home, &id))
        .await
        .map_err(|_| internal("reading the inbox was interrupted"))??;
    match saved {
        Some(saved) => Ok(accepted(core, message, saved, message.hub_state).await),
        None => Err(refuse(
            ErrorCode::Closed,
            "this reply was closed when it was accepted at the terminal, and what was saved of \
             it is no longer in the inbox",
        )),
    }
}

/// [`accept`] for a reply that carries a status, once the checks of step 1
/// are made. See "A reply that carries a status" in the documentation of
/// [`accept`].
///
/// The order is: the whole content into memory, the note of the claim, the
/// claim, and only then the disk. Nothing that was decrypted is written
/// before the claim is won (section 9, Rules), not under a temporary name
/// either, and nothing of it is returned or written when the claim is lost
/// (section 7: "If the claim loses the race, the body is not shown").
///
/// The content is fetched outside the processing lock, so that a large reply
/// does not hold up everything else this device does. The lock is taken
/// again before the note and the claim, and what the store says of the
/// reply is read again then: its state, and the approval this accept rests
/// on.
#[allow(clippy::too_many_arguments)]
async fn accept_closing(
    core: &Core,
    message: &Message,
    holder: &Holder,
    asker: &Holder,
    now: Now,
    basis: &Basis,
    mark_terminal: bool,
    source: Source,
    exclusive: &mut Option<Exclusive>,
) -> Result<Accepted, IpcError> {
    let (home, id) = (core.home().clone(), &message.id);

    // Steps 3 and 4 of `accept`, before the claim. A failure returns from
    // here: the reply was not claimed, and waits on the hub as before.
    let (content, message) = match source {
        Source::Inbox(saved) => (Content::Saved(saved), message.clone()),
        Source::Hub(key) => {
            // Where it will be written must be free.
            let target = home.inbox_message_dir(id);
            let taken = blocking(move || place_is_taken(&target))
                .await
                .map_err(|_| internal("reading the inbox was interrupted"))?;
            if taken {
                return Err(place_taken());
            }
            let _ = exclusive.take();
            let fetched = fetch(core, message, &key).await?;
            *exclusive = Some(core.exclusive().await);

            let reloaded = load(core, id).await?.ok_or_else(not_found)?;
            if !is_for(&reloaded.message, holder) || !is_for(&reloaded.message, asker) {
                return Err(not_found());
            }
            if reloaded.closing_claim.is_some() {
                return Err(not_settled(Unsettled::Failed));
            }
            if reloaded.message.phase == Phase::Closed
                || state_at(&reloaded.message, now).is_final()
            {
                return Err(refuse(
                    ErrorCode::Closed,
                    "this message is closed, cancelled or expired",
                ));
            }
            basis
                .still_stands(
                    core,
                    &reloaded.message,
                    reloaded.marked_at_terminal,
                    reloaded.marked_by_sender,
                    now,
                )
                .await?;
            let target = home.inbox_message_dir(id);
            let taken = blocking(move || place_is_taken(&target))
                .await
                .map_err(|_| internal("reading the inbox was interrupted"))?;
            if taken {
                return Err(place_taken());
            }
            (Content::Fetched(fetched), reloaded.message)
        }
    };

    // Section 6, "A reply's key outlives its close": noted before the claim.
    // From here on the key of the reply stays until its content is in the
    // inbox, or until it is known that this device will not have it.
    note_closing_claim(core, id, holder).await?;

    // Step 2: the claim. When it is not won, this returns, and what was
    // fetched is dropped and wiped: nothing of it was written or is shown.
    let state = claim_that_closes(core, &message, holder).await?;
    // Section 7, "Approved where it was sent": "It counts once." The reply
    // is claimed, and closed. Recording the accept takes the record away
    // too, so a store that fails here leaves nothing open: a closed
    // message is approved no way.
    let _ = use_up_senders_approval(core, id).await;

    // The claim is won, and the reply is closed on the hub. Step 5.
    let saved = match content {
        Content::Saved(saved) => saved,
        Content::Fetched(fetched) => match save(core, id, fetched).await {
            Ok(saved) => saved,
            // The note and the key stay: the reply is fetched again and
            // saved later (`settle_closing_claims`).
            Err(_) => return Err(saved_later()),
        },
    };
    if record_with_basis(
        core,
        id,
        holder,
        state,
        mark_terminal,
        Some(basis),
        message.status,
        now,
    )
    .await
    .is_err()
    {
        // The message is in the inbox, whole and verified, and it stays
        // there. The note stays too: the accept is recorded, and the key
        // deleted, when the note is next looked at.
        return Err(internal(
            "this reply is in the inbox, but the store could not record that it was accepted. \
             `handoff show` shows it.",
        ));
    }
    Ok(accepted(core, &message, saved, state).await)
}

/// The content of a reply that carries a status, before its claim.
enum Content {
    /// It is in `inbox/<id>/` from an earlier acceptance on this device.
    Saved(Saved),
    /// It was fetched and verified, and is in memory only.
    Fetched(Fetched),
}

/// Claims a reply that its claim closes. `Ok` only when the hub says that
/// this claim was won, and the state is then `done`.
///
/// A claim the hub refuses is lost, and the note of it is taken away. A
/// claim that gets no answer may have been applied all the same, and it
/// cannot be made again: so the hub is asked what became of it. While that
/// is not known, the note and the key of the reply stay (section 6, "A
/// reply's key outlives its close").
async fn claim_that_closes(
    core: &Core,
    message: &Message,
    holder: &Holder,
) -> Result<MessageState, IpcError> {
    let id = &message.id;
    // What the caller is told when the claim turns out not to have happened.
    let no_answer = match core.hub().claim(id, session_of(holder)).await {
        Ok(answer) => match won(message, &answer) {
            Ok(state) => return Ok(state),
            // An answer that is not the answer to this claim.
            Err(_) => odd_answer_to_the_claim(),
        },
        // The hub did not answer, or something else answered in its place.
        Err(error) if is_passing(&error) => ipc_hub(&error),
        // The hub refused this claim: it was not made.
        Err(error) => {
            forget_closing_claim(core, id).await;
            return Err(claim_refused(&error));
        }
    };
    match what_became_of_the_claim(core, message, holder, &ASK_AFTER).await {
        Asked::Won => Ok(MessageState::Done),
        Asked::NotClaimed => {
            forget_closing_claim(core, id).await;
            Err(no_answer)
        }
        Asked::Over(state) => {
            // The hub's state is recorded: the reply is over on this device
            // too, and its key is deleted (section 6, "Decrypt once").
            let _ = close_unread(core, id, Some(state)).await;
            Err(refuse(
                ErrorCode::Closed,
                "this reply is closed on the hub, and the hub does not say that the claim of \
                 this device closed it. Nothing of it was saved, and it can no longer be \
                 accepted.",
            ))
        }
        // The note and the key stay, and the hub is asked again later.
        Asked::Claimed | Asked::Gone | Asked::NoWord(_) => Err(refuse(
            ErrorCode::HubUnreachable,
            "the hub did not answer the claim of this reply, and could not be asked what \
             became of it. Nothing was saved yet. The key of the reply is kept: the hub is \
             asked again later, and if the claim reached it, the reply is fetched again and \
             saved in the inbox of this device.",
        )),
    }
}

/// How long to wait before each time the hub is asked what became of a
/// claim: three times within two seconds.
const ASK_AFTER: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(300),
    Duration::from_millis(1_200),
];

/// What the hub says became of a claim that closes a reply.
enum Asked {
    /// The reply is `done`, and the hub names this device and the session
    /// this claim was made with: the claim was won.
    Won,
    /// The reply is still waiting: the claim did not happen.
    NotClaimed,
    /// The reply is in a final state, and the hub does not say that this
    /// claim put it there.
    Over(MessageState),
    /// The hub says that the reply is claimed, which is not what the claim
    /// of such a reply leaves.
    Claimed,
    /// The hub refuses for good to show the message: it no longer holds it.
    Gone,
    /// The hub could not be asked, or what it says cannot be used.
    NoWord(Unsettled),
}

/// Asks the hub for a reply whose claim got no answer, once for each wait of
/// `ask_after`, and reads from its state what became of the claim.
///
/// The claim was this device's when the hub names this device and the
/// session the claim was made with, or none for a claim from the terminal.
async fn what_became_of_the_claim(
    core: &Core,
    message: &Message,
    holder: &Holder,
    ask_after: &[Duration],
) -> Asked {
    for wait in ask_after {
        tokio::time::sleep(*wait).await;
        let detail = match core.hub().message(&message.id).await {
            Ok(detail) if detail.id == message.id => detail,
            // Not an answer about this message, or no answer: asked again.
            Ok(_) => continue,
            Err(error) if is_passing(&error) => continue,
            // A device whose proof is refused may be one whose clock is off.
            Err(error) if error.is_code(codes::UNAUTHORIZED) => {
                return Asked::NoWord(Unsettled::Unauthorized);
            }
            // The hub refuses to show the message.
            Err(_) => return Asked::Gone,
        };
        let by_this_claim = *holder != Holder::Nobody
            && detail.claimed_by.as_ref().is_some_and(|by| {
                by.device == *core.device_id() && by.session.as_ref() == session_of(holder)
            });
        return match detail.state {
            MessageState::Done if by_this_claim => Asked::Won,
            MessageState::Waiting => Asked::NotClaimed,
            state if state.is_final() => Asked::Over(state),
            _ => Asked::Claimed,
        };
    }
    Asked::NoWord(Unsettled::HubUnreachable)
}

/// Reads the hub's answer to a claim, and returns the state the claim left
/// the message in.
///
/// Only two answers say that the claim was won: `claimed`, and `done` for a
/// reply that carries a status, which the hub closes on the claim (section
/// 7, "Replies are messages"). Both must name this message. Whatever else
/// the hub answers, also with `200`, the claim is not taken as won, and
/// nothing of the message is fetched, returned or recorded.
fn won(message: &Message, claimed: &MessageAccepted) -> Result<MessageState, IpcError> {
    let closes_itself = message.status.is_some();
    match claimed.state {
        _ if claimed.id != message.id => Err(odd_answer_to_the_claim()),
        MessageState::Claimed if !closes_itself => Ok(MessageState::Claimed),
        MessageState::Done if closes_itself => Ok(MessageState::Done),
        state if state.is_final() => Err(refuse(
            ErrorCode::Closed,
            "this message is closed, cancelled or expired",
        )),
        _ => Err(odd_answer_to_the_claim()),
    }
}

/// The hub answered a claim with something that is not an answer to it: it
/// is treated like an answer that did not come from the hub.
fn odd_answer_to_the_claim() -> IpcError {
    ipc_hub(&HubError::Unexpected {
        method: "POST",
        path: "/v1/messages/:id/claim".to_owned(),
        status: 200,
        reason: "it does not say that this message was claimed".to_owned(),
    })
}

/// What the caller is told when a reply that carries a status could not be
/// saved after its claim was won.
///
/// That claim closed the reply and cannot be given back, and a closed
/// message cannot be claimed again, so "try again" would be untrue. The key
/// of the reply is kept, and the daemon fetches the reply again and saves
/// it (section 6, "A reply's key outlives its close"). The answer says so.
fn saved_later() -> IpcError {
    internal(
        "the hub closed this reply when it was claimed, and then it could not be written to the \
         inbox of this device. Its key is kept: the daemon fetches the reply again and saves \
         it when it next asks the hub. `handoff show` shows it once it is saved.",
    )
}

/// What the caller is told when an earlier claim of a reply could not be
/// settled, so that nothing can be done about the reply now.
fn not_settled(why: Unsettled) -> IpcError {
    match why {
        Unsettled::HubUnreachable | Unsettled::Unauthorized => refuse(
            ErrorCode::HubUnreachable,
            "this device claimed this reply before and never heard the answer, and the hub \
             could not be asked now what became of that claim. Try again in a moment.",
        ),
        Unsettled::NotSaved => saved_later(),
        Unsettled::Failed => internal(
            "this device claimed this reply before, and what became of that claim could not be \
             recorded. Try again in a moment.",
        ),
    }
}

/// What the hub's refusal of a claim means to the caller.
fn claim_refused(error: &HubError) -> IpcError {
    match error.code() {
        Some(codes::ALREADY_CLAIMED) => refuse(
            ErrorCode::AlreadyClaimed,
            "another session holds this message",
        ),
        Some(codes::CLOSED) => refuse(
            ErrorCode::Closed,
            "this message is closed, cancelled or expired",
        ),
        Some(codes::NOT_FOUND) => not_found(),
        Some(codes::FORBIDDEN) => refuse(
            ErrorCode::Forbidden,
            "this account may not claim that message",
        ),
        _ => ipc_hub(error),
    }
}

/// Takes the record of an approval given where the message was sent away,
/// in a transaction of its own: the message was claimed.
async fn use_up_senders_approval(core: &Core, id: &MessageId) -> Result<(), StoreError> {
    let mut tx = core.store().begin().await?;
    if end_senders_approval(&mut tx, id).await? {
        tx.commit().await?;
    }
    Ok(())
}

/// Records an accepted message: who holds it, the state the hub answered to
/// the claim, and whether the accept was made at the terminal of this
/// device (the [`terminal_mark`]). An approval given where the message was
/// sent is used up by every accept that is recorded ([`senders_mark`]).
///
/// Call it for a reply that its claim closed only once its content is in
/// `inbox/`: this is where the key of such a reply and the note of its
/// claim are deleted.
async fn record(
    core: &Core,
    id: &MessageId,
    holder: &Holder,
    state: MessageState,
) -> Result<(), IpcError> {
    record_with_basis(
        core,
        id,
        holder,
        state,
        *holder == Holder::Device,
        None,
        None,
        Now::system(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn record_with_basis(
    core: &Core,
    id: &MessageId,
    holder: &Holder,
    state: MessageState,
    mark_terminal: bool,
    basis: Option<&Basis>,
    status: Option<Status>,
    now: Now,
) -> Result<(), IpcError> {
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    // Section 10, Accept gate: only a terminal / owner-device approval sets
    // `terminal_mark`. A session taking over a non-shared message ends it; a
    // `shared: true` message accepted by a session without human approval at
    // the terminal never writes `terminal_mark`.
    let mark = terminal_mark(id);
    if mark_terminal {
        tx.set_meta(&mark, "1").await.map_err(ipc_store)?;
    } else {
        tx.remove_meta(&mark).await.map_err(ipc_store)?;
    }
    // Section 7, "Approved where it was sent": "It counts once."
    end_senders_approval(&mut tx, id).await.map_err(ipc_store)?;
    if let Some(basis) = basis {
        finish_basis(&mut tx, basis, status, now).await?;
    }
    tx.set_message_hub_state(id, state)
        .await
        .map_err(ipc_store)?;
    if state.is_final() {
        // A reply that carries a status closes itself when it is accepted
        // (section 7). Nobody holds it, and its key is deleted (section 6,
        // "Decrypt once").
        tx.set_message_holder(id, &Holder::Nobody)
            .await
            .map_err(ipc_store)?;
        tx.set_message_phase(id, Phase::Closed)
            .await
            .map_err(ipc_store)?;
        tx.delete_message_key(id).await.map_err(ipc_store)?;
        // The content is in `inbox/`: the note of the claim goes with the
        // key (section 6, "A reply's key outlives its close").
        tx.remove_meta(&closing_claim_name(id))
            .await
            .map_err(ipc_store)?;
    } else {
        tx.set_message_holder(id, holder).await.map_err(ipc_store)?;
        tx.set_message_phase(id, Phase::Accepted)
            .await
            .map_err(ipc_store)?;
    }
    tx.commit().await.map_err(ipc_store)
}

/// After a claim whose content could not be had: gives the claim back, as
/// far as that can be done, and records what the row is to say afterwards.
///
/// The message is not accepted on this device in any case: its content was
/// not saved, so its row is pending again, or closed, and nobody holds it
/// here. Only an accept that came to its end makes a holder (section 9,
/// Daemon).
async fn give_back(core: &Core, message: &Message, holder: &Holder, claimed: MessageState) {
    let id = &message.id;
    let state = if claimed.is_final() {
        // The claim closed the message. That cannot be taken back.
        claimed
    } else {
        match core.hub().release(id, session_of(holder)).await {
            Ok(released) => released.state,
            // The hub could not be told, so the claim stands there, and the
            // row says that the hub has the message claimed. It names no
            // holder: this accept did not come to its end. The runtime
            // finds the claim that its store does not record when it lists
            // its messages next, and gives it back (`sync`).
            Err(error) if is_passing(&error) => claimed,
            // The hub refuses the release: the claim is no longer this
            // holder's. The hub's state reaches the row with the runtime's
            // next sync.
            Err(_) => return,
        }
    };
    if !state.is_final() && message.phase == Phase::Accepted {
        // A session took over a claim from the terminal, and found the copy
        // of that accept. The message is accepted here no longer.
        forget_copy(core, id).await;
    }
    let Ok(mut tx) = core.store().begin().await else {
        return;
    };
    let recorded = async {
        tx.set_message_hub_state(id, state).await?;
        tx.set_message_holder(id, &Holder::Nobody).await?;
        if state.is_final() {
            tx.set_message_phase(id, Phase::Closed).await?;
            tx.delete_message_key(id).await?;
        } else {
            tx.set_message_phase(id, Phase::Pending).await?;
        }
        tx.commit().await
    };
    let _ = recorded.await;
}

/// True when the copy of a message in `inbox/` counts, so that it may be
/// shown and handed out again (section 7, "An approval ends with its
/// claim"): the message is still accepted on this device, or it was closed
/// while it was accepted.
///
/// - Accepted: its claim still holds.
/// - Closed: a copy is there only when the message was closed while it was
///   accepted, because the copy of a message that returns to `waiting` is
///   removed.
/// - Pending: no, whatever is found under its id. One kind of message is the
///   exception: a reply that carries a status. It is closed by its claim and
///   never waits again, so a copy of it was written by an accept whose claim
///   was won. That holds also when the store could not record the accept
///   afterwards, which leaves the row pending until the hub's state is
///   applied.
/// - Rejected: never.
pub(crate) fn copy_counts(message: &Message) -> bool {
    match message.phase {
        Phase::Accepted | Phase::Closed => true,
        Phase::Pending => message.status.is_some(),
        Phase::Rejected => false,
    }
}

/// Removes the copy of a message from `inbox/`: the folder `inbox/<id>/`
/// with everything in it (section 7, "An approval ends with its claim").
/// Returns whether a folder was removed.
///
/// Only a real folder is removed, and only the one that lies directly in
/// `inbox/` under exactly this message's id: that is what [`accept`] wrote.
/// A symbolic link in that place is not followed and not removed, and
/// neither is a file. A link inside the folder is removed as a link: what
/// it points to is left alone.
fn remove_copy(home: &Home, id: &MessageId) -> io::Result<bool> {
    remove_message_folder(&home.inbox_dir(), id).map(|removed| removed.is_some())
}

/// Removes the copy of a message that is no longer accepted on this device
/// from `inbox/` (section 7, "An approval ends with its claim"), with
/// [`remove_copy`]. Nothing happens when there is none.
///
/// It is called before the store says that the message is pending again, so
/// that a message the store has as pending has no copy. A copy that cannot
/// be removed is noted in the log by its reason code. It is still not
/// shown, because the store says that the message is not accepted here.
pub(crate) async fn forget_copy(core: &Core, id: &MessageId) {
    let (home, id) = (core.home().clone(), id.clone());
    let removed = blocking(move || remove_copy(&home, &id)).await;
    if !matches!(removed, Ok(Ok(_))) {
        tracing::warn!(
            reason = "inbox_copy_not_removed",
            "the copy of a message that is no longer accepted here could not be removed from the \
             inbox"
        );
    }
}

/// Removes what an earlier accept left in the inbox for a message that is
/// not accepted on this device now: a folder that holds this message. A
/// folder in that place that does not hold the message is left as it is,
/// like everything [`accept`] did not write.
fn drop_stale_copy(home: &Home, id: &MessageId) {
    if matches!(read_saved(home, id), Ok(Some(_))) {
        let _ = remove_copy(home, id);
    }
}

/// [`drop_stale_copy`] for the runtime: removes the copy that an accept left
/// which was cut short before the store recorded it, when the claim of that
/// accept is found and given back (`sync`).
pub(crate) async fn forget_stale_copy(core: &Core, id: &MessageId) {
    let (home, id) = (core.home().clone(), id.clone());
    let _ = blocking(move || drop_stale_copy(&home, &id)).await;
}

// ----- A reply's key outlives its close (section 6) -----

/// What became of the note of one claim that closes a reply: see "A reply's
/// key outlives its close" in the module's documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// This device made the claim. The content is in `inbox/`, the accept is
    /// recorded as it would have been, and the key and the note are deleted.
    Saved,
    /// Nobody made the claim, and the reply is still open. The note is
    /// deleted. The key stays with the reply, which can be accepted again.
    NotClaimed,
    /// The reply is over, and this device's claim did not close it: another
    /// made the claim, or the reply was withdrawn or expired. The note is
    /// deleted, the reply is closed here, and its key is deleted like that
    /// of any message that is over.
    Over,
    /// This device made the claim, and the hub no longer holds the content:
    /// the body is gone, or what the hub serves is not what the sender
    /// signed. The content is lost. The note and the key are deleted.
    Lost,
    /// Nothing could be decided or saved now. The note and the key stay,
    /// and it is tried again.
    Later(Unsettled),
}

/// Why a claim that closes a reply could not be settled yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsettled {
    /// The hub could not be reached, or is busy.
    HubUnreachable,
    /// The hub refused this device's proof.
    Unauthorized,
    /// This device made the claim, and the content could not be written to
    /// `inbox/`.
    NotSaved,
    /// The store failed, or a piece of work was stopped half way.
    Failed,
}

/// Settles every claim of a reply that this device noted and that did not
/// come to its end, under the processing lock of the [`Core`] (section 6, "A
/// reply's key outlives its close"). Returns each such reply with what
/// became of its note. Safe to repeat.
///
/// For each note: when the content is in `inbox/` already, the accept is
/// recorded and the key deleted. Otherwise the hub is asked who made the
/// claim. When it was this device, the body and the files are fetched again,
/// checked as [`accept`] checks them, and saved. When another made it, or
/// nobody did, the note is deleted. When the hub no longer holds the body,
/// the content is lost, and the note and the key are deleted.
///
/// Once the hub cannot be reached or refuses this device's proof, the notes
/// that are left are not tried: each of them is [`Settled::Later`].
///
/// The daemon's runtime calls this on every new stream and whenever the hub
/// says that a message changed.
pub async fn settle_closing_claims(core: &Core) -> Result<Vec<(MessageId, Settled)>, StoreError> {
    let mut exclusive = Some(core.exclusive().await);
    let noted = {
        let mut tx = core.store().begin().await?;
        closing_claims(&mut tx).await?
    };
    let mut settled = Vec::with_capacity(noted.len());
    let mut hub_is_away = None;
    for (id, claimed_for) in noted {
        if exclusive.is_none() {
            exclusive = Some(core.exclusive().await);
        }
        let outcome = match hub_is_away {
            // Without the hub, only what is in the inbox already is settled.
            Some(why) => match finish_saved(core, &id, &claimed_for).await {
                Some(done) => done,
                None => Settled::Later(why),
            },
            None => settle_one(core, &id, &claimed_for, &mut exclusive).await,
        };
        if let Settled::Later(why @ (Unsettled::HubUnreachable | Unsettled::Unauthorized)) = outcome
        {
            hub_is_away = Some(why);
        }
        settled.push((id, outcome));
    }
    Ok(settled)
}

/// What can be settled without the hub: the claims whose content is in
/// `inbox/` already. The accept is recorded and the key deleted (section 6,
/// "A reply's key outlives its close": the key is kept "until the content is
/// in `inbox/`"). Under the processing lock of the [`Core`]. Returns how
/// many there were.
///
/// The daemon does this when it starts and from time to time, also while
/// the hub cannot be reached.
pub async fn finish_saved_closing_claims(core: &Core) -> Result<usize, StoreError> {
    let _exclusive = core.exclusive().await;
    let noted = {
        let mut tx = core.store().begin().await?;
        closing_claims(&mut tx).await?
    };
    let mut finished = 0;
    for (id, claimed_for) in noted {
        if finish_saved(core, &id, &claimed_for).await == Some(Settled::Saved) {
            finished += 1;
        }
    }
    Ok(finished)
}

/// [`settle`] for a note, from the id of its message.
async fn settle_one(
    core: &Core,
    id: &MessageId,
    claimed_for: &Holder,
    exclusive: &mut Option<Exclusive>,
) -> Settled {
    match load(core, id).await {
        Ok(Some(loaded)) => {
            settle(
                core,
                &loaded.message,
                claimed_for,
                &[Duration::ZERO],
                exclusive,
            )
            .await
        }
        // A note for a message this device does not know says nothing.
        Ok(None) => {
            forget_closing_claim(core, id).await;
            Settled::NotClaimed
        }
        Err(_) => Settled::Later(Unsettled::Failed),
    }
}

/// True for a message that a note of a closing claim can be about: a reply
/// that carries a status, to this account, that is not closed here yet.
fn can_have_a_closing_claim(message: &Message) -> bool {
    message.status.is_some() && message.direction.is_incoming() && message.phase == Phase::Pending
}

/// The part of [`settle`] that needs no hub: when the content of the reply
/// is in `inbox/` already, records the accept, which deletes the key and
/// the note. `None` when the content is not there, so that the hub has to
/// be asked.
///
/// A copy of such a reply is written only by an accept whose claim was won
/// ([`copy_counts`]): by [`accept`] itself, or by [`settle`] after the hub
/// said that this device made the claim.
async fn finish_saved(core: &Core, id: &MessageId, claimed_for: &Holder) -> Option<Settled> {
    let message = load(core, id).await.ok()??.message;
    if !can_have_a_closing_claim(&message) || *claimed_for == Holder::Nobody {
        return None;
    }
    let (home, saved_id) = (core.home().clone(), id.clone());
    let saved = blocking(move || read_saved(&home, &saved_id)).await;
    if !matches!(saved, Ok(Ok(Some(_)))) {
        return None;
    }
    Some(
        match record(core, id, claimed_for, MessageState::Done).await {
            Ok(()) => Settled::Saved,
            Err(_) => Settled::Later(Unsettled::Failed),
        },
    )
}

/// Settles the note of one claim that closes a reply, made for
/// `claimed_for`. The caller holds the processing lock of the [`Core`].
/// The hub is asked once for each wait of `ask_after`.
///
/// See [`settle_closing_claims`] for what is done. Content is fetched and
/// saved only when the hub says that the reply is `done` and that this
/// device made the claim, with the session the note names or none. The note
/// itself is what says that a person approved the reply on this device: it
/// is written by [`accept`] and by nothing else.
async fn settle(
    core: &Core,
    message: &Message,
    claimed_for: &Holder,
    ask_after: &[Duration],
    exclusive: &mut Option<Exclusive>,
) -> Settled {
    let id = &message.id;
    let or_failed = |done: Result<(), StoreError>, settled| match done {
        Ok(()) => settled,
        Err(_) => Settled::Later(Unsettled::Failed),
    };
    // A note about a message it cannot be about: it goes, and the message
    // is left to the rules for every other message.
    if !can_have_a_closing_claim(message) {
        forget_closing_claim(core, id).await;
        return if message.phase == Phase::Closed {
            Settled::Over
        } else {
            Settled::NotClaimed
        };
    }
    if let Some(done) = finish_saved(core, id, claimed_for).await {
        return done;
    }

    match what_became_of_the_claim(core, message, claimed_for, ask_after).await {
        Asked::NoWord(why) => return Settled::Later(why),
        // Nobody made the claim that closes the reply.
        Asked::NotClaimed | Asked::Claimed => {
            forget_closing_claim(core, id).await;
            return Settled::NotClaimed;
        }
        // Another made the claim, or the reply is over without one.
        Asked::Over(state) => {
            return or_failed(close_unread(core, id, Some(state)).await, Settled::Over);
        }
        // The hub no longer holds the message at all.
        Asked::Gone => return or_failed(close_unread(core, id, None).await, Settled::Lost),
        Asked::Won => {}
    }

    // This device made the claim: the reply is fetched again and saved.
    let done = Some(MessageState::Done);
    let key = async {
        let mut tx = core.store().begin().await?;
        tx.message_key(id).await
    };
    let key: Result<Option<MessageKey>, StoreError> = key.await;
    let key = match key {
        Ok(Some(key)) => key,
        // Without its key the reply cannot be read here any more.
        Ok(None) => return or_failed(close_unread(core, id, done).await, Settled::Lost),
        Err(_) => return Settled::Later(Unsettled::Failed),
    };
    // Something in the place the reply is to be written to: it is not
    // fetched for nothing. It is tried again once the place is free.
    let target = core.home().inbox_message_dir(id);
    match blocking(move || place_is_taken(&target)).await {
        Ok(false) => {}
        Ok(true) => return Settled::Later(Unsettled::NotSaved),
        Err(_) => return Settled::Later(Unsettled::Failed),
    }
    let _ = exclusive.take();
    let fetched = fetch_staged(core, message, &key).await;
    *exclusive = Some(core.exclusive().await);
    let staged = match fetched {
        Ok(staged) => staged,
        Err(unfetched) => {
            return match unfetched.later {
                Some(why) => Settled::Later(why),
                // The hub no longer holds the body, or serves content that
                // is not what the sender signed for: the content is lost.
                None => or_failed(close_unread(core, id, done).await, Settled::Lost),
            };
        }
    };
    if finish_staged(core, staged).await.is_err() {
        return Settled::Later(Unsettled::NotSaved);
    }
    match record(core, id, claimed_for, MessageState::Done).await {
        Ok(()) => Settled::Saved,
        // The content is in the inbox. The next look records the accept.
        Err(_) => Settled::Later(Unsettled::Failed),
    }
}

/// The content of an accepted message, as it lies in `inbox/<id>/`.
#[derive(Clone)]
pub(crate) struct Saved {
    /// The Markdown body, without the header.
    pub(crate) body: String,
    /// `inbox/<id>/message.md`.
    pub(crate) message_file: PathBuf,
    /// The files under `inbox/<id>/files/`, in the order of the header.
    pub(crate) files: Vec<PathBuf>,
    /// True when this call wrote the folder.
    written_now: bool,
}

/// What is returned of an accepted message. Its thread is the one the
/// device shows (section 7, "Threads as shown"): the message's own id when
/// the store does not say that the conversation it names is one between the
/// same two accounts, also when the store cannot be read.
async fn accepted(core: &Core, message: &Message, saved: Saved, state: MessageState) -> Accepted {
    let shown = async {
        let mut tx = core.store().begin().await?;
        threads::shown(&mut tx, message).await
    };
    let thread = match shown.await {
        Ok(shown) => shown.thread,
        Err(_) => message.id.clone(),
    };
    Accepted {
        id: message.id.clone(),
        thread,
        from: message.peer.clone(),
        own_account: message.direction == Direction::Own,
        body: saved.body,
        message_file: saved.message_file,
        files: saved.files,
        state,
    }
}

/// Where the content of a message that is being accepted comes from.
enum Source {
    /// It is still accepted on this device, and is in `inbox/<id>/`. It is
    /// not fetched again.
    Inbox(Saved),
    /// It is fetched from the hub, verified, decrypted with this key and
    /// saved.
    Hub(MessageKey),
}

/// A message's body as it was fetched from the hub and verified.
struct Opened {
    /// The envelope, read from the stored, verified bytes.
    envelope: Envelope,
    /// The header, which agrees with the envelope.
    header: Header,
    /// The Markdown file: header and body. Wiped when dropped.
    markdown: Zeroizing<Vec<u8>>,
    /// The body, without the header. Wiped when dropped.
    text: Zeroizing<String>,
}

/// Why the content of a message could not be fetched from the hub.
///
/// [`accept`] hands the refusal on to its caller. [`settle`] needs to know
/// more: whether the same content may still be had later, or whether the
/// hub does not hold it, so that it is lost (section 6, "A reply's key
/// outlives its close").
struct Unfetched {
    /// What the caller is told. Nothing of the content is in the text.
    refusal: IpcError,
    /// Why it is worth trying again later. `None` when it is not: the hub
    /// no longer holds the content, or what it serves fails a check.
    later: Option<Unsettled>,
}

impl Unfetched {
    /// The hub does not hold the content the sender signed for, or it
    /// cannot be read on this device.
    fn never(refusal: IpcError) -> Self {
        Self {
            refusal,
            later: None,
        }
    }

    /// A piece of work of this daemon was stopped half way.
    fn interrupted(refusal: IpcError) -> Self {
        Self {
            refusal,
            later: Some(Unsettled::Failed),
        }
    }

    /// The hub failed or refused a request for the content.
    fn hub(error: &HubError) -> Self {
        let later = if is_passing(error) {
            Some(Unsettled::HubUnreachable)
        } else if error.is_code(codes::UNAUTHORIZED) {
            Some(Unsettled::Unauthorized)
        } else {
            None
        };
        Self {
            refusal: ipc_hub(error),
            later,
        }
    }
}

impl From<Unfetched> for IpcError {
    fn from(unfetched: Unfetched) -> Self {
        unfetched.refusal
    }
}

/// Step 3 of [`accept`]: fetches a message from the hub, checks it against
/// the stored envelope, decrypts its body and checks its header. Nothing is
/// written.
async fn fetch_body(core: &Core, message: &Message, key: &MessageKey) -> Result<Opened, Unfetched> {
    let never = |text| Unfetched::never(bad_content(text));
    let id = &message.id;
    let detail = core
        .hub()
        .message(id)
        .await
        .map_err(|error| Unfetched::hub(&error))?;
    // The envelope on the hub must be the one that was verified when the
    // message was received. Its fields are read from the stored bytes.
    if detail.envelope.0 != message.envelope.envelope {
        return Err(never(
            "the hub now holds another envelope for this message than the one this device \
             verified. Nothing was saved.",
        ));
    }
    let envelope: Envelope = serde_json::from_slice(&message.envelope.envelope).map_err(|_| {
        Unfetched::never(internal(
            "the stored envelope of this message cannot be read",
        ))
    })?;
    let body = detail.body.ok_or_else(|| {
        Unfetched::never(refuse(
            ErrorCode::Closed,
            "the hub no longer has the body of this message",
        ))
    })?;
    // Compared as hashes, in constant time (section 6, Comparisons).
    if !envelope.body_sha256.matches(&body.0) {
        return Err(never(
            "the body the hub serves is not the one the sender signed for. Nothing was saved.",
        ));
    }
    let markdown = Zeroizing::new(
        decrypt_body(key, id, &body.0)
            .map_err(|_| never("the body of this message does not decrypt. Nothing was saved."))?,
    );
    let (header, text) = parse_message(&markdown)
        .map_err(|_| never("the header of this message is not valid. Nothing was saved."))?;
    envelope.check_header(&header).map_err(|_| {
        never("the header of this message disagrees with its envelope. Nothing was saved.")
    })?;
    Ok(Opened {
        envelope,
        header,
        markdown,
        text: Zeroizing::new(text),
    })
}

/// Step 4 of [`accept`] for one file: downloads file `number` of a message,
/// counting from 1, checks it against the envelope, decrypts it and checks
/// it against the header. Nothing is written. The content is wiped when it
/// is dropped.
async fn fetch_file(
    core: &Core,
    blob: &BlobRef,
    attachment: &Attachment,
    key: &MessageKey,
    number: usize,
) -> Result<Zeroizing<Vec<u8>>, Unfetched> {
    let encrypted = core
        .hub()
        .get_blob(&blob.id)
        .await
        .map_err(|error| Unfetched::hub(&error))?;
    let (attachment, blob) = (attachment.clone(), blob.clone());
    let key_bytes = Zeroizing::new(*key.as_bytes());
    blocking(move || {
        let key = MessageKey::from_bytes(*key_bytes);
        open_file(&encrypted, &blob, &attachment, &key, number).map(Zeroizing::new)
    })
    .await
    .map_err(|_| {
        Unfetched::interrupted(internal("opening a file of this message was interrupted"))
    })?
    .map_err(Unfetched::never)
}

/// The refusal of a file whose name would not land in `files/`.
fn unsavable_name() -> IpcError {
    bad_content("a file of this message has a name that cannot be saved")
}

/// A message that is past its claim, fetched, verified and decrypted into
/// a temporary `inbox/.tmp-*` folder one attachment at a time, so that only
/// one file is in memory at a time. Dropping it without calling
/// [`finish_staged`] deletes the temporary folder.
///
/// A reply that carries a status is fetched before its claim, and for that
/// this is never used: see [`Fetched`].
struct Staged {
    home: Home,
    id: MessageId,
    markdown: Zeroizing<Vec<u8>>,
    text: Zeroizing<String>,
    files: Vec<PathBuf>,
    staging: Staging,
}

/// Fetches the body and the attachments of a message that is past its
/// claim into a temporary folder under `inbox/.tmp-*`, one attachment at a
/// time.
///
/// Never call it before the claim: what it writes is decrypted, and a
/// message is written to `inbox/` only after it is accepted (section 9,
/// Rules).
async fn fetch_staged(
    core: &Core,
    message: &Message,
    key: &MessageKey,
) -> Result<Staged, Unfetched> {
    let id = message.id.clone();
    let Opened {
        envelope,
        header,
        markdown,
        text,
    } = fetch_body(core, message, key).await?;

    let home = core.home().clone();
    let staging_home = home.clone();
    let with_files = !header.attachments.is_empty();
    let staging = blocking(move || Staging::begin(&staging_home, with_files))
        .await
        .map_err(|_| Unfetched::interrupted(internal("writing the inbox was interrupted")))?
        .map_err(|_| Unfetched::interrupted(internal("the inbox could not be written")))?;

    // Attachment `i` of the header corresponds to `blobs[i]` (section 6).
    let files_dir = home.inbox_files_dir(&id);
    let mut files = Vec::with_capacity(header.attachments.len());
    for (index, (attachment, blob)) in header.attachments.iter().zip(&envelope.blobs).enumerate() {
        let final_path = file_path_in(&files_dir, &attachment.name)
            .ok_or_else(|| Unfetched::never(unsavable_name()))?;
        let staged_path = file_path_in(&staging.files_dir(), &attachment.name)
            .ok_or_else(|| Unfetched::never(unsavable_name()))?;
        let content = fetch_file(core, blob, attachment, key, index + 1).await?;
        blocking(move || write_private_new(&staged_path, &content))
            .await
            .map_err(|_| Unfetched::interrupted(internal("writing the inbox was interrupted")))?
            .map_err(|_| Unfetched::interrupted(internal("the inbox could not be written")))?;
        files.push(final_path);
    }

    Ok(Staged {
        home,
        id,
        markdown,
        text,
        files,
        staging,
    })
}

/// Records the `message.md` SHA-256 copy hash in the store, writes
/// `message.md` into the staged folder, and atomically renames it into
/// `inbox/<id>/`.
async fn finish_staged(core: &Core, staged: Staged) -> Result<Saved, IpcError> {
    let Staged {
        home,
        id,
        markdown,
        text,
        files,
        staging,
    } = staged;
    // Section 9, `show`: the hash of what is written is in the store before
    // the folder is in its place.
    note_the_copy(core, &id, &markdown).await?;
    let (target, staged_message) = (home.inbox_message_dir(&id), staging.message_file());
    blocking(move || {
        write_private_new(&staged_message, &markdown)?;
        staging.finish(&target)
    })
    .await
    .map_err(|_| internal("writing the inbox was interrupted"))?
    .map_err(|_| not_saved(&home, &id))?;

    Ok(Saved {
        body: text.to_string(),
        message_file: home.inbox_message_file(&id),
        files,
        written_now: true,
    })
}

/// Records the SHA-256 of `markdown` in the store before placing `inbox/<id>/`.
/// It is taken from the bytes in memory, before they are written, so that what
/// `show` holds the file against is what the accept verified and wrote (section
/// 9, `show`). A store that cannot record it stops the accept before the folder
/// is in its place.
async fn note_the_copy(core: &Core, id: &MessageId, markdown: &[u8]) -> Result<(), IpcError> {
    let sha256 = Sha256Hex::of(markdown);
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    tx.record_inbox_copy(id, &sha256).await.map_err(ipc_store)?;
    tx.commit().await.map_err(ipc_store)
}

/// Why a finished folder could not be put in its place in the inbox.
fn not_saved(home: &Home, id: &MessageId) -> IpcError {
    // Nothing is ever replaced. A folder under this message's id that does
    // not hold the message, for example because a person removed
    // `message.md` from it, is left as it is.
    if home.inbox_message_dir(id).exists() {
        place_taken()
    } else {
        internal("the inbox could not be written")
    }
}

/// The refusal when something else lies where the message is to be put.
fn place_taken() -> IpcError {
    internal(
        "the folder of this message in the inbox exists already and does not hold the message. \
         Move it away and accept again.",
    )
}

/// True when something lies at `target` that a folder cannot be renamed
/// onto: anything but an empty folder.
fn place_is_taken(target: &Path) -> bool {
    if target
        .parent()
        .is_some_and(|parent| fs::symlink_metadata(parent).is_ok_and(|meta| !meta.is_dir()))
    {
        return true;
    }
    match fs::symlink_metadata(target) {
        Err(_) => false,
        Ok(found) if found.is_dir() => {
            fs::read_dir(target).map_or(true, |mut inside| inside.next().is_some())
        }
        Ok(_) => true,
    }
}

/// A message that was fetched and verified whole, and is in memory only:
/// nothing of it is on the disk. All of it is wiped when it is dropped.
struct Fetched {
    /// The Markdown file: header and body.
    markdown: Zeroizing<Vec<u8>>,
    /// The body, without the header.
    text: Zeroizing<String>,
    /// The files in the order of the header: the name and the content.
    files: Vec<(String, Zeroizing<Vec<u8>>)>,
}

/// Steps 3 and 4 of [`accept`] without the disk: fetches a message, verifies
/// and decrypts all of it, and keeps it in memory. For a reply that carries
/// a status, which is fetched before it is claimed.
async fn fetch(core: &Core, message: &Message, key: &MessageKey) -> Result<Fetched, Unfetched> {
    let Opened {
        envelope,
        header,
        markdown,
        text,
    } = fetch_body(core, message, key).await?;
    let files_dir = core.home().inbox_files_dir(&message.id);
    let mut files = Vec::with_capacity(header.attachments.len());
    for (index, (attachment, blob)) in header.attachments.iter().zip(&envelope.blobs).enumerate() {
        // A name that could not be saved is found now, before the claim.
        file_path_in(&files_dir, &attachment.name)
            .ok_or_else(|| Unfetched::never(unsavable_name()))?;
        let content = fetch_file(core, blob, attachment, key, index + 1).await?;
        files.push((attachment.name.clone(), content));
    }
    Ok(Fetched {
        markdown,
        text,
        files,
    })
}

/// Step 5 of [`accept`] for a message that is in memory: writes it to
/// `inbox/<id>/`, through a folder under a temporary name, as
/// [`finish_staged`] does. Call it only after the claim is won.
async fn save(core: &Core, id: &MessageId, fetched: Fetched) -> Result<Saved, IpcError> {
    let home = core.home();
    let files_dir = home.inbox_files_dir(id);
    let mut files = Vec::with_capacity(fetched.files.len());
    for (name, _) in &fetched.files {
        files.push(file_path_in(&files_dir, name).ok_or_else(unsavable_name)?);
    }
    // The body stays in a buffer that is wiped until the message is saved.
    let text = fetched.text.clone();
    // Section 9, `show`: the hash of what is written is in the store before
    // the folder is in its place.
    note_the_copy(core, id, &fetched.markdown).await?;
    let (staging_home, target) = (home.clone(), home.inbox_message_dir(id));
    blocking(move || -> io::Result<()> {
        let staging = Staging::begin(&staging_home, !fetched.files.is_empty())?;
        for (name, content) in &fetched.files {
            let staged = file_path_in(&staging.files_dir(), name)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a file name"))?;
            write_private_new(&staged, content)?;
        }
        write_private_new(&staging.message_file(), &fetched.markdown)?;
        staging.finish(&target)
    })
    .await
    .map_err(|_| internal("writing the inbox was interrupted"))?
    .map_err(|_| not_saved(home, id))?;
    Ok(Saved {
        body: text.to_string(),
        message_file: home.inbox_message_file(id),
        files,
        written_now: true,
    })
}

/// Checks one downloaded file against the envelope, decrypts it, and checks
/// the result against the header (section 6: "Each must match its `sha256`
/// in the header").
fn open_file(
    encrypted: &[u8],
    blob: &BlobRef,
    attachment: &Attachment,
    key: &MessageKey,
    index: usize,
) -> Result<Vec<u8>, IpcError> {
    // Sizes are public. Hashes are compared in constant time.
    if encrypted.len() as u64 != blob.size || !blob.sha256.matches(encrypted) {
        return Err(bad_content(
            "a file the hub serves is not the one the sender signed for. Nothing was saved.",
        ));
    }
    // A file that ends before its last chunk, goes on after it or is cut in
    // another way does not decrypt.
    let content = decrypt_file(key, index, encrypted)
        .map_err(|_| bad_content("a file of this message does not decrypt. Nothing was saved."))?;
    let as_promised =
        content.len() as u64 == attachment.size && attachment.sha256.matches(&content);
    if !as_promised {
        return Err(bad_content(
            "a file of this message is not the file its header describes. Nothing was saved.",
        ));
    }
    Ok(content)
}

/// The path of an attachment in a `files/` folder, or `None` for a name
/// that would not land directly in that folder (section 11, requirement 7).
///
/// The names come from a header the parser has already held against section
/// 5. They are checked again here, and the joined path is checked to be the
/// folder and exactly that one name beneath it.
pub(crate) fn file_path_in(files_dir: &Path, name: &str) -> Option<PathBuf> {
    validate_attachment_name(name).ok()?;
    let path = files_dir.join(name);
    let directly_inside =
        path.parent() == Some(files_dir) && path.file_name() == Some(OsStr::new(name));
    directly_inside.then_some(path)
}

/// The folder a message is built in before it is put in its place:
/// `inbox/.tmp-<32 hex>/`, with `files/` in it when the message has files.
/// It is removed again unless [`Staging::finish`] renamed it.
struct Staging {
    dir: PathBuf,
    finished: bool,
}

impl Staging {
    /// Creates the temporary folder, and `files/` in it for a message that
    /// has files, with mode 0700.
    fn begin(home: &Home, with_files: bool) -> io::Result<Self> {
        let inbox = home.inbox_dir();
        create_private_dir(&inbox)?;
        let random: [u8; 16] = sodium::random_array();
        let dir = inbox.join(format!(".tmp-{}", hex_encode(&random)));
        // Not recursive: this fails when something is there already, so a
        // folder that exists is never reused.
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
        let staging = Self {
            dir,
            finished: false,
        };
        if with_files {
            create_private_dir(&staging.files_dir())?;
        }
        Ok(staging)
    }

    fn files_dir(&self) -> PathBuf {
        self.dir.join("files")
    }

    fn message_file(&self) -> PathBuf {
        self.dir.join("message.md")
    }

    /// Puts the finished folder in its place, as `target`, with one rename.
    /// A folder that is already there is never replaced, unless it is empty.
    fn finish(mut self, target: &Path) -> io::Result<()> {
        fs::rename(&self.dir, target)?;
        self.finished = true;
        // The new name should outlast a power cut, so the folder above is
        // flushed. The message is in its place whether or not that worked:
        // a flush that fails is not a failure to save the message.
        if let Some(parent) = target.parent() {
            let _ = sync_folder(parent);
        }
        Ok(())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if !self.finished {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

/// Flushes a folder, so that a name just given in it is kept.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> io::Result<()> {
    fs::File::open(folder)?.sync_all()
}

/// The standard library cannot flush a folder on Windows.
#[cfg(not(unix))]
fn sync_folder(_folder: &Path) -> io::Result<()> {
    Ok(())
}

/// Reads an accepted message back from `inbox/<id>/`. `Ok(None)` when it is
/// not there.
///
/// The body comes from `message.md`, whose header must still be the header
/// of this message. The files are those the header names that are still in
/// `files/` as regular files.
fn read_saved(home: &Home, id: &MessageId) -> Result<Option<Saved>, IpcError> {
    read_saved_checked(home, id, |_| Ok(()))
}

/// [`read_saved`], which first holds the SHA-256 of the bytes of
/// `message.md` it read against `check`, before it reads anything in them.
pub(crate) fn read_saved_checked(
    home: &Home,
    id: &MessageId,
    check: impl FnOnce(&Sha256Hex) -> Result<(), IpcError>,
) -> Result<Option<Saved>, IpcError> {
    let message_file = home.inbox_message_file(id);
    let is_file = fs::symlink_metadata(&message_file).is_ok_and(|metadata| metadata.is_file());
    if !is_file {
        return Ok(None);
    }
    let unreadable =
        || internal("the saved message in the inbox can no longer be read as this message");
    let markdown = fs::read(&message_file).map_err(|_| unreadable())?;
    check(&Sha256Hex::of(&markdown))?;
    let (header, body) = parse_message(&markdown).map_err(|_| unreadable())?;
    if header.id != *id {
        return Err(unreadable());
    }
    let files_dir = home.inbox_files_dir(id);
    let files = header
        .attachments
        .iter()
        .filter_map(|attachment| file_path_in(&files_dir, &attachment.name))
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()))
        .collect();
    Ok(Some(Saved {
        body,
        message_file,
        files,
        written_now: false,
    }))
}

/// Returns an accepted message again, from what is in `inbox/<id>/`
/// (section 9, `show`). It fetches nothing and decrypts nothing.
///
/// Only for a message to this account that is still accepted on this
/// device, or that was closed while it was accepted (section 7, "An approval
/// ends with its claim"). Everything else is `not_found`: also a message
/// that was accepted here and has returned to `waiting` since, whatever is
/// found in the inbox under its id. Accepting it again needs a person's
/// approval again, and that is what shows it again.
///
/// The `message.md` it reads must have the SHA-256 the device recorded when
/// it accepted the message, so that a file changed on disk is never shown
/// as a verified contact's message. A message with no hash recorded, which
/// was accepted before the device recorded them, cannot be checked, and is
/// not shown either. A message whose folder `handoff clean` deleted is
/// `closed`, and the answer says so.
pub async fn show(core: &Core, id: &MessageId) -> Result<Accepted, IpcError> {
    let loaded = load(core, id).await?.ok_or_else(not_found)?;
    let message = loaded.message;
    if !message.direction.is_incoming() {
        return Err(not_found());
    }
    // The copy of a message that returned to `waiting` was removed, and one
    // that is found all the same is not read.
    if !copy_counts(&message) {
        return Err(not_found());
    }
    let recorded = {
        let mut tx = core.store().begin().await.map_err(ipc_store)?;
        tx.inbox_copy(id).await.map_err(ipc_store)?
    };
    let expected = recorded.as_ref().and_then(|copy| copy.sha256);
    let (home, saved_id) = (core.home().clone(), id.clone());
    let shown_id = id.clone();
    let saved = blocking(move || {
        read_saved_checked(&home, &saved_id, |found| match &expected {
            Some(expected) if expected == found => Ok(()),
            Some(_) => Err(changed_since_accepted(&shown_id)),
            None => Err(never_hashed(&shown_id)),
        })
    })
    .await
    .map_err(|_| internal("reading the inbox was interrupted"))??;
    let Some(saved) = saved else {
        return Err(match recorded {
            Some(copy) if copy.cleaned => cleaned(id),
            _ => not_found(),
        });
    };
    let state = message.hub_state;
    Ok(accepted(core, &message, saved, state).await)
}

/// `show`'s answer for a `message.md` that no longer has the hash recorded
/// when the message was accepted (section 9, `show`). Nothing of the file is
/// said.
pub(crate) fn changed_since_accepted(id: &MessageId) -> IpcError {
    refuse(
        ErrorCode::Invalid,
        format!(
            "inbox/{id}/message.md was changed after the message was accepted, so it is not \
             shown as the message its sender sent"
        ),
    )
}

/// `show`'s answer for a message accepted before the device recorded the
/// hash of what it wrote: whether the file was changed since cannot be
/// told.
pub(crate) fn never_hashed(id: &MessageId) -> IpcError {
    refuse(
        ErrorCode::Invalid,
        format!(
            "{id} was accepted before this device recorded a hash of its message.md, so whether \
             the file was changed since cannot be checked, and it is not shown as the message \
             its sender sent"
        ),
    )
}

/// `show`'s answer for a message whose folder `handoff clean` deleted
/// (section 9, `show`).
pub(crate) fn cleaned(id: &MessageId) -> IpcError {
    refuse(
        ErrorCode::Closed,
        format!(
            "`handoff clean` deleted the folder of {id} in the inbox, so nothing of it is saved \
             here to show"
        ),
    )
}

/// Gives a claimed message back (section 7, "Release"), under the
/// processing lock of the [`Core`].
///
/// A session gives back only what it holds itself. The terminal
/// (`Holder::Device`) gives back what the device holds and what any session
/// on this device holds (section 9, `release`).
///
/// Afterwards nobody holds the message here, and it is pending again. The
/// approval that led to the claim is used up (section 7, "An approval ends
/// with its claim"): the copy in `inbox/<id>/` is removed, and the message
/// is no longer shown. Its key stays, so it can be accepted again, which
/// needs a person's approval again and fetches it again.
pub async fn release(core: &Core, id: &MessageId, holder: &Holder) -> Result<Released, IpcError> {
    let _exclusive = core.exclusive().await;
    let loaded = load(core, id).await?.ok_or_else(not_found)?;
    let message = loaded.message;
    if !is_for(&message, holder) {
        return Err(not_found());
    }
    let is_shared_own = message.shared && message.direction == Direction::Own;
    let claimed_with = match (holder, &message.holder) {
        // Nobody on this device holds the message, and it is not over: the
        // terminal has nothing to give back (section 9, `release`). The hub
        // is not asked. A message that is over goes on, and the hub says
        // that it is.
        (Holder::Device, Holder::Nobody)
            if !message.hub_state.is_final() && message.phase != Phase::Closed =>
        {
            return Err(refuse(
                ErrorCode::Forbidden,
                "that message is not held on this device, so there is nothing to give back",
            ));
        }
        // The terminal speaks for the device: the hub accepts a release from
        // the device that made the claim, whichever session made it.
        (Holder::Device, held_by) => session_of(held_by),
        (Holder::Session(asking), Holder::Session(holding)) if asking == holding => Some(holding),
        // Section 7, Shared own-account threads: any offered session on the
        // holding device may release the device-level hold.
        (Holder::Session(_), Holder::Device) if is_shared_own => None,
        (_, Holder::Nobody) if is_shared_own && message.hub_state == MessageState::Claimed => {
            return Err(refuse(
                ErrorCode::Forbidden,
                "another device of this account holds that message",
            ));
        }
        _ => {
            return Err(refuse(
                ErrorCode::Forbidden,
                "this session does not hold that message",
            ));
        }
    };
    let released = core
        .hub()
        .release(id, claimed_with)
        .await
        .map_err(|error| match error.code() {
            Some(codes::CLOSED) => refuse(
                ErrorCode::Closed,
                "this message is closed, cancelled or expired",
            ),
            Some(codes::FORBIDDEN) => refuse(
                ErrorCode::Forbidden,
                "another device of this account holds that message",
            ),
            Some(codes::NOT_FOUND) => not_found(),
            _ => ipc_hub(&error),
        })?;

    // The copy goes before the store says that the message is pending
    // again: a message the store has as pending has no copy.
    if message.phase == Phase::Accepted {
        forget_copy(core, id).await;
    }
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    tx.set_message_hub_state(id, released.state)
        .await
        .map_err(ipc_store)?;
    tx.set_message_holder(id, &Holder::Nobody)
        .await
        .map_err(ipc_store)?;
    if message.phase == Phase::Accepted {
        tx.set_message_phase(id, Phase::Pending)
            .await
            .map_err(ipc_store)?;
    }
    if message.direction == Direction::Own {
        tx.revoke_approved_thread(&message.thread)
            .await
            .map_err(ipc_store)?;
    }
    tx.commit().await.map_err(ipc_store)?;
    Ok(Released {
        id: id.clone(),
        state: released.state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A handoff folder in a temporary place, with its `inbox/`.
    fn a_home() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("handoff");
        let found = root.clone();
        let home = Home::resolve(move |name| {
            (name == crate::paths::HOME_VAR).then(|| found.clone().into_os_string())
        })
        .unwrap();
        fs::create_dir_all(home.inbox_dir()).unwrap();
        (dir, home)
    }

    /// Writes what an accept leaves for a message: `message.md` and a file.
    fn a_saved_message(home: &Home, id: &MessageId) {
        fs::create_dir_all(home.inbox_files_dir(id)).unwrap();
        fs::write(home.inbox_message_file(id), b"the message").unwrap();
        fs::write(home.inbox_files_dir(id).join("data.bin"), b"a file").unwrap();
    }

    /// Section 7: the copy of a message that returns to `waiting` is
    /// removed, the whole folder, and nothing beside it.
    #[test]
    fn req_05_the_copy_of_a_message_is_removed_whole_and_nothing_else_is() {
        let (_dir, home) = a_home();
        let (id, other) = (MessageId::generate(1), MessageId::generate(2));
        a_saved_message(&home, &id);
        a_saved_message(&home, &other);
        let beside = home.inbox_dir().join("notes of mine");
        fs::write(&beside, b"kept").unwrap();

        assert!(remove_copy(&home, &id).unwrap());

        assert!(!home.inbox_message_dir(&id).exists());
        assert!(home.inbox_message_file(&other).is_file());
        assert!(home.inbox_files_dir(&other).join("data.bin").is_file());
        assert_eq!(fs::read(&beside).unwrap(), b"kept");
        // There is nothing to remove a second time, and that is no failure.
        assert!(!remove_copy(&home, &id).unwrap());
        assert!(!remove_copy(&home, &MessageId::generate(3)).unwrap());
    }

    /// No link is followed out of the folder: a link inside it is removed
    /// as a link, and what it points to stays as it is.
    #[cfg(unix)]
    #[test]
    fn req_05_removing_a_copy_follows_no_link_out_of_its_folder() {
        use std::os::unix::fs::symlink;

        let (dir, home) = a_home();
        let elsewhere = dir.path().join("elsewhere");
        fs::create_dir_all(elsewhere.join("deep")).unwrap();
        fs::write(elsewhere.join("kept.txt"), b"someone else's").unwrap();
        fs::write(elsewhere.join("deep").join("kept.txt"), b"deep down").unwrap();

        // Links inside the folder: to a folder, and to a file.
        let id = MessageId::generate(1);
        a_saved_message(&home, &id);
        symlink(&elsewhere, home.inbox_files_dir(&id).join("a-folder")).unwrap();
        symlink(
            elsewhere.join("kept.txt"),
            home.inbox_message_dir(&id).join("a-file"),
        )
        .unwrap();
        assert!(remove_copy(&home, &id).unwrap());
        assert!(!home.inbox_message_dir(&id).exists());
        assert_eq!(
            fs::read(elsewhere.join("kept.txt")).unwrap(),
            b"someone else's"
        );
        assert_eq!(
            fs::read(elsewhere.join("deep").join("kept.txt")).unwrap(),
            b"deep down"
        );

        // A link in the place of the folder itself is not what `accept`
        // wrote: it is not followed and not removed.
        let linked = MessageId::generate(2);
        symlink(&elsewhere, home.inbox_message_dir(&linked)).unwrap();
        assert!(!remove_copy(&home, &linked).unwrap());
        assert!(
            fs::symlink_metadata(home.inbox_message_dir(&linked))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(elsewhere.join("kept.txt")).unwrap(),
            b"someone else's"
        );
        // Neither is a file in that place.
        let a_file = MessageId::generate(3);
        fs::write(home.inbox_message_dir(&a_file), b"not a folder").unwrap();
        assert!(!remove_copy(&home, &a_file).unwrap());
        assert_eq!(
            fs::read(home.inbox_message_dir(&a_file)).unwrap(),
            b"not a folder"
        );
    }

    /// Section 11, requirement 7: a file is written directly inside the
    /// message's `files/` folder, under a name section 5 allows, or not at
    /// all.
    #[test]
    fn req_07_a_file_path_is_the_files_folder_and_one_allowed_name() {
        let files_dir = Path::new("/home/someone/.handoff/inbox/msg_x/files");
        for name in ["records.csv", "Larger File (2).tar.gz", "ünïcode.txt", "a"] {
            assert_eq!(
                file_path_in(files_dir, name),
                Some(files_dir.join(name)),
                "{name:?}"
            );
        }
        for name in [
            "",
            ".",
            "..",
            "../x",
            "../../../../etc/passwd",
            "/etc/passwd",
            "sub/x",
            "sub\\x",
            ".env",
            ".ssh",
            "C:x",
            "x:stream",
            "x.",
            "x ",
            "CON",
            "nul.txt",
            "a\u{0}b",
            "line\nbreak",
        ] {
            assert_eq!(file_path_in(files_dir, name), None, "{name:?}");
        }
        assert_eq!(file_path_in(files_dir, &"x".repeat(256)), None);
    }
}
