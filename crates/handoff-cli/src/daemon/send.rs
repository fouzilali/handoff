//! Composing and sending a message, retries and re-keying (section 6,
//! Sending; section 8, Checks and "Sender retries").
//!
//! Sending has two halves, so that nothing a person was promised is lost
//! when the hub cannot be reached:
//!
//! - [`compose`] validates a draft and queues it, without the network. When
//!   it returns, the Markdown file and copies of the files are in
//!   `outbox/<id>/`, and the message, its key and its place in the outbox are
//!   in the store.
//! - [`attempt`] makes one try at getting a queued message to the hub. The
//!   daemon's runtime calls it for every message that is due, and again at
//!   the time it names.
//!
//! [`rekey`] sends the message key again to one device whose session broke
//! (section 6, "Broken sessions").
//!
//! # When an envelope is signed
//!
//! An envelope is built and signed when the first attempt has everything it
//! needs: the verified device lists, the uploaded files and a ratchet message
//! for every device. The exact bytes of the request are stored before they
//! are posted, and a later try posts those same bytes while the envelope's
//! `created_at` is less than 5 minutes behind the time of the try (section 6,
//! "Details of sending"; section 8, "Idempotent submission").
//!
//! The hub refuses an envelope whose `created_at` is more than 10 minutes
//! from its own time. So a try that comes 5 minutes or more after the
//! envelope was signed signs the message again before it posts
//! ([`signed_lately`]): the same id, body, blobs, keys and `expires_at`, with
//! `created_at` set to the time of the try (section 8, "Sender retries").
//! The header inside the body is not touched, and keeps the time the message
//! was written. A message that is signed for the first time 5 minutes or
//! more after it was written, because the hub could not be reached until
//! then, gets the time of that try as its `created_at` in the same way.
//!
//! The hub may hold an earlier signing whose answer never arrived. It then
//! answers the later one with `id_conflict`, and the message is fetched
//! ([`held_by_the_hub`]): when the envelope the hub holds verifies under this
//! device's key and names the same `body_sha256`, the message is sent, and
//! the envelope the hub holds is the one this device keeps. Otherwise the
//! refusal is final.
//!
//! A message that has expired is not signed again: its last try posts the
//! bytes that were posted before.
//!
//! An envelope is also signed again when the hub answers `stale_devices`
//! (section 6, Sending, step 4): the lists are fetched again, keys are added
//! for devices that are new and dropped for devices that left, and the
//! envelope is signed with everything else as it was. That happens once in
//! an attempt.
//!
//! # What the outbox holds
//!
//! An outbox entry is in one of three states:
//!
//! - **Not prepared:** its body is empty. The message's row then holds no
//!   envelope yet either: empty bytes and a signature of zeros.
//! - **Prepared:** its body is the exact request to post.
//! - **Given up:** its next attempt is [`NEVER`], its reason code is in
//!   `last_error`, and its body is empty again. The message's key is deleted
//!   and its row is closed. The entry stays, so that a listing can say why
//!   the message was not sent.
//!
//! [`progress_of`] reads the state from an entry. [`due`], [`queued`] and
//! [`next_due`] are what the runtime's outbox worker goes by: they leave out
//! what was given up.
//!
//! Every function here that changes ratchet state holds the processing lock
//! of the [`Core`] for its whole run, and every ratchet operation runs in a
//! transaction that is committed before its result is posted (section 6,
//! "One writer").

#![warn(missing_docs)]

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use futures_util::stream::{self, StreamExt};

use handoff_core::Error as CoreError;
use handoff_core::address::Written;
use handoff_core::api::{ClaimedBundle, MessageState, RejectReason, RekeyRequest};
use handoff_core::crypto::{MessageKey, encrypt_body, encrypt_file};
use handoff_core::devicelist::Device;
use handoff_core::encoding::{B64, Sha256Hex};
use handoff_core::envelope::{BlobRef, Envelope, KeyEntry, SignedEnvelope, WireMessage};
use handoff_core::header::{
    Approved, Attachment, Header, MAX_ATTACHMENT_BYTES, Status, parse_message,
    validate_attachment_name, write_message,
};
use handoff_core::ids::{Address, BlobId, DeviceId, Handle, MessageId, SessionId};
use handoff_core::keys::{Signature, VerifyingKey};
use handoff_core::prekeys::SignedPreKey;
use handoff_core::sodium;
use handoff_core::time::Timestamp;
use handoff_session::{
    Peer, PreKeyBundle, PublicKey, SessionError, SignedPublicKey, discard_session, encrypt,
};
use zeroize::Zeroizing;

use crate::daemon::accept;
use crate::daemon::core::{Core, Exclusive};
use crate::daemon::lists::{self, ListError, Verified};
use crate::daemon::protocol::{ErrorCode, IpcError, SendApproval, SendTarget};
pub use crate::daemon::receive::{EngineError, Now};
use crate::daemon::receive::{blocking, ipc_store, is_passing};
use crate::daemon::{named, targets};
use crate::framing::{notice_subject, target_name};
use crate::hub::{HubError, codes};
use crate::paths::{Home, create_private_dir, write_private_new};
use crate::store::{Direction, Holder, MAX_REKEYS, Message, OutboxEntry, Phase, StoreError, Tx};

/// The reason codes this module writes itself, into an outbox entry and into
/// [`Rekeyed::Refused`]. Every other reason found there is an error code of
/// the hub (section 8), such as `bad_request` or `not_contacts`.
pub mod reasons {
    /// The hub could not be reached, or something else answered in its
    /// place. The message stays queued.
    pub const UNREACHABLE: &str = "unreachable";
    /// The message expired before the hub took it.
    pub const EXPIRED: &str = "expired";
    /// The device the message names as its target is not on the verified
    /// device list of the recipient that the message is sent with (section
    /// 7, Targets: refused "before anything is sent").
    pub const TARGET_GONE: &str = "target_gone";
    /// A device of the recipient has no pre-keys on the hub, so it cannot be
    /// reached (section 6, "Details of sending").
    pub const NO_PREKEYS: &str = "no_prekeys";
    /// The pre-keys the hub gave for a device are not signed by that device,
    /// or cannot be used.
    pub const BAD_PREKEYS: &str = "bad_prekeys";
    /// A device list the hub served did not verify. The message stays
    /// queued.
    pub const DEVICE_LIST: &str = "device_list";
    /// The message's file in `outbox/`, or a copy of an attachment there, is
    /// missing or is no longer what was composed.
    pub const OUTBOX_FILES: &str = "outbox_files";
    /// The request could not be put together on this device.
    pub const NOT_SENT: &str = "not_sent";
    /// What the store holds for the message is not what composing left.
    pub const DAMAGED: &str = "damaged";
    /// Three fresh keys were already sent to that device for that message
    /// (section 6, "Broken sessions").
    pub const LIMIT_REACHED: &str = "limit_reached";
    /// The message is closed, cancelled or expired, or its key is gone.
    pub const MESSAGE_OVER: &str = "message_over";
    /// The message is still in the outbox: the hub does not have it.
    pub const QUEUED: &str = "queued";
    /// Another device sent the message, and only the sending device adds
    /// keys.
    pub const NOT_SENDER: &str = "not_sender";
    /// The device is not on the current device list of the recipient or of
    /// this account.
    pub const DEVICE_GONE: &str = "device_gone";
}

/// The `next_attempt_at` of an outbox entry that was given up: a time that
/// never comes. See "What the outbox holds" in the module's documentation.
pub const NEVER: u64 = i64::MAX as u64;

/// What a new message is.
#[derive(Clone, PartialEq, Eq)]
pub enum Kind {
    /// The first message of a conversation.
    New {
        /// A handle on this hub, or a full address (section 9, `send`).
        to: String,
        /// The subject line: one line, at most 120 characters.
        subject: String,
    },
    /// An answer to a message this device knows (section 9, `reply`). It
    /// goes to the other party of that message, in its thread, under its
    /// subject.
    Reply {
        /// The message that is answered.
        to: MessageId,
        /// The status the reply carries, if any (section 7, "Closing" and
        /// "Cancelling").
        status: Option<Status>,
    },
}

/// A message as a person or an agent hands it over to be sent.
///
/// `Debug` shows neither the subject, the body, a path nor a label.
#[derive(Clone, PartialEq, Eq)]
pub struct Draft {
    /// Who it goes to, or what it answers.
    pub kind: Kind,
    /// The Markdown body.
    pub body: String,
    /// The files to attach, as paths, any number of at most 100 MB each. A file is
    /// sent under the last part of its path. With `restrict_to` a path may
    /// be relative to that folder. Without it a path must be absolute: the
    /// daemon's own working directory is nobody's.
    pub files: Vec<PathBuf>,
    /// When set, every file must resolve, after following symbolic links,
    /// inside this folder: the working directory of the session that sends
    /// (section 10, "Other rules"). No file may then resolve inside the
    /// handoff folder either, wherever this folder is. The CLI leaves it
    /// out.
    pub restrict_to: Option<PathBuf>,
    /// The session that sends the message, when a session does. A message to
    /// the own account is not offered to it (section 7, "Own sessions").
    pub sent_by_session: Option<SessionId>,
    /// The id of that session's named session, which the header carries as
    /// `from_session` (section 7, Targets: "A client writes `from_session`
    /// whenever a session sends"). `None` for a message from the terminal.
    pub from_session: Option<String>,
    /// The id of the device of the own account a person approved the
    /// message for, where it is sent (section 7, "Approved where it was
    /// sent"). Any other target is named in the address of a new message
    /// (section 4, How people write an address).
    pub device: Option<String>,
    /// Own-account multi-session visibility (`shared: true`). `None` on replies
    /// preserves the answered message's `shared` setting; `Some(true)` is
    /// refused on cross-account sends.
    pub shared: Option<bool>,
}

impl Draft {
    /// A new message to `to`, without files.
    pub fn new(to: impl Into<String>, subject: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            kind: Kind::New {
                to: to.into(),
                subject: subject.into(),
            },
            body: body.into(),
            files: Vec::new(),
            restrict_to: None,
            sent_by_session: None,
            from_session: None,
            device: None,
            shared: None,
        }
    }

    /// An answer to the message `to`, without files.
    pub fn reply(to: MessageId, status: Option<Status>, body: impl Into<String>) -> Self {
        Self {
            kind: Kind::Reply { to, status },
            body: body.into(),
            files: Vec::new(),
            restrict_to: None,
            sent_by_session: None,
            from_session: None,
            device: None,
            shared: None,
        }
    }
}

impl fmt::Debug for Draft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match &self.kind {
            Kind::New { .. } => "new".to_owned(),
            Kind::Reply { to, status } => format!("reply to {to} with status {status:?}"),
        };
        f.debug_struct("Draft")
            .field("kind", &kind)
            .field("body_bytes", &self.body.len())
            .field("files", &self.files.len())
            .field("restricted", &self.restrict_to.is_some())
            .field("sent_by_session", &self.sent_by_session)
            .field("device_named", &self.device.is_some())
            .field("shared", &self.shared)
            .finish()
    }
}

/// What one try at sending a queued message came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    /// The hub has the message. It is out of the outbox.
    Sent,
    /// Not this time: the hub could not be reached, answered with a `5xx` or
    /// said `rate_limited`. The message stays queued, with the reason code
    /// in its outbox entry. Try again at `at`, in Unix milliseconds.
    Later {
        /// When to try again.
        at: u64,
    },
    /// The message was given up for good: the hub refused it, it expired, or
    /// it cannot be sent as it is. The reason code is kept in its outbox
    /// entry, where [`progress_of`] finds it.
    Failed,
}

/// What a re-key came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rekeyed {
    /// A fresh key for the device is on the hub, which offers the message to
    /// that device again.
    Sent,
    /// No key was sent, and calling again would not send one.
    Refused {
        /// Why: one of [`reasons`], or an error code of the hub.
        reason: String,
    },
}

/// Where a message this device composed stands on its way to the hub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// It is not in the outbox: the hub has it.
    OnHub,
    /// It is in the outbox, and the daemon keeps trying.
    Queued,
    /// It was given up for good, and was never sent.
    Unsent {
        /// Why: one of [`reasons`], or an error code of the hub.
        reason: String,
    },
}

/// Where a message this device composed stands, from its outbox entry:
/// `tx.outbox_entry(&id)`. Only for a message of direction `Sent` or `Own`
/// that this device signed.
pub fn progress_of(entry: Option<&OutboxEntry>) -> Progress {
    match entry {
        None => Progress::OnHub,
        Some(entry) if entry.next_attempt_at >= NEVER => Progress::Unsent {
            reason: entry.last_error.clone().unwrap_or_default(),
        },
        Some(_) => Progress::Queued,
    }
}

/// The queued messages to try now: those whose next attempt is at `now` or
/// earlier, the longest overdue first. A message that was given up is never
/// among them.
pub async fn due(core: &Core, now: Now) -> Result<Vec<MessageId>, EngineError> {
    let mut tx = core.store().begin().await?;
    let entries = tx.outbox_due(now.unix_millis().min(NEVER - 1)).await?;
    Ok(entries.into_iter().map(|entry| entry.id).collect())
}

/// Every message the daemon is still trying to send, whenever its next
/// attempt is. The daemon stays for as long as there is one (section 9,
/// Daemon).
pub async fn queued(core: &Core) -> Result<Vec<MessageId>, EngineError> {
    let mut tx = core.store().begin().await?;
    let entries = tx.outbox_due(NEVER - 1).await?;
    Ok(entries.into_iter().map(|entry| entry.id).collect())
}

/// When the next attempt is due, in Unix milliseconds. `None` when no
/// message is waiting to be sent.
pub async fn next_due(core: &Core) -> Result<Option<u64>, EngineError> {
    let mut tx = core.store().begin().await?;
    Ok(tx.outbox_next_attempt().await?.filter(|at| *at < NEVER))
}

// ----- Composing -----

