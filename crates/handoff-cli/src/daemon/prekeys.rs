//! Keeping this device's pre-keys stocked on the hub, and replacing them by
//! time (section 6, "Keeping pre-keys stocked" and "Replacing pre-keys by
//! time").
//!
//! A sender starts a ratchet session with this device from a pre-key bundle
//! it claims from the hub. A device with no pre-keys on the hub cannot be
//! reached. So the daemon counts what the hub still holds, on every new
//! stream and after messages were received, and uploads a fresh set of 50
//! one-time keys of each kind when either count is below 10.
//!
//! # A set is replaced once it is 7 days old
//!
//! A hub that hands out no one-time key, or a device nobody writes to,
//! never brings the counts down. The signed pre-key and the last-resort
//! post-quantum pre-key of the set would then be handed out for ever. So a
//! fresh set is also uploaded once the current one is 7 days old, whatever
//! counts the hub reports: the hub is then not even asked for them.
//!
//! [`stock_at`] looks at the age every time it runs, and it runs first on
//! every new stream, before the messages that wait are listed or fetched
//! (`sync`). So a device that was off for longer than 7 days uploads its
//! fresh set when its daemon starts, before it fetches what waits. While the
//! daemon runs, its sweep looks at the age from time to time
//! ([`is_due`]) and has the task that owns the stream replace the set.
//!
//! The store's `meta` holds, under `prekeys.uploaded_at`, when the current
//! set was made, in Unix seconds. A store that notes an upload and not its
//! time was written before this rule: the age of its set is not known, and
//! the set is replaced.
//!
//! # Which private halves are kept
//!
//! The private halves of every set are in the store. Section 6 keeps those
//! of the upload before the current one, "so a sender who claimed a bundle
//! just before the change still reaches it", and deletes older ones. That
//! holds for a set that is replaced because of its age too.
//!
//! The store's `meta` holds, under `prekeys.current`, the id of the signed
//! pre-key of the newest upload the hub confirmed. Ids rise from set to
//! set, so that one number says where a set begins. When the hub confirms
//! a new upload, everything below the number noted before is pruned, and
//! the new number is noted. What stays is the set that was current until
//! now and everything after it.
//!
//! A set whose upload was never confirmed is not lost track of. While the
//! daemon runs, the same signed document is sent again, which the hub
//! takes for the same upload (section 8). After a restart the document is
//! gone, and the keys stay in the store, unused, until a later upload
//! prunes them: they are newer than the set noted, so nothing that a
//! sender could still hold a bundle of is ever deleted early.

#![warn(missing_docs)]

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use handoff_core::api::PreKeyCount;
use handoff_core::encoding::B64;
use handoff_core::prekeys::{
    ONE_TIME_PREKEYS, OneTimePreKey, PreKeyUpload, SignedPreKey, SignedPreKeyUpload,
};
use handoff_session::{GeneratedPreKeys, SignedPublicKey, generate_prekeys, prune_prekeys_before};
use tokio::time::Instant;

use crate::daemon::Shared;
use crate::daemon::core::Core;
use crate::daemon::receive::Now;
use crate::daemon::sync::Failure;
use crate::store::StoreError;

/// Section 6: below this many one-time pre-keys of either kind, the device
/// uploads a fresh set.
const LOW_WATER: u64 = 10;

/// Section 6, "Replacing pre-keys by time": a device uploads a fresh set
/// once its current one is this old.
pub const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Where the store notes the newest upload the hub confirmed: the id of
/// its signed pre-key, in decimal.
const CURRENT: &str = "prekeys.current";

/// Where the store notes when the set of [`CURRENT`] was made: Unix
/// seconds, in decimal.
const UPLOADED_AT: &str = "prekeys.uploaded_at";

/// A set that was made and whose upload the hub has not confirmed yet.
#[derive(Clone)]
struct Unconfirmed {
    /// The id of the set's signed pre-key.
    first_id: u32,
    /// The signed document.
    upload: SignedPreKeyUpload,
    /// When the set was made.
    made_at: Now,
}

