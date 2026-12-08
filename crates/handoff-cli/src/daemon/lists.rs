//! Verified device lists (section 4, Device list).
//!
//! A device list says which devices an account has, and with which keys. The
//! hub stores and serves it, and the hub is not trusted with it: a device
//! uses a list only after it has verified it against the account public key
//! it has pinned for that account (section 11, requirements 3 and 4).
//!
//! - The signature must verify over the exact bytes received, against the
//!   pin, before any field of the list is used.
//! - The list must name the expected handle and the pinned key.
//! - Its version must not be lower than the highest this device has seen for
//!   that account, which the store remembers.
//! - With the version of the highest seen, it must be the list this device
//!   holds, byte for byte. The hub takes each version once, so another list
//!   with that version means that the hub lied or that the account key was
//!   misused. The device keeps the list it has, and says so in the daemon's
//!   log, not more than once a minute for one account.
//! - With a later version, it must stand at the end of an unbroken chain
//!   from the list this device holds. The device fetches every version in
//!   between. Each must verify, carry the next version number, and name in
//!   `prev` the hash of the one before. A list that does not link to the one
//!   this device holds is refused, also when it is validly signed, and the
//!   device keeps the list it has and says so in the log in the same way.
//! - A device that holds no list of an account has nothing to link to, and
//!   takes the list the hub gives it when the signature verifies.
//! - A device keeps every version of its own account's list that it has
//!   accepted. When the hub serves an older version of that list than the
//!   device holds, as after the hub was restored from an older copy of its
//!   database, the device publishes again, in order, every version after the
//!   one the hub serves that links to it, and then reads the hub's list as
//!   before. [`refresh_own`] does this, so it happens wherever the daemon
//!   reads its own list from the hub.
//!
//! The pin for a contact is the account key the store holds for that contact
//! (section 4, Contacts). The store's contacts are the pins this device has
//! accepted. Keeping them so, for example dropping a pin whose signer has
//! left the own device list, is the work of `daemon::contacts`, not of this
//! module. The pin for the own account is the key this device learned when
//! it was set up ([`Core::account_pk`]).
//!
//! [`refresh_own`] and [`refresh_contact`] fetch a list from the hub, verify
//! it and store it. [`stored`] reads the last verified list back without the
//! network, and verifies it again. All three return a [`Verified`], which
//! nothing else can make: holding one means the list passed.
//!
//! [`own_in_use`] and [`contact_in_use`] are for whoever needs a list to work
//! with now, as sending does: the hub's list when it passes, and the list
//! this device holds when the hub serves another one under the same version
//! or a later one that does not link to it.
//!
//! A list that is rejected changes nothing in the store. The highest version
//! seen is kept for a handle, also after its contact is removed.
//!
//! None of the three takes the processing lock of the [`Core`]: each reads
//! and writes in short transactions of the store, and never holds one while
//! it waits for the hub.

#![warn(missing_docs)]

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use handoff_core::Error as CoreError;
use handoff_core::devicelist::{Chain, Device, DeviceList, SignedDeviceList};
use handoff_core::ids::{DeviceId, Handle};
use handoff_core::keys::VerifyingKey;

use crate::daemon::core::Core;
use crate::hub::{HubError, codes};
use crate::list_chain::{self, Judged, Refusal};
use crate::store::{StoreError, StoredDeviceList, Tx};