/// Validates a draft and queues it. The network is not needed, but for one
/// thing: a draft that names a device, and a reply to a message that had a
/// target, are read against the recipient's verified device list, which is
/// fetched from the hub when the hub can be reached ([`target_of`]).
///
/// When this returns the id, `outbox/<id>/message.md` and copies of the
/// files under `outbox/<id>/files/` are written, and the message, its key
/// and its outbox entry are committed to the store. Call [`attempt`] next.
///
/// What is refused, and how:
///
/// - A recipient that is neither the own account nor a contact on this hub:
///   `not_contacts`, also for a handle that does not exist. The hub is not
///   asked.
/// - A subject, body, file count, file size or file name that breaks section
///   5, and with `restrict_to` a file outside that folder or inside the
///   handoff folder: `invalid`. The message for such a file points to the
///   CLI.
/// - A target that cannot be written (section 7, Targets): any target in a
///   message to another account, a device name that two devices of the
///   account share, a device that is not on the account's verified device
///   list, and a named session this device does not know on that device:
///   `invalid`. When a device is named and this device can get no verified
///   list of the account to read it against: `hub_unreachable`.
/// - A reply to a message this device does not know: `not_found`.
/// - A reply with a status that is not this device's to set: `done`,
///   `declined`, `failed` and `working` only for an incoming message that is
///   held on this device, `cancelled` only for a message this account sent.
///   Otherwise `forbidden`, or `closed` when the message is over. The hub
///   asks less for the first four (section 8, Checks): that the account
///   holds the claim, on whichever device. Here it is the device that holds
///   the message that reports on it (section 7: a claimed message is closed
///   by the session that holds it).
///
/// The text of an error names a file by its place in the list, never by its
/// name or path.
pub async fn compose(core: &Core, draft: Draft, now: Now) -> Result<MessageId, IpcError> {
    compose_as(core, draft, now, None, None).await
}

/// [`compose`] for a message that a person approved where it is sent
/// (section 7, "Approved where it was sent"). The header of the message
/// carries `approved: sender`, and a session on the device it names is then
/// given it without anybody being asked there, once.
///
/// **Call it only after a person has said an explicit yes to exactly this
/// message, just now.** Obtaining that is the caller's work, as it is for
/// `accept`: the CLI asks at an interactive terminal, and the MCP server
/// through its form. Nothing here asks.
///
/// What is refused before anything is composed, as `invalid`:
///
/// - a reply: only a new message is approved so;
/// - a message to another account than the own one;
/// - a message that names no device, and one that names its device by
///   anything but the id the account's verified device list has for it.
///   That id is what [`describe_approval`] answered, so that what the
///   person was shown is where the message goes.
///
/// When the device named is this one, this device records the approval
/// itself, with the message (`accept::note_senders_approval`).
pub async fn compose_approved(core: &Core, draft: Draft, now: Now) -> Result<MessageId, IpcError> {
    compose_approved_as(core, draft, None, now).await
}

/// [`compose_approved`] for a message whose id the client made before it
/// asked the person: a web device names the id in the address of the page
/// its owner approves on (section 14, "Approving where a chat sends"). The
/// message is composed under that id.
///
/// An id that a message of this device has already is refused as `invalid`,
/// and nothing is composed: an id is never reused (section 5).
pub async fn compose_approved_as(
    core: &Core,
    draft: Draft,
    id: Option<MessageId>,
    now: Now,
) -> Result<MessageId, IpcError> {
    let Kind::New { to, .. } = &draft.kind else {
        return Err(invalid(
            "only a new message can be approved where it is sent, not a reply. Nothing was sent",
        ));
    };
    if address_of(core, to)? != *core.address() {
        return Err(targets::approval_for_another_account());
    }
    let Some(named) = draft.device.as_deref() else {
        return Err(targets::approval_without_device());
    };
    let Ok(device) = DeviceId::parse(named) else {
        return Err(targets::approval_for_another_device());
    };
    compose_as(core, draft, now, Some(device), id).await
}

/// What a person is shown before they approve a message where it is sent
/// (section 7, "Approved where it was sent"): the device it is for, by the
/// id and the name this account's own verified device list has for it, the
/// named session that was named, and the subject, made safe to show.
/// Nothing is composed, and nothing is changed.
///
/// A message that could not be approved so is refused here, before anybody
/// is asked: one to another account, one that names no device, one whose
/// device is not on the account's verified list or shares its name with
/// another, and one that names a session this device does not know.
pub async fn describe_approval(core: &Core, target: &SendTarget) -> Result<SendApproval, IpcError> {
    let written = written_of(core, &target.to)?;
    if written.account != *core.address() {
        return Err(targets::approval_for_another_account());
    }
    let Some(named) = written.device.as_deref() else {
        return Err(targets::approval_without_device());
    };
    let list = targets::list_in_use(core, &written.account)
        .await
        .ok_or_else(targets::no_list_to_check_against)?;
    let device = targets::pick_device(list.list(), named)?;
    let listed = list.list().device(&device);
    let device_name = listed
        .map(|listed| target_name(&listed.name))
        .unwrap_or_default();
    let session = match &written.session {
        Some(name) => {
            named::resolve(core, &device, name).await?;
            let form = listed.map(targets::device_form).unwrap_or_default();
            Some(format!("{form}.{name}"))
        }
        None => None,
    };
    Ok(SendApproval {
        device,
        device_name,
        session,
        subject: notice_subject(&target.subject),
    })
}

/// [`compose`] and [`compose_approved`]. `approved_for` is the device a
/// person approved the message for, where it is sent, or `None`. `made_id`
/// is the id the message is to have, when the client made one.
async fn compose_as(
    core: &Core,
    draft: Draft,
    now: Now,
    approved_for: Option<DeviceId>,
    made_id: Option<MessageId>,
) -> Result<MessageId, IpcError> {
    let Draft {
        kind,
        body,
        files,
        restrict_to,
        sent_by_session,
        from_session,
        device,
        shared: shared_opt,
    } = draft;

    // Section 7, Targets. This may ask the hub for a device list, so it
    // comes before the processing lock is taken. What it reads of a message
    // that is answered never changes: who sent it and what it was for.
    let target = target_of(core, &kind, device.as_deref(), shared_opt).await?;
    // Section 7, "Approved where it was sent": the approval is written only
    // into a message that goes to exactly the device the person was shown.
    // A text that is the id of no device of the list could still be the
    // name of one, and that device is another.
    if let Some(approved_for) = &approved_for
        && target.as_ref().map(|target| &target.device) != Some(approved_for)
    {
        return Err(targets::approval_for_another_device());
    }

    let _exclusive = core.exclusive().await;
    let route = route(core, &kind, now).await?;
    // Section 5: "only in a message to the sender's own account". Before
    // anything is written.
    if approved_for.is_some() && route.direction != Direction::Own {
        return Err(targets::approval_for_another_account());
    }
    if shared_opt == Some(true) && route.direction != Direction::Own {
        return Err(invalid(
            "`shared: true` is only for messages to your own account. Nothing was sent",
        ));
    }
    let shared = match (&kind, shared_opt) {
        (_, Some(value)) => value && route.direction == Direction::Own,
        (Kind::New { .. }, None) => false,
        (Kind::Reply { .. }, None) => route.direction == Direction::Own && route.answered_shared,
    };
    let created = Timestamp::from_unix(now.unix_seconds())
        .map_err(|_| invalid("the time of this machine cannot be written in a message"))?;
    let id = match made_id {
        Some(made) => {
            // Section 5: an id is never reused.
            let mut tx = core.store().begin().await.map_err(ipc_store)?;
            if tx.message(&made).await.map_err(ipc_store)?.is_some() {
                return Err(invalid(
                    "a message with the id that was made for this one exists already. Nothing \
                     was sent",
                ));
            }
            made
        }
        None => MessageId::generate(now.unix_millis()),
    };
    let header = Header {
        id: id.clone(),
        thread: route.thread.unwrap_or_else(|| id.clone()),
        from: core.address().clone(),
        to: route.to.clone(),
        subject: route.subject,
        created,
        // Section 5: without `expires`, a message expires 7 days after
        // `created`.
        expires: None,
        re: route.re,
        status: route.status,
        to_device: target.as_ref().map(|target| target.device.clone()),
        to_session: target.and_then(|target| target.session),
        from_session,
        // Section 5: `sender`, "when a person approved the message where it
        // was sent".
        approved: approved_for.map(|_| Approved::Sender),
        shared,
        attachments: Vec::new(),
        unknown: Vec::new(),
    };
    // What can be refused without reading a file is refused first.
    write_message(&header, &body).map_err(|error| unwritable(&error))?;

    let home = core.home().clone();
    let header =
        blocking(move || fill_outbox(&home, header, &body, &files, restrict_to.as_deref()))
            .await
            .map_err(|_| internal("writing the outbox was interrupted"))??;

    let stored = store_composed(core, &header, route.direction, sent_by_session, now).await;
    if let Err(error) = stored {
        // Nothing was promised yet: the folder goes with the row.
        let folder = core.home().outbox_message_dir(&id);
        let _ = blocking(move || fs::remove_dir_all(folder)).await;
        return Err(error);
    }
    Ok(id)
}

/// The target a header carries (section 7, Targets): `to_device`, and
/// `to_session`, the id of a named session, when one is named.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TargetOf {
    device: DeviceId,
    session: Option<String>,
}

/// Works out the target of a draft (section 7, Targets). `None` is a
/// message that is offered to every session of the recipient, which is the
/// default.
///
/// - **A new message whose address names a device**, as in `macbook@finley`
///   or `macbook.api@finley`, gets that device, by the id the account's
///   verified list has for it, and the id of the named session it names on
///   that device. `approved_for` is the device id a person approved the
///   message for, which must be that device; given alone, it is the target.
///   A target in a message to another account, a name two devices share, a
///   device that is not on the list and a named session this device does
///   not know are refused, and nothing is composed.
/// - **A reply** to a message of the own account that had a target is given
///   its return address: the device that sent it, and the named session its
///   `from_session` names. So an answer comes back to the session that
///   asked. When that device has left the account's verified list since,
///   the reply is given no target. A reply to a message from another
///   account has none: its return address is carried, and not used yet.
/// - **Anything else** has no target.
///
/// What a recipient is, and whether it is a contact, is said by [`route`],
/// in its own words: a draft this function cannot place is passed on.
async fn target_of(
    core: &Core,
    kind: &Kind,
    approved_for: Option<&str>,
    shared_opt: Option<bool>,
) -> Result<Option<TargetOf>, IpcError> {
    let to = match kind {
        Kind::New { to, .. } => to,
        Kind::Reply { to, status } => {
            if approved_for.is_some() {
                return Err(invalid(
                    "a reply goes back where the message it answers came from, and names no \
                     device. Nothing was sent",
                ));
            }
            let answered = {
                let mut tx = core.store().begin().await.map_err(ipc_store)?;
                match tx.message(to).await.map_err(ipc_store)? {
                    Some(answered) => answered,
                    // `route` says that there is no such message.
                    None => return Ok(None),
                }
            };
            let own = core.address().clone();
            if answered.peer != own
                || answered.to_device.is_none()
                || !answered.direction.is_incoming()
            {
                return Ok(None);
            }
            // Section 7, Cancelling: cancelling a targeted own-account message
            // routes to the target being cancelled, not back to `from_device`
            // / `from_session`. In `shared: true` threads without `to_session`,
            // replies omit `to_session` so multi-session visibility holds.
            let reply_shared = shared_opt.unwrap_or(answered.shared);
            let (target_device, target_session) = if *status == Some(Status::Cancelled) {
                let Some(device) = answered.to_device else {
                    return Ok(None);
                };
                (device, answered.to_session)
            } else if reply_shared && answered.to_session.is_none() {
                (answered.from_device, None)
            } else {
                (answered.from_device, answered.from_session)
            };
            let still_listed = targets::list_in_use(core, &own)
                .await
                .is_some_and(|list| list.has_device(&target_device));
            return Ok(still_listed.then_some(TargetOf {
                device: target_device,
                session: target_session,
            }));
        }
    };
    let written = written_of(core, to)?;
    if written.device.is_none() && approved_for.is_none() {
        return Ok(None);
    }
    if written.account != *core.address() {
        return Err(targets::target_in_another_account());
    }
    let list = targets::list_in_use(core, &written.account)
        .await
        .ok_or_else(targets::no_list_to_check_against)?;
    let device = match (written.device.as_deref(), approved_for) {
        (Some(named), Some(approved)) => {
            let device = targets::pick_device(list.list(), named)?;
            if targets::pick_device(list.list(), approved)? != device {
                return Err(targets::approval_for_another_device());
            }
            device
        }
        (Some(named), None) => targets::pick_device(list.list(), named)?,
        (None, Some(approved)) => targets::pick_device(list.list(), approved)?,
        (None, None) => return Ok(None),
    };
    let session = match &written.session {
        Some(name) => Some(named::resolve(core, &device, name).await?.to_string()),
        None => None,
    };
    Ok(Some(TargetOf { device, session }))
}

/// Where a new message goes, and what it carries from the message it
/// answers.
struct Route {
    to: Address,
    direction: Direction,
    subject: String,
    thread: Option<MessageId>,
    re: Option<MessageId>,
    status: Option<Status>,
    answered_shared: bool,
}

/// Works out the recipient of a draft, from the store alone.
async fn route(core: &Core, kind: &Kind, now: Now) -> Result<Route, IpcError> {
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    match kind {
        Kind::New { to, subject } => {
            let to = address_of(core, to)?;
            let direction = direction_to(core, &mut tx, &to).await?;
            Ok(Route {
                to,
                direction,
                subject: subject.clone(),
                thread: None,
                re: None,
                status: None,
                answered_shared: false,
            })
        }
        Kind::Reply { to, status } => {
            let answered = tx.message(to).await.map_err(ipc_store)?.ok_or_else(|| {
                IpcError::new(
                    ErrorCode::NotFound,
                    "this device knows no message with that id",
                )
            })?;
            may_answer(&answered, *status, now)?;
            // Section 9, `reply`: to the other party of the message, in its
            // thread, under its subject.
            let direction = direction_to(core, &mut tx, &answered.peer).await?;
            Ok(Route {
                to: answered.peer,
                direction,
                subject: answered.subject,
                thread: Some(answered.thread),
                re: Some(answered.id),
                status: *status,
                answered_shared: answered.shared,
            })
        }
    }
}