/// What this module keeps between two checks, in memory.
#[derive(Default)]
pub struct Stock {
    /// A set that was made and whose upload the hub has not confirmed yet.
    unconfirmed: Mutex<Option<Unconfirmed>>,
    /// When the pre-keys were last looked at.
    counted_at: Mutex<Option<Instant>>,
    /// When a set was last replaced, or tried to be, because of its age
    /// while the daemon ran.
    replaced_by_time_at: Mutex<Option<Instant>>,
    /// Held for the whole of one check, so that two checks at the same
    /// moment do not each make a set.
    checking: tokio::sync::Mutex<()>,
}

/// What a check of the pre-keys came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stocked {
    /// The hub holds enough one-time keys of a set that is not 7 days old.
    /// Nothing was uploaded.
    Enough,
    /// A fresh set is on the hub: the counts ran low, or the set before it
    /// was 7 days old.
    Uploaded,
}

/// True when the store notes an upload the hub confirmed.
pub(crate) async fn were_uploaded(core: &Core) -> bool {
    async {
        let mut tx = core.store().begin().await?;
        tx.meta(CURRENT).await
    }
    .await
    .is_ok_and(|noted| noted.is_some())
}

/// Counts the pre-keys on the hub and uploads a fresh set when they run
/// low, or when the current set is 7 days old. Safe to repeat.
pub(crate) async fn stock(shared: &Shared) -> Result<(), Failure> {
    let max_age = shared.options.prekey_max_age;
    stock_at(&shared.core, &shared.prekeys, max_age, Now::system()).await?;
    // Keys are there, so there is an upload.
    shared.link.set_reachable(true);
    Ok(())
}

/// [`stock`], for after messages were received: at most once in every
/// [`crate::daemon::Options::prekey_check_interval`].
pub(crate) async fn stock_after_receiving(shared: &Shared) -> Result<(), Failure> {
    let counted_at = *shared
        .prekeys
        .counted_at
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if counted_at.is_some_and(|at| at.elapsed() < shared.options.prekey_check_interval) {
        return Ok(());
    }
    stock(shared).await
}

/// [`stock`], for when the daemon's sweep found the current set to be 7 days
/// old while the daemon runs (section 6, "Replacing pre-keys by time"). The
/// age is looked at again here: the set may have been replaced since. A
/// replacement that fails is tried again at most once in every
/// [`crate::daemon::Options::prekey_check_interval`].
pub(crate) async fn stock_by_time(shared: &Shared) -> Result<(), Failure> {
    if !is_due(&shared.core, shared.options.prekey_max_age, Now::system()).await? {
        return Ok(());
    }
    {
        let mut tried_at = shared
            .prekeys
            .replaced_by_time_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if tried_at.is_some_and(|at| at.elapsed() < shared.options.prekey_check_interval) {
            return Ok(());
        }
        *tried_at = Some(Instant::now());
    }
    stock(shared).await
}

/// Brings this device's pre-keys on the hub up to date at the time `now`
/// (section 6, "Keeping pre-keys stocked" and "Replacing pre-keys by
/// time"). Safe to repeat.
///
/// - A set whose upload the hub never confirmed is sent again first, byte
///   for byte as before.
/// - When the current set is `max_age` old or older, a fresh set is made and
///   uploaded, whatever the hub holds: the hub is not asked for its counts.
///   The daemon passes [`MAX_AGE`], the 7 days of section 6.
/// - Otherwise the hub is asked how many one-time keys it holds, and a fresh
///   set is made and uploaded when it holds fewer than 10 of either kind.
///
/// The private halves of the set that was current until now stay in the
/// store, and those of older sets are deleted.
///
/// The daemon's runtime calls this with the time of the machine's clock,
/// first on every new stream, and before it lists or fetches the messages
/// that wait.
pub async fn stock_at(
    core: &Core,
    stock: &Stock,
    max_age: Duration,
    now: Now,
) -> Result<Stocked, Failure> {
    let _one_at_a_time = stock.checking.lock().await;
    *stock
        .counted_at
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());

    // A set whose upload was not confirmed goes first, byte for byte as
    // before: if the hub has it already, nothing changes there.
    let unconfirmed = stock
        .unconfirmed
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(set) = unconfirmed {
        core.hub().upload_prekeys(&set.upload).await?;
        confirmed(core, stock, &set).await?;
    }

    // Section 6, "Replacing pre-keys by time": whatever counts the hub
    // reports.
    if !is_due(core, max_age, now).await? {
        let count = core.hub().prekey_count().await?;
        if !runs_low(count) {
            return Ok(Stocked::Enough);
        }
    }

    let set = fresh_set(core, now).await?;
    *stock
        .unconfirmed
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(set.clone());
    core.hub().upload_prekeys(&set.upload).await?;
    confirmed(core, stock, &set).await?;
    Ok(Stocked::Uploaded)
}

