//! Receiving one message (section 6, Receiving).
//!
//! [`receive`] is called by the daemon's runtime for a message id the hub
//! has named. It fetches the message, verifies the envelope's signature over
//! the exact bytes received, decrypts this device's message key once, checks
//! the body and the header, stores the message with its key, and reports the
//! outcome to the hub.
//!
//! Nothing of a message is shown to anyone here. A message that passes is
//! stored for a person to approve later: its id, sender, subject and the
//! sizes of its files, and its key. The decrypted text is dropped again, and
//! nothing of it is written under `inbox/` (section 9, Rules).
//!
//! # A message that fails a check
//!
//! It is acknowledged with its reason, and it is never stored as a message:
//! no row of the store is made for it, so no listing can return it.
//!
//! When the envelope did not verify (`bad_envelope`, `bad_signature`,
//! `unknown_sender`), nothing at all is kept, not even that the message was
//! rejected. Offered again, it is judged again from the start.
//!
//! When the envelope verified and the message is refused for what it is
//! (`not_for_me`, `expired`, `no_key`, `bad_body`, `bad_header`), the device
//! remembers the rejection: the reason, the hash of the envelope, the hash
//! of the fresh ratchet message that came with it, and whether the hub has
//! heard. It is the value `rejected/<id>` among the store's small named
//! values, and holds nothing of what the message says. It is there for
//! three things:
//!
//! - The same offer gets the same answer. For `bad_body` and `bad_header`
//!   the ratchet message that carried the key is used up by then, which is
//!   kept, while the key is dropped. Without the note the next offer would
//!   look like a key that cannot be decrypted, and the sender would re-key
//!   for nothing.
//! - The hub is told once. Every report changes the hub's cursor for the
//!   message, so a report on every offer would bring the message back with
//!   every catch-up, for ever.
//! - Another envelope under the same id is a `duplicate`.
//!
//! After `no_key` the hub offers the same envelope again with a fresh
//! ratchet message, once the sender has re-keyed. That one is tried.
//!
//! # What this module shares with the other engines
//!
//! The time the engines work at ([`Now`]), the error two of them return
//! ([`EngineError`]), and how a failure of the hub is read.

#![warn(missing_docs)]

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use handoff_core::Error as CoreError;
use handoff_core::api::{AckRequest, MessageState, RejectReason};
use handoff_core::crypto::{MessageKey, decrypt_body};
use handoff_core::encoding::Sha256Hex;
use handoff_core::envelope::{Envelope, KeyEntry, SignedEnvelope};
use handoff_core::header::{Header, parse_message};
use handoff_core::ids::{DeviceId, Handle, MessageId};
use handoff_session::{Peer, RatchetMessage, SessionError, decrypt};
use zeroize::Zeroizing;

use crate::daemon::accept;
use crate::daemon::core::Core;
use crate::daemon::lists::{self, ListError, Verified};
use crate::daemon::protocol::{ErrorCode, IpcError};
use crate::hub::{HubError, codes};
use crate::paths::{create_private_dir, write_private};
use crate::store::{Direction, Message, Phase, StoreError};

// ----- Shared by the three engines -----

/// The time an engine works at: milliseconds since 1970-01-01T00:00:00Z.
///
/// Every engine function is given the time by its caller and never reads
/// the time of day itself, so that a test can choose it. The daemon passes
/// [`Now::system`]. The one clock an engine reads is a clock that only
/// counts: `send::attempt` measures how long a try took.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Now(u64);

impl Now {
    /// The time of this machine's clock.
    pub fn system() -> Self {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }

    /// A time given in Unix milliseconds.
    pub const fn from_unix_millis(millis: u64) -> Self {
        Self(millis)
    }

    /// The time in Unix milliseconds.
    pub const fn unix_millis(self) -> u64 {
        self.0
    }

    /// The time in Unix seconds, rounded down.
    pub fn unix_seconds(self) -> i64 {
        i64::try_from(self.0 / 1000).unwrap_or(i64::MAX)
    }
}

