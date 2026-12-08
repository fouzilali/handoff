//! Making this install a device of an account (sections 4 and 9).
//!
//! This is the part of `handoff init` that needs no terminal. The command
//! asks its questions and reads the account key, and then calls one of two
//! functions:
//!
//! - [`create_account`] for the first device: it creates the account on the
//!   hub and hands back the account key, to be shown once.
//! - [`add_device`] for a later device: it puts this device on the list of an
//!   account that exists, signed with the account key the person typed.
//!
//! Nothing here prints or prompts. The one question of a later device, asked
//! before the device is added (section 9, `init`), is the caller's: it gives
//! [`add_device`] a function that is shown the account's list and says
//! whether to go on.
//!
//! # The order of the steps
//!
//! Both functions do every local write first: the folder, the storage key,
//! `store.db` with the device's two private keys, and `config.json` as a
//! temporary file. Only then do they ask the hub for the one thing that
//! cannot be taken back, the account or the new device list. Once the hub
//! has accepted, what is left is one transaction of the store and one rename.
//!
//! A step that fails before the hub accepted leaves a folder without a
//! `config.json`, which is a folder that is not set up. The device's keys
//! stay in its store and are used again by the next attempt, never replaced.
//!
//! # When the hub's answer is lost
//!
//! A request can reach the hub and its answer can get lost on the way back.
//! The hub has then created the account, or stored the list, and this side
//! cannot know. Giving up there would leave an account nobody holds the key
//! of. So after an answer that did not arrive, both functions ask the hub
//! what it holds now, and go on as after an acceptance when it holds what
//! they sent.
//!
//! # The account key
//!
//! The account key is never written to a file, never logged, and never part
//! of an error's text or of `Debug` output (section 11, requirement 2).
//! [`create_account`] makes it and returns it. [`add_device`] borrows it for
//! the two requests it signs and for the device list, and keeps no copy.

#![warn(missing_docs)]

use handoff_core::Error as CoreError;
use handoff_core::api::SignupRequest;
use handoff_core::devicelist::{Device, DeviceList, SignedDeviceList};
use handoff_core::encoding::B64;
use handoff_core::ids::{DeviceId, Handle};
use handoff_core::keys::{AccountKey, SigningKey, VerifyingKey};
use handoff_core::time::Timestamp;
use handoff_session::DeviceIdentity;

use crate::config::{Config, ConfigError, is_device_name};
use crate::daemon::core::{FolderLock, FolderLockError};
use crate::hub::{HubClient, HubError, codes, unix_now};
use crate::hub_url::HubUrl;
use crate::list_chain::{self, Refusal};
use crate::paths::{Home, PathError, PendingFile};
use crate::storage_key::{StorageKey, StorageKeyError};
use crate::store::{DeviceAccount, Store, StoreError, StoreOptions, StoredDeviceList};

/// Section 8, Limits: an account has at most 20 devices on its list.
pub const MAX_DEVICES: usize = 20;

/// What `init` has collected.
#[derive(Clone, Copy, Debug)]
pub struct NewDevice<'a> {
    /// The hub, from `HANDOFF_HUB` (section 9, "Hub").
    pub hub: &'a HubUrl,
    /// The handle of the account to create, or of the account to join.
    pub handle: &'a Handle,
    /// The name the person gave this device: 1 to 64 characters, with no
    /// control characters, no line separators and no direction controls
    /// (section 4).
    pub device_name: &'a str,
}