/// Why there is no verified device list.
///
/// The variants for a list that was rejected say which rule it broke, and
/// never repeat anything the list holds.
#[derive(Debug, thiserror::Error)]
pub enum ListError {
    /// The handle is not a contact of this account, so there is no pinned
    /// key to verify a list of it against. The hub was not asked.
    #[error("that account is not a contact")]
    NotAContact,
    /// The signature does not verify over the bytes received against the
    /// pinned account key (section 11, requirement 4). The list was not
    /// read.
    #[error("the device list is not signed by the pinned account key")]
    BadSignature,
    /// The list is signed by the pinned key and names another handle, or
    /// another key as its own.
    #[error("the device list is not the list of that account")]
    WrongAccount,
    /// The list's version is lower than the highest this device has seen for
    /// the account (section 11, requirement 4).
    #[error("the device list has version {got}, and this device has already seen version {seen}")]
    RolledBack {
        /// The highest version seen before.
        seen: u64,
        /// The version of the list that was rejected.
        got: u64,
    },
    /// The list has the version of the list this device holds for the
    /// account, and is not that list, byte for byte (section 4; section 11,
    /// requirement 4). Two lists carry one version: the hub lied, or the
    /// account key was used somewhere else. The list this device holds stays.
    #[error(
        "the hub serves another device list with version {version} than the one this device holds: two lists carry one version"
    )]
    VersionReused {
        /// The version both lists carry.
        version: u64,
    },
    /// The list has a later version than the list this device holds for the
    /// account, and does not link to it (section 4; section 11, requirement
    /// 4): a version in between is missing, carries another number than the
    /// next one, or does not name in `prev` the hash of the one before. The
    /// list may be validly signed all the same. The list this device holds
    /// stays.
    #[error(
        "the hub serves device list version {got}, which does not link to version {held}, the one this device holds"
    )]
    NotLinked {
        /// The version of the list this device holds.
        held: u64,
        /// The version of the list that was refused.
        got: u64,
    },
    /// The list is signed by the pinned key and is not a device list as
    /// section 4 describes one.
    #[error("the device list is signed by the pinned account key, but is not a valid device list")]
    Malformed,
    /// The hub could not be reached, or refused to serve the list.
    #[error(transparent)]
    Hub(#[from] HubError),
    /// The store could not be read or written.
    #[error(transparent)]
    Store(#[from] StoreError),
}

impl ListError {
    /// True for the two refusals this module writes to the daemon's log
    /// itself, not more than once a minute for one account: a list whose
    /// version was used twice, and a later list that does not link to the
    /// one this device holds. Whoever logs why a list could not be had
    /// passes these over, so that the log is not filled by a hub that lies
    /// on every request.
    pub(crate) fn is_in_the_log_already(&self) -> bool {
        self.keeps_the_held_list()
    }

    /// True for the two refusals that only a device which holds a list of
    /// the account can make: the hub serves another list under the version
    /// of the held one, or a later one that does not link to it. For both,
    /// section 4 says that the client keeps the list it has: the held list
    /// stays in use, and there is nothing to try again for.
    pub(crate) fn keeps_the_held_list(&self) -> bool {
        matches!(self, Self::VersionReused { .. } | Self::NotLinked { .. })
    }
}

/// A device list that was verified against the pinned key of its account.
///
/// Only this module makes one, and only from a list that passed every check
/// of section 4.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    signed: SignedDeviceList,
    list: DeviceList,
}

impl Verified {
    /// The list.
    pub fn list(&self) -> &DeviceList {
        &self.list
    }

    /// The exact bytes that were verified, with the account key's signature.
    pub fn signed(&self) -> &SignedDeviceList {
        &self.signed
    }

    /// The list's version.
    pub fn version(&self) -> u64 {
        self.list.version
    }

    /// The device with this id, if the list names it.
    pub fn device(&self, id: &DeviceId) -> Option<&Device> {
        self.list.device(id)
    }

    /// True when the list names a device with this id. For the own list and
    /// the own device id, false means that this device was revoked.
    pub fn has_device(&self, id: &DeviceId) -> bool {
        self.device(id).is_some()
    }
}

/// Fetches the own account's device list from the hub, verifies it against
/// the pin for the own account, and stores it.
///
/// The list is returned also when it no longer names this device: ask
/// [`Verified::has_device`] and decide. (A hub that follows section 6 refuses
/// the request of a device that left its list, so that case shows as a
/// [`ListError::Hub`] with `unauthorized` first.)
///
/// When the hub serves an older version than this device holds, as after
/// the hub was restored from an older copy of its database, the device
/// publishes again, in order, the versions it keeps after the one the hub
/// serves, and then reads the hub's list as before (section 4). See
/// [`publish_again`]. The older list itself is never taken (section 11,
/// requirement 4): when the hub still serves one afterwards, the answer is
/// [`ListError::RolledBack`] as before, and the device keeps its list.
pub async fn refresh_own(core: &Core) -> Result<Verified, ListError> {
    let handle = core.handle();
    // The version the hub served when this device last published again. A
    // hub that serves no later one after that has taken nothing more, and
    // the device stops there, so this ends.
    let mut published_after: Option<u64> = None;
    loop {
        let fetched = core.hub().device_list(handle).await?;
        match accept(core, handle, fetched.clone()).await {
            Err(error @ ListError::RolledBack { got, .. })
                if published_after.is_none_or(|before| got > before) =>
            {
                published_after = Some(got);
                if !publish_again(core, &fetched).await? {
                    // Nothing reached the hub: what it serves is as it was.
                    return Err(error);
                }
            }
            other => return other,
        }
    }
}