/// Why an engine did not finish.
///
/// [`EngineError::try_again_later`] tells the two kinds apart: the hub could
/// not be reached or is overloaded, and the same call is worth making again
/// later, or the operation failed for good.
///
/// No variant holds a key, a body, a subject or a file name, in its text or
/// in its `Debug` output.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The hub could not be reached, did not answer as a hub does, answered
    /// with a `5xx`, or said `rate_limited`. Nothing is lost: call again
    /// later.
    #[error("the hub could not be reached or is busy: {0}")]
    HubUnavailable(#[source] HubError),
    /// The hub refused, and would refuse the same request again.
    #[error("the hub refused: {0}")]
    HubRefused(#[source] HubError),
    /// This device does not know the message, or it is not a message the
    /// operation is for.
    #[error("this device has no such message")]
    NoSuchMessage,
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A file of the handoff folder could not be read or written. `what`
    /// names the kind of file, never the file.
    #[error("{what}: {source}")]
    Io {
        /// The kind of file.
        what: &'static str,
        /// What the file system said.
        #[source]
        source: io::Error,
    },
    /// Something this device keeps is not in the form it was written in, or
    /// a piece of work of the daemon was stopped half way.
    #[error("{0}")]
    Damaged(&'static str),
}

impl EngineError {
    /// True when the hub could not be reached or is overloaded: the same
    /// call is worth making again later. False when the failure is final,
    /// or lies on this device.
    pub fn try_again_later(&self) -> bool {
        matches!(self, Self::HubUnavailable(_))
    }
}

/// True for a failure of the hub that says nothing about the request itself:
/// the hub could not be reached, something else answered in its place, it
/// answered with a `5xx`, or it said `rate_limited` (section 8, "Sender
/// retries"). Every other answer is a refusal, and final.
pub(super) fn is_passing(error: &HubError) -> bool {
    match error {
        HubError::Unreachable { .. } | HubError::Unexpected { .. } => true,
        HubError::Api { status, code, .. } => *status >= 500 || code == codes::RATE_LIMITED,
        HubError::NotSent { .. } => false,
    }
}

/// The engine's error for a failed call to the hub.
pub(super) fn hub_failure(error: HubError) -> EngineError {
    if is_passing(&error) {
        EngineError::HubUnavailable(error)
    } else {
        EngineError::HubRefused(error)
    }
}

/// Runs work that blocks, such as reading and writing files or encrypting a
/// large one, away from the threads that serve everything else.
pub(super) async fn blocking<T, F>(work: F) -> Result<T, EngineError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| EngineError::Damaged("a piece of work of the daemon was stopped half way"))
}

/// What a client of the daemon is told when the store fails. The store's
/// errors hold nothing of what it stores.
pub(super) fn ipc_store(error: StoreError) -> IpcError {
    IpcError::new(ErrorCode::Internal, format!("the store failed: {error}"))
}

/// What a client of the daemon is told when the hub fails or refuses.
pub(super) fn ipc_hub(error: &HubError) -> IpcError {
    match error {
        HubError::Unreachable { .. } | HubError::Unexpected { .. } => IpcError::new(
            ErrorCode::HubUnreachable,
            "the hub could not be reached. Try again in a moment.",
        ),
        HubError::Api { code, .. } => {
            IpcError::new(ErrorCode::Hub, format!("the hub refused: {code}"))
        }
        HubError::NotSent { .. } => IpcError::new(
            ErrorCode::Internal,
            "the request to the hub could not be put together",
        ),
    }
}

// ----- Receiving -----

/// What became of a message the hub named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received {
    /// It is a message to this account, also one from the account itself. It
    /// is stored for a person to approve, with its key. When the hub's state
    /// for it was already final, it is stored closed and without its key.
    Incoming,
    /// Another device of this account sent it to someone else. It is kept as
    /// a sent message, its Markdown file is in `outbox/<id>/`, and it is
    /// never offered for acceptance.
    Mirror,
    /// This device had it already, with the same envelope bytes. It was
    /// acknowledged again and otherwise left alone.
    Known,
    /// It failed a check of section 6, and the hub has been told the reason.
    /// It is not stored as a message, and nothing of it is ever listed or
    /// shown.
    Rejected(RejectReason),
}

/// Receives the message `id` (section 6, Receiving), under the processing
/// lock of the [`Core`].
///
/// The runtime calls it for every `message.new` event, and for every message
/// of a listing that this device has no row for. Calling it again for a
/// message it has already dealt with is safe: a stored message is
/// [`Received::Known`], and a rejected one is rejected again for the same
/// reason.
///
/// The checks, in their order:
///
/// 1. The sender the envelope claims is the own account or a contact on this
///    hub, whatever the hub says. Otherwise `unknown_sender`. With
///    [`receive_with`], the account's pins are fetched once more first.
/// 2. The signature verifies over the exact bytes received, against
///    `from_device` in the sender's verified device list. The list is
///    fetched once when it does not name that device. Only then is any
///    other field of the envelope used. Otherwise `bad_signature`, or
///    `bad_envelope` for bytes that are not a valid envelope.
/// 3. The message is to this account or from it (`not_for_me`), its id is
///    new (`duplicate` for the same id with other bytes), and it has not
///    expired (`expired`).
/// 4. This device's ratchet message decrypts to the message key, once, and
///    only from the identity key the verified list gives the sending device.
///    Otherwise `no_key`, which makes the sender re-key this device. The
///    hub's `rekey` for this device is used when there is one.
/// 5. The body has the hash the envelope names and decrypts (`bad_body`),
///    and its header parses and agrees with the envelope (`bad_header`).
///
/// The ratchet step, the message's row and its key are committed in one
/// transaction, before the hub is told `delivered`.
///
/// A rejection of an envelope that verified is reported to the hub once.
/// When the same message is offered again, the answer is the same and the
/// hub is not told again: see "A message that fails a check" in the
/// module's documentation.
///
/// An error means that nothing was decided, or that the hub could not be
/// told what was decided. With `try_again_later` the runtime calls again
/// later: by then what was decided is in the store, and the call reports it.
///
/// This judges the sender by the pins the device holds. The daemon's runtime
/// calls [`receive_with`], which fetches the account's pins once more before
/// a message is rejected for want of one.
pub async fn receive(core: &Core, id: &MessageId, now: Now) -> Result<Received, EngineError> {
    receive_with(core, id, now, std::future::ready(Ok(()))).await
}