/// Section 6: fewer than 10 one-time pre-keys of either kind.
fn runs_low(count: PreKeyCount) -> bool {
    count.prekeys < LOW_WATER || count.pq_prekeys < LOW_WATER
}

/// True when the set of pre-keys the store notes as current is `max_age` old
/// or older at `now`, so that a fresh set is due whatever the hub holds
/// (section 6, "Replacing pre-keys by time").
///
/// - A store that notes no upload has no current set to be old: the counts
///   decide, and a hub that holds nothing gets a first set.
/// - A store that notes an upload and not when it was made cannot tell the
///   age of its set, and the set is replaced.
/// - A time that lies after `now`, because the clock was set back, is no
///   age at all: the set is not due.
pub async fn is_due(core: &Core, max_age: Duration, now: Now) -> Result<bool, StoreError> {
    let mut tx = core.store().begin().await?;
    if tx.meta(CURRENT).await?.is_none() {
        return Ok(false);
    }
    let made_at = tx
        .meta(UPLOADED_AT)
        .await?
        .and_then(|seconds| seconds.parse::<i64>().ok());
    Ok(made_at.is_none_or(|made_at| is_old(made_at, max_age, now)))
}

/// True when a set made at `made_at`, in Unix seconds, is `max_age` old or
/// older at `now`.
fn is_old(made_at: i64, max_age: Duration, now: Now) -> bool {
    let age = now.unix_seconds().saturating_sub(made_at);
    u64::try_from(age).is_ok_and(|age| age >= max_age.as_secs())
}

/// Makes a fresh set of pre-keys at `now`, keeps their private halves in the
/// store, and returns the set with the signed document to upload.
async fn fresh_set(core: &Core, now: Now) -> Result<Unconfirmed, Failure> {
    let keys = {
        // Ratchet state is touched: no other operation runs meanwhile.
        let _exclusive = core.exclusive().await;
        core.store()
            .ratchet(|records| {
                generate_prekeys(
                    core.identity(),
                    records,
                    ONE_TIME_PREKEYS,
                    now.unix_millis(),
                )
            })
            .await?
    };
    let first_id = keys.signed_prekey.id;
    let upload = document(keys)
        .sign(core.signing_key())
        .map_err(|_| Failure::other("prekeys_not_signed"))?;
    Ok(Unconfirmed {
        first_id,
        upload,
        made_at: now,
    })
}

/// The document of section 6 for a set of keys.
fn document(keys: GeneratedPreKeys) -> PreKeyUpload {
    let signed = |key: SignedPublicKey| SignedPreKey {
        id: key.id,
        key: B64(key.key),
        sig: B64(key.sig),
    };
    PreKeyUpload {
        v: 1,
        signed_prekey: signed(keys.signed_prekey),
        pq_last_resort: signed(keys.pq_last_resort),
        prekeys: keys
            .prekeys
            .into_iter()
            .map(|key| OneTimePreKey {
                id: key.id,
                key: B64(key.key),
            })
            .collect(),
        pq_prekeys: keys.pq_prekeys.into_iter().map(signed).collect(),
    }
}

/// The hub holds `set`: prunes what is older than the set that was current
/// until now, and notes the new one with the time it was made.
async fn confirmed(core: &Core, stock: &Stock, set: &Unconfirmed) -> Result<(), Failure> {
    if note_upload(core, set.first_id, set.made_at).await? {
        tracing::info!(
            reason = "prekeys_uploaded",
            "a fresh set of pre-keys is on the hub"
        );
    }
    let mut unconfirmed = stock
        .unconfirmed
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if unconfirmed
        .as_ref()
        .is_some_and(|pending| pending.first_id == set.first_id)
    {
        *unconfirmed = None;
    }
    Ok(())
}