/// Reads what a person typed as the recipient: a handle on this hub, or a
/// full address (section 9, `send`).
fn address_of(core: &Core, to: &str) -> Result<Address, IpcError> {
    written_of(core, to).map(|written| written.account)
}

/// What a client gave as the recipient, read as people write an address
/// (section 4, How people write an address) against this device's hub.
fn written_of(core: &Core, to: &str) -> Result<Written, IpcError> {
    let own_hub = core.address().hub();
    if let Ok(written) = Written::parse(to, own_hub) {
        return Ok(written);
    }
    // A full address on another hub, which no short form reads, is taken as
    // it is: it is no contact (`direction_to`), as before addresses had a
    // short form.
    match Address::parse(to) {
        Ok(full) if full.hub() != own_hub => Ok(Written {
            account: full,
            device: None,
            session: None,
        }),
        _ => Err(invalid(
            "the recipient must be an address like elena, or for your own account like \
             macbook@you or macbook.api@you",
        )),
    }
}

/// Whether a message to `to` is one to the own account or to a contact.
/// Anything else is `not_contacts`: this device cannot tell a stranger from
/// a handle that does not exist, and does not ask the hub.
async fn direction_to(core: &Core, tx: &mut Tx, to: &Address) -> Result<Direction, IpcError> {
    if to == core.address() {
        return Ok(Direction::Own);
    }
    let contact = to.hub() == core.address().hub()
        && tx.contact(to.handle()).await.map_err(ipc_store)?.is_some();
    if contact {
        Ok(Direction::Sent)
    } else {
        Err(IpcError::new(
            ErrorCode::NotContacts,
            "that account is not one of your contacts",
        ))
    }
}

/// Refuses a reply status that is not this device's to set. Who may set the
/// status comes first, as it does on the hub (section 8, Checks). For a
/// status only a holder sets, the rule here is narrower than the hub's: the
/// message must be accepted on this device and held on it, not merely held
/// by the account. Both are recorded only by an accept that a person
/// approved here (section 9, Daemon), so what the hub says of a claim opens
/// nothing.
fn may_answer(answered: &Message, status: Option<Status>, now: Now) -> Result<(), IpcError> {
    let Some(status) = status else {
        return Ok(());
    };
    let entitled = match status {
        // Only the account that sent a message withdraws it.
        Status::Cancelled => answered.direction.is_sent(),
        // Only the holder of a message closes it or reports on it, OR any
        // offered own-account session while a `shared: true` message is
        // claimed by the own account (section 7).
        Status::Working | Status::Done | Status::Declined | Status::Failed => {
            if answered.shared && answered.direction == Direction::Own {
                answered.hub_state == MessageState::Claimed && answered.phase != Phase::Closed
            } else {
                answered.direction.is_incoming()
                    && answered.phase == Phase::Accepted
                    && answered.holder != Holder::Nobody
            }
        }
    };
    let over = answered.hub_state.is_final()
        || answered.phase == Phase::Closed
        || answered.expires_at.unix() <= now.unix_seconds();
    let closed = || {
        IpcError::new(
            ErrorCode::Closed,
            "that message is already closed, cancelled or expired",
        )
    };
    if !entitled {
        let text = match status {
            Status::Cancelled => "only a message this account sent can be cancelled",
            // A message to this account that is over has no holder any
            // more. What is wrong is that it is over, and not that it was
            // not accepted: it can no longer be.
            _ if over && answered.direction.is_incoming() => return Err(closed()),
            _ => "accept the message first: only its holder can report on it or close it",
        };
        return Err(IpcError::new(ErrorCode::Forbidden, text));
    }
    if over {
        return Err(closed());
    }
    Ok(())
}

/// A file a draft names, checked and resolved.
struct Picked {
    /// The file, with every symbolic link followed.
    path: PathBuf,
    /// The name it is sent under: the last part of the path as given.
    name: String,
}

/// How an error names a file: by its place in the list.
struct Nth(usize, usize);

impl fmt::Display for Nth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.1 {
            1 => f.write_str("the file"),
            count => write!(f, "file {} of {count}", self.0),
        }
    }
}

/// Checks the files of a draft, copies them to `outbox/<id>/files/`, and
/// writes `outbox/<id>/message.md` with a header that lists them. Returns
/// that header. When anything fails, the folder is removed again.
fn fill_outbox(
    home: &Home,
    mut header: Header,
    body: &str,
    files: &[PathBuf],
    restrict_to: Option<&Path>,
) -> Result<Header, IpcError> {
    let (picked, bounds) = pick_files(files, restrict_to, home.root())?;
    let outcome = copy_to_outbox(home, &mut header, body, &picked, bounds.as_ref());
    if outcome.is_err() {
        let _ = fs::remove_dir_all(home.outbox_message_dir(&header.id));
    }
    outcome.map(|()| header)
}

/// Where the files of a session's message may lie (section 10, "Other
/// rules"): inside the session's working directory, and not inside the
/// handoff folder.
///
/// Both folders are held with every symbolic link followed, as the paths
/// are that are judged against them.
#[derive(Debug)]
struct Bounds {
    /// The working directory of the session.
    work: PathBuf,
    /// The handoff folder, which holds the device's keys and its store.
    handoff: PathBuf,
    /// What the file system says of the handoff folder, by which the folder
    /// is known under any other path that leads to it.
    handoff_itself: fs::Metadata,
}

/// Why a session may not send a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Barred {
    /// It does not resolve inside the working directory of the session.
    OutsideTheWorkingDirectory,
    /// It resolves inside the handoff folder.
    InTheHandoffFolder,
}

impl Bounds {
    /// Resolves the two folders. A session whose working directory cannot
    /// be resolved sends no file, and neither does any session of a device
    /// whose handoff folder cannot be: without the folder there is nothing
    /// to hold a path against, so every file is refused.
    fn resolve(work: &Path, handoff: &Path) -> Result<Self, IpcError> {
        let work = fs::canonicalize(work).map_err(|_| {
            invalid(
                "the working directory of this session cannot be found, so no file can be \
                 sent from it. To send a file, run `handoff send` in a terminal.",
            )
        })?;
        let unresolved = |_| {
            invalid(
                "the handoff folder of this device cannot be found, so a session can send no \
                 file. To send a file, run `handoff send` in a terminal.",
            )
        };
        let handoff = fs::canonicalize(handoff).map_err(unresolved)?;
        let handoff_itself = fs::metadata(&handoff).map_err(unresolved)?;
        Ok(Self {
            work,
            handoff,
            handoff_itself,
        })
    }

    /// Judges a path that has every symbolic link followed.
    ///
    /// The working directory comes first: a path outside it is refused as
    /// that, wherever it leads. A path inside it is refused when it lies in
    /// the handoff folder, which it does wherever the session works: in the
    /// folder above the handoff folder, in the handoff folder itself, or in
    /// a folder inside it.
    fn judge(&self, real: &Path) -> Result<(), Barred> {
        if !real.starts_with(&self.work) {
            return Err(Barred::OutsideTheWorkingDirectory);
        }
        if real.starts_with(&self.handoff) || self.is_the_handoff_folder_or_below_it(real) {
            return Err(Barred::InTheHandoffFolder);
        }
        Ok(())
    }

    /// True when `real` or one of the folders above it is the handoff
    /// folder itself, whatever path it has there.
    ///
    /// A folder can have a second path that no symbolic link is part of,
    /// and that resolving a path therefore leaves as it is: on macOS the
    /// data volume is also at `/System/Volumes/Data`. A session that works
    /// under such a path names the handoff folder by it. So the path and
    /// the folders above it are compared with the handoff folder as the
    /// file system knows them: the same device and the same inode.
    #[cfg(unix)]
    fn is_the_handoff_folder_or_below_it(&self, real: &Path) -> bool {
        real.ancestors().any(|part| {
            fs::metadata(part).is_ok_and(|part| is_same_file(&part, &self.handoff_itself))
        })
    }

    /// The standard library cannot tell on Windows whether two paths are of
    /// one folder. Resolving a path there gives the one path of its volume,
    /// which is compared as a path.
    #[cfg(not(unix))]
    fn is_the_handoff_folder_or_below_it(&self, _real: &Path) -> bool {
        let _ = &self.handoff_itself;
        false
    }
}

/// Checks every file of a draft before any of them is read: how many there
/// are, their names (section 5), where they lie (section 10, "Other rules"),
/// and that each is a regular file of at most 100 MB.
///
/// `handoff_folder` is the folder a session sends nothing from. It is looked
/// at only with `restrict_to`, which is to say for a session.
///
/// Returns the files, and where they may lie when they are restricted.
fn pick_files(
    files: &[PathBuf],
    restrict_to: Option<&Path>,
    handoff_folder: &Path,
) -> Result<(Vec<Picked>, Option<Bounds>), IpcError> {
    // A message without files has nothing to do with any folder.
    if files.is_empty() {
        return Ok((Vec::new(), None));
    }
    let bounds = match restrict_to {
        Some(folder) => Some(Bounds::resolve(folder, handoff_folder)?),
        None => None,
    };
    let mut picked: Vec<Picked> = Vec::new();
    for (index, path) in files.iter().enumerate() {
        let nth = Nth(index + 1, files.len());
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid(format!("{nth} has no name it could be sent under")))?;
        if let Err(error) = validate_attachment_name(name) {
            let why = match error {
                CoreError::Invalid { reason, .. } => reason,
                _ => "cannot be used".to_owned(),
            };
            return Err(invalid(format!(
                "{nth} cannot be sent under its name: the name {why}"
            )));
        }
        // Names that differ only in letter case are the same file on macOS
        // and Windows (section 5).
        if picked
            .iter()
            .any(|earlier| earlier.name.to_lowercase() == name.to_lowercase())
        {
            return Err(invalid(format!(
                "{nth} has the same name as an earlier file"
            )));
        }
        let whole = match (path.is_absolute(), restrict_to) {
            (true, _) => path.clone(),
            (false, Some(folder)) => folder.join(path),
            (false, None) => {
                return Err(invalid(format!(
                    "{nth} must be given by its whole path, from the root"
                )));
            }
        };
        let real = fs::canonicalize(&whole)
            .map_err(|_| invalid(format!("{nth} cannot be found or read")))?;
        if let Some(bounds) = &bounds
            && let Err(why) = bounds.judge(&real)
        {
            return Err(barred(&nth, why));
        }
        let metadata =
            fs::metadata(&real).map_err(|_| invalid(format!("{nth} cannot be found or read")))?;
        if !metadata.is_file() {
            return Err(invalid(format!("{nth} is not a file")));
        }
        if metadata.len() > MAX_ATTACHMENT_BYTES {
            return Err(invalid(format!("{nth} is larger than 100 MB")));
        }
        picked.push(Picked {
            path: real,
            name: name.to_owned(),
        });
    }
    Ok((picked, bounds))
}

/// The second half of [`fill_outbox`]: the copies and the Markdown file.
fn copy_to_outbox(
    home: &Home,
    header: &mut Header,
    body: &str,
    picked: &[Picked],
    bounds: Option<&Bounds>,
) -> Result<(), IpcError> {
    let failed = |_| internal("the outbox could not be written");
    let files_dir = home.outbox_files_dir(&header.id);
    if picked.is_empty() {
        create_private_dir(&home.outbox_message_dir(&header.id)).map_err(failed)?;
    } else {
        create_private_dir(&files_dir).map_err(failed)?;
    }
    for (index, file) in picked.iter().enumerate() {
        let nth = Nth(index + 1, picked.len());
        let content = match read_regular_file(&file.path, MAX_ATTACHMENT_BYTES, bounds) {
            Ok(content) => content,
            Err(Unread::TooLarge) => return Err(invalid(format!("{nth} is larger than 100 MB"))),
            Err(Unread::Elsewhere(why)) => return Err(barred(&nth, why)),
            Err(Unread::Failed) => return Err(invalid(format!("{nth} cannot be read"))),
        };
        header.attachments.push(Attachment {
            name: file.name.clone(),
            size: content.len() as u64,
            sha256: Sha256Hex(sodium::sha256(&content)),
        });
        write_private_new(&files_dir.join(&file.name), &content).map_err(failed)?;
    }
    let markdown = write_message(header, body).map_err(|error| unwritable(&error))?;
    write_private_new(&home.outbox_message_file(&header.id), markdown.as_bytes())
        .map_err(failed)?;
    Ok(())
}

/// The refusal of a file a session may not send. It points to the CLI, and
/// names the file by its place only (section 10, "Other rules").
fn barred(nth: &Nth, why: Barred) -> IpcError {
    match why {
        Barred::OutsideTheWorkingDirectory => invalid(format!(
            "{nth} is outside the working directory of this session. To send it, run `handoff \
             send` in a terminal."
        )),
        Barred::InTheHandoffFolder => invalid(format!(
            "{nth} is in the handoff folder, which holds this device's keys and its store. A \
             session can send nothing from that folder. To send it, run `handoff send` in a \
             terminal."
        )),
    }
}

/// Why a file was not read.
#[derive(Debug, PartialEq, Eq)]
enum Unread {
    /// It is larger than the limit.
    TooLarge,
    /// Its path no longer leads to the file that was checked, at a place a
    /// session may send from.
    Elsewhere(Barred),
    /// It is not a regular file, or the file system refused.
    Failed,
}