/// Publishes again, in order, the versions of the own list this device keeps
/// after `served`, the older list the hub serves (section 4). Each is sent
/// exactly as the account key signed it, with a request signed by the
/// device, which never holds the account key.
///
/// Only versions that link to `served` are published: each must verify, carry
/// the next version number, and name in `prev` the hash of the one before,
/// beginning with `served`. The first that does not ends it, and so does the
/// first the hub does not take: a `409 version_conflict`, because another
/// device of the account has just published that version, or any other
/// failure.
///
/// True when the hub may now serve another list than `served`: it took a
/// version, or answered `version_conflict`. The caller then reads the hub's
/// list again and goes on from there.
async fn publish_again(core: &Core, served: &SignedDeviceList) -> Result<bool, ListError> {
    let handle = core.handle();
    let account_pk = core.account_pk();
    // `accept` refused `served` only after it verified it, but this function
    // trusts no caller for that (section 11, requirement 3).
    let served_list = served.verify(handle, account_pk).map_err(list_error)?;
    let kept = {
        let mut tx = core.store().begin().await?;
        let mut kept = tx.own_device_lists_after(served_list.version).await?;
        // A device set up before versions were kept holds its current list
        // only, in `device_lists`. The transaction ends before the hub is
        // asked anything.
        if let Some(held) = tx.device_list(handle).await? {
            let last_kept = kept
                .last()
                .and_then(|signed| signed.verify(handle, account_pk).ok())
                .map_or(served_list.version, |list| list.version);
            if held.highest_version > last_kept {
                kept.push(held.signed);
            }
        }
        kept
    };

    let mut chain = Chain::from_held(handle, account_pk, served_list.version, served);
    let mut changed = false;
    for signed in kept {
        if chain.step(&signed).is_err() {
            // It does not link to the list the hub serves: not published,
            // and nor is anything after it.
            break;
        }
        match core.hub().republish_device_list(handle, &signed).await {
            Ok(_) => changed = true,
            Err(error) if error.is_code(codes::VERSION_CONFLICT) => return Ok(true),
            Err(_) => break,
        }
    }
    Ok(changed)
}

/// Fetches a contact's device list from the hub, verifies it against the
/// account key pinned for that contact, and stores it.
///
/// A handle that is not a contact is [`ListError::NotAContact`], and the hub
/// is not asked. The own handle is not a contact: use [`refresh_own`].
pub async fn refresh_contact(core: &Core, handle: &Handle) -> Result<Verified, ListError> {
    // Without a pin there is nothing to verify a list against, so the hub
    // is not asked for one. The transaction ends before the request begins.
    {
        let mut tx = core.store().begin().await?;
        contact_pin(&mut tx, handle).await?;
    }
    let fetched = core.hub().device_list(handle).await?;
    accept(core, handle, fetched).await
}

/// The last verified list of the own account or of a contact, from the
/// store, without the network. `None` when none was stored yet.
///
/// The stored list is verified again before it is returned (section 11,
/// requirement 3). A handle that is neither the own one nor a contact's is
/// [`ListError::NotAContact`]: there is no pin to verify its list against.
pub async fn stored(core: &Core, handle: &Handle) -> Result<Option<Verified>, ListError> {
    let mut tx = core.store().begin().await?;
    let pin = pin_for(&mut tx, core, handle).await?;
    let Some(stored) = tx.device_list(handle).await? else {
        return Ok(None);
    };
    let list = verify(&stored.signed, handle, &pin, Some(&stored))?;
    Ok(Some(Verified {
        signed: stored.signed,
        list,
    }))
}

/// The own account's device list to work with now (section 6, Sending, step
/// 1): the hub's, fetched, verified and stored as [`refresh_own`] does.
///
/// When the hub serves another list than the one this device holds under the
/// same version, or a later one that does not link to it, the answer is the
/// list this device holds (section 4: "the client keeps the list it has"). A
/// hub gains nothing by that: it could have served the held list itself.
/// Every other refusal is passed on.
pub async fn own_in_use(core: &Core) -> Result<Verified, ListError> {
    held_when_kept(core, core.handle(), refresh_own(core).await).await
}