/// Why this install did not become a device.
///
/// No variant shows the account key, in its text or in its `Debug` output.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    /// The folder has a `config.json`: it is set up already. Nothing was
    /// changed.
    #[error("this folder is already set up as a device")]
    AlreadySetUp,
    /// The device name is not one section 4 allows. Nothing was created.
    #[error(
        "a device name is 1 to 64 characters, with no control characters, no line separators and no direction controls"
    )]
    InvalidDeviceName,
    /// Someone holds the lock of the folder: a daemon is running for it, or
    /// another setup is under way. Nothing was changed.
    #[error(
        "the handoff folder is in use: a daemon is running for it, or another setup is under way"
    )]
    FolderInUse,
    /// The hub has an account with this handle (`409 handle_taken`). The
    /// folder is not set up: the caller can add this device to that account
    /// with [`add_device`], or try another handle.
    #[error("the handle is taken")]
    HandleTaken,
    /// The account key is not the key of this account: the hub refused a
    /// request signed with it, or the account's device list does not verify
    /// under it. The hub answers the same way for a handle it does not know,
    /// and for a request made by a clock that is more than two minutes off.
    #[error(
        "the account key does not belong to this account. Check the key, the handle and this machine's clock"
    )]
    WrongAccountKey,
    /// The account already has as many devices as the hub allows (section 8,
    /// Limits). Revoke one first.
    #[error("the account already has {limit} devices, and a hub allows no more. Revoke one first")]
    TooManyDevices {
        /// How many devices an account may have.
        limit: usize,
    },
    /// The person was shown the devices of the account and did not agree to
    /// add this one (section 9, `init`). Nothing was published and no device
    /// was added. The folder is not set up.
    #[error("this device was not added to the account")]
    NotAdded,
    /// The account's device list changed between reading it and publishing
    /// the next one: another device was added or revoked at the same moment.
    /// Nothing was published. Trying again reads the new list.
    #[error("the account's device list changed while this device was being added. Try again")]
    DeviceListChanged,
    /// The hub answered with a device list that is signed by the account key
    /// and still cannot be used. The text says which rule it breaks, and
    /// never repeats the list.
    #[error("the device list the hub gave for this account was refused: {reason}")]
    BadDeviceList {
        /// The rule the list breaks.
        reason: &'static str,
    },
    /// The folder's store holds the pin of another account: an earlier setup
    /// made this folder a device of that account and did not finish. A device
    /// belongs to one account for good.
    #[error(
        "this folder holds the keys of a device of another account. Finish setting it up with that account's key, or use an empty folder"
    )]
    OtherAccount,
    /// The hub created the account, and then this folder could not be
    /// finished. The account key is here so that it can still be shown to
    /// the person: with it, [`add_device`] finishes this same folder, whose
    /// device is already on the account's list.
    #[error(
        "the account was created, but this folder could not be finished ({source}). Keep the account key, and run the setup again with it"
    )]
    AccountNotSaved {
        /// The key of the account that now exists. It is in no file.
        account_key: AccountKey,
        /// What went wrong after the hub had accepted.
        #[source]
        source: Box<SetupError>,
    },
    /// The device list could not be put together: a rule of section 4 would
    /// be broken. Nothing was sent to the hub.
    #[error("the device list could not be made: {0}")]
    DeviceList(#[source] handoff_core::Error),
    /// The handoff folder cannot be used.
    #[error(transparent)]
    Folder(#[from] PathError),
    /// The lock of the folder could not be asked for.
    #[error(transparent)]
    Lock(FolderLockError),
    /// `config.json` could not be read or written.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The storage key could not be loaded or made.
    #[error(transparent)]
    StorageKey(#[from] StorageKeyError),
    /// The store could not be opened, read or written.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The hub could not be reached, or refused in a way that has no variant
    /// of its own here.
    #[error(transparent)]
    Hub(#[from] HubError),
}

impl From<FolderLockError> for SetupError {
    fn from(error: FolderLockError) -> Self {
        match error {
            FolderLockError::Folder(folder) => Self::Folder(folder),
            other => Self::Lock(other),
        }
    }
}

/// First device: creates the account on the hub and this device's keys.
///
/// Returns the account key so that the caller can show it once. It is stored
/// nowhere: whoever loses it can never add or revoke a device (section 4).
///
/// Fails with [`SetupError::HandleTaken`] when the hub has the handle
/// already, and leaves the folder without a `config.json`. One error is not
/// like the others: [`SetupError::AccountNotSaved`] means that the account
/// exists, and carries its key.
pub async fn create_account(home: &Home, new: &NewDevice<'_>) -> Result<AccountKey, SetupError> {
    create_account_with(home, new, StoreOptions::default()).await
}

/// [`create_account`] with the store opened as the caller chose, so that a
/// test can pass [`StoreOptions::for_tests`].
pub async fn create_account_with(
    home: &Home,
    new: &NewDevice<'_>,
    store: StoreOptions,
) -> Result<AccountKey, SetupError> {
    let workspace = Workspace::open(home, new, store).await?;
    let outcome = workspace.create_account(home, new).await;
    workspace.close().await;
    outcome
}

/// Later device: adds this device to an account that exists.
///
/// The next version of the account's device list is signed with
/// `account_key`, here, in this process. The key is borrowed for that and
/// for the two requests it signs, and no copy of it is kept.
///
/// When the account's list already names a device with this device's keys,
/// because an earlier attempt got that far, that entry is this device: its id
/// and its name are taken over, and nothing is published.
///
/// A device that joins holds no earlier list of the account, so it has
/// nothing to link the hub's list to, and takes the list the hub gives it
/// when the signature verifies (section 4). A hub could give it an older
/// list, and a revoked device would be signed back onto the account here.
/// The person is the only check that the hub gave the current one. So
/// before anything is signed, `approve` is called with the list the hub
/// gave, verified: `init` shows its devices and asks (section 9, `init`).
/// When it answers `false`, nothing is published, no device is added, and
/// the result is [`SetupError::NotAdded`]. `approve` is not called when
/// nothing would be published.
///
/// Returns the account's device list as it now stands, verified: the one
/// this folder stores. `init` shows its devices to the person again.
pub async fn add_device(
    home: &Home,
    new: &NewDevice<'_>,
    account_key: &AccountKey,
    approve: &mut (dyn FnMut(&DeviceList) -> bool + Send),
) -> Result<DeviceList, SetupError> {
    add_device_with(home, new, account_key, approve, StoreOptions::default()).await
}

/// [`add_device`] with the store opened as the caller chose, so that a test
/// can pass [`StoreOptions::for_tests`].
pub async fn add_device_with(
    home: &Home,
    new: &NewDevice<'_>,
    account_key: &AccountKey,
    approve: &mut (dyn FnMut(&DeviceList) -> bool + Send),
    store: StoreOptions,
) -> Result<DeviceList, SetupError> {
    let workspace = Workspace::open(home, new, store).await?;
    let outcome = workspace.add_device(home, new, account_key, approve).await;
    workspace.close().await;
    outcome
}

/// A folder while setup works on it: its lock, its open store, and the
/// device's keys.
struct Workspace {
    store: Store,
    device: DeviceAccount,
    /// Held for as long as the store is open (section 9, Daemon).
    lock: FolderLock,
}

impl Workspace {
    /// Checks what can be checked without changing anything, then does the
    /// local writes that come before the hub: the folder, its lock, the
    /// storage key, and the store with the device's keys.
    async fn open(
        home: &Home,
        new: &NewDevice<'_>,
        options: StoreOptions,
    ) -> Result<Self, SetupError> {
        if !is_device_name(new.device_name) {
            return Err(SetupError::InvalidDeviceName);
        }
        if Config::load(home)?.is_some() {
            return Err(SetupError::AlreadySetUp);
        }
        let lock = FolderLock::try_acquire(home)?.ok_or(SetupError::FolderInUse)?;
        // Whoever held the lock a moment ago may have set the folder up.
        if Config::load(home)?.is_some() {
            return Err(SetupError::AlreadySetUp);
        }
        let key = StorageKey::load_or_create(home)?;
        let store = Store::open_with_options(home, key, options).await?;
        match device_keys(&store).await {
            Ok(device) => Ok(Self {
                store,
                device,
                lock,
            }),
            Err(error) => {
                store.close().await;
                Err(error)
            }
        }
    }

    /// Closes the store, and only then gives the lock back.
    async fn close(self) {
        self.store.close().await;
        drop(self.lock);
    }

    /// The body of [`create_account`], with the folder open.
    async fn create_account(
        &self,
        home: &Home,
        new: &NewDevice<'_>,
    ) -> Result<AccountKey, SetupError> {
        // A folder that is a device of one account cannot become the first
        // device of another. Found out before the hub is asked for anything.
        if self.pinned_account().await?.is_some() {
            return Err(SetupError::OtherAccount);
        }

        let account_key = AccountKey::generate();
        let account_pk = account_key.verifying_key();
        let device_id = DeviceId::generate();
        let at = now()?;
        // Version 1 names no list before it (section 4).
        let list = DeviceList::first(
            new.handle.clone(),
            account_pk,
            vec![self.entry(device_id.clone(), new.device_name, at)],
            at,
        );
        let signed = list
            .sign(&account_key.signing_key())
            .map_err(SetupError::DeviceList)?;
        // The store is given what verifying the signed bytes returns, as it
        // is for every list.
        let verified = signed
            .verify(new.handle, &account_pk)
            .map_err(SetupError::DeviceList)?;

        let config = config_for(new, device_id, new.device_name);
        let pending = config.prepare(home)?;

        let hub = HubClient::new(new.hub.clone())?;
        let request = SignupRequest {
            handle: new.handle.clone(),
            account_pk,
            device_list: signed.clone(),
        };
        if let Err(error) = hub.signup(&request).await {
            if error.is_code(codes::HANDLE_TAKEN) {
                return Err(SetupError::HandleTaken);
            }
            // An answer that did not arrive says nothing about what the hub
            // did. If it holds this very list now, it created the account.
            let created = outcome_unknown(&error)
                && hub
                    .device_list_as_account(new.handle, &account_key.signing_key())
                    .await
                    .is_ok_and(|held| held == signed);
            if !created {
                return Err(SetupError::Hub(error));
            }
        }

        // The account exists. Whatever happens now, its key reaches the
        // caller.
        match self
            .finish(home, &account_pk, &signed, &verified, &config, pending)
            .await
        {
            Ok(()) => Ok(account_key),
            Err(source) => Err(SetupError::AccountNotSaved {
                account_key,
                source: Box::new(source),
            }),
        }
    }

    /// The body of [`add_device`], with the folder open.
    async fn add_device(
        &self,
        home: &Home,
        new: &NewDevice<'_>,
        account_key: &AccountKey,
        approve: &mut (dyn FnMut(&DeviceList) -> bool + Send),
    ) -> Result<DeviceList, SetupError> {
        let account_pk = account_key.verifying_key();
        // A folder that is a device of one account cannot join another.
        // Public keys are no secret, so they are compared as they are.
        if self
            .pinned_account()
            .await?
            .is_some_and(|pinned| pinned != account_pk)
        {
            return Err(SetupError::OtherAccount);
        }
        // What an earlier attempt left in this folder's store, if one got
        // that far: the list the hub's answer is held against (section 4).
        let held = self.held_list(new.handle).await?;

        let hub = HubClient::new(new.hub.clone())?;
        // The one signing key made from the borrowed account key. It is
        // wiped when this function returns.
        let signing_key = account_key.signing_key();
        let current_signed = hub
            .device_list_as_account(new.handle, &signing_key)
            .await
            .map_err(refused)?;
        // Verified over the bytes received, against the key that was given,
        // before any field of it is used (section 11, requirements 3 and 4).
        // A folder that holds a list takes the hub's only at the end of an
        // unbroken chain from it (section 4).
        let current = verify_from_hub(
            &hub,
            &signing_key,
            &current_signed,
            new.handle,
            &account_pk,
            held.as_ref(),
        )
        .await?;

        if let Some(entry) = self.own_entry(&current) {
            // An earlier attempt got as far as the hub. That entry is this
            // device, and there is nothing to publish.
            let config = config_for(new, entry.id.clone(), &entry.name);
            let pending = config.prepare(home)?;
            self.finish(
                home,
                &account_pk,
                &current_signed,
                &current,
                &config,
                pending,
            )
            .await?;
            return Ok(current);
        }

        // Section 9, `init`: before a device is added, the person sees the
        // devices of the list the hub gave and says whether to go on. This
        // folder holds no earlier list, so nothing else can tell whether
        // the hub gave the current one (section 4).
        if !approve(&current) {
            return Err(SetupError::NotAdded);
        }

        let device_id = DeviceId::generate();
        let at = now()?;
        let mut devices = current.devices.clone();
        devices.push(self.entry(device_id.clone(), new.device_name, at));
        // The next version names the hash of the exact bytes the hub gave
        // for the current one (section 4).
        let next =
            current
                .next(&current_signed, devices, at)
                .map_err(|_| SetupError::BadDeviceList {
                    reason: "its version cannot be followed by another",
                })?;
        let next_signed = next.sign(&signing_key).map_err(SetupError::DeviceList)?;
        let next = next_signed
            .verify(new.handle, &account_pk)
            .map_err(SetupError::DeviceList)?;

        let mut config = config_for(new, device_id, new.device_name);
        let mut pending = config.prepare(home)?;
        let published = hub
            .publish_device_list(new.handle, &signing_key, &next_signed)
            .await;
        let (signed, verified) = match published {
            Ok(_) => (next_signed, next),
            Err(error) if error.is_code(codes::UNAUTHORIZED) => {
                return Err(SetupError::WrongAccountKey);
            }
            Err(error) if error.is_code(codes::VERSION_CONFLICT) => {
                return Err(SetupError::DeviceListChanged);
            }
            Err(error) if error.is_code(codes::BAD_REQUEST) && next.devices.len() > MAX_DEVICES => {
                return Err(SetupError::TooManyDevices { limit: MAX_DEVICES });
            }
            Err(error) if outcome_unknown(&error) => {
                // An answer that did not arrive says nothing about what the
                // hub did. If the list it holds now names this device, it
                // stored the one that was sent, and that list is the one to
                // go on with. It is held against the list the hub gave a
                // moment ago: it must be that list or link to it.
                let seen = StoredDeviceList {
                    signed: current_signed.clone(),
                    highest_version: current.version,
                };
                let on_hub = match hub.device_list_as_account(new.handle, &signing_key).await {
                    Ok(on_hub_signed) => verify_from_hub(
                        &hub,
                        &signing_key,
                        &on_hub_signed,
                        new.handle,
                        &account_pk,
                        Some(&seen),
                    )
                    .await
                    .ok()
                    .map(|on_hub| (on_hub_signed, on_hub)),
                    Err(_) => None,
                };
                let Some((on_hub_signed, on_hub)) = on_hub else {
                    return Err(SetupError::Hub(error));
                };
                let Some(entry) = self.own_entry(&on_hub) else {
                    return Err(SetupError::Hub(error));
                };
                if entry.id != config.device_id || entry.name != config.device_name {
                    config = config_for(new, entry.id.clone(), &entry.name);
                    pending = config.prepare(home)?;
                }
                (on_hub_signed, on_hub)
            }
            Err(error) => return Err(SetupError::Hub(error)),
        };

        self.finish(home, &account_pk, &signed, &verified, &config, pending)
            .await?;
        Ok(verified)
    }

    /// What is left once the hub has accepted: the verified own list and the
    /// pin for the own account go into the store in one transaction, and
    /// `config.json` gets its name.
    async fn finish(
        &self,
        home: &Home,
        account_pk: &VerifyingKey,
        signed: &SignedDeviceList,
        verified: &DeviceList,
        config: &Config,
        pending: PendingFile,
    ) -> Result<(), SetupError> {
        let mut tx = self.store.begin().await?;
        tx.put_device_list(signed, verified).await?;
        // The device keeps every version of its own list that it accepts
        // (section 4), beginning with this one.
        tx.keep_own_device_list(signed, verified).await?;
        tx.set_own_account_pk(account_pk).await?;
        tx.commit().await?;
        // The folder is set up from the moment config.json has its name.
        if let Err(source) = pending.commit() {
            // The rename may have happened, with only the flush of the
            // folder after it failing. The file then holds what it should.
            let in_place = Config::load(home).ok().flatten().as_ref() == Some(config);
            if !in_place {
                return Err(SetupError::Config(ConfigError::Io {
                    path: home.config_file(),
                    source,
                }));
            }
        }
        Ok(())
    }

    /// This device as an entry of a device list.
    fn entry(&self, id: DeviceId, name: &str, added_at: Timestamp) -> Device {
        Device {
            id,
            name: name.to_owned(),
            sign_pk: self.device.signing_key.verifying_key(),
            box_pk: B64(self.device.identity.public_key()),
            added_at,
        }
    }

    /// The entry of a verified list that has this device's two public keys,
    /// if there is one.
    fn own_entry<'l>(&self, list: &'l DeviceList) -> Option<&'l Device> {
        let sign_pk = self.device.signing_key.verifying_key();
        let box_pk = self.device.identity.public_key();
        list.devices
            .iter()
            .find(|device| device.sign_pk == sign_pk && device.box_pk.as_bytes() == box_pk)
    }

    /// The account public key an earlier setup pinned in this folder's
    /// store, if one got that far.
    async fn pinned_account(&self) -> Result<Option<VerifyingKey>, SetupError> {
        let mut tx = self.store.begin().await?;
        Ok(tx.own_account_pk().await?)
    }

    /// The list of the account this folder has stored, with its version,
    /// which is the highest this folder has seen. `None` when it has stored
    /// none: an earlier attempt gets that far only after the hub accepted.
    async fn held_list(&self, handle: &Handle) -> Result<Option<StoredDeviceList>, SetupError> {
        let mut tx = self.store.begin().await?;
        Ok(tx.device_list(handle).await?)
    }
}

/// The device's two private keys: the ones in the store when an earlier
/// attempt left them there, and new ones otherwise. Keys that are stored are
/// never replaced.
async fn device_keys(store: &Store) -> Result<DeviceAccount, SetupError> {
    let mut tx = store.begin().await?;
    if let Some(device) = tx.device_account().await? {
        return Ok(device);
    }
    let device = DeviceAccount {
        signing_key: SigningKey::generate(),
        identity: DeviceIdentity::generate(),
    };
    tx.create_device_account(&device.signing_key, &device.identity)
        .await?;
    tx.commit().await?;
    Ok(device)
}

/// The configuration of a folder set up as this device.
fn config_for(new: &NewDevice<'_>, device_id: DeviceId, device_name: &str) -> Config {
    Config {
        hub: new.hub.as_str().to_owned(),
        handle: new.handle.clone(),
        device_id,
        device_name: device_name.to_owned(),
    }
}

/// The present, as a device list writes a time.
fn now() -> Result<Timestamp, SetupError> {
    Timestamp::from_unix(unix_now()).map_err(SetupError::DeviceList)
}

/// What the hub's refusal of the request that fetches the list means.
fn refused(error: HubError) -> SetupError {
    if error.is_code(codes::UNAUTHORIZED) {
        SetupError::WrongAccountKey
    } else {
        SetupError::Hub(error)
    }
}

/// True when a failed request may still have been carried out by the hub:
/// no answer arrived, something other than the hub answered, or the hub
/// said that it failed, which it can say after its write is committed.
fn outcome_unknown(error: &HubError) -> bool {
    matches!(
        error,
        HubError::Unreachable { .. } | HubError::Unexpected { .. }
    ) || error.is_code(codes::INTERNAL)
}

/// Verifies a device list the hub gave for `handle` against the account key
/// that was given, and says which rule failed without quoting the list.
///
/// `held` is the list this folder's store holds for the account, when an
/// earlier attempt left one there. The hub's list must not be older than it.
/// With the same version it must be that same list, byte for byte. With a
/// later version it must stand at the end of an unbroken chain from it: the
/// versions in between are fetched with requests the account key signs, and
/// each must verify, carry the next version and name the one before (section
/// 4). A folder that holds none has nothing to link the hub's list to:
/// whatever the account key signed passes.
async fn verify_from_hub(
    hub: &HubClient,
    signing_key: &SigningKey,
    signed: &SignedDeviceList,
    handle: &Handle,
    account_pk: &VerifyingKey,
    held: Option<&StoredDeviceList>,
) -> Result<DeviceList, SetupError> {
    list_chain::verify(signed, handle, account_pk, held, |version| {
        hub.device_list_version_as_account(handle, signing_key, version)
    })
    .await
    .map_err(|refusal| match refusal {
        Refusal::List(error) => bad_list(error),
        Refusal::Hub(error) => refused(error),
    })
}

/// Which rule a list of the hub broke, for the person, without quoting the
/// list.
fn bad_list(error: CoreError) -> SetupError {
    match error {
        // The list is not one this key signed for itself: the key is not
        // the key of the account the hub has under this handle.
        CoreError::BadSignature | CoreError::Mismatch { what: "account_pk" } => {
            SetupError::WrongAccountKey
        }
        CoreError::Mismatch { .. } => SetupError::BadDeviceList {
            reason: "it names another account",
        },
        CoreError::Rollback { .. } => SetupError::BadDeviceList {
            reason: "it is older than one this folder has already seen",
        },
        CoreError::VersionReused { .. } => SetupError::BadDeviceList {
            reason: "it is another list than the one this folder has already seen with the same \
                     version. The hub takes each version once: either the hub lied, or the \
                     account key was used somewhere else",
        },
        CoreError::NotLinked { .. } => SetupError::BadDeviceList {
            reason: "it does not link to the one this folder has already seen: a version in \
                     between is missing or does not name the one before it. Either the hub \
                     lied or does not have those versions, or the account key was used \
                     somewhere else",
        },
        _ => SetupError::BadDeviceList {
            reason: "it is not a device list as section 4 describes one",
        },
    }
}

#[cfg(test)]
mod tests {
    use handoff_core::encoding::Sha256Hex;
    use handoff_core::keys::SignContext;

    use super::*;
    use crate::list_chain::Judged;
    use crate::paths::testing::home_in;

    fn handle(text: &str) -> Handle {
        Handle::parse(text).unwrap()
    }

    /// A device list of `handle` at `version`, with one device. Above
    /// version 1 it names a list before it that nobody has.
    fn list(handle: &Handle, account_key: &AccountKey, version: u64) -> DeviceList {
        let at = Timestamp::from_unix(1_795_428_900).unwrap();
        DeviceList {
            v: 1,
            handle: handle.clone(),
            account_pk: account_key.verifying_key(),
            version,
            prev: (version != 1).then_some(Sha256Hex([0x11; 32])),
            devices: vec![Device {
                id: DeviceId::generate(),
                name: "a-name-only-the-list-holds".to_owned(),
                sign_pk: SigningKey::generate().verifying_key(),
                box_pk: B64(vec![5; 33]),
                added_at: at,
            }],
            issued_at: at,
        }
    }

    #[test]
    fn setup_can_be_handed_to_another_task() {
        // `init` may run these on a runtime with several threads.
        fn spawnable<T: Send>(_future: &T) {}

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let hub = HubUrl::parse("http://localhost:8787").unwrap();
        let alice = handle("alice");
        let new = NewDevice {
            hub: &hub,
            handle: &alice,
            device_name: "macbook",
        };
        let account_key = AccountKey::generate();
        // Nothing runs: a future does nothing until it is awaited.
        spawnable(&create_account(&home, &new));
        let mut approve = |_: &DeviceList| true;
        spawnable(&add_device(&home, &new, &account_key, &mut approve));
        assert!(!home.root().exists());
    }

    #[test]
    fn a_refusal_is_told_apart_from_an_answer_that_never_came() {
        let api = |status: u16, code: &str| HubError::Api {
            method: "PUT",
            path: "/v1/accounts/alice/devices".to_owned(),
            status,
            code: code.to_owned(),
            message: "text".to_owned(),
        };
        // The hub may have acted: it has to be asked what it holds.
        let unknown = [
            HubError::Unreachable {
                method: "PUT",
                path: "/v1/accounts/alice/devices".to_owned(),
                reason: "it did not answer in time".to_owned(),
            },
            HubError::Unexpected {
                method: "PUT",
                path: "/v1/accounts/alice/devices".to_owned(),
                status: 502,
                reason: "it is an error that is not in the hub's form".to_owned(),
            },
            api(500, codes::INTERNAL),
        ];
        for error in &unknown {
            assert!(outcome_unknown(error), "{error}");
        }
        // The hub said no, or nothing was sent: there is nothing to look for.
        let known = [
            api(409, codes::HANDLE_TAKEN),
            api(409, codes::VERSION_CONFLICT),
            api(409, codes::ID_CONFLICT),
            api(401, codes::UNAUTHORIZED),
            api(400, codes::BAD_REQUEST),
            api(429, codes::RATE_LIMITED),
            HubError::NotSent {
                reason: "the request body is larger than 1 MiB".to_owned(),
            },
        ];
        for error in &known {
            assert!(!outcome_unknown(error), "{error}");
        }
    }

    #[test]
    fn req_04_each_way_a_list_of_the_hub_can_fail_has_its_own_answer_and_none_quotes_the_list() {
        let alice = handle("alice");
        let account_key = AccountKey::generate();
        let account_pk = account_key.verifying_key();
        let signing_key = account_key.signing_key();
        // What a folder holds from an earlier attempt: this account's list
        // as it stood at some version, with devices of its own.
        let held_at = |version: u64| StoredDeviceList {
            signed: list(&alice, &account_key, version)
                .sign(&signing_key)
                .unwrap(),
            highest_version: version,
        };
        // The list the hub gives is version 3, and replaces this version 2.
        let before = held_at(2);
        let good = list(&alice, &account_key, 2)
            .next(
                &before.signed,
                list(&alice, &account_key, 3).devices,
                Timestamp::from_unix(1_795_428_900).unwrap(),
            )
            .unwrap();
        let signed = good.sign(&signing_key).unwrap();
        let held_the_same = StoredDeviceList {
            signed: signed.clone(),
            highest_version: 3,
        };

        // What `verify_from_hub` makes of a list when no version lies
        // between it and the held one, so that the hub is not asked again.
        let verify_from_hub =
            |signed: &SignedDeviceList, handle: &Handle, held: Option<&StoredDeviceList>| {
                match list_chain::judge(signed, handle, &account_pk, held) {
                    Ok(Judged::Accepted(list)) => Ok(list),
                    Ok(Judged::Ahead(_)) => panic!("no list here is more than one version ahead"),
                    Err(error) => Err(bad_list(error)),
                }
            };

        // The list as it was signed is accepted by a folder that holds none,
        // by one that holds the list it replaces, and by one that holds this
        // very list.
        for held in [None, Some(&before), Some(&held_the_same)] {
            assert_eq!(verify_from_hub(&signed, &alice, held).unwrap(), good);
        }

        let mut shown = String::new();
        let mut refused =
            |signed: &SignedDeviceList, handle: &Handle, held: Option<&StoredDeviceList>| {
                let error = verify_from_hub(signed, handle, held).unwrap_err();
                shown.push_str(&format!("{error} {error:?} "));
                error
            };

        // Signed by another key, or not the bytes that were signed.
        let other_key = AccountKey::generate();
        let by_another = list(&alice, &other_key, 3)
            .sign(&other_key.signing_key())
            .unwrap();
        let error = refused(&by_another, &alice, None);
        assert!(matches!(error, SetupError::WrongAccountKey), "{error:?}");
        let mut changed = signed.clone();
        changed.list.push(b' ');
        let error = refused(&changed, &alice, None);
        assert!(matches!(error, SetupError::WrongAccountKey), "{error:?}");
        // Signed by this key over a list that names another key as its own.
        let mut naming_another = good.clone();
        naming_another.account_pk = other_key.verifying_key();
        let bytes = serde_json::to_vec(&naming_another).unwrap();
        let naming_another = SignedDeviceList {
            sig: signing_key.sign(SignContext::DeviceList, &bytes),
            list: bytes,
        };
        let error = refused(&naming_another, &alice, None);
        assert!(matches!(error, SetupError::WrongAccountKey), "{error:?}");

        // Signed by this key for another handle.
        let error = refused(&signed, &handle("bobby"), None);
        assert!(
            matches!(error, SetupError::BadDeviceList { reason } if reason.contains("another account")),
            "{error:?}"
        );
        // Older than what was seen.
        let error = refused(&signed, &alice, Some(&held_at(4)));
        assert!(
            matches!(error, SetupError::BadDeviceList { reason } if reason.contains("older")),
            "{error:?}"
        );
        // Another list than the one this folder holds, with the same
        // version: the hub takes each version once (section 4).
        let error = refused(&signed, &alice, Some(&held_at(3)));
        assert!(
            matches!(error, SetupError::BadDeviceList { reason }
                if reason.contains("same version") && reason.contains("the hub lied")),
            "{error:?}"
        );
        // The next version after the one this folder holds, signed by this
        // key, that names another list than the held one (section 4).
        let error = refused(&signed, &alice, Some(&held_at(2)));
        assert!(
            matches!(error, SetupError::BadDeviceList { reason }
                if reason.contains("does not link") && reason.contains("the hub")),
            "{error:?}"
        );
        // Signed by this key, and not a device list of section 4.
        let mut invalid = good.clone();
        invalid.v = 2;
        let bytes = serde_json::to_vec(&invalid).unwrap();
        let invalid = SignedDeviceList {
            sig: signing_key.sign(SignContext::DeviceList, &bytes),
            list: bytes,
        };
        let error = refused(&invalid, &alice, None);
        assert!(
            matches!(error, SetupError::BadDeviceList { reason } if reason.contains("section 4")),
            "{error:?}"
        );
        let not_json = SignedDeviceList {
            sig: signing_key.sign(SignContext::DeviceList, b"a-text-only-the-list-holds"),
            list: b"a-text-only-the-list-holds".to_vec(),
        };
        let error = refused(&not_json, &alice, None);
        assert!(
            matches!(error, SetupError::BadDeviceList { .. }),
            "{error:?}"
        );

        // No answer repeats anything of the list it refused.
        assert!(!shown.contains("only-the-list-holds"), "{shown}");
        assert!(!shown.contains(&account_pk.to_b64()), "{shown}");
    }
}