/// Reads a regular file of at most `limit` bytes. What is judged is the file
/// that was opened, not its name.
///
/// `path` is a path with every symbolic link followed. With `bounds`, where
/// the file of a session may lie, the file is checked once more after it was
/// opened: see [`still_inside`].
fn read_regular_file(path: &Path, limit: u64, bounds: Option<&Bounds>) -> Result<Vec<u8>, Unread> {
    let file = File::open(path).map_err(|_| Unread::Failed)?;
    let opened = file.metadata().map_err(|_| Unread::Failed)?;
    if !opened.is_file() {
        return Err(Unread::Failed);
    }
    if let Some(bounds) = bounds {
        still_inside(path, &opened, bounds).map_err(Unread::Elsewhere)?;
    }
    if opened.len() > limit {
        return Err(Unread::TooLarge);
    }
    let mut content = Vec::with_capacity(opened.len() as usize);
    // One byte more than the limit, so that a file that grew is noticed.
    file.take(limit + 1)
        .read_to_end(&mut content)
        .map_err(|_| Unread::Failed)?;
    if content.len() as u64 > limit {
        return Err(Unread::TooLarge);
    }
    Ok(content)
}

/// `Ok` when the file that was opened through `path` is the file `path`
/// names now, and `path` still resolves to itself at a place a session may
/// send from.
///
/// A path is checked before its file is opened, and something else may be
/// put in its place in between: a folder on the way, or the file itself,
/// swapped for a symbolic link that leads out of the working directory or
/// into the handoff folder. So the path is resolved again once the file is
/// open. Where it leads now is judged as it was the first time, it must
/// still have no symbolic link in it, and what it names must be the very
/// file that was opened. A file opened through a swapped path fails this,
/// unless the path as it is now names that same file, with no symbolic link
/// in it and at a place a session may send from: then the file is one a
/// session may send.
fn still_inside(path: &Path, opened: &fs::Metadata, bounds: &Bounds) -> Result<(), Barred> {
    // A path that leads nowhere any more leads to nothing inside.
    let changed = Barred::OutsideTheWorkingDirectory;
    let resolved = fs::canonicalize(path).map_err(|_| changed)?;
    bounds.judge(&resolved)?;
    let same = resolved == path
        && fs::symlink_metadata(path).is_ok_and(|named| is_same_file(&named, opened));
    if same { Ok(()) } else { Err(changed) }
}

/// True when two pieces of metadata are of one file: the same device and
/// the same inode.
#[cfg(unix)]
fn is_same_file(one: &fs::Metadata, other: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    one.dev() == other.dev() && one.ino() == other.ino()
}

/// The standard library cannot tell on Windows whether two handles are of
/// one file. The path was resolved twice with the same result, which is the
/// check that is left there.
#[cfg(not(unix))]
fn is_same_file(_one: &fs::Metadata, _other: &fs::Metadata) -> bool {
    true
}

/// Stores a composed message, its key and its outbox entry in one
/// transaction.
async fn store_composed(
    core: &Core,
    header: &Header,
    direction: Direction,
    sent_by_session: Option<SessionId>,
    now: Now,
) -> Result<(), IpcError> {
    // The target and the return address are the header's (section 7,
    // Targets), as they are for a message that is received.
    let expires_at = header
        .expires_at()
        .map_err(|_| invalid("the message would expire after the year 9999"))?;
    let message = Message {
        id: header.id.clone(),
        thread: header.thread.clone(),
        re: header.re.clone(),
        status: header.status,
        direction,
        peer: header.to.clone(),
        from_device: core.device_id().clone(),
        subject: header.subject.clone(),
        created_at: header.created,
        expires_at,
        attachment_sizes: header
            .attachments
            .iter()
            .map(|attachment| attachment.size)
            .collect(),
        envelope: not_signed_yet(),
        hub_state: MessageState::Waiting,
        delivered: false,
        phase: Phase::Pending,
        holder: Holder::Nobody,
        sent_by_session,
        to_device: header.to_device.clone(),
        to_session: header.to_session.clone(),
        from_session: header.from_session.clone(),
        shared: direction == Direction::Own && header.shared,
        local_target_session: None,
    };
    // Section 6: a fresh key for every message.
    let key = MessageKey::generate();
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    tx.insert_message(&message).await.map_err(ipc_store)?;
    tx.put_message_key(&message.id, &key)
        .await
        .map_err(ipc_store)?;
    // Section 7, "Approved where it was sent": a message this device has
    // just composed for itself, for a person who approved it here, is
    // recorded as approved with the row. For any other message nothing is
    // recorded: the device it names records it when it has verified it.
    accept::note_senders_approval(&mut tx, direction, header, core.device_id())
        .await
        .map_err(ipc_store)?;
    // Section 7, Own-account thread continuation (`approved_threads`):
    // opening/refreshing on `approved: sender` sends, and revoking on `done`
    // or `cancelled` replies in the thread.
    if direction == Direction::Own {
        if matches!(header.status, Some(Status::Done | Status::Cancelled)) {
            tx.revoke_approved_thread(&header.thread)
                .await
                .map_err(ipc_store)?;
        } else if header.approved == Some(Approved::Sender) {
            tx.open_approved_thread(&header.thread, now.unix_seconds())
                .await
                .map_err(ipc_store)?;
        }
    }
    // An empty body: nothing is prepared yet. It is to be tried at once.
    tx.queue_outbox(&message.id, &[], now.unix_millis())
        .await
        .map_err(ipc_store)?;
    tx.commit().await.map_err(ipc_store)
}

/// What the row of a composed message holds until its envelope is built and
/// signed, in the first attempt that gets that far: no bytes, and a
/// signature of zeros.
fn not_signed_yet() -> SignedEnvelope {
    SignedEnvelope {
        envelope: Vec::new(),
        sig: Signature::from_bytes([0; sodium::SIGNATURE_LEN]),
    }
}

fn invalid(text: impl Into<String>) -> IpcError {
    IpcError::new(ErrorCode::Invalid, text)
}

fn internal(text: impl Into<String>) -> IpcError {
    IpcError::new(ErrorCode::Internal, text)
}

/// Why the header's writer refused. Its reasons are fixed texts that repeat
/// nothing of the message.
fn unwritable(error: &CoreError) -> IpcError {
    invalid(format!("the message cannot be sent as it is: {error}"))
}

// ----- Sending -----

/// Makes one try at getting a queued message to the hub.
///
/// - [`Attempt::Sent`]: the hub took it, or had it already with the same
///   bytes. The message is out of the outbox and its row holds the state
///   the hub answered. Also the answer for a message that was sent before.
/// - [`Attempt::Later`]: the hub could not be reached, answered with a
///   `5xx`, or said `rate_limited` or `unauthorized`. The message stays
///   queued. Call again at
///   the time given. The wait grows from 1 second to 5 minutes (section 8,
///   "Sender retries") and is counted from the end of this try: the time
///   given is `now`, plus how long the try took, plus the wait.
/// - [`Attempt::Failed`]: final. The hub refused the message, a device of
///   the recipient has no usable pre-keys, the message expired, or its files
///   in `outbox/` are gone. The reason code is in the outbox entry, the
///   message's key is deleted and its row is closed.
///
/// A message that has expired is not tried again. One that was posted
/// before is posted once more first, because the hub may have taken it
/// without this device hearing of it: then the answer is [`Attempt::Sent`].
///
/// An error means that something on this device failed, and that nothing
/// was decided: the message is queued as before. `try_again_later` is false
/// for it, and the caller waits before it calls again.
///
/// See "When an envelope is signed" in the module's documentation for what
/// a retry posts.
pub async fn attempt(core: &Core, id: &MessageId, now: Now) -> Result<Attempt, EngineError> {
    let mut exclusive = Some(core.exclusive().await);
    let (message, entry) = {
        let mut tx = core.store().begin().await?;
        (tx.message(id).await?, tx.outbox_entry(id).await?)
    };
    let message = message.ok_or(EngineError::NoSuchMessage)?;
    if !message.direction.is_sent() || message.from_device != *core.device_id() {
        return Err(EngineError::NoSuchMessage);
    }
    let Some(entry) = entry else {
        // Not in the outbox: the hub took it in an earlier attempt.
        return Ok(Attempt::Sent);
    };
    if entry.next_attempt_at >= NEVER {
        return Ok(Attempt::Failed);
    }

    // How long this try takes is measured with a clock that only counts.
    let began = Instant::now();
    match try_once(core, &message, &entry, now, &mut exclusive).await {
        Ok(state) => {
            if exclusive.is_none() {
                exclusive = Some(core.exclusive().await);
            }
            let mut tx = core.store().begin().await?;
            tx.remove_outbox(id).await?;
            tx.set_message_hub_state(id, state).await?;
            tx.commit().await?;
            drop(exclusive);
            Ok(Attempt::Sent)
        }
        Err(Stop::Later(reason)) => {
            if exclusive.is_none() {
                exclusive = Some(core.exclusive().await);
            }
            // The wait lies between the end of this try and the next one. A
            // try can take longer than the wait, when the hub is slow to
            // fail: counted from `now`, the next try would be due before
            // this one was over, and there would be no pause at all.
            let took = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
            let at = now
                .unix_millis()
                .saturating_add(took)
                .saturating_add(backoff(entry.attempts))
                .min(NEVER - 1);
            let mut tx = core.store().begin().await?;
            tx.outbox_failed(id, &reason, at).await?;
            tx.commit().await?;
            drop(exclusive);
            Ok(Attempt::Later { at })
        }
        Err(Stop::Failed(reason)) => {
            if exclusive.is_none() {
                exclusive = Some(core.exclusive().await);
            }
            let mut tx = core.store().begin().await?;
            tx.outbox_failed(id, &reason, NEVER).await?;
            tx.replace_outbox_body(id, &[]).await?;
            tx.remove_meta(&uploaded_blobs_name(id)).await?;
            tx.set_message_phase(id, Phase::Closed).await?;
            tx.delete_message_key(id).await?;
            tx.commit().await?;
            drop(exclusive);
            Ok(Attempt::Failed)
        }
        Err(Stop::Broken(error)) => Err(error),
    }
}

/// Why an attempt stopped short of the hub taking the message.
enum Stop {
    /// Try again later. The reason code goes to the outbox entry.
    Later(String),
    /// Give the message up. The reason code goes to the outbox entry.
    Failed(String),
    /// Something on this device failed. Nothing is decided.
    Broken(EngineError),
}

impl Stop {
    fn later(reason: &str) -> Self {
        Self::Later(reason.to_owned())
    }

    fn failed(reason: &str) -> Self {
        Self::Failed(reason.to_owned())
    }
}

impl From<StoreError> for Stop {
    fn from(error: StoreError) -> Self {
        Self::Broken(error.into())
    }
}

impl From<EngineError> for Stop {
    fn from(error: EngineError) -> Self {
        Self::Broken(error)
    }
}

/// True for an answer of the hub after which a queued message is tried
/// again (section 8, "Sender retries"): the hub could not be reached,
/// answered with a `5xx`, or said `rate_limited` or `unauthorized`. A clock
/// that is off can be set right, and the daemon of a device that was removed
/// from its account has stopped sending.
fn is_tried_again(error: &HubError) -> bool {
    is_passing(error) || error.is_code(codes::UNAUTHORIZED)
}

/// What an answer of the hub means for a message in the outbox (section 8,
/// "Sender retries"): unreachable, a `5xx`, `rate_limited` and
/// `unauthorized` are tried again, and every other refusal is final, with
/// the hub's code kept.
fn stop_for(error: HubError) -> Stop {
    let passing = is_tried_again(&error);
    match error {
        HubError::Api { code, .. } if passing => Stop::Later(code),
        HubError::Api { code, .. } => Stop::Failed(code),
        HubError::NotSent { .. } => Stop::failed(reasons::NOT_SENT),
        HubError::Unreachable { .. } | HubError::Unexpected { .. } => {
            Stop::later(reasons::UNREACHABLE)
        }
    }
}

/// What a device list that could not be had means for a message in the
/// outbox.
fn stop_for_list(error: ListError) -> Stop {
    match error {
        ListError::Hub(error) => stop_for(error),
        // The pin was removed since the message was composed.
        ListError::NotAContact => Stop::failed(codes::NOT_CONTACTS),
        ListError::Store(error) => error.into(),
        // The hub served a list that does not verify. Another try may find
        // the right one. Nothing is encrypted to a list that did not pass.
        ListError::BadSignature
        | ListError::WrongAccount
        | ListError::RolledBack { .. }
        | ListError::VersionReused { .. }
        | ListError::NotLinked { .. }
        | ListError::Malformed => Stop::later(reasons::DEVICE_LIST),
    }
}

/// How long to wait after `failures` failed attempts: 1 second, doubling to
/// at most 5 minutes, less up to a quarter taken off at random so that
/// queued messages do not all come back at the same moment (section 8,
/// "Sender retries"). The random part comes from libsodium.
fn backoff(failures: u32) -> u64 {
    const FIRST_MS: u64 = 1_000;
    const LONGEST_MS: u64 = 5 * 60 * 1_000;
    // After 9 doublings the delay is past 5 minutes. Shifting further would
    // push the number out of its 64 bits and start again from nothing.
    let nominal = (FIRST_MS << failures.min(9)).min(LONGEST_MS);
    let random = u64::from(u32::from_le_bytes(sodium::random_array()));
    nominal - random % (nominal / 4 + 1)
}