/// [`receive`], for a caller that can fetch the account's pins.
///
/// Section 4: a device fetches its account's pins once more before it would
/// reject a message for want of a pin, because another device of the account
/// may have made the contact since. `pins_once_more` is that fetch. It is
/// awaited at most once, and only when the device holds no pin for the
/// account the message claims to be from. The sender is then looked up
/// again, and a message whose sender is still unknown is rejected as
/// `unknown_sender` (section 6).
///
/// `pins_once_more` runs with the processing lock held, so it must not take
/// that lock. When it fails, nothing is decided about the message, and its
/// error is returned.
pub async fn receive_with(
    core: &Core,
    id: &MessageId,
    now: Now,
    pins_once_more: impl Future<Output = Result<(), EngineError>>,
) -> Result<Received, EngineError> {
    let _exclusive = core.exclusive().await;
    let detail = core.hub().message(id).await.map_err(hub_failure)?;
    let offer = Offer {
        signed: SignedEnvelope {
            envelope: detail.envelope.0,
            sig: detail.sig,
        },
        body: detail.body.map(|body| body.0),
        rekey: detail.rekey,
        state: detail.state,
        delivered: detail.delivered,
    };
    let noted = {
        let mut tx = core.store().begin().await?;
        tx.meta(&rejection_name(id)).await?
    };
    let noted = noted.as_deref().and_then(Rejection::read);
    let mut outcome = judge(core, id, &offer, noted.as_ref(), now, pins_once_more).await?;

    // A rejection that is to be remembered is in the store before the hub
    // hears of it.
    if let Some(rejection) = &outcome.rejection
        && !outcome.rejection_is_stored
    {
        keep_rejection(core, id, rejection).await?;
    }

    // Step 4 of section 6: report the outcome to the hub.
    if let Some(report) = outcome.report {
        match core.hub().ack(id, report).await {
            Ok(()) => {}
            // What was decided is in the store. The next call finds it there
            // and reports it again.
            Err(error) if is_passing(&error) => return Err(EngineError::HubUnavailable(error)),
            // The hub takes no report on this message from this device, for
            // example because it never offered it the message. Nothing more
            // can be done, and what was decided stands.
            Err(_) => {}
        }
        // The hub has answered for the report: it is not made again.
        if let Some(rejection) = &mut outcome.rejection {
            rejection.reported = true;
            keep_rejection(core, id, rejection).await?;
        }
    }
    Ok(outcome.received)
}

/// A message as the hub offers it.
struct Offer {
    /// The envelope's exact bytes and its signature.
    signed: SignedEnvelope,
    /// The encrypted body, unless retention has deleted it.
    body: Option<Vec<u8>>,
    /// A fresh ratchet message for this device, after a broken session.
    rekey: Option<KeyEntry>,
    /// The hub's state for the message.
    state: MessageState,
    /// Whether a device of the recipient has acknowledged it.
    delivered: bool,
}

/// What was decided about an offer, and what the hub is told.
struct Outcome {
    received: Received,
    /// `None` when there is nothing to report: a message this device sent
    /// itself was never offered to it, and a rejection is reported once.
    report: Option<AckRequest>,
    /// The rejection to remember, for an envelope that verified.
    rejection: Option<Rejection>,
    /// True when that rejection is in the store already, as it stands.
    rejection_is_stored: bool,
}

impl Outcome {
    /// A message that is stored, or was stored before.
    fn stored(received: Received, report: Option<AckRequest>) -> Self {
        Self {
            received,
            report,
            rejection: None,
            rejection_is_stored: false,
        }
    }
}

