//! Invites, pins and removals (section 4, Contacts).
//!
//! Two accounts become contacts through an invite link that carries a
//! secret the hub never sees. Each side proves its handle and its account
//! key to the other with that secret, and each side then signs a pin: the
//! record that one of its devices verified the other account's key. The
//! hub stores the pins so that an account's other devices can fetch them.
//!
//! Removing a contact is signed as well. The device a person removes a
//! contact on signs a removal, and the hub stores it in the place of the
//! pin, so that the account's other devices drop the contact too.
//!
//! # What is trusted
//!
//! - An account key is pinned only after the proof made with the invite
//!   secret was checked, and before that nothing the hub says about the
//!   invite is used.
//! - A pin from the hub is accepted only if its signature verifies over the
//!   exact bytes received, with the key of the device it names as signer,
//!   that device is on the own current verified device list, and the pin's
//!   owner is the own account. A pin that fails is ignored, and logged by
//!   its reason code.
//! - A pin is only ever signed again after it has passed that same check.
//! - A handle that is a contact keeps the key this device pinned for it. An
//!   invite, an acceptance or a pin from the hub that names another key for
//!   it is refused, and logged by its reason code: that a handle belongs to
//!   a key is only ever the hub's word. A person who means to replace a
//!   contact removes it first.
//! - A removal from the hub is accepted only if its signature verifies over
//!   the exact bytes received, with the key of the device it names as
//!   signer, that device is on the own current verified device list, and the
//!   removal's owner is the own account. One that fails is ignored, and
//!   logged by its reason code. One that passes drops the contact and is
//!   remembered, as if the person had removed the contact on this device.
//! - A contact that was removed stays removed, whether a person removed it
//!   on this device or on another one of the account. The device remembers
//!   the removal's `removed_at`, and passes over every pin for that handle
//!   whose `created_at` is not later: the hub only has to keep the pin a
//!   removal replaced, and serve it again. A new invite makes a later pin.
//! - A removal is only ever signed again after it has passed that same
//!   check.
//!
//! # `invites.json`
//!
//! The secrets of the invites this device made and nobody has accepted yet
//! (section 9, Local files). Mode 0600, written atomically:
//!
//! ```json
//! {"invites":[{"id":"<32 hex characters>","secret":"<base64url>","expires_at":"2026-12-03T10:00:00Z"}]}
//! ```
//!
//! Once an invite was used and the acceptor's proof checked, its record
//! also holds `used_by`, `{"handle", "account_pk", "at"}`: a connection that
//! waits for a person's approval on this device (section 9, "A connection
//! that waits").
//!
//! # A person approves every pin
//!
//! Neither side pins on the word of a link alone (section 4, Contacts;
//! section 11, requirement 15). The acceptor's device is asked to add a link
//! only with the handle a person approved after [`check`] named it, and
//! refuses a link that names another. The inviter's device pins nobody when
//! it finds an invite used: it records the acceptor, and pins only when
//! [`approve`] is asked with the handle a person approved.
//!
//! # The order of the steps, and what a failure half way leaves
//!
//! Accepting a link (`add`): the invite is fetched and its proof checked,
//! then the pin for the inviter is stored on the hub, then the own proof is
//! uploaded, which uses the invite up, then the contact is stored here and
//! its device list fetched.
//!
//! - The pin comes before the proof. Were it the other way round, a failure
//!   in between would leave the invite used up and no pin anywhere, with no
//!   way to try again.
//! - A failure before the pin is stored leaves nothing. Trying again works.
//! - When the hub refuses the proof for good, because someone else used the
//!   invite a moment before, the pin is taken off the hub again: a signed
//!   removal is stored in its place.
//! - When the answer to the proof does not arrive, the hub may or may not
//!   have taken it. The pin stays on the hub and the contact is stored
//!   here, because the inviter's key was verified either way, and the
//!   request fails. Trying again finishes it if the invite is still open.
//!   If it is not, the first try did go through and the inviter's device
//!   pins this account when it next looks.
//! - A failure after the proof is repaired by the next round of catching
//!   up, which makes the local contacts equal to the pins on the hub.
//!
//! The inviter's side (`process_invites`) is safe to repeat as a whole:
//! the secret is dropped only once the pin is on the hub and in the store.

use std::collections::BTreeMap;
use std::fs;
use std::io;

use handoff_core::Error as CoreError;
use handoff_core::api::ContactEntry;
use handoff_core::api::InviteCreated;
use handoff_core::devicelist::DeviceList;
use handoff_core::ids::{DeviceId, Handle};
use handoff_core::invite::{InviteId, InviteLink, InviteSecret, ProofRole};
use handoff_core::keys::{SignContext, VerifyingKey};
use handoff_core::pin::{Pin, Removal, SignedPin, SignedRemoval};
use handoff_core::time::Timestamp;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::daemon::Shared;
use crate::daemon::core::Core;
use crate::daemon::lists::{self, Verified};
use crate::daemon::log::list_code;
use crate::daemon::protocol::{
    ContactInfo, ContactList, ContactsAdded, Done, ErrorCode, InviteLinkMade, InviterChecked,
    IpcError, PinsResigned, WaitingConnection,
};
use crate::daemon::receive::{EngineError, hub_failure};
use crate::daemon::sync::{self, Failure};
use crate::hub::{HubError, codes};
use crate::paths::{Home, write_private};
use crate::store::{Contact, StoreError, Tx};

// ----- Errors of a request -----

/// What a request is answered when the store fails.
pub(crate) fn store_failed(_: StoreError) -> IpcError {
    IpcError::new(
        ErrorCode::Internal,
        "the daemon could not read or write its store",
    )
}

/// What a request is answered when a call to the hub fails.
pub(crate) fn hub_failed(error: &HubError) -> IpcError {
    match error {
        HubError::Unreachable { .. } => IpcError::new(
            ErrorCode::HubUnreachable,
            "the hub could not be reached. Try again later",
        ),
        HubError::Api { code, message, .. } => {
            let kind = match code.as_str() {
                codes::NOT_CONTACTS => ErrorCode::NotContacts,
                codes::NOT_FOUND => ErrorCode::NotFound,
                codes::FORBIDDEN => ErrorCode::Forbidden,
                codes::ALREADY_CLAIMED => ErrorCode::AlreadyClaimed,
                codes::CLOSED => ErrorCode::Closed,
                _ => ErrorCode::Hub,
            };
            IpcError::new(kind, format!("the hub refused ({code}): {message}"))
        }
        HubError::Unexpected { .. } => IpcError::new(
            ErrorCode::Hub,
            "the hub gave an answer this version of handoff does not understand",
        ),
        HubError::NotSent { .. } => IpcError::new(
            ErrorCode::Internal,
            "the request to the hub could not be made",
        ),
    }
}

fn invalid(message: &str) -> IpcError {
    IpcError::new(ErrorCode::Invalid, message)
}

fn internal(message: &str) -> IpcError {
    IpcError::new(ErrorCode::Internal, message)
}

// ----- invites.json -----

/// One invite this device made: its id, its secret and when it expires.
#[derive(Serialize, Deserialize)]
struct InviteRecord {
    id: InviteId,
    /// The invite secret, base64url. It is wiped when this is dropped.
    secret: String,
    expires_at: Timestamp,
    /// The account that used the invite, once its proof checked: a
    /// connection that waits for a person's approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    used_by: Option<UsedBy>,
}

/// The account that used an invite of this device, as its proof, checked
/// with the secret, names it (section 9, `invites.json`).
#[derive(Clone, Serialize, Deserialize)]
struct UsedBy {
    handle: Handle,
    account_pk: VerifyingKey,
    /// When this device found that the invite was used.
    at: Timestamp,
}

/// How long a connection waits for a person, in seconds: the 30 days the
/// hub keeps an accepted invite (section 9, "A connection that waits").
const CONNECTION_WAITS_SECONDS: i64 = 30 * 24 * 60 * 60;

impl UsedBy {
    /// True while the connection still waits at `now`.
    fn waits_at(&self, now: Timestamp) -> bool {
        self.at
            .plus_seconds(CONNECTION_WAITS_SECONDS)
            .is_ok_and(|until| until > now)
    }
}