/// One attempt: prepare the message if it is not prepared, sign it again if
/// it was signed 5 minutes ago or more, post it, and deal with `not_uploaded`,
/// `id_conflict`, and, once, with `stale_devices`.
async fn try_once(
    core: &Core,
    message: &Message,
    entry: &OutboxEntry,
    now: Now,
    exclusive: &mut Option<Exclusive>,
) -> Result<MessageState, Stop> {
    // Section 8: the daemon retries until the message expires.
    let expired = message.expires_at.unix() <= now.unix_seconds();
    let mut wire = if entry.body.is_empty() {
        // Nothing of it was ever posted, so the hub cannot have it.
        if expired {
            return Err(Stop::failed(reasons::EXPIRED));
        }
        prepare(core, message, now, exclusive).await?
    } else if expired {
        // The last try posts what was posted before. An envelope that has
        // expired cannot be signed again: its `expires_at` would no longer
        // be after its `created_at` (section 6, Encodings).
        entry.body.clone()
    } else {
        // A retry posts the same bytes while they were signed less than 5
        // minutes ago (section 6, "Details of sending").
        signed_lately(core, &entry.body, now).await?
    };
    let refused = match post(core, &message.id, &wire).await {
        Ok(state) => return Ok(state),
        Err(error) => error,
    };
    let refused = if refused.is_code(codes::NOT_UPLOADED)
        && !expired
        && !message.attachment_sizes.is_empty()
        && let Some(rebuilt) =
            reupload_after_not_uploaded(core, message, &wire, now, exclusive).await?
    {
        wire = rebuilt;
        match post(core, &message.id, &wire).await {
            Ok(state) => return Ok(state),
            Err(error) => error,
        }
    } else {
        refused
    };
    if refused.is_code(codes::ID_CONFLICT) {
        return match held_by_the_hub(core, message, &wire).await {
            // The hub could not be asked, and this was the last try.
            Err(Stop::Later(_)) if expired => Err(Stop::failed(reasons::EXPIRED)),
            found => found,
        };
    }
    if expired {
        // These bytes were posted before, and the hub may have taken them
        // without this device hearing of it: so it was asked once more, and
        // would have answered with the message it has. It has not. This was
        // the last try. A refusal keeps the hub's code.
        let over = refused.is_code(codes::STALE_DEVICES) || is_tried_again(&refused);
        return Err(if over {
            Stop::failed(reasons::EXPIRED)
        } else {
            stop_for(refused)
        });
    }
    if !refused.is_code(codes::STALE_DEVICES) {
        return Err(stop_for(refused));
    }
    // Section 6, Sending, step 4: fetch the list again and retry once.
    let wire = refit(core, message, &wire, now).await?;
    match post(core, &message.id, &wire).await {
        Ok(state) => Ok(state),
        // Stale a second time: the next attempt starts from the lists again.
        Err(error) if error.is_code(codes::STALE_DEVICES) => Err(Stop::later(codes::STALE_DEVICES)),
        Err(error) if error.is_code(codes::ID_CONFLICT) => {
            held_by_the_hub(core, message, &wire).await
        }
        Err(error) => Err(stop_for(error)),
    }
}

/// Section 6, "Details of sending": a retry posts the same bytes while the
/// envelope's `created_at` is less than this many seconds behind the
/// device's clock. After that the message is signed again.
const SIGN_AGAIN_AFTER_SECONDS: i64 = 5 * 60;

/// True when an envelope whose `created_at` is `signed_at` is to be signed
/// again at `now`: it is 5 minutes or more behind (section 6, "Details of
/// sending"). The hub would soon refuse it as too old (section 8, Checks).
fn is_signed_too_long_ago(signed_at: Timestamp, now: Now) -> bool {
    now.unix_seconds().saturating_sub(signed_at.unix()) >= SIGN_AGAIN_AFTER_SECONDS
}

/// The `created_at` of an envelope that is signed at `now`.
fn signing_time(now: Now) -> Result<Timestamp, Stop> {
    Timestamp::from_unix(now.unix_seconds()).map_err(|_| Stop::failed(reasons::DAMAGED))
}

/// The request bytes to post at `now` for a message that was signed before:
/// `wire` itself while its envelope's `created_at` is less than 5 minutes
/// behind `now`. After that the message is signed again, with the same id,
/// body, blobs, keys and `expires_at` and with `created_at` set to `now`,
/// and the new bytes are stored before they are returned (section 6,
/// "Details of sending"; section 8, "Sender retries").
///
/// The body is the one that was encrypted when the message was first
/// signed. The header inside it keeps the time the message was written.
/// No key is made or sent: the ratchet state is not touched.
async fn signed_lately(core: &Core, wire: &[u8], now: Now) -> Result<Vec<u8>, Stop> {
    let damaged = |_| Stop::failed(reasons::DAMAGED);
    // These are the bytes this device signed and stored.
    let posted: WireMessage = serde_json::from_slice(wire).map_err(damaged)?;
    let envelope: Envelope = serde_json::from_slice(&posted.signed.envelope).map_err(damaged)?;
    if !is_signed_too_long_ago(envelope.created_at, now) {
        return Ok(wire.to_vec());
    }
    let again = Envelope {
        created_at: signing_time(now)?,
        ..envelope
    };
    let mut tx = core.store().begin().await?;
    let wire = sign_and_store(core, &mut tx, &again, posted.body).await?;
    // Committed before a byte of it is posted.
    tx.commit().await?;
    Ok(wire)
}

/// After the hub answered `id_conflict` to `wire`: the hub may hold an
/// earlier signing of this message whose answer never arrived (section 6,
/// "Details of sending"). The message is fetched, and it is taken for sent
/// when the envelope the hub holds verifies under this device's key, is the
/// envelope of this message, and names the `body_sha256` of the body this
/// device posts. The envelope the hub holds is then the one the recipient
/// gets, so it takes the place of the one in this device's store. Returns
/// the state the hub has the message in.
///
/// Otherwise the refusal is final, with the hub's code `id_conflict`: the
/// id is in use for something this device did not sign, or the hub does not
/// show this device the message. When the hub cannot be asked, the message
/// stays queued, and the next try posts and asks again.
async fn held_by_the_hub(
    core: &Core,
    message: &Message,
    wire: &[u8],
) -> Result<MessageState, Stop> {
    let conflict = || Stop::failed(codes::ID_CONFLICT);
    let detail = match core.hub().message(&message.id).await {
        Ok(detail) => detail,
        Err(error) if is_tried_again(&error) => return Err(stop_for(error)),
        Err(_) => return Err(conflict()),
    };
    let posted: WireMessage =
        serde_json::from_slice(wire).map_err(|_| Stop::failed(reasons::DAMAGED))?;
    let held = SignedEnvelope {
        envelope: detail.envelope.0,
        sig: detail.sig,
    };
    // Verified over the exact bytes the hub gave, before any field of them
    // is used (section 11, requirement 3).
    let Ok(envelope) = held.verify_with_key(&core.signing_key().verifying_key()) else {
        return Err(conflict());
    };
    // Compared as hashes, in constant time (section 6, Comparisons).
    let same_message = detail.id == message.id
        && envelope.id == message.id
        && envelope.from_device == *core.device_id()
        && envelope.body_sha256.matches(&posted.body);
    if !same_message {
        return Err(conflict());
    }
    let mut tx = core.store().begin().await?;
    tx.set_message_envelope(&message.id, &held, envelope.created_at)
        .await?;
    tx.commit().await?;
    Ok(detail.state)
}

/// Posts the request bytes and returns the state the hub answers.
async fn post(core: &Core, id: &MessageId, wire: &[u8]) -> Result<MessageState, HubError> {
    let accepted = core.hub().submit_message(wire).await?;
    if accepted.id != *id {
        // Not an answer to this message: nothing is known about it.
        return Err(HubError::Unexpected {
            method: "POST",
            path: "/v1/messages".to_owned(),
            status: 200,
            reason: "it names another message than the one posted".to_owned(),
        });
    }
    Ok(accepted.state)
}

/// The verified device lists a message is encrypted to (section 6, Sending,
/// step 1).
struct Lists {
    /// The recipient's list. `None` for a message to the own account, whose
    /// recipients are the own other devices.
    recipient: Option<Verified>,
    own: Verified,
}

impl Lists {
    /// Fetches and verifies the recipient's list and the own one.
    ///
    /// When the hub serves another list than the one this device holds under
    /// the same version, the list this device holds is the one encrypted to
    /// (section 4: "the client keeps the list it has"). So a device that the
    /// account revoked is not encrypted to again because a hub brought an
    /// older list back and had a new version made from it.
    async fn fetch(core: &Core, message: &Message) -> Result<Self, ListError> {
        let own = lists::own_in_use(core).await?;
        let recipient = match message.direction {
            Direction::Own => None,
            Direction::Sent | Direction::Incoming => {
                Some(lists::contact_in_use(core, message.peer.handle()).await?)
            }
        };
        Ok(Self { recipient, own })
    }

    /// The devices that get the message key (section 6, "Who gets a key"):
    /// every device of the recipient, and the own other devices. Never this
    /// device itself: it already holds the key.
    fn targets(&self, core: &Core) -> Vec<Target> {
        let mut targets: Vec<Target> = Vec::new();
        let mut add = |list: &Verified, required: bool| {
            for device in &list.list().devices {
                let own_device =
                    list.list().handle == *core.handle() && device.id == *core.device_id();
                let named = targets.iter().any(|target| target.device.id == device.id);
                if !own_device && !named {
                    targets.push(Target {
                        account: list.list().handle.clone(),
                        device: device.clone(),
                        required,
                    });
                }
            }
        };
        match &self.recipient {
            Some(recipient) => {
                add(recipient, true);
                add(&self.own, false);
            }
            // To the own account, the own other devices are the recipient's.
            None => add(&self.own, true),
        }
        targets
    }

    /// True when the device a message names as its target is on the
    /// recipient's list: the own list for a message to the own account. A
    /// message without a target names none, and passes.
    fn name_the_target_of(&self, message: &Message) -> bool {
        let recipient = self.recipient.as_ref().unwrap_or(&self.own);
        message
            .to_device
            .as_ref()
            .is_none_or(|device| recipient.has_device(device))
    }

    /// The entry of a device on either list, with its account: the
    /// recipient's list first.
    fn device(&self, core: &Core, id: &DeviceId) -> Option<Target> {
        self.targets(core)
            .into_iter()
            .find(|target| target.device.id == *id)
    }
}

/// One device that is to get the message key.
#[derive(Clone)]
struct Target {
    /// The account whose verified list names the device.
    account: Handle,
    /// The device's entry on that list.
    device: Device,
    /// True for a device of the recipient: when it cannot be reached, the
    /// send fails. An own other device that cannot be reached is left out
    /// (section 6, "Details of sending").
    required: bool,
}

impl Target {
    fn peer(&self) -> Peer<'_> {
        Peer {
            account: &self.account,
            device: &self.device.id,
        }
    }
}

/// A target, with the bundle to start its session from when it has none.
struct Planned {
    target: Target,
    bundle: Option<PreKeyBundle>,
}

/// Builds and signs the envelope of a message that is queued, and stores the
/// exact request bytes. Returns them.
///
/// The envelope's `created_at` is the time the message was written, as its
/// header says, while that is less than 5 minutes behind `now`, and `now`
/// after that: see "When an envelope is signed" in the module's
/// documentation.
///
/// Slow attachment uploads run without holding `exclusive`.
async fn prepare(
    core: &Core,
    message: &Message,
    now: Now,
    exclusive: &mut Option<Exclusive>,
) -> Result<Vec<u8>, Stop> {
    let key = stored_key(core, &message.id)
        .await?
        .ok_or_else(|| Stop::failed(reasons::DAMAGED))?;
    let lists = Lists::fetch(core, message).await.map_err(stop_for_list)?;
    // Section 7, Targets: a device that is not on the recipient's verified
    // list is refused before anything is sent. The device was on the list
    // the draft was read against, and may have left the account since.
    if !lists.name_the_target_of(message) {
        return Err(Stop::failed(reasons::TARGET_GONE));
    }

    let (home, id) = (core.home().clone(), message.id.clone());
    let (header, markdown) = blocking(move || read_outbox_message(&home, &id)).await??;
    if !is_the_composed_message(core, message, &header) {
        return Err(Stop::failed(reasons::OUTBOX_FILES));
    }
    // Section 6, Sending, step 2: encrypt the body and each attachment, and
    // upload the attachments as blobs.
    let body = encrypt_body(&key, &message.id, &markdown);
    let (blobs, lists) = if header.attachments.is_empty() {
        (Vec::new(), lists)
    } else {
        let _ = exclusive.take();
        let uploaded = upload_files(core, &header, &key).await;
        *exclusive = Some(core.exclusive().await);
        let blobs = uploaded?;
        let current = {
            let mut tx = core.store().begin().await?;
            tx.outbox_entry(&message.id).await?
        };
        if let Some(current) = current
            && !current.body.is_empty()
        {
            return Ok(current.body);
        }
        let lists = Lists::fetch(core, message).await.map_err(stop_for_list)?;
        if !lists.name_the_target_of(message) {
            return Err(Stop::failed(reasons::TARGET_GONE));
        }
        (blobs, lists)
    };

    // Step 3: the key for each device, the envelope, and its signature.
    let planned = plan_keys(core, lists.targets(core), &key, now).await?;
    let mut tx = core.store().begin().await?;
    let keys = seal_keys(core, &mut tx, planned, &key, now).await?;
    let mut envelope = Envelope::for_message(&header, core.device_id().clone(), &body, blobs, keys)
        .map_err(|_| Stop::failed(reasons::DAMAGED))?;
    // A message that could not be signed until now, because the hub was out
    // of reach, is not signed with a time the hub would refuse as too old
    // (section 8, "Sender retries"). The header keeps the time it was
    // written.
    if is_signed_too_long_ago(envelope.created_at, now) {
        envelope.created_at = signing_time(now)?;
    }
    let wire = sign_and_store(core, &mut tx, &envelope, body).await?;
    tx.remove_meta(&uploaded_blobs_name(&message.id)).await?;
    // Committed before a byte of it is posted (section 6, "One writer").
    tx.commit().await?;
    Ok(wire)
}