/// A contact's device list to work with now: as [`own_in_use`], for the
/// account of a contact.
pub async fn contact_in_use(core: &Core, handle: &Handle) -> Result<Verified, ListError> {
    held_when_kept(core, handle, refresh_contact(core, handle).await).await
}

/// Puts the list this device holds in the place of a refusal after which
/// the client keeps the list it has.
async fn held_when_kept(
    core: &Core,
    handle: &Handle,
    refreshed: Result<Verified, ListError>,
) -> Result<Verified, ListError> {
    match refreshed {
        Err(error) if error.keeps_the_held_list() => stored(core, handle).await?.ok_or(error),
        other => other,
    }
}

/// Verifies a list the hub gave for `handle` and stores it.
///
/// In the usual case that is one transaction of the store: the list this
/// device holds is read, the hub's list is checked against it, and it is
/// written, with nothing in between.
///
/// A list that is more than one version ahead of the held one needs the
/// versions in between, and the hub is not asked while a transaction is
/// open. So the chain is walked from the held list as it was read, and then
/// a second transaction stores the hub's list only if this device still
/// holds that same list. When it holds another by then, because another
/// task stored one meanwhile, the hub's list is judged again against that
/// one. The held list only ever moves to a later version, so this ends.
///
/// A list that is rejected leaves the store as it was. So does a list the
/// store holds already, byte for byte: there is nothing to write.
async fn accept(
    core: &Core,
    handle: &Handle,
    fetched: SignedDeviceList,
) -> Result<Verified, ListError> {
    loop {
        let mut tx = core.store().begin().await?;
        // The pin is read here, in the transaction that stores the list: a
        // contact that was removed while the hub was being asked has none.
        let pin = pin_for(&mut tx, core, handle).await?;
        let held = tx.device_list(handle).await?;
        let held = match list_chain::judge(&fetched, handle, &pin, held.as_ref()) {
            Ok(Judged::Accepted(list)) => {
                let unchanged = held.as_ref().is_some_and(|held| held.signed == fetched);
                if !unchanged {
                    tx.put_device_list(&fetched, &list).await?;
                    if handle == core.handle() {
                        tx.keep_own_device_list(&fetched, &list).await?;
                    }
                    tx.commit().await?;
                }
                return Ok(Verified {
                    signed: fetched,
                    list,
                });
            }
            Ok(Judged::Ahead(held)) => held.clone(),
            Err(error) => return Err(refused(core, handle, error)),
        };
        // More than one version ahead of the list this device holds. The
        // transaction ends before the hub is asked for what lies between.
        drop(tx);
        let walked = list_chain::walk(&fetched, handle, &pin, &held, |version| {
            core.hub().device_list_version(handle, version)
        })
        .await;
        let (list, between) = match walked {
            Ok(walked) => walked,
            Err(Refusal::List(error)) => return Err(refused(core, handle, error)),
            Err(Refusal::Hub(error)) => return Err(ListError::Hub(error)),
        };

        let mut tx = core.store().begin().await?;
        let still_pinned = pin_for(&mut tx, core, handle).await? == pin;
        let still_held = tx.device_list(handle).await?.as_ref() == Some(&held);
        if still_pinned && still_held {
            tx.put_device_list(&fetched, &list).await?;
            if handle == core.handle() {
                // The versions in between were accepted with the chain they
                // form: they are kept as well (section 4).
                for (signed, list) in &between {
                    tx.keep_own_device_list(signed, list).await?;
                }
                tx.keep_own_device_list(&fetched, &list).await?;
            }
            tx.commit().await?;
            return Ok(Verified {
                signed: fetched,
                list,
            });
        }
        // The chain was walked from a list this device no longer holds.
    }
}

/// What a refused list of `handle` is called here, said in the daemon's log
/// when it is one of the two refusals only a device that holds the real
/// list can make (section 4): such a lie is made noticeable.
fn refused(core: &Core, handle: &Handle, error: CoreError) -> ListError {
    let error = list_error(error);
    if error.keeps_the_held_list() {
        core.list_refusals().note(handle, &error);
    }
    error
}

/// The account key a list of `handle` is verified against: the pin for the
/// own account, or the key in the pin of a contact.
async fn pin_for(tx: &mut Tx, core: &Core, handle: &Handle) -> Result<VerifyingKey, ListError> {
    if handle == core.handle() {
        Ok(*core.account_pk())
    } else {
        contact_pin(tx, handle).await
    }
}