/// A rejection that leaves nothing behind: of bytes that did not verify, or
/// of what cannot be final. It is never shown, and reported with its reason.
fn rejected(reason: RejectReason) -> Outcome {
    Outcome {
        received: Received::Rejected(reason),
        report: Some(AckRequest::Rejected { reason }),
        rejection: None,
        rejection_is_stored: false,
    }
}

/// A rejection of an envelope that verified. It is remembered, so that the
/// same offer is answered the same way, and reported once.
fn remembered(reason: RejectReason, offer: &Offer) -> Outcome {
    Outcome {
        rejection: Some(Rejection::of(reason, offer)),
        ..rejected(reason)
    }
}

/// The verified device list of the account an envelope claims to be from.
enum Sender {
    /// The list, and whether it was fetched just now.
    Listed(Box<Verified>, bool),
    /// The account is neither the own one nor a contact: there is no pin.
    NoPin,
    /// There is a pin, and no list of the account that names the device
    /// could be had and verified.
    Unverifiable,
}

/// Steps 1 and 2 of [`receive`], then the rest through [`examine`].
async fn judge(
    core: &Core,
    id: &MessageId,
    offer: &Offer,
    noted: Option<&Rejection>,
    now: Now,
    pins_once_more: impl Future<Output = Result<(), EngineError>>,
) -> Result<Outcome, EngineError> {
    // The very offer this device has rejected before, after its envelope had
    // verified: the same answer. The hub is told only if it has not heard.
    if let Some(noted) = noted
        && noted.answers(offer)
    {
        let reason = noted.reason;
        return Ok(Outcome {
            received: Received::Rejected(reason),
            report: (!noted.reported).then_some(AckRequest::Rejected { reason }),
            rejection: Some(noted.clone()),
            rejection_is_stored: true,
        });
    }

    // Who the envelope claims to be from, to find the list to verify it
    // against. Nothing else of it is read before its signature has verified
    // (section 11, requirement 3).
    let Ok(claimed) = offer.signed.claimed_sender() else {
        return Ok(rejected(RejectReason::BadEnvelope));
    };
    let own = claimed.from == *core.address();
    // A message from an account this device holds no pin for is rejected,
    // whatever the hub says (section 6, "Details of receiving"). A pin is for
    // an account on this hub.
    if !own && claimed.from.hub() != core.address().hub() {
        return Ok(rejected(RejectReason::UnknownSender));
    }
    let handle = claimed.from.handle();

    let mut sender = sender_list(core, own, handle, &claimed.from_device).await?;
    // Section 4: another device of the account may have made the contact
    // since this one last fetched the account's pins. They are fetched once
    // more before a message is rejected for want of one.
    if matches!(sender, Sender::NoPin) {
        pins_once_more.await?;
        sender = sender_list(core, own, handle, &claimed.from_device).await?;
    }
    loop {
        let (list, fresh) = match sender {
            Sender::Listed(list, fresh) => (list, fresh),
            Sender::NoPin => return Ok(rejected(RejectReason::UnknownSender)),
            Sender::Unverifiable => return Ok(rejected(RejectReason::BadSignature)),
        };
        // The signature, over the exact bytes received, against the key of
        // `from_device` in the verified list. Only this gives an envelope
        // whose fields may be used.
        let envelope = match offer.signed.verify(&claimed.from, list.list()) {
            Ok(envelope) => envelope,
            // A signature that does not verify, or a device the list does
            // not name.
            Err(CoreError::BadSignature | CoreError::Mismatch { .. }) => {
                return Ok(rejected(RejectReason::BadSignature));
            }
            // Signed by the listed device, and not an envelope of section 6.
            Err(_) => return Ok(rejected(RejectReason::BadEnvelope)),
        };
        match examine(core, id, offer, &envelope, &list, noted, now).await? {
            Examined::Done(outcome) => return Ok(outcome),
            // Section 6, "Sender check": the session's identity key is not
            // the `box_pk` of the list. A list that was not fetched just now
            // may be an old one, so it is fetched once, and everything is
            // checked again against the new one.
            Examined::UntrustedIdentity if !fresh => {
                sender = refreshed(core, own, handle).await?;
            }
            Examined::UntrustedIdentity => {
                return Ok(remembered(RejectReason::NoKey, offer));
            }
        }
    }
}