/// When `POST /v1/messages` fails with `not_uploaded` while attachment files
/// still exist in `outbox/<id>/files/`, clears any stale uploaded-blob cache,
/// re-uploads the files once outside the processing lock, and re-signs the
/// envelope keeping its sealed keys.
async fn reupload_after_not_uploaded(
    core: &Core,
    message: &Message,
    wire: &[u8],
    now: Now,
    exclusive: &mut Option<Exclusive>,
) -> Result<Option<Vec<u8>>, Stop> {
    let key = stored_key(core, &message.id)
        .await?
        .ok_or_else(|| Stop::failed(reasons::DAMAGED))?;
    let (home, id) = (core.home().clone(), message.id.clone());
    let expected_files = message.attachment_sizes.len();
    let header = blocking(move || -> Result<Option<Header>, Stop> {
        let Ok((header, _)) = read_outbox_message(&home, &id) else {
            return Ok(None);
        };
        if header.attachments.len() != expected_files {
            return Ok(None);
        }
        let dir = home.outbox_files_dir(&id);
        let all_exist = header.attachments.iter().all(|attachment| {
            fs::symlink_metadata(dir.join(&attachment.name)).is_ok_and(|meta| meta.is_file())
        });
        Ok(all_exist.then_some(header))
    })
    .await??;
    let Some(header) = header else {
        return Ok(None);
    };
    if !is_the_composed_message(core, message, &header) {
        return Err(Stop::failed(reasons::OUTBOX_FILES));
    }
    let damaged = |_| Stop::failed(reasons::DAMAGED);
    let posted: WireMessage = serde_json::from_slice(wire).map_err(damaged)?;
    let envelope: Envelope = serde_json::from_slice(&posted.signed.envelope).map_err(damaged)?;

    {
        let mut tx = core.store().begin().await?;
        tx.remove_meta(&uploaded_blobs_name(&message.id)).await?;
        tx.commit().await?;
    }
    let _ = exclusive.take();
    let uploaded = upload_files(core, &header, &key).await;
    *exclusive = Some(core.exclusive().await);
    let blobs = uploaded?;

    let mut refreshed = Envelope { blobs, ..envelope };
    if is_signed_too_long_ago(refreshed.created_at, now) {
        refreshed.created_at = signing_time(now)?;
    }
    let mut tx = core.store().begin().await?;
    let rebuilt = sign_and_store(core, &mut tx, &refreshed, posted.body).await?;
    tx.remove_meta(&uploaded_blobs_name(&message.id)).await?;
    tx.commit().await?;
    Ok(Some(rebuilt))
}

/// Signs an envelope with the device's signing key and writes the request
/// bytes to the outbox entry and the envelope to the message's row, in the
/// transaction that holds the ratchet steps of its keys.
async fn sign_and_store(
    core: &Core,
    tx: &mut Tx,
    envelope: &Envelope,
    body: Vec<u8>,
) -> Result<Vec<u8>, Stop> {
    let signed = envelope
        .sign(core.signing_key())
        .map_err(|_| Stop::failed(reasons::DAMAGED))?;
    let wire = serde_json::to_vec(&WireMessage {
        signed: signed.clone(),
        body,
    })
    .map_err(|_| Stop::failed(reasons::DAMAGED))?;
    tx.replace_outbox_body(&envelope.id, &wire).await?;
    tx.set_message_envelope(&envelope.id, &signed, envelope.created_at)
        .await?;
    Ok(wire)
}

/// After `stale_devices`: fetches the lists again, keeps the ratchet
/// messages of devices that are still listed, adds one for each device that
/// is new, and signs the envelope again with everything else as it was
/// (section 6, Sending, step 4). Returns the new request bytes, stored.
async fn refit(core: &Core, message: &Message, wire: &[u8], now: Now) -> Result<Vec<u8>, Stop> {
    let damaged = |_| Stop::failed(reasons::DAMAGED);
    // These are the bytes this device signed and stored.
    let posted: WireMessage = serde_json::from_slice(wire).map_err(damaged)?;
    let envelope: Envelope = serde_json::from_slice(&posted.signed.envelope).map_err(damaged)?;
    let key = stored_key(core, &message.id)
        .await?
        .ok_or_else(|| Stop::failed(reasons::DAMAGED))?;

    let lists = Lists::fetch(core, message).await.map_err(stop_for_list)?;
    // The device the message is for left the account: the hub has nothing
    // of the message yet, and it is not sent (section 7, Targets).
    if !lists.name_the_target_of(message) {
        return Err(Stop::failed(reasons::TARGET_GONE));
    }
    let mut keys = BTreeMap::new();
    let mut new = Vec::new();
    for target in lists.targets(core) {
        match envelope.keys.get(&target.device.id) {
            Some(entry) => {
                keys.insert(target.device.id.clone(), entry.clone());
            }
            None => new.push(target),
        }
    }
    if new.is_empty() && keys.len() == envelope.keys.len() {
        // The lists this device can verify name the same devices as before.
        // There is nothing to change, and nothing is signed again.
        return Err(Stop::later(codes::STALE_DEVICES));
    }

    let planned = plan_keys(core, new, &key, now).await?;
    let mut tx = core.store().begin().await?;
    keys.extend(seal_keys(core, &mut tx, planned, &key, now).await?);
    // Everything but the keys stays, `created_at` included.
    let refitted = Envelope { keys, ..envelope };
    let wire = sign_and_store(core, &mut tx, &refitted, posted.body).await?;
    tx.commit().await?;
    Ok(wire)
}

/// The message key a device's store holds for a message.
async fn stored_key(core: &Core, id: &MessageId) -> Result<Option<MessageKey>, StoreError> {
    let mut tx = core.store().begin().await?;
    tx.message_key(id).await
}

/// Reads `outbox/<id>/message.md` back, as [`compose`] wrote it.
fn read_outbox_message(home: &Home, id: &MessageId) -> Result<(Header, Vec<u8>), Stop> {
    let gone = || Stop::failed(reasons::OUTBOX_FILES);
    let markdown = fs::read(home.outbox_message_file(id)).map_err(|_| gone())?;
    let (header, _) = parse_message(&markdown).map_err(|_| gone())?;
    Ok((header, markdown))
}

/// True when the header read back from `outbox/` is the header of the
/// message the store queued: the file was not replaced by another one.
fn is_the_composed_message(core: &Core, message: &Message, header: &Header) -> bool {
    header.id == message.id
        && header.thread == message.thread
        && header.re == message.re
        && header.status == message.status
        && header.from == *core.address()
        && header.to == message.peer
        && header.created == message.created_at
        && header.expires_at().ok() == Some(message.expires_at)
        && header.to_device == message.to_device
        && header.to_session == message.to_session
        && header.from_session == message.from_session
}

/// Where the blobs already uploaded for a queued message are remembered, so
/// that a later attempt does not upload them again.
fn uploaded_blobs_name(id: &MessageId) -> String {
    format!("outbox-blobs/{id}")
}

/// How many encrypted attachments are uploaded to storage concurrently.
const CONCURRENT_BLOB_UPLOADS: usize = 4;

/// Encrypts each attachment and uploads it as a blob, up to
/// [`CONCURRENT_BLOB_UPLOADS`] files at a time. Each confirmed blob is
/// remembered immediately at its attachment slot, so a later attempt resumes
/// only the remaining files.
async fn upload_files(
    core: &Core,
    header: &Header,
    key: &MessageKey,
) -> Result<Vec<BlobRef>, Stop> {
    let name = uploaded_blobs_name(&header.id);
    let mut uploaded: Vec<Option<BlobRef>> = {
        let mut tx = core.store().begin().await?;
        let remembered = tx.meta(&name).await?;
        remembered
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    };
    if uploaded.len() > header.attachments.len() {
        uploaded.clear();
    }
    if uploaded.len() < header.attachments.len() {
        uploaded.resize(header.attachments.len(), None);
    }
    let missing: Vec<(usize, Attachment)> = header
        .attachments
        .iter()
        .enumerate()
        .filter(|(index, _)| uploaded[*index].is_none())
        .map(|(index, attachment)| (index, attachment.clone()))
        .collect();
    if !missing.is_empty() {
        let mut uploads = stream::iter(missing.into_iter().map(|(index, attachment)| async move {
            let path = core
                .home()
                .outbox_files_dir(&header.id)
                .join(&attachment.name);
            let key_bytes = Zeroizing::new(*key.as_bytes());
            let encrypted = blocking(move || {
                let key = MessageKey::from_bytes(*key_bytes);
                encrypt_outbox_file(&path, &attachment, &key, index + 1)
            })
            .await??;
            // A blob id is chosen at random by the uploader (section 6).
            let blob = BlobRef {
                id: BlobId::generate(),
                size: encrypted.len() as u64,
                sha256: Sha256Hex::of(&encrypted),
            };
            let stored = core
                .hub()
                .put_blob(&blob.id, &encrypted)
                .await
                .map_err(stop_for)?;
            if stored.size != blob.size || stored.sha256 != blob.sha256 {
                // The hub holds something else than it was sent.
                return Err(Stop::later(reasons::UNREACHABLE));
            }
            Ok::<_, Stop>((index, blob))
        }))
        .buffer_unordered(CONCURRENT_BLOB_UPLOADS);

        while let Some(done) = uploads.next().await {
            let (index, blob) = done?;
            uploaded[index] = Some(blob);
            let remembered =
                serde_json::to_string(&uploaded).map_err(|_| Stop::failed(reasons::DAMAGED))?;
            let mut tx = core.store().begin().await?;
            tx.set_meta(&name, &remembered).await?;
            tx.commit().await?;
        }
    }
    uploaded
        .into_iter()
        .map(|blob| blob.ok_or_else(|| Stop::failed(reasons::DAMAGED)))
        .collect()
}

/// Reads the copy of an attachment in `outbox/<id>/files/`, checks it
/// against the header, and encrypts it as file `index`, counting from 1.
fn encrypt_outbox_file(
    path: &Path,
    attachment: &Attachment,
    key: &MessageKey,
    index: usize,
) -> Result<Vec<u8>, Stop> {
    let changed = || Stop::failed(reasons::OUTBOX_FILES);
    let content = read_regular_file(path, attachment.size, None).map_err(|_| changed())?;
    // The header promises this size and this hash to the recipient. Hashes
    // are compared in constant time (section 6, Comparisons).
    let same = content.len() as u64 == attachment.size && attachment.sha256.matches(&content);
    if !same {
        return Err(changed());
    }
    encrypt_file(key, index, &content).map_err(|_| Stop::failed(reasons::DAMAGED))
}

/// Finds out which targets have a ratchet session that can be used, and
/// claims a pre-key bundle for each of the others, in one request (section
/// 6, "Starting a session").
///
/// A device of the recipient that cannot be reached stops the send. An own
/// other device that cannot be reached is left out.
async fn plan_keys(
    core: &Core,
    targets: Vec<Target>,
    key: &MessageKey,
    now: Now,
) -> Result<Vec<Planned>, Stop> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    // Each session is tried in a transaction that is rolled back: only
    // whether it works is kept. A session that fails in any way is replaced
    // by one from a fresh bundle.
    let has_session: Vec<bool> = {
        let mut tx = core.store().begin().await?;
        let tried = tx
            .ratchet(|records| {
                let mut works = Vec::with_capacity(targets.len());
                for target in &targets {
                    let outcome = encrypt(
                        core.identity(),
                        core.peer(),
                        target.peer(),
                        target.device.box_pk.as_bytes(),
                        None,
                        key.as_bytes(),
                        records,
                        now.unix_millis(),
                    );
                    match outcome {
                        Ok(_) => works.push(true),
                        Err(SessionError::Store(error)) => {
                            return Err(SessionError::Store(error));
                        }
                        Err(_) => works.push(false),
                    }
                }
                Ok(works)
            })
            .await?;
        tx.rollback().await?;
        tried
    };

    let wanted: Vec<DeviceId> = targets
        .iter()
        .zip(&has_session)
        .filter(|(_, has)| !**has)
        .map(|(target, _)| target.device.id.clone())
        .collect();
    let mut bundles = if wanted.is_empty() {
        BTreeMap::new()
    } else {
        core.hub()
            .claim_keys(&wanted)
            .await
            .map_err(stop_for)?
            .bundles
    };

    let mut planned = Vec::with_capacity(targets.len());
    for (target, has) in targets.into_iter().zip(has_session) {
        if has {
            planned.push(Planned {
                target,
                bundle: None,
            });
            continue;
        }
        // A device with no upload is left out of the hub's answer.
        let bundle = match bundles.remove(&target.device.id) {
            None => Err(reasons::NO_PREKEYS),
            Some(claimed) => {
                usable_bundle(&claimed, &target.device.sign_pk).ok_or(reasons::BAD_PREKEYS)
            }
        };
        match bundle {
            Ok(bundle) => planned.push(Planned {
                target,
                bundle: Some(bundle),
            }),
            Err(reason) if target.required => return Err(Stop::failed(reason)),
            Err(_) => {}
        }
    }
    Ok(planned)
}

/// Verifies a claimed pre-key upload and picks the keys the hub named.
///
/// The upload's signature is checked with the device's `sign_pk` from the
/// verified device list before any key in it is used, so the hub cannot swap
/// keys (section 6, "Pre-keys"). libsignal checks its own signatures on the
/// signed keys against the device's `box_pk` when it processes the bundle.
/// `None` when the upload does not verify or does not hold the keys named.
fn usable_bundle(claimed: &ClaimedBundle, sign_pk: &VerifyingKey) -> Option<PreKeyBundle> {
    let upload = claimed.upload().verify(sign_pk).ok()?;
    let signed = |key: &SignedPreKey| SignedPublicKey {
        id: key.id,
        key: key.key.0.clone(),
        sig: key.sig.0.clone(),
    };
    let prekey = match claimed.prekey {
        Some(id) => {
            let key = upload.prekeys.iter().find(|key| key.id == id)?;
            Some(PublicKey {
                id: key.id,
                key: key.key.0.clone(),
            })
        }
        None => None,
    };
    // A one-time post-quantum key, or the last-resort one when none was left.
    let pq_prekey = upload
        .pq_prekeys
        .iter()
        .chain(std::iter::once(&upload.pq_last_resort))
        .find(|key| key.id == claimed.pq_prekey)?;
    Some(PreKeyBundle {
        signed_prekey: signed(&upload.signed_prekey),
        pq_prekey: signed(pq_prekey),
        prekey,
    })
}