impl Drop for InviteRecord {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

/// The contents of `invites.json`.
#[derive(Default, Serialize, Deserialize)]
struct InvitesFile {
    invites: Vec<InviteRecord>,
}

/// Reads `invites.json`. A file that is not there holds no invites.
fn read_invites(home: &Home) -> io::Result<InvitesFile> {
    let bytes = match fs::read(home.invites_file()) {
        Ok(bytes) => Zeroizing::new(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(InvitesFile::default()),
        Err(error) => return Err(error),
    };
    // The reason a file is refused may quote it, so it is not passed on.
    serde_json::from_slice(&bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invites.json is not valid"))
}

/// Writes `invites.json`, mode 0600, atomically.
fn write_invites(home: &Home, file: &InvitesFile) -> io::Result<()> {
    let mut bytes = Zeroizing::new(serde_json::to_vec(file).map_err(io::Error::other)?);
    bytes.push(b'\n');
    write_private(&home.invites_file(), &bytes)
}

/// How many of this device's invites are still open at `now`. A file that
/// cannot be read counts as none.
fn open_invites(home: &Home, now: Timestamp) -> usize {
    read_invites(home).map_or(0, |file| {
        file.invites
            .iter()
            .filter(|invite| invite.used_by.is_none() && invite.expires_at > now)
            .count()
    })
}

/// The connections that wait on this device at `now`, oldest first. A file
/// that cannot be read holds none.
pub(crate) fn waiting(core: &Core, now: Timestamp) -> Vec<WaitingConnection> {
    let Ok(file) = read_invites(core.home()) else {
        return Vec::new();
    };
    let mut waiting: Vec<WaitingConnection> = file
        .invites
        .iter()
        .filter_map(|invite| {
            let used = invite.used_by.as_ref().filter(|used| used.waits_at(now))?;
            Some(WaitingConnection {
                id: invite.id.clone(),
                handle: used.handle.clone(),
                address: core.hub_url().address(&used.handle),
                at: used.at,
            })
        })
        .collect();
    waiting.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    waiting
}

// ----- Pins -----

/// Why a pin from the hub is not accepted. Each is a reason code.
fn pin_refusal(error: &CoreError) -> &'static str {
    match error {
        CoreError::Mismatch { what: "signer" } => "pin_signer_not_listed",
        CoreError::Mismatch { .. } => "pin_wrong_owner",
        CoreError::BadSignature => "pin_bad_signature",
        _ => "pin_malformed",
    }
}

/// Verifies a pin the hub served under `handle` (section 4): the signature
/// over the exact bytes received, with the key of its signer, which must
/// be on the own current list, and the own account as its owner. The pin
/// must also be for the contact it was served under, and not for the own
/// account. Nothing of the pin is used before the signature has verified.
fn verify_pin(signed: &SignedPin, handle: &Handle, own: &DeviceList) -> Result<Pin, &'static str> {
    let pin = signed.verify(own).map_err(|error| pin_refusal(&error))?;
    if pin.contact != *handle {
        return Err("pin_wrong_contact");
    }
    if pin.contact == own.handle {
        return Err("pin_of_own_account");
    }
    Ok(pin)
}

/// Signs a pin for `contact` with this device's key.
fn sign_pin(core: &Core, contact: &Handle, key: VerifyingKey, at: Timestamp) -> Option<SignedPin> {
    Pin {
        owner: core.handle().clone(),
        contact: contact.clone(),
        contact_account_pk: key,
        created_at: at,
    }
    .sign(core.device_id(), core.signing_key())
    .ok()
}

/// Why a removal from the hub is not accepted. Each is a reason code.
fn removal_refusal(error: &CoreError) -> &'static str {
    match error {
        CoreError::Mismatch { what: "signer" } => "removal_signer_not_listed",
        CoreError::Mismatch { .. } => "removal_wrong_owner",
        CoreError::BadSignature => "removal_bad_signature",
        _ => "removal_malformed",
    }
}

/// Verifies a removal the hub served under `handle` (section 4): the
/// signature over the exact bytes received, with the key of its signer,
/// which must be on the own current list, and the own account as its
/// owner. The removal must also be for the contact it was served under, and
/// not for the own account. Nothing of the removal is used before the
/// signature has verified.
fn verify_removal(
    signed: &SignedRemoval,
    handle: &Handle,
    own: &DeviceList,
) -> Result<Removal, &'static str> {
    let removal = signed
        .verify(own)
        .map_err(|error| removal_refusal(&error))?;
    if removal.contact != *handle {
        return Err("removal_wrong_contact");
    }
    if removal.contact == own.handle {
        return Err("removal_of_own_account");
    }
    Ok(removal)
}

/// Signs a removal of `contact` with this device's key.
fn sign_removal(core: &Core, contact: &Handle, at: Timestamp) -> Option<SignedRemoval> {
    Removal {
        owner: core.handle().clone(),
        contact: contact.clone(),
        removed_at: at,
    }
    .sign(core.device_id(), core.signing_key())
    .ok()
}

/// Step 3 of catching up, first half: fetches the pins and the removals the
/// hub holds for this account, verifies each against the own current list,
/// and makes the local contacts equal to the verified set of pins. New
/// contacts are added, and the ones the hub no longer holds a valid pin for
/// are removed.
///
/// A removal that verifies drops its contact and is remembered, as if the
/// person had removed the contact on this device (section 4). The removals
/// are taken before the pins, so a pin the hub serves beside a removal, or
/// at any time after it, is held against that removal's `removed_at`.
///
/// That also drops every contact whose pin was signed by a device that has
/// left the own list, unless the hub now holds a pin for it that verifies,
/// which is what the revoking device leaves there (section 4).
///
/// One thing the hub's pins never do: change the key of a contact this
/// device has. A verified pin that names another key for such a handle is
/// passed over, and the contact stays as it is (section 4: "A device never
/// replaces the key it has pinned for a handle").
pub(crate) async fn sync_pins(shared: &Shared, own: &Verified) -> Result<(), PinsError> {
    let core = &shared.core;
    let _contacts = shared.contacts.lock().await;
    let served = match core.hub().contacts().await {
        Ok(list) => list,
        Err(error) => {
            // The hub cannot say what it holds now. What this device can
            // tell by itself still counts: a pin whose signer has left the
            // list is no longer valid.
            drop_pins_of_unlisted_signers(core, own).await?;
            return Err(PinsError::Hub(error));
        }
    };

    // Section 4: a removal counts only if its signer is on the own current
    // list and its signature verifies over the exact bytes received. Of
    // several for one handle, the latest `removed_at` is the one to hold.
    let mut removals: BTreeMap<Handle, Timestamp> = BTreeMap::new();
    for entry in served.removed {
        match verify_removal(&entry.removal, &entry.handle, own.list()) {
            Ok(removal) => {
                let at = removals.entry(entry.handle).or_insert(removal.removed_at);
                *at = (*at).max(removal.removed_at);
            }
            Err(reason) => {
                tracing::warn!(reason, "a removal from the hub was not accepted");
            }
        }
    }

    let mut verified: BTreeMap<Handle, (SignedPin, Pin)> = BTreeMap::new();
    for entry in served.contacts {
        match verify_pin(&entry.pin, &entry.handle, own.list()) {
            Ok(pin) => {
                verified.entry(entry.handle).or_insert((entry.pin, pin));
            }
            Err(reason) => {
                tracing::warn!(reason, "a pin from the hub was not accepted");
            }
        }
    }

    let mut tx = core.store().begin().await?;
    let mut changed = false;
    // Section 4: "It then drops the contact and remembers the removal, as
    // if the person had removed the contact on it."
    for (handle, removed_at) in &removals {
        if tx.accept_removal(handle, *removed_at).await? {
            tracing::info!(
                reason = "contact_removed_elsewhere",
                "a removal signed by another device of the account was taken"
            );
            changed = true;
        }
    }
    for contact in tx.contacts().await? {
        if !verified.contains_key(&contact.handle) {
            tx.remove_contact(&contact.handle).await?;
            changed = true;
        }
    }
    for (handle, (signed, pin)) in &verified {
        match tx.contact(handle).await? {
            // Section 4: a device never replaces the key it has pinned for
            // a handle, also not for a pin that one of the account's own
            // devices signed. The hub's word cannot change whose messages
            // this device takes for that contact's.
            Some(held) if held.account_pk != pin.contact_account_pk => {
                tracing::warn!(
                    reason = PIN_KEY_DIFFERS,
                    "a pin from the hub names another key for a contact than the one this \
                     device has verified: the key this device has stays"
                );
            }
            Some(held) if held.pin == *signed => {}
            Some(_) | None => {
                // Section 4: a device that holds a removal for a handle does
                // not take the contact back from a pin whose `created_at` is
                // not later than the removal's `removed_at`. The hub only
                // has to keep the pin a removal replaced, and serve it
                // again.
                if made_before_removal(&mut tx, pin).await? {
                    tracing::warn!(
                        reason = PIN_BEFORE_REMOVAL,
                        "a pin from the hub for a contact that was removed was made before the \
                         removal: it was not taken back"
                    );
                    continue;
                }
                tx.put_contact(signed, pin).await?;
                changed = true;
            }
        }
    }
    if changed {
        tx.commit().await?;
    }
    Ok(())
}

/// The reason code of a pin that names another account key for a handle
/// than the key this device has pinned for it (section 4).
const PIN_KEY_DIFFERS: &str = "pin_key_differs";

/// The reason code of a pin for a contact this device holds a removal for,
/// made before that removal (section 4).
const PIN_BEFORE_REMOVAL: &str = "pin_before_removal";