/// The stored list of the sender's account when it names the signing
/// device, and otherwise the list fetched from the hub, once.
async fn sender_list(
    core: &Core,
    own: bool,
    handle: &Handle,
    device: &DeviceId,
) -> Result<Sender, EngineError> {
    match lists::stored(core, handle).await {
        Ok(Some(list)) if list.has_device(device) => Ok(Sender::Listed(Box::new(list), false)),
        // No list yet, a list without that device, or a stored list that no
        // longer verifies.
        Ok(_)
        | Err(
            ListError::BadSignature
            | ListError::WrongAccount
            | ListError::RolledBack { .. }
            | ListError::VersionReused { .. }
            | ListError::NotLinked { .. }
            | ListError::Malformed,
        ) => refreshed(core, own, handle).await,
        Err(ListError::NotAContact) => Ok(Sender::NoPin),
        Err(ListError::Store(error)) => Err(error.into()),
        Err(ListError::Hub(error)) => Err(hub_failure(error)),
    }
}

/// The sender's list, fetched from the hub and verified against the pin.
async fn refreshed(core: &Core, own: bool, handle: &Handle) -> Result<Sender, EngineError> {
    let fetched = if own {
        lists::refresh_own(core).await
    } else {
        lists::refresh_contact(core, handle).await
    };
    match fetched {
        Ok(list) => Ok(Sender::Listed(Box::new(list), true)),
        Err(ListError::NotAContact) => Ok(Sender::NoPin),
        Err(ListError::Hub(error)) if is_passing(&error) => Err(EngineError::HubUnavailable(error)),
        Err(ListError::Store(error)) => Err(error.into()),
        // The hub refuses the list, or serves one that does not verify: the
        // signature cannot be checked against anything this device trusts.
        Err(_) => Ok(Sender::Unverifiable),
    }
}

/// What [`examine`] found.
enum Examined {
    /// The message was dealt with.
    Done(Outcome),
    /// The ratchet message comes from another identity key than the list
    /// gives the sending device. Nothing was stored.
    UntrustedIdentity,
}