/// Encrypts the message key for every planned device, each through its own
/// ratchet session, as one ratchet operation of `tx`. Nothing of it is kept
/// unless the caller commits.
///
/// libsignal refuses a bundle whose signed keys are not signed by the
/// device's identity key. Such a device cannot be reached: one of the
/// recipient's stops the send, and an own other device is left out and the
/// operation is run again without it.
async fn seal_keys(
    core: &Core,
    tx: &mut Tx,
    mut planned: Vec<Planned>,
    key: &MessageKey,
    now: Now,
) -> Result<BTreeMap<DeviceId, KeyEntry>, Stop> {
    loop {
        let mut failed_at = None;
        let sealed = tx
            .ratchet(|records| {
                let mut keys = BTreeMap::new();
                for (index, plan) in planned.iter().enumerate() {
                    let outcome = encrypt(
                        core.identity(),
                        core.peer(),
                        plan.target.peer(),
                        plan.target.device.box_pk.as_bytes(),
                        plan.bundle.as_ref(),
                        key.as_bytes(),
                        records,
                        now.unix_millis(),
                    );
                    match outcome {
                        Ok(message) => {
                            keys.insert(
                                plan.target.device.id.clone(),
                                KeyEntry {
                                    message_type: message.message_type,
                                    body: B64(message.body),
                                },
                            );
                        }
                        // The error is handed on, so nothing of this
                        // operation is kept.
                        Err(error) => {
                            failed_at = Some(index);
                            return Err(error);
                        }
                    }
                }
                Ok(keys)
            })
            .await;
        match sealed {
            Ok(keys) => return Ok(keys),
            Err(StoreError::Ratchet(SessionError::Store(error))) => {
                return Err(StoreError::Ratchet(SessionError::Store(error)).into());
            }
            Err(StoreError::Ratchet(_)) => {
                let Some(index) = failed_at else {
                    return Err(Stop::failed(reasons::DAMAGED));
                };
                if planned[index].target.required {
                    return Err(Stop::failed(reasons::BAD_PREKEYS));
                }
                planned.remove(index);
            }
            Err(other) => return Err(other.into()),
        }
    }
}

// ----- Re-keying -----

/// Where it is noted that a fresh key was made and counted, from the moment
/// it is made until the hub has answered for it. The note holds nothing of
/// the key.
fn pending_rekey_name(id: &MessageId, device: &DeviceId) -> String {
    format!("rekey/{id}/{device}")
}

/// Sends the key of a message again to one device whose session broke
/// (section 6, "Broken sessions"): discards the session with that device,
/// claims a fresh pre-key bundle, verifies it, encrypts the key through a
/// new session and adds it to the message on the hub. Nothing is sent to
/// any other device.
///
/// The runtime calls this for a message this device sent when the hub shows
/// `rejected:no_key` for a device.
///
/// - [`Rekeyed::Sent`]: the hub has the fresh key.
/// - [`Rekeyed::Refused`]: nothing was sent and calling again changes
///   nothing: the limit of 3 for this device and message is reached, the
///   message is over or still queued, another device sent it, the device is
///   on no verified list or has no usable pre-keys, or the hub refused.
/// - An error with `try_again_later`: the hub could not be reached. Call
///   again later.
///
/// A key whose post the hub never answered may have arrived or not. The
/// next call asks the hub what it shows for the device. When the device no
/// longer asks for a key, the key arrived, and the answer is
/// [`Rekeyed::Sent`] without anything being made or posted. When it still
/// asks, a new key is made and posted, and is counted together with the one
/// before it: the same key is never posted twice.
pub async fn rekey(
    core: &Core,
    id: &MessageId,
    device: &DeviceId,
    now: Now,
) -> Result<Rekeyed, EngineError> {
    let refused = |reason: &str| {
        Ok(Rekeyed::Refused {
            reason: reason.to_owned(),
        })
    };
    let _exclusive = core.exclusive().await;
    let pending_name = pending_rekey_name(id, device);
    let (message, queued, key, sent, pending) = {
        let mut tx = core.store().begin().await?;
        (
            tx.message(id).await?,
            tx.outbox_entry(id).await?.is_some(),
            tx.message_key(id).await?,
            tx.rekey_count(id, device).await?,
            tx.meta(&pending_name).await?,
        )
    };
    let message = message.ok_or(EngineError::NoSuchMessage)?;
    if !message.direction.is_sent() {
        return Err(EngineError::NoSuchMessage);
    }
    if message.from_device != *core.device_id() {
        return refused(reasons::NOT_SENDER);
    }
    if queued {
        return refused(reasons::QUEUED);
    }
    let over = message.hub_state.is_final()
        || message.phase == Phase::Closed
        || message.expires_at.unix() <= now.unix_seconds();
    let Some(key) = key.filter(|_| !over) else {
        forget(core, &pending_name).await?;
        return refused(reasons::MESSAGE_OVER);
    };

    // A key was made and counted before, and the hub never answered for it.
    // What the hub shows for the device tells whether that key arrived.
    let in_flight = pending.is_some();
    if in_flight {
        let detail = match core.hub().message(id).await {
            Ok(detail) => detail,
            Err(error) if is_passing(&error) => return Err(EngineError::HubUnavailable(error)),
            Err(error) => {
                forget(core, &pending_name).await?;
                return refused(error.code().unwrap_or(reasons::NOT_SENT));
            }
        };
        let outcome = detail
            .deliveries
            .as_ref()
            .and_then(|outcomes| outcomes.get(device));
        match outcome.map(|outcome| asks_for_a_key(outcome)) {
            // It did not arrive, or it arrived and the device could not use
            // it either. A new key is made below, and counted with the one
            // before it: the same key is never posted twice, because a
            // device answers once for a key it could not use, and would
            // wait in silence if that key came again.
            Some(true) => {}
            // The device no longer asks for a key: the key arrived.
            Some(false) => {
                forget(core, &pending_name).await?;
                return Ok(Rekeyed::Sent);
            }
            // The hub does not offer the message to that device.
            None => {
                forget(core, &pending_name).await?;
                return refused(reasons::DEVICE_GONE);
            }
        }
    } else if sent >= MAX_REKEYS {
        return refused(reasons::LIMIT_REACHED);
    }

    // Only for a device on the verified current list of the recipient, or of
    // the own account.
    let lists = match Lists::fetch(core, &message).await {
        Ok(lists) => lists,
        Err(ListError::Hub(error)) if is_passing(&error) => {
            return Err(EngineError::HubUnavailable(error));
        }
        Err(ListError::Hub(error)) => return refused(error.code().unwrap_or(reasons::NOT_SENT)),
        Err(ListError::Store(error)) => return Err(error.into()),
        Err(ListError::NotAContact) => return refused(codes::NOT_CONTACTS),
        Err(
            ListError::BadSignature
            | ListError::WrongAccount
            | ListError::RolledBack { .. }
            | ListError::VersionReused { .. }
            | ListError::NotLinked { .. }
            | ListError::Malformed,
        ) => return refused(reasons::DEVICE_LIST),
    };
    let Some(target) = lists.device(core, device) else {
        return refused(reasons::DEVICE_GONE);
    };

    let mut claimed = match core.hub().claim_keys(std::slice::from_ref(device)).await {
        Ok(claimed) => claimed,
        Err(error) if is_passing(&error) => return Err(EngineError::HubUnavailable(error)),
        Err(error) => return refused(error.code().unwrap_or(reasons::NOT_SENT)),
    };
    let Some(claimed) = claimed.bundles.remove(device) else {
        return refused(reasons::NO_PREKEYS);
    };
    let Some(bundle) = usable_bundle(&claimed, &target.device.sign_pk) else {
        return refused(reasons::BAD_PREKEYS);
    };

    // The count, the new session, the fresh ratchet message and the note
    // that a key is on its way are one transaction, so a key is never sent
    // uncounted. A key that follows one the hub never answered for is
    // counted with that one.
    let mut tx = core.store().begin().await?;
    if !in_flight && tx.record_rekey(id, device).await?.is_none() {
        return refused(reasons::LIMIT_REACHED);
    }
    let fresh = tx
        .ratchet(|records| {
            discard_session(target.peer(), records)?;
            encrypt(
                core.identity(),
                core.peer(),
                target.peer(),
                target.device.box_pk.as_bytes(),
                Some(&bundle),
                key.as_bytes(),
                records,
                now.unix_millis(),
            )
        })
        .await;
    let fresh = match fresh {
        Ok(fresh) => fresh,
        Err(StoreError::Ratchet(SessionError::Store(error))) => {
            return Err(StoreError::Ratchet(SessionError::Store(error)).into());
        }
        // libsignal refused the bundle. Nothing was counted or changed.
        Err(StoreError::Ratchet(_)) => return refused(reasons::BAD_PREKEYS),
        Err(other) => return Err(other.into()),
    };
    let entry = KeyEntry {
        message_type: fresh.message_type,
        body: B64(fresh.body),
    };
    tx.set_meta(&pending_name, ON_ITS_WAY).await?;
    tx.commit().await?;

    post_rekey(core, id, device, entry, &pending_name).await
}

/// What the note of a fresh key says while the hub has not answered for it.
const ON_ITS_WAY: &str = "on its way";

/// True when the hub's outcome for a device says that the device could not
/// decrypt its key: `rejected:no_key` (section 6, "Broken sessions").
fn asks_for_a_key(outcome: &str) -> bool {
    outcome.strip_prefix("rejected:") == Some(RejectReason::NoKey.as_str())
}

/// Posts a fresh key, and removes the note that one is on its way once the
/// hub has answered for it.
async fn post_rekey(
    core: &Core,
    id: &MessageId,
    device: &DeviceId,
    entry: KeyEntry,
    pending_name: &str,
) -> Result<Rekeyed, EngineError> {
    let request = RekeyRequest {
        device: device.clone(),
        key: entry,
    };
    let outcome = match core.hub().add_message_key(id, &request).await {
        Ok(()) => Rekeyed::Sent,
        // Section 8: a fourth re-key for one device of one message is
        // `rate_limited`, and stays refused.
        Err(error) if error.is_code(codes::RATE_LIMITED) => Rekeyed::Refused {
            reason: reasons::LIMIT_REACHED.to_owned(),
        },
        // It stays noted that a key is on its way. The next call finds out
        // from the hub whether it arrived.
        Err(error) if is_passing(&error) => return Err(EngineError::HubUnavailable(error)),
        // Also the answer for a key the hub took in before its answer was
        // lost: that device no longer asks for one.
        Err(error) => Rekeyed::Refused {
            reason: error.code().unwrap_or(reasons::NOT_SENT).to_owned(),
        },
    };
    forget(core, pending_name).await?;
    Ok(outcome)
}