/// True for a pin of a contact this device holds a removal for, made on it
/// or on another device of the account, when the pin was not made after the
/// removal: its `created_at`, which its signer signed, is not later than
/// the `removed_at` the store remembers.
async fn made_before_removal(tx: &mut Tx, pin: &Pin) -> Result<bool, StoreError> {
    let removed_at = tx.contact_removed_at(&pin.contact).await?;
    Ok(removed_at.is_some_and(|removed_at| pin.created_at <= removed_at))
}

/// Why the account's pins were not brought up to date.
#[derive(Debug)]
pub(crate) enum PinsError {
    /// The hub did not serve them.
    Hub(HubError),
    /// The store failed.
    Store(StoreError),
}

impl From<StoreError> for PinsError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<PinsError> for Failure {
    fn from(error: PinsError) -> Self {
        match error {
            PinsError::Hub(error) => error.into(),
            PinsError::Store(error) => error.into(),
        }
    }
}

/// The fetch that `receive::receive_with` asks for: the account's pins,
/// once more, before a message is rejected for want of one (section 4:
/// "because another device of the account may have made the contact
/// since").
///
/// It is [`sync_pins`], against the own device list this device last
/// verified: a pin counts only if a device on that list signed it. So a
/// contact another device made becomes known here, one it removed is
/// dropped, and a pin that does not verify changes nothing.
///
/// `receive` awaits this with the processing lock held. Nothing here takes
/// that lock: the pins are fetched, verified and stored under the lock on
/// the contacts, whose holders never wait for the processing lock.
///
/// An error means that the pins could not be had now. Nothing is then
/// decided about the message, and it is received again later.
pub(crate) async fn pins_once_more(shared: &Shared) -> Result<(), EngineError> {
    let core = &shared.core;
    let own = match lists::stored(core, core.handle()).await {
        Ok(Some(own)) => own,
        Err(lists::ListError::Store(error)) => return Err(error.into()),
        // Setup stores the own list, and every stream that opens fetches
        // it. Without one that verifies, no pin can be checked.
        Ok(None) | Err(_) => {
            return Err(EngineError::Damaged(
                "this device holds no verified device list of its own account",
            ));
        }
    };
    match sync_pins(shared, &own).await {
        Ok(()) => Ok(()),
        Err(PinsError::Hub(error)) => Err(hub_failure(error)),
        Err(PinsError::Store(error)) => Err(error.into()),
    }
}

/// Drops the local contacts whose pin does not verify against the own
/// current list: a pin is valid only while its signer is on that list
/// (section 4). Returns how many were dropped.
///
/// `lists` trusts the contact rows it is given, so this runs after every
/// refresh of the own list.
pub(crate) async fn drop_pins_of_unlisted_signers(
    core: &Core,
    own: &Verified,
) -> Result<usize, StoreError> {
    let mut tx = core.store().begin().await?;
    let mut dropped = 0;
    for contact in tx.contacts().await? {
        if let Err(reason) = verify_pin(&contact.pin, &contact.handle, own.list()) {
            tracing::warn!(reason, "a contact whose pin is no longer valid was dropped");
            tx.remove_contact(&contact.handle).await?;
            dropped += 1;
        }
    }
    if dropped > 0 {
        tx.commit().await?;
    }
    Ok(dropped)
}