/// Steps 3 to 5 of [`receive`], on an envelope whose signature has verified
/// against `list`.
async fn examine(
    core: &Core,
    id: &MessageId,
    offer: &Offer,
    envelope: &Envelope,
    list: &Verified,
    noted: Option<&Rejection>,
    now: Now,
) -> Result<Examined, EngineError> {
    let done = |outcome| Ok(Examined::Done(outcome));
    // The hub was asked for one message and has to answer with that one.
    if envelope.id != *id {
        return done(rejected(RejectReason::BadEnvelope));
    }
    // To this account, or from it.
    let me = core.address();
    let direction = match (envelope.from == *me, envelope.to == *me) {
        (true, true) => Direction::Own,
        (true, false) => Direction::Sent,
        (false, true) => Direction::Incoming,
        (false, false) => return done(remembered(RejectReason::NotForMe, offer)),
    };

    // The id is new when this device has no message with it.
    let known = {
        let mut tx = core.store().begin().await?;
        tx.message(id).await?
    };
    if let Some(known) = known {
        if known.envelope.envelope != offer.signed.envelope {
            return done(rejected(RejectReason::Duplicate));
        }
        // The same bytes again: acknowledged again and otherwise left alone.
        // A message this device sent itself was never offered to it, so
        // there is nothing to report.
        let sent_here = known.direction.is_sent() && known.from_device == *core.device_id();
        return done(Outcome::stored(
            Received::Known,
            (!sent_here).then_some(AckRequest::Delivered),
        ));
    }
    // An envelope that verified was rejected under this id before, and this
    // is another one: the id is taken.
    if noted.is_some_and(|noted| !noted.is_of(&offer.signed)) {
        return done(rejected(RejectReason::Duplicate));
    }
    // Section 7, "Expiry is exact".
    if envelope.expires_at.unix() <= now.unix_seconds() {
        return done(remembered(RejectReason::Expired, offer));
    }

    // This device's ratchet message: the fresh one of a re-key when the hub
    // has one, and otherwise the one in the envelope.
    let own_entry = offer
        .rekey
        .as_ref()
        .or_else(|| envelope.keys.get(core.device_id()));
    let Some(entry) = own_entry else {
        return done(remembered(RejectReason::NoKey, offer));
    };
    let Some(sending_device) = list.device(&envelope.from_device) else {
        return done(rejected(RejectReason::BadSignature));
    };
    let ratchet_message = RatchetMessage {
        message_type: entry.message_type,
        body: entry.body.0.clone(),
    };
    let sender = Peer {
        account: envelope.from.handle(),
        device: &envelope.from_device,
    };

    // The ratchet step and everything that follows from it are one
    // transaction (section 6, "One writer" and "Decrypt once").
    let mut tx = core.store().begin().await?;
    let decrypted = tx
        .ratchet(|records| {
            decrypt(
                core.identity(),
                core.peer(),
                sender,
                // The one identity key the sending device may use.
                sending_device.box_pk.as_bytes(),
                &ratchet_message,
                records,
            )
        })
        .await;
    let key = match decrypted {
        Ok(key) => key,
        Err(StoreError::Ratchet(SessionError::UntrustedIdentity)) => {
            return Ok(Examined::UntrustedIdentity);
        }
        Err(StoreError::Ratchet(SessionError::Store(error))) => {
            return Err(StoreError::Ratchet(SessionError::Store(error)).into());
        }
        // Whatever else the ratchet made of it, this device cannot decrypt
        // its key. The sender re-keys it (section 6, "Broken sessions").
        Err(StoreError::Ratchet(_) | StoreError::Unsealable { .. }) => {
            return done(remembered(RejectReason::NoKey, offer));
        }
        Err(other) => return Err(other.into()),
    };
    let Ok(key) = MessageKey::from_slice(&key) else {
        return done(remembered(RejectReason::NoKey, offer));
    };

    let note_name = rejection_name(id);
    let (header, markdown) = match open_body(envelope, &key, offer.body.as_deref()) {
        Ok(opened) => opened,
        Err(reason) => {
            // The ratchet message is used up, and that is kept. The key is
            // dropped. The rejection is remembered in the same transaction:
            // the next offer must not be taken for a key that cannot be
            // decrypted, which would have the sender re-key for nothing.
            let mut outcome = remembered(reason, offer);
            if let Some(rejection) = &outcome.rejection {
                tx.set_meta(&note_name, &rejection.write()).await?;
            }
            tx.commit().await?;
            outcome.rejection_is_stored = true;
            return done(outcome);
        }
    };

    let mut message = Message::new(direction, envelope, offer.signed.clone(), &header);
    message.hub_state = offer.state;
    message.delivered = offer.delivered;
    // Section 7, Return address: for a cross-account reply carrying `re`,
    // check `Threads as shown` that `re` names a message between the same two
    // accounts and look up its local `from_session`. If that named session
    // belongs to this device, route offering and notices locally to it.
    if direction == Direction::Incoming
        && header.re.is_some()
        && let Some(re_id) = crate::daemon::threads::shown(&mut tx, &message).await?.re
        && let Some(answered) = tx.message(&re_id).await?
        && let Some(sid) = answered.from_session
        && let Some(named) = tx.named_session(&sid).await?
        && named.device == *core.device_id()
    {
        message.local_target_session = Some(sid);
    }
    // A message that is over can never be accepted.
    let over = offer.state.is_final();
    if over {
        message.phase = Phase::Closed;
    }
    tx.insert_message(&message).await?;
    // The key is kept for as long as the message can still be accepted
    // (section 6, "Decrypt once"). A message another device of this account
    // sent to someone else never is.
    if direction.is_incoming() && !over {
        tx.put_message_key(id, &key).await?;
        // Section 7, "Approved where it was sent". `direction` is `Own`
        // only for an envelope that verified against this account's own
        // device list, from this account and to it. For such a message that
        // names this device and says `approved: sender`, the device records
        // that itself, here, with the message. In a message from another
        // account the field means nothing, and nothing is recorded.
        accept::note_senders_approval(&mut tx, direction, &header, core.device_id()).await?;
    }
    // Section 7, Thread continuation: incoming own-account cancellation revokes
    // any active local continuation lease for that thread.
    if direction == Direction::Own && header.status == Some(handoff_core::header::Status::Cancelled)
    {
        let shown = crate::daemon::threads::shown(&mut tx, &message).await?;
        tx.revoke_approved_thread(&shown.thread).await?;
    }
    // A key that could not be decrypted before has arrived now.
    tx.remove_meta(&note_name).await?;
    if direction == Direction::Sent {
        // What the account's other device sent, for the person to read
        // here. It is written before the commit, so that it is never
        // missing for a message the store has.
        let folder = core.home().outbox_message_dir(id);
        let file = core.home().outbox_message_file(id);
        blocking(move || {
            create_private_dir(&folder)?;
            write_private(&file, &markdown)
        })
        .await?
        .map_err(|source| EngineError::Io {
            what: "the outbox",
            source,
        })?;
    }
    tx.commit().await?;

    done(Outcome::stored(
        match direction {
            Direction::Sent => Received::Mirror,
            Direction::Incoming | Direction::Own => Received::Incoming,
        },
        Some(AckRequest::Delivered),
    ))
}