/// The account key pinned for a contact.
async fn contact_pin(tx: &mut Tx, handle: &Handle) -> Result<VerifyingKey, ListError> {
    let contact = tx.contact(handle).await?.ok_or(ListError::NotAContact)?;
    Ok(contact.account_pk)
}

/// The checks of section 4 for the list the store holds, read back: the
/// signature over the exact bytes against the pinned key, then the handle
/// and the key the list names, then its version against the highest seen,
/// which is its own. Says which one failed, and repeats nothing of the list.
fn verify(
    signed: &SignedDeviceList,
    handle: &Handle,
    pin: &VerifyingKey,
    held: Option<&StoredDeviceList>,
) -> Result<DeviceList, ListError> {
    let verified = match held {
        Some(held) => signed.verify_against_held(handle, pin, held.highest_version, &held.signed),
        None => signed.verify_not_rolled_back(handle, pin, 0),
    };
    verified.map_err(list_error)
}

/// Which rule of section 4 a list broke, with nothing of the list in it.
fn list_error(error: CoreError) -> ListError {
    match error {
        CoreError::BadSignature => ListError::BadSignature,
        CoreError::Mismatch { .. } => ListError::WrongAccount,
        CoreError::Rollback { seen, got } => ListError::RolledBack { seen, got },
        CoreError::VersionReused { version } => ListError::VersionReused { version },
        CoreError::NotLinked { held, got } => ListError::NotLinked { held, got },
        // What is left is a list the pinned key signed that breaks a rule of
        // section 4. The reason the parser gives may quote the list, so it
        // is not passed on.
        _ => ListError::Malformed,
    }
}

/// The reason code the daemon's log holds when the hub served another list
/// than the one this device holds under the same version.
pub(crate) const VERSION_REUSED: &str = "list_version_reused";

/// The reason code the daemon's log holds when the hub served a later list
/// that does not link to the one this device holds.
pub(crate) const NOT_LINKED: &str = "list_not_linked";

/// How long the log stays silent about one account after it has said that
/// the hub served another list under a version this device holds.
const SILENT_FOR: Duration = Duration::from_secs(60);

/// When the daemon last wrote to its log that the hub served a list which
/// only a device that holds the real one can refuse, for each account and
/// each of the two refusals: another list under the version of the held
/// one, and a later list that does not link to it.
///
/// A hub that lies does so on every request, and the daemon asks for a list
/// before every message it sends. The log says it each time it happens, but
/// not more than once a minute for one account and one kind of refusal, so
/// that it stays readable and does not grow without bound. Kept in memory: a
/// daemon that starts says it again.
#[derive(Debug, Default)]
pub struct Refusals {
    last: Mutex<BTreeMap<(Handle, &'static str), Instant>>,
}

impl Refusals {
    /// Notes that a list of `handle` was refused because its version was
    /// used twice or because it does not link to the held one, and writes
    /// it to the daemon's log when a minute has passed since it last did so
    /// for that account and that refusal. Any other refusal is not noted.
    pub(crate) fn note(&self, handle: &Handle, refusal: &ListError) {
        let reason = match refusal {
            ListError::VersionReused { .. } => VERSION_REUSED,
            ListError::NotLinked { .. } => NOT_LINKED,
            _ => return,
        };
        if !self.is_due(handle, reason, Instant::now()) {
            return;
        }
        if reason == VERSION_REUSED {
            tracing::error!(
                reason = VERSION_REUSED,
                "the hub serves another device list than the one this device holds under the \
                 same version: the hub lied, or the account key was used somewhere else. This \
                 device keeps the list it has"
            );
        } else {
            tracing::error!(
                reason = NOT_LINKED,
                "the hub serves a later device list that does not link to the one this device \
                 holds: the hub lied or does not have the versions in between, or the account \
                 key was used somewhere else. This device keeps the list it has"
            );
        }
    }