/// Removes a note from the store.
async fn forget(core: &Core, name: &str) -> Result<(), StoreError> {
    let mut tx = core.store().begin().await?;
    if tx.remove_meta(name).await? {
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_starts_at_one_second_doubles_and_stops_at_five_minutes() {
        for failures in 0..200 {
            let nominal = if failures < 9 {
                1_000u64 << failures
            } else {
                300_000
            };
            for _ in 0..50 {
                let delay = backoff(failures);
                assert!(
                    (nominal * 3 / 4..=nominal).contains(&delay),
                    "after {failures} failures: {delay} ms"
                );
            }
        }
        assert!(backoff(u32::MAX) <= 300_000);
        // The jitter is there: fifty waits are not all the same.
        let waits: std::collections::BTreeSet<u64> = (0..50).map(|_| backoff(8)).collect();
        assert!(waits.len() > 1);
    }

    #[test]
    fn progress_is_read_from_the_outbox_entry() {
        let id = MessageId::generate(1_795_428_900_000);
        let entry = |next_attempt_at, last_error: Option<&str>| OutboxEntry {
            id: id.clone(),
            body: Vec::new(),
            attempts: 1,
            next_attempt_at,
            last_error: last_error.map(str::to_owned),
        };
        assert_eq!(progress_of(None), Progress::OnHub);
        assert_eq!(progress_of(Some(&entry(0, None))), Progress::Queued);
        assert_eq!(
            progress_of(Some(&entry(NEVER - 1, Some("unreachable")))),
            Progress::Queued
        );
        assert_eq!(
            progress_of(Some(&entry(NEVER, Some("bad_request")))),
            Progress::Unsent {
                reason: "bad_request".to_owned()
            }
        );
    }

    #[test]
    fn debug_output_of_a_draft_shows_no_subject_no_body_and_no_path() {
        let mut draft = Draft::new("elena", "SUBJECT-MARKER", "BODY-MARKER");
        draft.files = vec![PathBuf::from("/work/PATH-MARKER.csv")];
        draft.restrict_to = Some(PathBuf::from("/work/FOLDER-MARKER"));
        let shown = format!("{draft:?}");
        assert!(!shown.contains("MARKER"), "{shown}");
        assert!(shown.contains("body_bytes: 11"), "{shown}");
        assert!(shown.contains("files: 1"), "{shown}");
    }

    #[test]
    fn an_error_names_a_file_by_its_place() {
        assert_eq!(Nth(1, 1).to_string(), "the file");
        assert_eq!(Nth(2, 3).to_string(), "file 2 of 3");
    }

    #[test]
    fn a_file_is_read_up_to_the_limit_and_only_if_it_is_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("data.bin");
        fs::write(&file, b"12345").unwrap();

        assert_eq!(read_regular_file(&file, 5, None).unwrap(), b"12345");
        assert_eq!(read_regular_file(&file, 4, None), Err(Unread::TooLarge));
        assert_eq!(read_regular_file(dir.path(), 5, None), Err(Unread::Failed));
        let missing = dir.path().join("missing");
        assert_eq!(read_regular_file(&missing, 5, None), Err(Unread::Failed));
    }

    /// Section 10, "Other rules": the path is resolved again once the file
    /// is open, so a path that was made to lead elsewhere after it was
    /// checked is not read.
    #[cfg(unix)]
    #[test]
    fn a_path_that_leads_elsewhere_once_the_file_is_open_is_not_read() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let (work, elsewhere) = (root.join("work"), root.join("elsewhere"));
        fs::create_dir_all(work.join("sub")).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        fs::create_dir(root.join("handoff")).unwrap();
        let bounds = Bounds::resolve(&work, &root.join("handoff")).unwrap();
        let inside = work.join("sub/inside.txt");
        let secret = elsewhere.join("secret.txt");
        fs::write(&inside, b"inside").unwrap();
        fs::write(&secret, b"secret").unwrap();

        // A path that resolves to itself inside the folder is read.
        assert_eq!(
            read_regular_file(&inside, 100, Some(&bounds)).unwrap(),
            b"inside"
        );

        // The folder on the way is swapped for a link that leads out: what
        // is opened through the checked path is now the secret.
        fs::rename(work.join("sub"), work.join("moved")).unwrap();
        symlink(&elsewhere, work.join("sub")).unwrap();
        fs::write(elsewhere.join("inside.txt"), b"secret").unwrap();
        assert_eq!(
            read_regular_file(&inside, 100, Some(&bounds)),
            Err(Unread::Elsewhere(Barred::OutsideTheWorkingDirectory))
        );
        // Without a folder to stay inside, as for the CLI, the path is read
        // as it stands.
        assert_eq!(read_regular_file(&inside, 100, None).unwrap(), b"secret");

        // A file that was opened, and whose path was then put back to name
        // another file: it is not the file the path names.
        let opened = fs::metadata(&secret).unwrap();
        let named = work.join("moved/inside.txt");
        assert!(still_inside(&named, &opened, &bounds).is_err());
        assert!(still_inside(&named, &fs::metadata(&named).unwrap(), &bounds).is_ok());
        // And a path that resolves to itself, but outside the folder.
        assert!(still_inside(&secret, &opened, &bounds).is_err());
    }

    /// A working directory with the handoff folder inside it, as a session
    /// has that was started in the folder above the handoff folder. Returns
    /// the temporary folder, the working directory and the handoff folder,
    /// the last two with every symbolic link followed.
    #[cfg(unix)]
    fn work_above_the_handoff_folder() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let work = fs::canonicalize(dir.path()).unwrap();
        let handoff = work.join("handoff");
        fs::create_dir_all(handoff.join("inbox/msg_x/files")).unwrap();
        fs::write(handoff.join("device.key"), b"the storage key").unwrap();
        fs::write(handoff.join("inbox/msg_x/files/a.txt"), b"received").unwrap();
        fs::write(work.join("beside.txt"), b"beside").unwrap();
        (dir, work, handoff)
    }

    /// Section 10, "Other rules": "A path that resolves inside the handoff
    /// folder is refused as well, wherever the session works." The working
    /// directory is judged first, and then the handoff folder.
    #[cfg(unix)]
    #[test]
    fn a_session_cannot_send_a_file_from_the_handoff_folder_wherever_it_works() {
        let (_dir, work, handoff) = work_above_the_handoff_folder();
        let received = handoff.join("inbox/msg_x/files");
        let in_the_folder = [
            handoff.join("device.key"),
            received.join("a.txt"),
            // The folder itself, and a path that is not there.
            handoff.clone(),
            handoff.join("no-such-file"),
        ];

        // The session works above the handoff folder, in it, and inside it.
        for start in [&work, &handoff, &received] {
            let bounds = Bounds::resolve(start, &handoff).unwrap();
            for path in &in_the_folder {
                let expected = if path.starts_with(start) {
                    Barred::InTheHandoffFolder
                } else {
                    Barred::OutsideTheWorkingDirectory
                };
                assert_eq!(bounds.judge(path), Err(expected), "{path:?} from {start:?}");
            }
        }
        let bounds = Bounds::resolve(&work, &handoff).unwrap();
        assert_eq!(bounds.judge(&work.join("beside.txt")), Ok(()));
        // A folder beside the handoff folder whose name starts like its
        // name is another folder.
        fs::create_dir(work.join("handoff-notes")).unwrap();
        assert_eq!(bounds.judge(&work.join("handoff-notes/a.txt")), Ok(()));
        assert_eq!(
            bounds.judge(Path::new("/etc/hosts")),
            Err(Barred::OutsideTheWorkingDirectory)
        );

        // Both refusals name the file by its place, and point to the CLI.
        let said = barred(&Nth(2, 3), Barred::InTheHandoffFolder);
        assert_eq!(said.code, ErrorCode::Invalid);
        assert_eq!(
            said.message,
            "file 2 of 3 is in the handoff folder, which holds this device's keys and its \
             store. A session can send nothing from that folder. To send it, run `handoff send` \
             in a terminal."
        );
        let said = barred(&Nth(1, 1), Barred::OutsideTheWorkingDirectory);
        assert_eq!(
            said.message,
            "the file is outside the working directory of this session. To send it, run \
             `handoff send` in a terminal."
        );
    }

    /// The files are picked by the same rule: for a session, with a working
    /// directory, and not for the CLI, without one.
    #[cfg(unix)]
    #[test]
    fn a_session_picks_no_file_from_the_handoff_folder_and_the_terminal_may() {
        use std::os::unix::fs::symlink;

        let (_dir, work, handoff) = work_above_the_handoff_folder();
        symlink(handoff.join("device.key"), work.join("notes.txt")).unwrap();
        symlink(&handoff, work.join("a-folder")).unwrap();
        let refused = |files: &[PathBuf], restrict_to: &Path| {
            pick_files(files, Some(restrict_to), &handoff)
                .map(|(picked, _)| picked.len())
                .unwrap_err()
                .message
        };

        for file in [
            PathBuf::from("handoff/device.key"),
            handoff.join("device.key"),
            PathBuf::from("notes.txt"),
            PathBuf::from("a-folder/device.key"),
            PathBuf::from("handoff/inbox/msg_x/files/a.txt"),
        ] {
            let said = refused(std::slice::from_ref(&file), &work);
            assert!(
                said.starts_with("the file is in the handoff folder"),
                "{file:?}: {said}"
            );
        }
        let said = refused(&[PathBuf::from("device.key")], &handoff);
        assert!(
            said.starts_with("the file is in the handoff folder"),
            "{said}"
        );
        let said = refused(
            &[PathBuf::from("beside.txt"), PathBuf::from("notes.txt")],
            &work,
        );
        assert!(
            said.starts_with("file 2 of 2 is in the handoff folder"),
            "{said}"
        );

        // A file beside the folder is picked, with where it may lie.
        let (picked, bounds) =
            pick_files(&[PathBuf::from("beside.txt")], Some(&work), &handoff).unwrap();
        assert_eq!(picked[0].path, work.join("beside.txt"));
        let bounds = bounds.unwrap();
        assert_eq!((&bounds.work, &bounds.handoff), (&work, &handoff));
        // The CLI is not restricted: it picks the same file by its whole
        // path, and nothing is held against any folder.
        let (picked, bounds) = pick_files(&[handoff.join("device.key")], None, &handoff).unwrap();
        assert_eq!(picked[0].path, handoff.join("device.key"));
        assert!(bounds.is_none());
    }

    /// Fail closed: when the handoff folder cannot be resolved, there is
    /// nothing to hold a path against, and a session sends no file. A
    /// message without files has nothing to do with any folder.
    #[cfg(unix)]
    #[test]
    fn a_session_sends_no_file_when_the_handoff_folder_cannot_be_resolved() {
        let (_dir, work, handoff) = work_above_the_handoff_folder();
        let missing = work.join("no-such-folder");
        let beside = [PathBuf::from("beside.txt")];

        let refused = pick_files(&beside, Some(&work), &missing)
            .map(|(picked, _)| picked.len())
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Invalid);
        assert_eq!(
            refused.message,
            "the handoff folder of this device cannot be found, so a session can send no file. \
             To send a file, run `handoff send` in a terminal."
        );
        assert!(Bounds::resolve(&work, &missing).is_err());
        assert!(Bounds::resolve(&missing, &handoff).is_err());
        assert!(pick_files(&[], Some(&work), &missing).is_ok());
        // The CLI does not look at the folder.
        assert!(pick_files(&[work.join("beside.txt")], None, &missing).is_ok());
    }

    /// Section 10, "Other rules", at the second look: a file that is
    /// swapped for a symbolic link into the handoff folder after it was
    /// checked, or whose folder is, is not read.
    #[cfg(unix)]
    #[test]
    fn a_file_swapped_for_a_link_into_the_handoff_folder_is_not_read() {
        use std::os::unix::fs::symlink;

        let (_dir, work, handoff) = work_above_the_handoff_folder();
        let bounds = Bounds::resolve(&work, &handoff).unwrap();
        fs::create_dir(work.join("sub")).unwrap();
        let checked = work.join("sub/notes.txt");
        fs::write(&checked, b"notes").unwrap();
        fs::write(handoff.join("notes.txt"), b"not for a session").unwrap();
        assert_eq!(bounds.judge(&checked), Ok(()));
        assert_eq!(
            read_regular_file(&checked, 100, Some(&bounds)).unwrap(),
            b"notes"
        );

        // The file is swapped for a link to the storage key.
        fs::remove_file(&checked).unwrap();
        symlink(handoff.join("device.key"), &checked).unwrap();
        assert_eq!(
            read_regular_file(&checked, 100, Some(&bounds)),
            Err(Unread::Elsewhere(Barred::InTheHandoffFolder))
        );
        // The folder on the way is swapped for a link to the handoff
        // folder.
        fs::remove_file(&checked).unwrap();
        fs::remove_dir(work.join("sub")).unwrap();
        symlink(&handoff, work.join("sub")).unwrap();
        assert_eq!(
            read_regular_file(&checked, 100, Some(&bounds)),
            Err(Unread::Elsewhere(Barred::InTheHandoffFolder))
        );
        // The file of the handoff folder that was opened through the
        // swapped path is not one a session may send, by its own path
        // either.
        let opened = fs::metadata(handoff.join("notes.txt")).unwrap();
        assert_eq!(
            still_inside(&handoff.join("notes.txt"), &opened, &bounds),
            Err(Barred::InTheHandoffFolder)
        );
    }

    /// The handoff folder is the folder itself, by whatever path it is
    /// reached. On macOS the data volume has a second path that no symbolic
    /// link is part of, so that resolving a path leaves it as it is.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_handoff_folder_is_known_by_its_second_path_on_the_data_volume() {
        let (_dir, work, handoff) = work_above_the_handoff_folder();
        let second = Path::new("/System/Volumes/Data").join(work.strip_prefix("/").unwrap());
        // Only where the temporary folder is on the data volume.
        let same = fs::canonicalize(&second).is_ok_and(|resolved| resolved == second)
            && second.join("handoff/device.key").is_file();
        if !same {
            return;
        }
        let bounds = Bounds::resolve(&second, &handoff).unwrap();
        assert_eq!(bounds.work, second);
        assert_eq!(bounds.handoff, handoff);
        for path in [
            second.join("handoff/device.key"),
            second.join("handoff/inbox/msg_x/files/a.txt"),
            second.join("handoff"),
        ] {
            assert!(!path.starts_with(&handoff));
            assert_eq!(
                bounds.judge(&path),
                Err(Barred::InTheHandoffFolder),
                "{path:?}"
            );
        }
        assert_eq!(bounds.judge(&second.join("beside.txt")), Ok(()));
    }

    #[test]
    fn what_the_hub_answers_decides_between_later_and_final() {
        let api = |status, code: &str| HubError::Api {
            method: "POST",
            path: "/v1/messages".to_owned(),
            status,
            code: code.to_owned(),
            message: String::new(),
        };
        let reason = |stop| match stop {
            Stop::Later(reason) => format!("later:{reason}"),
            Stop::Failed(reason) => format!("failed:{reason}"),
            Stop::Broken(_) => "broken".to_owned(),
        };
        // Section 8, "Sender retries": unreachable, a 5xx, rate_limited and
        // unauthorized are tried again. Every other refusal is final.
        assert_eq!(
            reason(stop_for(api(429, "rate_limited"))),
            "later:rate_limited"
        );
        assert_eq!(reason(stop_for(api(500, "internal"))), "later:internal");
        assert_eq!(reason(stop_for(api(503, "internal"))), "later:internal");
        // A clock that is off can be set right.
        assert_eq!(
            reason(stop_for(api(401, "unauthorized"))),
            "later:unauthorized"
        );
        for (status, code) in [
            (400, "bad_request"),
            (403, "not_contacts"),
            (403, "forbidden"),
            (409, "id_conflict"),
            (409, "closed"),
            (413, "too_large"),
        ] {
            assert_eq!(
                reason(stop_for(api(status, code))),
                format!("failed:{code}")
            );
        }
        let unreachable = HubError::Unreachable {
            method: "POST",
            path: "/v1/messages".to_owned(),
            reason: "the connection could not be opened".to_owned(),
        };
        assert_eq!(reason(stop_for(unreachable)), "later:unreachable");
        let not_the_hub = HubError::Unexpected {
            method: "POST",
            path: "/v1/messages".to_owned(),
            status: 200,
            reason: "the body is not the expected JSON".to_owned(),
        };
        assert_eq!(reason(stop_for(not_the_hub)), "later:unreachable");
        let not_sent = HubError::NotSent {
            reason: "the request body is larger than 1 MiB".to_owned(),
        };
        assert_eq!(reason(stop_for(not_sent)), "failed:not_sent");
    }
}