/// In one transaction: deletes every pre-key older than the set that was
/// noted as current, and notes the set that begins at `first_id` instead,
/// with the time it was made. Does nothing, and returns false, when that set
/// is the one noted already.
async fn note_upload(core: &Core, first_id: u32, made_at: Now) -> Result<bool, StoreError> {
    let _exclusive = core.exclusive().await;
    let mut tx = core.store().begin().await?;
    let noted = tx
        .meta(CURRENT)
        .await?
        .and_then(|id| id.parse::<u32>().ok());
    if noted == Some(first_id) {
        return Ok(false);
    }
    if let Some(until_now) = noted {
        // The set that was current stays: a sender may have claimed a
        // bundle of it a moment ago. What came before it goes.
        tx.ratchet(|records| prune_prekeys_before(until_now, records))
            .await?;
    }
    tx.set_meta(CURRENT, &first_id.to_string()).await?;
    tx.set_meta(UPLOADED_AT, &made_at.unix_seconds().to_string())
        .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_set_is_due_when_either_kind_runs_low() {
        let count = |prekeys, pq_prekeys| PreKeyCount {
            prekeys,
            pq_prekeys,
        };
        assert!(!runs_low(count(50, 50)));
        assert!(!runs_low(count(10, 10)));
        assert!(runs_low(count(9, 50)));
        assert!(runs_low(count(50, 9)));
        assert!(runs_low(count(0, 0)));
    }

    /// Section 6, "Replacing pre-keys by time": a set is replaced once it is
    /// 7 days old, and not a second before.
    #[test]
    fn a_set_is_old_once_it_is_seven_days_old_and_not_before() {
        let made_at = 1_795_000_000i64;
        let at = |seconds: i64| Now::from_unix_millis((made_at + seconds) as u64 * 1000);
        let week = 7 * 24 * 60 * 60;
        assert_eq!(MAX_AGE, Duration::from_secs(week as u64));
        assert!(!is_old(made_at, MAX_AGE, at(0)));
        assert!(!is_old(made_at, MAX_AGE, at(week - 1)));
        assert!(is_old(made_at, MAX_AGE, at(week)));
        assert!(is_old(made_at, MAX_AGE, at(week + 1)));
        assert!(is_old(made_at, MAX_AGE, at(30 * week)));
        // A clock that was set back gives no age.
        assert!(!is_old(made_at, MAX_AGE, at(-1)));
        assert!(!is_old(made_at, MAX_AGE, at(-30 * week)));
    }

    #[test]
    fn the_document_holds_every_key_of_the_set_under_its_own_id() {
        let signed = |id: u32| SignedPublicKey {
            id,
            key: vec![id as u8; 3],
            sig: vec![0xee, id as u8],
        };
        let keys = GeneratedPreKeys {
            signed_prekey: signed(1),
            pq_last_resort: signed(2),
            prekeys: vec![
                handoff_session::PublicKey {
                    id: 3,
                    key: vec![3; 3],
                },
                handoff_session::PublicKey {
                    id: 4,
                    key: vec![4; 3],
                },
            ],
            pq_prekeys: vec![signed(5), signed(6)],
        };

        let upload = document(keys);

        assert_eq!(upload.v, 1);
        assert_eq!(upload.signed_prekey.id, 1);
        assert_eq!(upload.signed_prekey.key, B64(vec![1; 3]));
        assert_eq!(upload.signed_prekey.sig, B64(vec![0xee, 1]));
        assert_eq!(upload.pq_last_resort.id, 2);
        assert_eq!(
            upload.prekeys.iter().map(|key| key.id).collect::<Vec<_>>(),
            [3, 4]
        );
        assert_eq!(upload.prekeys[1].key, B64(vec![4; 3]));
        assert_eq!(
            upload
                .pq_prekeys
                .iter()
                .map(|key| key.id)
                .collect::<Vec<_>>(),
            [5, 6]
        );
        assert_eq!(upload.pq_prekeys[0].sig, B64(vec![0xee, 5]));
        upload.validate().unwrap();
    }
}