/// Step 5 of [`receive`]: the body's hash, its decryption, and the header
/// against the envelope (section 5; section 11, requirement 6). Returns the
/// header and the Markdown file.
fn open_body(
    envelope: &Envelope,
    key: &MessageKey,
    body: Option<&[u8]>,
) -> Result<(Header, Zeroizing<Vec<u8>>), RejectReason> {
    let body = body.ok_or(RejectReason::BadBody)?;
    // Compared as hashes, in constant time (section 6, Comparisons).
    if !envelope.body_sha256.matches(body) {
        return Err(RejectReason::BadBody);
    }
    let markdown =
        Zeroizing::new(decrypt_body(key, &envelope.id, body).map_err(|_| RejectReason::BadBody)?);
    let (header, _) = parse_message(&markdown).map_err(|_| RejectReason::BadHeader)?;
    envelope
        .check_header(&header)
        .map_err(|_| RejectReason::BadHeader)?;
    Ok((header, markdown))
}

/// What this device remembers of a message it rejected after the envelope
/// had verified: the verdict, what it was given for, and whether the hub
/// has heard. It is kept as the value `rejected/<id>` among the store's
/// small named values, and holds nothing of what the message says.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Rejection {
    reason: RejectReason,
    /// The hash of the envelope the verdict was given for.
    envelope: Sha256Hex,
    /// The hash of the fresh ratchet message the hub offered with it, when
    /// it offered one.
    rekey: Option<Sha256Hex>,
    /// Whether the hub has answered for the report of this rejection.
    reported: bool,
}

/// The reasons a rejection is remembered for. Every one of them is given
/// only after the envelope's signature has verified.
const REMEMBERED: [RejectReason; 5] = [
    RejectReason::NotForMe,
    RejectReason::Expired,
    RejectReason::NoKey,
    RejectReason::BadBody,
    RejectReason::BadHeader,
];

impl Rejection {
    /// The rejection of `offer` for `reason`, not reported yet.
    fn of(reason: RejectReason, offer: &Offer) -> Self {
        Self {
            reason,
            envelope: Sha256Hex::of(&offer.signed.envelope),
            rekey: offer.rekey.as_ref().map(hash_of_entry),
            reported: false,
        }
    }

    /// True when the verdict was given for this very envelope.
    fn is_of(&self, signed: &SignedEnvelope) -> bool {
        // Compared as hashes, in constant time.
        self.envelope == Sha256Hex::of(&signed.envelope)
    }

    /// True when `offer` is the offer the verdict was given for, so that it
    /// holds for `offer` as well.
    ///
    /// Every verdict but one is about the envelope alone. A key that could
    /// not be decrypted is about the ratchet message too: the hub offers the
    /// same envelope again with a fresh one after a re-key, and that one is
    /// tried.
    fn answers(&self, offer: &Offer) -> bool {
        self.is_of(&offer.signed)
            && (self.reason != RejectReason::NoKey
                || self.rekey == offer.rekey.as_ref().map(hash_of_entry))
    }

    /// The text kept in the store: the reason, the two hashes, and whether
    /// the hub has heard.
    fn write(&self) -> String {
        let rekey = self
            .rekey
            .map_or_else(|| "-".to_owned(), |hash| hash.to_string());
        let reported = if self.reported { "reported" } else { "pending" };
        format!(
            "{} {} {rekey} {reported}",
            self.reason.as_str(),
            self.envelope
        )
    }

    /// Reads the text back. `None` for text this version did not write.
    fn read(text: &str) -> Option<Self> {
        let mut parts = text.split(' ');
        let (reason, envelope, rekey, reported) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            reason: REMEMBERED
                .into_iter()
                .find(|known| known.as_str() == reason)?,
            envelope: Sha256Hex::try_from(envelope.to_owned()).ok()?,
            rekey: match rekey {
                "-" => None,
                hash => Some(Sha256Hex::try_from(hash.to_owned()).ok()?),
            },
            reported: match reported {
                "reported" => true,
                "pending" => false,
                _ => return None,
            },
        })
    }
}

/// The hash a ratchet message is remembered by.
fn hash_of_entry(entry: &KeyEntry) -> Sha256Hex {
    let mut bytes = Vec::with_capacity(1 + entry.body.0.len());
    bytes.push(entry.message_type);
    bytes.extend_from_slice(&entry.body.0);
    Sha256Hex::of(&bytes)
}

/// The name a rejection is kept under.
fn rejection_name(id: &MessageId) -> String {
    format!("rejected/{id}")
}