/// Step 3 of catching up, second half: refreshes the device list of every
/// contact. One that fails keeps the list the store holds.
pub(crate) async fn refresh_lists(shared: &Shared) -> Result<(), Failure> {
    let core = &shared.core;
    let contacts = {
        let mut tx = core.store().begin().await?;
        tx.contacts().await?
    };
    let mut failed = None;
    for contact in contacts {
        match lists::refresh_contact(core, &contact.handle).await {
            // Removed since the contacts were read: no list to keep.
            Ok(_) | Err(lists::ListError::NotAContact) => {}
            // The hub serves another list under the version this device
            // holds, or a later one that does not link to it. `lists` has
            // said so in the log, the list this device holds stays (section
            // 4), and there is nothing to try again for.
            Err(error) if error.keeps_the_held_list() => {}
            Err(error) => {
                tracing::warn!(
                    reason = list_code(&error),
                    "a contact's device list was not refreshed"
                );
                let failure = Failure::from(error);
                if matches!(failure, Failure::Unreachable | Failure::Unauthorized) {
                    // The rest would fail the same way.
                    return Err(failure);
                }
                // The other account has not pinned this one yet: there is
                // no list to have, and nothing to try again for.
                if failure.code() != codes::NOT_CONTACTS {
                    failed = Some(failure);
                }
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Pins `handle` with the account key `key`, which the caller has verified
/// with an invite secret: signs the pin, stores it on the hub, and then in
/// the store. The caller holds the lock on the contacts.
///
/// A handle that is a contact already under another key is refused with
/// [`PinError::OtherKey`], before anything is signed or sent (section 4: "A
/// device never replaces the key it has pinned for a handle"). The secret of
/// an invite proves that whoever holds the link stands behind a handle and a
/// key. It does not prove that the handle is theirs: that is the hub's word.
///
/// The pin is made now. When this device holds a removal for the handle,
/// made on it or on another device of the account, the pin carries a time
/// after that removal's `removed_at`, also when both happen in one second or
/// a clock ran ahead: a pin a person makes after a removal is one made after
/// it, and counts (section 4: "A device that pins such a handle again writes
/// a `created_at` later than that `removed_at`").
async fn pin(core: &Core, handle: &Handle, key: VerifyingKey) -> Result<Contact, PinError> {
    let own = lists::stored(core, core.handle())
        .await
        .ok()
        .flatten()
        .ok_or(PinError::NoOwnList)?;
    let (held, removed_at) = {
        let mut tx = core.store().begin().await?;
        (
            tx.contact(handle).await?,
            tx.contact_removed_at(handle).await?,
        )
    };
    if held.is_some_and(|held| held.account_pk != key) {
        return Err(PinError::OtherKey);
    }
    let at = after_removal(crate::daemon::now(), removed_at).ok_or(PinError::NotSigned)?;
    let signed = sign_pin(core, handle, key, at).ok_or(PinError::NotSigned)?;
    // The store is given what verifying the signed bytes returns, as it is
    // for every pin.
    let verified = verify_pin(&signed, handle, own.list()).map_err(|_| PinError::NotSigned)?;
    core.hub().put_contact(handle, &signed).await?;
    store_contact(core, &signed, &verified).await?;
    Ok(Contact {
        handle: handle.clone(),
        account_pk: key,
        pin: signed,
        pinned_at: verified.created_at,
    })
}

/// The time a pin made at `now` carries: `now`, or one second after the
/// removal of its contact that this device holds when `now` is not later
/// than that.
/// `None` when no such time can be written, which is past the year 9999.
fn after_removal(now: Timestamp, removed_at: Option<Timestamp>) -> Option<Timestamp> {
    match removed_at {
        Some(removed_at) if now <= removed_at => removed_at.plus_seconds(1).ok(),
        _ => Some(now),
    }
}

async fn store_contact(core: &Core, signed: &SignedPin, verified: &Pin) -> Result<(), StoreError> {
    let mut tx = core.store().begin().await?;
    tx.put_contact(signed, verified).await?;
    tx.commit().await
}

/// Why a contact was not pinned.
#[derive(Debug, thiserror::Error)]
enum PinError {
    /// The store holds no verified device list of the own account.
    #[error("the own device list is missing")]
    NoOwnList,
    /// The pin could not be made.
    #[error("the pin could not be signed")]
    NotSigned,
    /// The handle is a contact already, under another account key than the
    /// one to pin. Nothing was signed, sent or changed.
    #[error("that handle is already a contact under another account key")]
    OtherKey,
    /// The hub did not take the pin.
    #[error(transparent)]
    Hub(#[from] HubError),
    /// The store did not take the contact.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl PinError {
    fn into_ipc(self, handle: &Handle) -> IpcError {
        match self {
            Self::NoOwnList | Self::NotSigned => internal("the pin could not be made"),
            Self::OtherKey => another_key(handle),
            Self::Hub(error) => hub_failed(&error),
            Self::Store(error) => store_failed(error),
        }
    }
}

/// What `contacts.add` answers for a link that names another account key for
/// a handle that is a contact already (section 4: "An invite or a pin that
/// names another key for a handle that is already a contact is refused. The
/// contact has to be removed first, by a person who means it").
fn another_key(handle: &Handle) -> IpcError {
    invalid(&format!(
        "{handle} is already a contact, and the account key this invite names for {handle} is \
         not the one this device has verified. Nobody was added and nothing was changed. If you \
         mean to replace the contact, run `handoff contacts remove {handle}` first"
    ))
}

// ----- The inviter's side -----

/// How often an invite is registered when the hub's answer does not arrive,
/// the first time included (section 9, `invite`: "a few times").
const INVITE_TRIES: u32 = 3;

/// `invite`: makes a one-time invite link (section 4, step 1).
///
/// The secret is kept, and the link given out, only once the hub has
/// answered (section 9, `invite`).
pub(crate) async fn invite(shared: &Shared) -> Result<InviteLinkMade, IpcError> {
    let core = &shared.core;
    let secret = InviteSecret::generate();
    let id = secret.invite_id();
    // An account may have 10 open invites: the hub's refusal is passed on.
    let created = register_invite(shared, &secret)
        .await
        .map_err(|error| hub_failed(&error))?;

    let _invites = shared.invites.lock().await;
    let mut file = read_invites(core.home()).map_err(|_| invites_file_unusable())?;
    file.invites.retain(|invite| invite.id != id);
    file.invites.push(InviteRecord {
        id,
        secret: secret.to_b64().as_str().to_owned(),
        expires_at: created.expires_at,
        used_by: None,
    });
    write_invites(core.home(), &file).map_err(|_| invites_file_unusable())?;

    let link = InviteLink { secret };
    Ok(InviteLinkMade {
        link: link.format().as_str().to_owned(),
        expires_at: created.expires_at,
    })
}

/// Registers an invite on the hub (section 4, step 1): its id, the
/// inviter's proof, and the SHA-256 of its accept token. The token itself
/// stays here: the hub learns it only from whoever accepts the invite.
///
/// When the hub's answer does not arrive, nothing is known about whether
/// the hub registered the invite. Were the daemon to give up there, an
/// invite that it did register would stay on the hub, counted among the
/// account's 10 open ones, with a secret that nobody has. So the same id,
/// proof and hash are registered again, [`INVITE_TRIES`] times in all
/// (section 9, `invite`), which the hub answers as it answered the first
/// time (section 8). Whatever the hub does answer is returned at once.
async fn register_invite(
    shared: &Shared,
    secret: &InviteSecret,
) -> Result<InviteCreated, HubError> {
    let core = &shared.core;
    let id = secret.invite_id();
    let proof = secret.prove(ProofRole::Inviter, core.handle(), core.account_pk());
    let token_sha256 = secret.accept_token().sha256();
    let mut tries = 1;
    loop {
        match core.hub().create_invite(&id, &proof, &token_sha256).await {
            Err(error) if error.is_unreachable() && tries < INVITE_TRIES => {
                tries += 1;
                tracing::warn!(reason = "hub_unreachable", "an invite is registered again");
                tokio::time::sleep(shared.options.backoff_min).await;
            }
            answered => return answered,
        }
    }
}

fn invites_file_unusable() -> IpcError {
    internal(
        "invites.json in the handoff folder could not be read or written, so the invite was not kept. \
         If the file is damaged, delete it: the invites in it are lost either way",
    )
}

/// Step 4 of catching up, and what `invite.accepted` asks for (section 4,
/// step 3): looks at every invite this device made.
///
/// An invite that was accepted has its proof checked with the secret, and
/// only then is the acceptor pinned. Either way the invite is used up and
/// its secret is dropped. The secret of an invite the hub no longer has is
/// dropped too.
pub(crate) async fn process_invites(shared: &Shared) -> Result<(), Failure> {
    let core = &shared.core;
    let invites: Vec<(InviteId, InviteSecret, Option<UsedBy>)> = {
        let _invites = shared.invites.lock().await;
        let file = read_invites(core.home()).map_err(|_| Failure::other("invites_file_invalid"))?;
        file.invites
            .iter()
            .filter_map(|invite| {
                InviteSecret::from_b64(&invite.secret)
                    .ok()
                    .map(|secret| (invite.id.clone(), secret, invite.used_by.clone()))
            })
            .collect()
    };

    let mut failed = None;
    for (id, secret, used_by) in invites {
        // A connection that waits needs nothing more from the hub. It is
        // dropped once it has waited as long as the hub keeps the invite.
        if let Some(used) = used_by {
            if !used.waits_at(shared.now()) {
                tracing::info!(reason = "connection_expired", "nobody was pinned");
                forget_invite(shared, &id).await?;
            }
            continue;
        }
        match look_at_invite(shared, &id, &secret).await {
            Ok(Looked::StillOpen) => {}
            Ok(Looked::Finished) => forget_invite(shared, &id).await?,
            Ok(Looked::Used(used)) => record_used(shared, &id, used).await?,
            Err(failure) => {
                tracing::warn!(reason = failure.code(), "an invite was not looked at");
                if matches!(failure, Failure::Unreachable | Failure::Unauthorized) {
                    return Err(failure);
                }
                failed = Some(failure);
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// What looking at one invite came to.
enum Looked {
    /// Nobody has accepted it yet.
    StillOpen,
    /// It is used up, or gone: its secret is no longer needed.
    Finished,
    /// Someone used it and their proof checked. They wait for a person's
    /// approval on this device.
    Used(UsedBy),
}

async fn look_at_invite(
    shared: &Shared,
    id: &InviteId,
    secret: &InviteSecret,
) -> Result<Looked, Failure> {
    let core = &shared.core;
    let info = match core.hub().invite_as_inviter(id).await {
        Ok(info) => info,
        // Expired, or never registered: the hub no longer has it.
        Err(error) if error.is_code(codes::NOT_FOUND) => return Ok(Looked::Finished),
        Err(error) => return Err(error.into()),
    };
    let Some(acceptor) = info.accepted else {
        return Ok(Looked::StillOpen);
    };
    // Nothing the hub says about the acceptor is used before its proof has
    // been checked with the secret, which the hub never saw.
    let proven = secret
        .check(
            ProofRole::Acceptor,
            &acceptor.handle,
            &acceptor.account_pk,
            &acceptor.mac,
        )
        .is_ok();
    if !proven {
        tracing::warn!(
            reason = "invite_bad_proof",
            "an invite was accepted without the secret: nobody was pinned"
        );
        return Ok(Looked::Finished);
    }
    if acceptor.handle == *core.handle() {
        tracing::warn!(reason = "invite_of_own_account", "nobody was pinned");
        return Ok(Looked::Finished);
    }
    let held = {
        let mut tx = core.store().begin().await?;
        tx.contact(&acceptor.handle).await?
    };
    match held {
        // Already a contact under this key: there is nobody new to approve.
        Some(held) if held.account_pk == acceptor.account_pk => {
            tracing::info!(reason = "invite_of_a_contact", "nobody new was pinned");
            Ok(Looked::Finished)
        }
        // Section 4: the acceptance names another key for a handle that is
        // a contact already. The key this device has stays, and the invite
        // is used up like any other that pinned nobody.
        Some(_) => {
            tracing::warn!(
                reason = "invite_key_differs",
                "an invite was accepted under the handle of a contact with another key: \
                 nobody was pinned"
            );
            Ok(Looked::Finished)
        }
        // Section 4, step 3: pinned only once a person approves it here.
        None => {
            tracing::info!(reason = "connection_waits", "an invite was used");
            Ok(Looked::Used(UsedBy {
                handle: acceptor.handle,
                account_pk: acceptor.account_pk,
                at: shared.now(),
            }))
        }
    }
}

/// Records who used an invite, as a connection that waits. A record that
/// is gone, or that has its acceptor already, is left as it is.
async fn record_used(shared: &Shared, id: &InviteId, used: UsedBy) -> Result<(), Failure> {
    let home = shared.core.home();
    let _invites = shared.invites.lock().await;
    let unusable = |_| Failure::other("invites_file_invalid");
    let mut file = read_invites(home).map_err(unusable)?;
    let Some(record) = file
        .invites
        .iter_mut()
        .find(|invite| invite.id == *id && invite.used_by.is_none())
    else {
        return Ok(());
    };
    record.used_by = Some(used);
    write_invites(home, &file).map_err(unusable)
}

/// The acceptor of the connection `id`, when it waits on this device now.
async fn waiting_one(shared: &Shared, id: &InviteId) -> Result<UsedBy, IpcError> {
    let _invites = shared.invites.lock().await;
    let file = read_invites(shared.core.home()).map_err(|_| invites_file_unusable())?;
    file.invites
        .iter()
        .find(|invite| invite.id == *id)
        .and_then(|invite| invite.used_by.clone())
        .filter(|used| used.waits_at(shared.now()))
        .ok_or_else(|| {
            IpcError::new(
                ErrorCode::NotFound,
                "no connection waits under that id on this device",
            )
        })
}

/// `contacts.approve`: pins the account that used an invite of this device,
/// after a person approved it (section 4, step 3; section 10, Connecting).
///
/// `approved` is the handle the person was asked about. A connection that
/// names another is refused, and nothing is pinned. The secret is dropped
/// only once the pin is on the hub and in the store, so a failure half way
/// leaves the connection waiting.
pub(crate) async fn approve(
    shared: &Shared,
    id: &InviteId,
    approved: &Handle,
) -> Result<ContactInfo, IpcError> {
    let core = &shared.core;
    let used = waiting_one(shared, id).await?;
    if used.handle != *approved {
        return Err(invalid(
            "this connection names another account than the one that was approved. Nobody was added",
        ));
    }
    let contact = {
        let _contacts = shared.contacts.lock().await;
        pin(core, &used.handle, used.account_pk)
            .await
            .map_err(|error| error.into_ipc(&used.handle))?
    };
    if let Err(error) = lists::refresh_contact(core, &used.handle).await
        && !error.is_in_the_log_already()
    {
        // The next round of catching up fetches it.
        tracing::warn!(
            reason = list_code(&error),
            "a new contact's device list was not fetched"
        );
    }
    forget_invite(shared, id)
        .await
        .map_err(|_| invites_file_unusable())?;
    tracing::info!(reason = "invite_accepted", "a contact was pinned");
    Ok(contact_info(core, &contact))
}

/// `contacts.decline`: drops a connection that waits on this device. Nobody
/// is pinned. The account that used the invite holds a pin for this one,
/// which the hub delivers nothing on, since this side holds none (section
/// 4).
pub(crate) async fn decline(shared: &Shared, id: &InviteId) -> Result<Done, IpcError> {
    waiting_one(shared, id).await?;
    forget_invite(shared, id)
        .await
        .map_err(|_| invites_file_unusable())?;
    tracing::info!(reason = "connection_declined", "nobody was pinned");
    Ok(Done {})
}

/// Drops the secret of an invite that is used up or gone.
async fn forget_invite(shared: &Shared, id: &InviteId) -> Result<(), Failure> {
    let home = shared.core.home();
    let _invites = shared.invites.lock().await;
    let unusable = |_| Failure::other("invites_file_invalid");
    let mut file = read_invites(home).map_err(unusable)?;
    let before = file.invites.len();
    file.invites.retain(|invite| invite.id != *id);
    if file.invites.len() != before {
        write_invites(home, &file).map_err(unusable)?;
    }
    Ok(())
}

// ----- The acceptor's side -----

/// An invite link whose inviter's proof checked with its secret.
struct CheckedLink {
    secret: InviteSecret,
    id: InviteId,
    inviter: handoff_core::api::InviteParty,
}

/// Fetches the invite of a link and checks the inviter's proof with the
/// link's secret, before anything the hub says of the invite is used. Pins
/// nothing and changes nothing. Refuses what `contacts add` refuses
/// (section 9).
async fn check_link(core: &Core, link: &str) -> Result<CheckedLink, IpcError> {
    // The error never repeats the link, which holds the secret.
    let link = InviteLink::parse(link).map_err(|_| {
        invalid("that is not an invite link. A link looks like handoff:invite/<id>#<secret>")
    })?;
    let secret = link.secret;
    let id = secret.invite_id();

    // The link names no hub: the invite is looked up on this device's own
    // hub, and an id that hub does not know is refused as one that is used
    // or expired (section 4, Contacts; section 9, `contacts add`).
    let info = core.hub().invite(&id).await.map_err(|error| {
        if error.is_code(codes::NOT_FOUND) {
            invalid("this invite does not exist, was already used, or has expired")
        } else {
            hub_failed(&error)
        }
    })?;
    // The inviter's proof, checked with the secret, before the handle or
    // the key it names is used for anything.
    let inviter = info.inviter;
    if secret
        .check(
            ProofRole::Inviter,
            &inviter.handle,
            &inviter.account_pk,
            &inviter.mac,
        )
        .is_err()
    {
        return Err(invalid(
            "this invite link does not match the invite the hub holds. Nobody was added",
        ));
    }
    if inviter.handle == *core.handle() {
        return Err(invalid(
            "this is an invite of your own account. Give the link to the person you want to add",
        ));
    }
    Ok(CheckedLink {
        secret,
        id,
        inviter,
    })
}

/// `contacts.check`: names the account that made an invite link, so that a
/// person can be asked about it (section 10, Connecting). Nothing is pinned
/// and the invite stays open. A link that `contacts.add` would refuse for
/// naming another key for a contact is refused here already, so the person
/// is not asked about it.
pub(crate) async fn check(shared: &Shared, link: &str) -> Result<InviterChecked, IpcError> {
    let core = &shared.core;
    let checked = check_link(core, link).await?;
    let inviter = checked.inviter;
    let held = {
        let mut tx = core.store().begin().await.map_err(store_failed)?;
        tx.contact(&inviter.handle).await.map_err(store_failed)?
    };
    if held.is_some_and(|contact| contact.account_pk != inviter.account_pk) {
        return Err(another_key(&inviter.handle));
    }
    Ok(InviterChecked {
        address: core.hub_url().address(&inviter.handle),
        handle: inviter.handle,
    })
}

/// `contacts.add`: accepts an invite link whose inviter a person approved
/// (section 4, step 2). See the module's documentation for the order of the
/// steps.
///
/// `approved` is the handle the person was asked about. A link whose proof
/// names another is refused before anything is signed or sent.
pub(crate) async fn add(
    shared: &Shared,
    link: &str,
    approved: &Handle,
) -> Result<ContactInfo, IpcError> {
    let core = &shared.core;
    let CheckedLink {
        secret,
        id,
        inviter,
    } = check_link(core, link).await?;
    if inviter.handle != *approved {
        return Err(invalid(
            "this invite names another account than the one that was approved. Nobody was added",
        ));
    }

    let _contacts = shared.contacts.lock().await;
    let pinned_before = {
        let mut tx = core.store().begin().await.map_err(store_failed)?;
        tx.contact(&inviter.handle).await.map_err(store_failed)?
    };
    // Section 4: a device never replaces the key it has pinned for a handle.
    // The secret shows that whoever made the link stands behind this handle
    // and this key. That the handle is theirs is only the hub's word, and
    // the key this device verified for it says otherwise. Refused here,
    // before anything is signed or sent: nothing is pinned, on the hub or in
    // the store, and the invite is not used up.
    if pinned_before
        .as_ref()
        .is_some_and(|contact| contact.account_pk != inviter.account_pk)
    {
        tracing::warn!(
            reason = "invite_key_differs",
            "an invite names another key for a contact than the one this device has verified: \
             nobody was pinned"
        );
        return Err(another_key(&inviter.handle));
    }
    // An account that is a contact already, under this same key, keeps the
    // pin it has. Then there is nothing to take back either.
    let was_a_contact = pinned_before.is_some();
    // The pin first, then the proof: see the module's documentation.
    let contact = match pinned_before {
        Some(contact) => contact,
        None => pin(core, &inviter.handle, inviter.account_pk)
            .await
            .map_err(|error| error.into_ipc(&inviter.handle))?,
    };
    // The accept token, which only the holder of the link can make, and the
    // own proof (section 4, step 2).
    let token = secret.accept_token();
    let proof = secret.prove(ProofRole::Acceptor, core.handle(), core.account_pk());
    if let Err(error) = core.hub().accept_invite(&id, &token, &proof).await {
        if !error.is_unreachable() && !was_a_contact {
            // Refused for good: the invite went to someone else, or is
            // gone. The pin is taken back, here and on the hub, where a
            // signed removal takes its place (section 4). So the account's
            // other devices drop it too, and a hub which serves the pin
            // again does not bring the contact back, here or there. When
            // the hub does not take the removal, this device still holds
            // it.
            take_back(core, &inviter.handle, contact.pinned_at)
                .await
                .map_err(store_failed)?;
        }
        return Err(if error.is_code(codes::INVITE_USED) {
            invalid("this invite was already used")
        } else if error.is_code(codes::NOT_FOUND) {
            invalid("this invite has expired")
        } else {
            hub_failed(&error)
        });
    }

    if let Err(error) = lists::refresh_contact(core, &inviter.handle).await
        && !error.is_in_the_log_already()
    {
        tracing::warn!(
            reason = list_code(&error),
            "a new contact's device list was not fetched"
        );
    }
    tracing::info!(reason = "contact_added", "a contact was pinned");
    Ok(contact_info(core, &contact))
}

/// Takes back the pin `add` has just made for `handle`, when the hub
/// refused the proof for good: signs a removal, stores it on the hub in the
/// place of the pin, drops the contact here and remembers the removal.
///
/// The removal carries the time of the pin it takes back, so that it covers
/// that pin and no later one: a new invite makes a pin after it. The hub's
/// answer is not waited on for the outcome. If the hub does not take the
/// removal, the pin stays there, and this device, which holds the removal,
/// does not take the contact back from it.
async fn take_back(core: &Core, handle: &Handle, pinned_at: Timestamp) -> Result<(), StoreError> {
    let removed_at = {
        let mut tx = core.store().begin().await?;
        tx.removal_time(handle, pinned_at).await?
    };
    // No contact to take back: nothing was stored.
    let Some(removed_at) = removed_at else {
        return Ok(());
    };
    match sign_removal(core, handle, removed_at) {
        Some(removal) => {
            if let Err(error) = core.hub().put_removal(handle, &removal).await {
                let failure = Failure::from(error);
                tracing::warn!(
                    reason = failure.code(),
                    "the removal of a pin that was taken back did not reach the hub"
                );
            }
        }
        None => tracing::warn!(
            reason = "removal_not_made",
            "the removal of a pin that was taken back could not be signed"
        ),
    }
    let mut tx = core.store().begin().await?;
    tx.remove_contact_and_remember(handle, removed_at).await?;
    tx.commit().await
}

/// `contacts.remove`: signs a removal, stores it on the hub in the place of
/// the pin, then drops the contact here (section 9, `contacts remove`).
/// Messages already exchanged stay.
///
/// The removal's `removed_at` is now, but never earlier than the pin this
/// device holds for the contact, nor than a removal of the handle it holds
/// already: the pin that is removed is one the removal covers (section 4).
///
/// The device remembers the removal. A hub that keeps the pin and serves it
/// again does not bring the contact back: a pin whose `created_at` is not
/// later than the removal's `removed_at` is passed over from then on, by the
/// pin sync and by everything else that pins on the hub's word. A new invite
/// makes a pin with a later time, and that one counts. The account's other
/// devices fetch the removal, verify it, drop the contact and remember it
/// in the same way.
///
/// When the hub does not take the removal, nothing changes here: the
/// contact stays, and the request fails.
pub(crate) async fn remove(shared: &Shared, handle: &Handle) -> Result<Done, IpcError> {
    let core = &shared.core;
    let _contacts = shared.contacts.lock().await;
    let removed_at = {
        let mut tx = core.store().begin().await.map_err(store_failed)?;
        tx.removal_time(handle, shared.now())
            .await
            .map_err(store_failed)?
    };
    let Some(removed_at) = removed_at else {
        return Err(IpcError::new(
            ErrorCode::NotFound,
            format!("{handle} is not a contact"),
        ));
    };
    let removal = sign_removal(core, handle, removed_at)
        .ok_or_else(|| internal("the removal could not be made"))?;
    core.hub()
        .put_removal(handle, &removal)
        .await
        .map_err(|error| hub_failed(&error))?;
    let mut tx = core.store().begin().await.map_err(store_failed)?;
    tx.remove_contact_and_remember(handle, removed_at)
        .await
        .map_err(store_failed)?;
    tx.commit().await.map_err(store_failed)?;
    tracing::info!(reason = "contact_removed", "a contact was removed");
    Ok(Done {})
}

/// `contacts.list`: the local contacts, and how many invites are open.
pub(crate) async fn list(shared: &Shared) -> Result<ContactList, IpcError> {
    let core = &shared.core;
    let contacts = {
        let mut tx = core.store().begin().await.map_err(store_failed)?;
        tx.contacts().await.map_err(store_failed)?
    };
    Ok(ContactList {
        contacts: contacts
            .iter()
            .map(|contact| contact_info(core, contact))
            .collect(),
        waiting: waiting(core, shared.now()),
        open_invites: open_invites(core.home(), shared.now()),
    })
}

fn contact_info(core: &Core, contact: &Contact) -> ContactInfo {
    ContactInfo {
        handle: contact.handle.clone(),
        address: core.hub_url().address(&contact.handle),
        pinned_at: contact.pinned_at,
    }
}

// ----- Revoking a device -----

/// What both requests of a revocation start with: the device to revoke is
/// not this one, the own device list is fresh, and the device is on it.
async fn about_to_revoke(shared: &Shared, revoked: &DeviceId) -> Result<Verified, IpcError> {
    let core = &shared.core;
    if revoked == core.device_id() {
        // Section 9: this device could not sign its own pins and removals
        // again once it is gone.
        return Err(invalid(
            "a device cannot be revoked from itself. Revoke it from another device of the account",
        ));
    }
    let own = match sync::refresh_own_list(shared).await {
        Ok(own) => own,
        Err(Failure::Revoked) => {
            sync::revoke(shared);
            return Err(crate::daemon::ipc::removed_from_account());
        }
        Err(Failure::Unreachable) => {
            return Err(IpcError::new(
                ErrorCode::HubUnreachable,
                "the hub could not be reached. Try again later",
            ));
        }
        Err(failure) => {
            return Err(IpcError::new(
                ErrorCode::Hub,
                format!(
                    "the account's device list could not be fetched ({})",
                    failure.code()
                ),
            ));
        }
    };
    if !own.has_device(revoked) {
        return Err(IpcError::new(
            ErrorCode::NotFound,
            format!("{revoked} is not a device of this account"),
        ));
    }
    Ok(own)
}

/// The pins among `served` that `device` signed and that this device stands
/// behind: the contacts that device had added (section 4). The caller holds
/// the lock on the contacts.
///
/// A pin counts only after it has verified: its signature over the exact
/// bytes the hub served, its signer on the own current list, and the own
/// account as its owner. A pin that does not verify is left alone. Signing
/// it again would turn something the hub made up into a pin of this account.
///
/// Two more are left alone (section 4). A device never replaces the key it
/// has pinned for a handle, and it does not vouch with its own signature for
/// another one either. Nor does it sign a pin for a contact it holds a
/// removal for that the pin was not made after.
async fn pins_signed_by(
    core: &Core,
    own: &Verified,
    served: Vec<ContactEntry>,
    device: &DeviceId,
) -> Result<Vec<(SignedPin, Pin)>, IpcError> {
    let mut found = Vec::new();
    for entry in served {
        if entry.pin.signer != *device {
            continue;
        }
        // Verified first, over the exact bytes the hub served.
        let pin = match verify_pin(&entry.pin, &entry.handle, own.list()) {
            Ok(pin) => pin,
            Err(reason) => {
                tracing::warn!(reason, "a pin that does not verify was not signed again");
                continue;
            }
        };
        let (held, removed) = {
            let mut tx = core.store().begin().await.map_err(store_failed)?;
            (
                tx.contact(&pin.contact).await.map_err(store_failed)?,
                made_before_removal(&mut tx, &pin)
                    .await
                    .map_err(store_failed)?,
            )
        };
        if held.is_some_and(|held| held.account_pk != pin.contact_account_pk) {
            tracing::warn!(
                reason = PIN_KEY_DIFFERS,
                "a pin that names another key for a contact than the one this device has \
                 verified was not signed again"
            );
            continue;
        }
        if removed {
            tracing::warn!(
                reason = PIN_BEFORE_REMOVAL,
                "a pin for a contact that was removed, made before the removal, was not signed \
                 again"
            );
            continue;
        }
        found.push((entry.pin, pin));
    }
    Ok(found)
}

/// `devices.contacts_added`: names the contacts a device that is about to
/// be revoked had added, so that `devices revoke` can ask the person whether
/// they are kept (section 9). Nothing is signed and nothing changes.
///
/// They are the contacts [`resign_pins`] would keep: those whose pin on the
/// hub that device signed, and which this device stands behind.
pub(crate) async fn contacts_added(
    shared: &Shared,
    device: &DeviceId,
) -> Result<ContactsAdded, IpcError> {
    let core = &shared.core;
    let own = about_to_revoke(shared, device).await?;
    let _contacts = shared.contacts.lock().await;
    let served = core
        .hub()
        .contacts()
        .await
        .map_err(|error| hub_failed(&error))?
        .contacts;
    let mut contacts: Vec<Handle> = pins_signed_by(core, &own, served, device)
        .await?
        .into_iter()
        .map(|(_, pin)| pin.contact)
        .collect();
    // In the order of the handles, whatever order the hub served them in.
    contacts.sort();
    contacts.dedup();
    Ok(ContactsAdded { contacts })
}

/// `devices.resign_pins`: signs, with this device's key, what a device about
/// to be revoked had signed (section 4: "The revoking client re-signs the
/// pins of the contacts that are kept, signs a removal for each of the
/// others, and re-signs the removals the revoked device had signed"). It
/// runs before the new device list is published, while that device is still
/// on the list (section 9, `devices revoke`).
///
/// `remove` names the contacts of that device the person chose not to keep.
/// Each of them is removed with a signed removal, stored on the hub in the
/// place of the pin, and dropped here. Every other contact that device had
/// added is kept: its pin is signed again, the same record bytes under this
/// device's signature. A handle in `remove` that is no contact of that
/// device is passed over: only what that device had added is removed here.
///
/// A pin or a removal is signed again only after it has verified: its
/// signature, its signer on the own current list, and the own account as
/// its owner. One that does not verify is left alone. Signing it would turn
/// something the hub made up into a record of this account.
pub(crate) async fn resign_pins(
    shared: &Shared,
    revoked: &DeviceId,
    remove: &[Handle],
) -> Result<PinsResigned, IpcError> {
    let core = &shared.core;
    let own = about_to_revoke(shared, revoked).await?;

    let _contacts = shared.contacts.lock().await;
    let served = core
        .hub()
        .contacts()
        .await
        .map_err(|error| hub_failed(&error))?;

    let mut kept: Vec<Handle> = Vec::new();
    let mut removed: Vec<Handle> = Vec::new();
    for (signed, pin) in pins_signed_by(core, &own, served.contacts, revoked).await? {
        if remove.contains(&pin.contact) {
            // Section 4: a removal for each contact that is not kept. It is
            // not earlier than the pin it replaces.
            remove_with_removal(core, &pin.contact, shared.now().max(pin.created_at)).await?;
            removed.push(pin.contact);
            continue;
        }
        // The same record bytes, under this device's signature.
        let signed = SignedPin {
            sig: core.signing_key().sign(SignContext::Pin, &signed.pin),
            pin: signed.pin,
            signer: core.device_id().clone(),
        };
        core.hub()
            .put_contact(&pin.contact, &signed)
            .await
            .map_err(|error| hub_failed(&error))?;
        store_contact(core, &signed, &pin)
            .await
            .map_err(store_failed)?;
        kept.push(pin.contact);
    }

    // Section 4: the removals the revoked device had signed are signed
    // again, so that they still count once its key has left the list.
    let mut removals_resigned = 0;
    for entry in served.removed {
        if entry.removal.signer != *revoked {
            continue;
        }
        // Verified first, over the exact bytes the hub served.
        let removal = match verify_removal(&entry.removal, &entry.handle, own.list()) {
            Ok(removal) => removal,
            Err(reason) => {
                tracing::warn!(
                    reason,
                    "a removal that does not verify was not signed again"
                );
                continue;
            }
        };
        // The same record bytes, under this device's signature.
        let signed = SignedRemoval {
            sig: core
                .signing_key()
                .sign(SignContext::Unpin, &entry.removal.removal),
            removal: entry.removal.removal,
            signer: core.device_id().clone(),
        };
        core.hub()
            .put_removal(&removal.contact, &signed)
            .await
            .map_err(|error| hub_failed(&error))?;
        // This device holds the removal from now on, as it does one it
        // fetched (section 4).
        let mut tx = core.store().begin().await.map_err(store_failed)?;
        tx.accept_removal(&removal.contact, removal.removed_at)
            .await
            .map_err(store_failed)?;
        tx.commit().await.map_err(store_failed)?;
        removals_resigned += 1;
    }

    // In the order of the handles, whatever order the hub served them in.
    kept.sort();
    kept.dedup();
    removed.sort();
    removed.dedup();
    let count = kept.len();
    tracing::info!(
        reason = "pins_resigned",
        count,
        removed = removed.len(),
        removals_resigned,
        "pins and removals were signed before a revocation"
    );
    Ok(PinsResigned {
        count,
        contacts: kept,
        removed,
        removals_resigned,
    })
}

/// Removes `handle` with a removal this device signs, for a contact a
/// revoked device had added and the person does not keep: the removal is
/// stored on the hub in the place of the pin, then the contact is dropped
/// here and the removal remembered. The caller holds the lock on the
/// contacts.
///
/// `not_before` is the earliest `removed_at` the removal may carry: now, and
/// not earlier than the pin it replaces. It is not earlier either than the
/// pin this device holds for the handle, nor than a removal of it this
/// device holds already.
async fn remove_with_removal(
    core: &Core,
    handle: &Handle,
    not_before: Timestamp,
) -> Result<(), IpcError> {
    let removed_at = {
        let mut tx = core.store().begin().await.map_err(store_failed)?;
        match tx
            .removal_time(handle, not_before)
            .await
            .map_err(store_failed)?
        {
            Some(at) => at,
            // No contact here: this device has not fetched the pin yet.
            None => tx
                .contact_removed_at(handle)
                .await
                .map_err(store_failed)?
                .map_or(not_before, |before| before.max(not_before)),
        }
    };
    let removal = sign_removal(core, handle, removed_at)
        .ok_or_else(|| internal("the removal could not be made"))?;
    core.hub()
        .put_removal(handle, &removal)
        .await
        .map_err(|error| hub_failed(&error))?;
    let mut tx = core.store().begin().await.map_err(store_failed)?;
    tx.accept_removal(handle, removed_at)
        .await
        .map_err(store_failed)?;
    tx.commit().await.map_err(store_failed)?;
    tracing::info!(
        reason = "contact_removed",
        "a contact a revoked device had added was removed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::home_in;
    use handoff_core::devicelist::Device;
    use handoff_core::encoding::B64;
    use handoff_core::keys::SigningKey;

    fn handle(text: &str) -> Handle {
        Handle::parse(text).unwrap()
    }

    fn at(text: &str) -> Timestamp {
        Timestamp::parse(text).unwrap()
    }

    /// An own list with one device, and that device's key.
    fn own_list() -> (DeviceList, DeviceId, SigningKey) {
        let key = SigningKey::from_seed(&[3; 32]);
        let id = DeviceId::parse("dev_7k2m9q4x1c8p").unwrap();
        let list = DeviceList {
            v: 1,
            handle: handle("finley"),
            account_pk: SigningKey::from_seed(&[1; 32]).verifying_key(),
            version: 4,
            // The list before it, which these tests do not have.
            prev: Some(handoff_core::encoding::Sha256Hex([0x11; 32])),
            devices: vec![Device {
                id: id.clone(),
                name: "macbook".to_owned(),
                sign_pk: key.verifying_key(),
                box_pk: B64(vec![5; 33]),
                added_at: at("2026-11-23T10:00:00Z"),
            }],
            issued_at: at("2026-11-23T10:00:00Z"),
        };
        (list, id, key)
    }

    fn pin_for(owner: &str, contact: &str) -> Pin {
        Pin {
            owner: handle(owner),
            contact: handle(contact),
            contact_account_pk: SigningKey::from_seed(&[7; 32]).verifying_key(),
            created_at: at("2026-11-23T10:05:00Z"),
        }
    }

    #[test]
    fn a_pin_signed_by_a_listed_device_for_the_contact_it_is_served_under_is_accepted() {
        let (list, id, key) = own_list();
        let signed = pin_for("finley", "elena").sign(&id, &key).unwrap();
        assert_eq!(
            verify_pin(&signed, &handle("elena"), &list).unwrap(),
            pin_for("finley", "elena")
        );
    }

    #[test]
    fn req_03_a_pin_is_refused_with_a_reason_code_for_each_way_it_can_be_wrong() {
        let (list, id, key) = own_list();
        let good = pin_for("finley", "elena").sign(&id, &key).unwrap();

        // Signed by a device that is not on the own list.
        let gone = DeviceId::parse("dev_000000000000").unwrap();
        let by_gone = pin_for("finley", "elena").sign(&gone, &key).unwrap();
        assert_eq!(
            verify_pin(&by_gone, &handle("elena"), &list),
            Err("pin_signer_not_listed")
        );

        // A signature that is not the listed device's.
        let forged = pin_for("finley", "elena")
            .sign(&id, &SigningKey::from_seed(&[9; 32]))
            .unwrap();
        assert_eq!(
            verify_pin(&forged, &handle("elena"), &list),
            Err("pin_bad_signature")
        );

        // Bytes that were changed after signing.
        let mut swapped = good.clone();
        swapped.pin = String::from_utf8(swapped.pin)
            .unwrap()
            .replace("elena", "elda2")
            .into_bytes();
        assert_eq!(
            verify_pin(&swapped, &handle("elda2"), &list),
            Err("pin_bad_signature")
        );

        // Another account's pin, signed by a device this account lists.
        let of_other = pin_for("mallory", "elena").sign(&id, &key).unwrap();
        assert_eq!(
            verify_pin(&of_other, &handle("elena"), &list),
            Err("pin_wrong_owner")
        );

        // A valid pin served under another contact's name.
        assert_eq!(
            verify_pin(&good, &handle("mallory"), &list),
            Err("pin_wrong_contact")
        );

        // A pin an account made for itself.
        let own = pin_for("finley", "finley").sign(&id, &key).unwrap();
        assert_eq!(
            verify_pin(&own, &handle("finley"), &list),
            Err("pin_of_own_account")
        );

        // Signed bytes that are not a pin.
        let garbage = SignedPin {
            sig: key.sign(SignContext::Pin, b"not json"),
            pin: b"not json".to_vec(),
            signer: id,
        };
        assert_eq!(
            verify_pin(&garbage, &handle("elena"), &list),
            Err("pin_malformed")
        );
    }

    fn removal_of(owner: &str, contact: &str) -> Removal {
        Removal {
            owner: handle(owner),
            contact: handle(contact),
            removed_at: at("2026-11-24T09:30:00Z"),
        }
    }

    #[test]
    fn a_removal_signed_by_a_listed_device_for_the_contact_it_is_served_under_is_accepted() {
        let (list, id, key) = own_list();
        let signed = removal_of("finley", "elena").sign(&id, &key).unwrap();
        assert_eq!(
            verify_removal(&signed, &handle("elena"), &list).unwrap(),
            removal_of("finley", "elena")
        );
    }

    #[test]
    fn req_03_a_removal_is_refused_with_a_reason_code_for_each_way_it_can_be_wrong() {
        let (list, id, key) = own_list();
        let good = removal_of("finley", "elena").sign(&id, &key).unwrap();

        // Signed by a device that is not on the own list: one that was
        // revoked, or one the hub made up.
        let gone = DeviceId::parse("dev_000000000000").unwrap();
        let by_gone = removal_of("finley", "elena").sign(&gone, &key).unwrap();
        assert_eq!(
            verify_removal(&by_gone, &handle("elena"), &list),
            Err("removal_signer_not_listed")
        );

        // A signature that is not the listed device's.
        let forged = removal_of("finley", "elena")
            .sign(&id, &SigningKey::from_seed(&[9; 32]))
            .unwrap();
        assert_eq!(
            verify_removal(&forged, &handle("elena"), &list),
            Err("removal_bad_signature")
        );

        // Bytes that were changed after signing: another contact, and a
        // later time, which would cover a pin made since.
        for (from, to, served_under) in [
            ("elena", "elda2", "elda2"),
            ("2026-11-24", "2027-11-24", "elena"),
        ] {
            let mut changed = good.clone();
            changed.removal = String::from_utf8(changed.removal)
                .unwrap()
                .replace(from, to)
                .into_bytes();
            assert_eq!(
                verify_removal(&changed, &handle(served_under), &list),
                Err("removal_bad_signature"),
                "{from}"
            );
        }

        // The listed device's signature over these bytes, made for a pin:
        // the context differs, so it is no signature of a removal.
        let mut under_pin_context = good.clone();
        under_pin_context.sig = key.sign(SignContext::Pin, &good.removal);
        assert_eq!(
            verify_removal(&under_pin_context, &handle("elena"), &list),
            Err("removal_bad_signature")
        );
        // A signed pin served as a removal.
        let pin = pin_for("finley", "elena").sign(&id, &key).unwrap();
        let pin_as_removal = SignedRemoval {
            removal: pin.pin,
            sig: pin.sig,
            signer: pin.signer,
        };
        assert_eq!(
            verify_removal(&pin_as_removal, &handle("elena"), &list),
            Err("removal_bad_signature")
        );

        // Another account's removal, signed by a device this account lists.
        let of_other = removal_of("mallory", "elena").sign(&id, &key).unwrap();
        assert_eq!(
            verify_removal(&of_other, &handle("elena"), &list),
            Err("removal_wrong_owner")
        );

        // A valid removal served under another contact's name.
        assert_eq!(
            verify_removal(&good, &handle("mallory"), &list),
            Err("removal_wrong_contact")
        );

        // A removal an account made of itself.
        let own = removal_of("finley", "finley").sign(&id, &key).unwrap();
        assert_eq!(
            verify_removal(&own, &handle("finley"), &list),
            Err("removal_of_own_account")
        );

        // Signed bytes that are not a removal.
        let garbage = SignedRemoval {
            sig: key.sign(SignContext::Unpin, b"not json"),
            removal: b"not json".to_vec(),
            signer: id,
        };
        assert_eq!(
            verify_removal(&garbage, &handle("elena"), &list),
            Err("removal_malformed")
        );
    }

    #[test]
    fn invites_are_kept_in_invites_json_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        assert!(read_invites(&home).unwrap().invites.is_empty());

        let secret = InviteSecret::from_bytes([0x11; 32]);
        let file = InvitesFile {
            invites: vec![InviteRecord {
                id: secret.invite_id(),
                secret: secret.to_b64().as_str().to_owned(),
                expires_at: at("2026-12-03T10:00:00Z"),
                used_by: None,
            }],
        };
        write_invites(&home, &file).unwrap();

        let text = fs::read_to_string(home.invites_file()).unwrap();
        assert_eq!(
            text,
            format!(
                "{{\"invites\":[{{\"id\":\"{}\",\"secret\":\"{}\",\"expires_at\":\"2026-12-03T10:00:00Z\"}}]}}\n",
                secret.invite_id(),
                secret.to_b64().as_str()
            )
        );
        let read = read_invites(&home).unwrap();
        assert_eq!(read.invites.len(), 1);
        assert_eq!(read.invites[0].id, secret.invite_id());
        assert_eq!(read.invites[0].secret, secret.to_b64().as_str());
        assert_eq!(
            fs::read_dir(home.root())
                .unwrap()
                .filter(|entry| {
                    entry
                        .as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".tmp-")
                })
                .count(),
            0
        );
    }

    #[cfg(unix)]
    #[test]
    fn invites_json_has_mode_0600() {
        use crate::paths::testing::mode_of;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        write_invites(&home, &InvitesFile::default()).unwrap();
        assert_eq!(mode_of(&home.invites_file()), 0o600);
    }

    #[test]
    fn open_invites_are_those_that_have_not_expired() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        let record = |seed: u8, expires: &str| {
            let secret = InviteSecret::from_bytes([seed; 32]);
            InviteRecord {
                id: secret.invite_id(),
                secret: secret.to_b64().as_str().to_owned(),
                expires_at: at(expires),
                used_by: None,
            }
        };
        let file = InvitesFile {
            invites: vec![
                record(1, "2026-12-01T00:00:00Z"),
                record(2, "2026-12-03T00:00:00Z"),
                record(3, "2026-12-05T00:00:00Z"),
            ],
        };
        write_invites(&home, &file).unwrap();

        assert_eq!(open_invites(&home, at("2026-11-30T00:00:00Z")), 3);
        assert_eq!(open_invites(&home, at("2026-12-03T00:00:00Z")), 1);
        assert_eq!(open_invites(&home, at("2026-12-06T00:00:00Z")), 0);
    }

    #[test]
    fn a_damaged_invites_file_is_an_error_that_does_not_quote_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        fs::write(home.invites_file(), b"{\"invites\":[{\"secret\":\"SECRET").unwrap();

        let Err(error) = read_invites(&home) else {
            panic!("a damaged file was read");
        };
        assert!(!format!("{error} {error:?}").contains("SECRET"));
        // It counts as no open invites, and is not replaced by a reader.
        assert_eq!(open_invites(&home, at("2026-11-30T00:00:00Z")), 0);
        assert!(
            fs::read(home.invites_file())
                .unwrap()
                .starts_with(b"{\"invites\"")
        );
    }

    #[test]
    fn a_pin_made_after_a_removal_carries_a_time_after_it() {
        let now = at("2026-11-24T10:05:00Z");
        // No removal is remembered, or one that lies in the past: now.
        assert_eq!(after_removal(now, None), Some(now));
        assert_eq!(
            after_removal(now, Some(at("2026-11-24T10:04:59Z"))),
            Some(now)
        );
        // Removed in this same second, or by a clock that ran ahead: one
        // second after the removal, so that the pin counts as made after it.
        assert_eq!(
            after_removal(now, Some(now)),
            Some(at("2026-11-24T10:05:01Z"))
        );
        assert_eq!(
            after_removal(now, Some(at("2026-11-24T11:00:00Z"))),
            Some(at("2026-11-24T11:00:01Z"))
        );
        // No time can follow the last one that can be written.
        let last = Timestamp::from_unix(Timestamp::MAX_UNIX).unwrap();
        assert_eq!(after_removal(now, Some(last)), None);
    }

    #[test]
    fn a_hub_error_becomes_the_answer_a_person_can_act_on() {
        let api = |status: u16, code: &str| HubError::Api {
            method: "POST",
            path: "/v1/invites".to_owned(),
            status,
            code: code.to_owned(),
            message: "this account already has 10 open invites".to_owned(),
        };
        let refused = hub_failed(&api(429, "rate_limited"));
        assert_eq!(refused.code, ErrorCode::Hub);
        assert!(
            refused.message.contains("rate_limited"),
            "{}",
            refused.message
        );
        assert!(
            refused.message.contains("10 open invites"),
            "{}",
            refused.message
        );

        assert_eq!(
            hub_failed(&api(403, "not_contacts")).code,
            ErrorCode::NotContacts
        );
        assert_eq!(hub_failed(&api(404, "not_found")).code, ErrorCode::NotFound);
        assert_eq!(
            hub_failed(&api(403, "forbidden")).code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            hub_failed(&api(409, "already_claimed")).code,
            ErrorCode::AlreadyClaimed
        );
        assert_eq!(hub_failed(&api(409, "closed")).code, ErrorCode::Closed);
        let unreachable = HubError::Unreachable {
            method: "GET",
            path: "/v1/contacts".to_owned(),
            reason: "refused".to_owned(),
        };
        assert_eq!(hub_failed(&unreachable).code, ErrorCode::HubUnreachable);
    }
}