    /// True when a refusal at `now` is to be written to the log: the first
    /// of its kind for this account, or the first in a minute. Notes it as
    /// written.
    fn is_due(&self, handle: &Handle, reason: &'static str, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (handle.clone(), reason);
        let due = last
            .get(&key)
            .is_none_or(|written| now.saturating_duration_since(*written) >= SILENT_FOR);
        if due {
            // An account is forgotten once its minute is over, so the map
            // holds no more entries than were refused in the last minute.
            last.retain(|_, written| now.saturating_duration_since(*written) < SILENT_FOR);
            last.insert(key, now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(text: &str) -> Handle {
        Handle::parse(text).unwrap()
    }

    #[test]
    fn a_refused_list_is_logged_once_a_minute_for_each_account() {
        let refusals = Refusals::default();
        let start = Instant::now();
        let after = |seconds: u64| start + Duration::from_secs(seconds);
        let (alice, bobby) = (handle("alice"), handle("bobby"));

        let reused = VERSION_REUSED;
        assert!(
            refusals.is_due(&alice, reused, start),
            "the first is written"
        );
        // A hub that lies on every request: nothing more for a minute.
        for seconds in [0, 1, 30, 59] {
            assert!(
                !refusals.is_due(&alice, reused, after(seconds)),
                "{seconds}"
            );
        }
        // Another account has a minute of its own.
        assert!(refusals.is_due(&bobby, reused, after(10)));
        assert!(!refusals.is_due(&bobby, reused, after(69)));
        // After the minute it is written again, and then not for a minute.
        assert!(refusals.is_due(&alice, reused, after(60)));
        assert!(!refusals.is_due(&alice, reused, after(119)));
        assert!(refusals.is_due(&alice, reused, after(120)));
        assert!(refusals.is_due(&bobby, reused, after(70)));
    }

    #[test]
    fn a_list_that_does_not_link_has_a_minute_of_its_own() {
        let refusals = Refusals::default();
        let start = Instant::now();
        let after = |seconds: u64| start + Duration::from_secs(seconds);
        let alice = handle("alice");

        assert!(refusals.is_due(&alice, VERSION_REUSED, start));
        // The other refusal for the same account is another thing to say.
        assert!(refusals.is_due(&alice, NOT_LINKED, after(1)));
        for seconds in [1, 30, 60] {
            assert!(
                !refusals.is_due(&alice, NOT_LINKED, after(seconds)),
                "{seconds}"
            );
        }
        assert!(refusals.is_due(&alice, NOT_LINKED, after(61)));
    }

    #[test]
    fn only_the_two_refusals_that_keep_the_held_list_are_noted() {
        let refusals = Refusals::default();
        let alice = handle("alice");
        refusals.note(&alice, &ListError::BadSignature);
        refusals.note(&alice, &ListError::RolledBack { seen: 3, got: 2 });
        refusals.note(&alice, &ListError::Malformed);
        assert!(refusals.last.lock().unwrap().is_empty());

        refusals.note(&alice, &ListError::NotLinked { held: 2, got: 5 });
        refusals.note(&alice, &ListError::VersionReused { version: 2 });
        assert_eq!(refusals.last.lock().unwrap().len(), 2);

        assert!(ListError::NotLinked { held: 2, got: 5 }.keeps_the_held_list());
        assert!(ListError::VersionReused { version: 2 }.keeps_the_held_list());
        assert!(ListError::NotLinked { held: 2, got: 5 }.is_in_the_log_already());
        for other in [
            ListError::BadSignature,
            ListError::WrongAccount,
            ListError::RolledBack { seen: 3, got: 2 },
            ListError::Malformed,
            ListError::NotAContact,
        ] {
            assert!(!other.keeps_the_held_list(), "{other}");
            assert!(!other.is_in_the_log_already(), "{other}");
        }
    }

    #[test]
    fn only_the_accounts_of_the_last_minute_are_remembered() {
        let refusals = Refusals::default();
        let start = Instant::now();
        for n in 0..50u64 {
            let account = handle(&format!("account-{n}"));
            assert!(refusals.is_due(
                &account,
                VERSION_REUSED,
                start + Duration::from_secs(n * 61)
            ));
        }
        assert_eq!(refusals.last.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_earlier_reading_of_the_clock_keeps_the_log_silent() {
        // `Instant` never goes back, but two tasks may read it in either
        // order. An earlier reading must not be taken for a later one.
        let refusals = Refusals::default();
        let start = Instant::now() + Duration::from_secs(100);
        let alice = handle("alice");
        assert!(refusals.is_due(&alice, VERSION_REUSED, start));
        assert!(!refusals.is_due(&alice, VERSION_REUSED, start - Duration::from_secs(50)));
    }
}