/// Writes a rejection to the store, in the place of an earlier one.
async fn keep_rejection(
    core: &Core,
    id: &MessageId,
    rejection: &Rejection,
) -> Result<(), StoreError> {
    let mut tx = core.store().begin().await?;
    tx.set_meta(&rejection_name(id), &rejection.write()).await?;
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use handoff_core::encoding::B64;
    use handoff_core::keys::Signature;

    use super::*;

    fn offer(envelope: &[u8], rekey: Option<&[u8]>) -> Offer {
        Offer {
            signed: SignedEnvelope {
                envelope: envelope.to_vec(),
                sig: Signature::from_bytes([0; 64]),
            },
            body: None,
            rekey: rekey.map(|body| KeyEntry {
                message_type: 3,
                body: B64(body.to_vec()),
            }),
            state: MessageState::Waiting,
            delivered: false,
        }
    }

    #[test]
    fn the_time_is_given_in_milliseconds_and_read_in_seconds_too() {
        let now = Now::from_unix_millis(1_795_428_900_999);
        assert_eq!(now.unix_millis(), 1_795_428_900_999);
        assert_eq!(now.unix_seconds(), 1_795_428_900);
        assert_eq!(
            Now::from_unix_millis(u64::MAX).unix_seconds(),
            (u64::MAX / 1000) as i64
        );
        // The system's clock is somewhere after this was written.
        assert!(Now::system() > Now::from_unix_millis(1_700_000_000_000));
    }

    #[test]
    fn a_rejection_answers_for_the_offer_it_was_given_for_and_no_other() {
        let first = offer(b"{\"an\":\"envelope\"}", None);
        let other = offer(b"{\"another\":\"envelope\"}", None);
        let with_a_fresh_key = offer(b"{\"an\":\"envelope\"}", Some(b"a fresh ratchet message"));
        let with_another_key = offer(b"{\"an\":\"envelope\"}", Some(b"another ratchet message"));

        // A verdict on the envelope holds whatever key comes with it.
        for reason in [
            RejectReason::NotForMe,
            RejectReason::Expired,
            RejectReason::BadBody,
            RejectReason::BadHeader,
        ] {
            let rejection = Rejection::of(reason, &first);
            assert!(rejection.answers(&first), "{reason:?}");
            assert!(rejection.answers(&with_a_fresh_key), "{reason:?}");
            assert!(!rejection.answers(&other), "{reason:?}");
            assert!(rejection.is_of(&first.signed) && !rejection.is_of(&other.signed));
        }
        // A key that could not be decrypted holds for that key only.
        let no_key = Rejection::of(RejectReason::NoKey, &first);
        assert!(no_key.answers(&first));
        assert!(!no_key.answers(&with_a_fresh_key));
        assert!(!no_key.answers(&other));
        assert!(no_key.is_of(&with_a_fresh_key.signed));
        let no_key = Rejection::of(RejectReason::NoKey, &with_a_fresh_key);
        assert!(no_key.answers(&with_a_fresh_key));
        assert!(!no_key.answers(&with_another_key));
        assert!(!no_key.answers(&first));
    }

    #[test]
    fn a_rejection_comes_back_from_the_store_as_it_was_written() {
        let offers = [
            offer(b"{\"an\":\"envelope\"}", None),
            offer(b"{\"an\":\"envelope\"}", Some(b"a fresh ratchet message")),
        ];
        for offer in &offers {
            for reason in REMEMBERED {
                for reported in [false, true] {
                    let mut rejection = Rejection::of(reason, offer);
                    rejection.reported = reported;
                    let text = rejection.write();
                    assert!(!text.contains('\n'));
                    assert_eq!(Rejection::read(&text), Some(rejection), "{text}");
                }
            }
        }
        // Text this version did not write is no rejection.
        let hash = Sha256Hex::of(b"x");
        for text in [
            String::new(),
            "bad_body".to_owned(),
            format!("bad_body {hash}"),
            format!("bad_body {hash} - pending extra"),
            format!("bad_body {hash} - maybe"),
            format!("bad_body {hash} nothex pending"),
            "bad_body nothex - pending".to_owned(),
            // Reasons that are never remembered.
            format!("bad_signature {hash} - pending"),
            format!("unknown_sender {hash} - reported"),
            format!("duplicate {hash} - reported"),
        ] {
            assert_eq!(Rejection::read(&text), None, "{text:?}");
        }
    }

    #[test]
    fn only_a_failure_that_may_pass_asks_to_try_again_later() {
        let api = |status, code: &str| HubError::Api {
            method: "GET",
            path: "/v1/messages/x".to_owned(),
            status,
            code: code.to_owned(),
            message: String::new(),
        };
        assert!(hub_failure(api(429, "rate_limited")).try_again_later());
        assert!(hub_failure(api(500, "internal")).try_again_later());
        assert!(!hub_failure(api(404, "not_found")).try_again_later());
        assert!(!hub_failure(api(401, "unauthorized")).try_again_later());
        let unreachable = HubError::Unreachable {
            method: "GET",
            path: "/v1/messages/x".to_owned(),
            reason: "it did not answer in time".to_owned(),
        };
        assert!(hub_failure(unreachable).try_again_later());
        assert!(!EngineError::NoSuchMessage.try_again_later());
        assert!(!EngineError::Damaged("x").try_again_later());
    }
}
