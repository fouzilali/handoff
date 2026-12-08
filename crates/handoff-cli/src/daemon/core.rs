//! The handles every part of the daemon works with (section 9, Daemon).
//!
//! [`Core`] is what the daemon opens once, when it starts, for a folder that
//! is set up: the configuration, the store, the device's keys, a client of
//! the hub that signs as this device, and the lock that keeps two operations
//! on ratchet state from interleaving. Every part of the daemon gets a clone
//! of it.
//!
//! [`FolderLock`] is the lock of a handoff folder. Whoever holds it is the
//! one process that may open the folder's store: the daemon while it runs,
//! and `init` while it sets the folder up. A [`Core`] holds it for as long as
//! it is open.

#![warn(missing_docs)]

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use handoff_core::ids::{Address, DeviceId, Handle, MessageId};
use handoff_core::keys::{SigningKey, VerifyingKey};
use handoff_session::{DeviceIdentity, Peer};
use tokio::sync::OwnedMutexGuard;

use crate::config::{Config, ConfigError};
use crate::daemon::lists::Refusals;
use crate::hub::{HubClient, HubError};
use crate::hub_url::{HUB_VAR, HubUrl, HubUrlError};
use crate::paths::{Home, PathError};
use crate::storage_key::{StorageKey, StorageKeyError};
use crate::store::{DeviceAccount, Store, StoreError, StoreOptions};

/// Why the folder of a device could not be opened.
///
/// No variant holds a key.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// The folder has no `config.json`: no device is set up in it. Nothing
    /// was created or changed. Section 9: sign-in happens only in a terminal.
    #[error("this device is not set up. Run `npx @handoffmd/cli init` in a terminal")]
    NotSignedIn,
    /// Someone else holds the lock of the folder: a daemon is running for
    /// it, or a setup is under way. Nothing was opened.
    #[error("the handoff folder is in use: a daemon is already running for it")]
    FolderInUse,
    /// The hub's URL is not one this client accepts: it is not `https`, or
    /// it is more than a scheme, a host and a port (section 11, requirement
    /// 11). `from` says where the URL came from: `HANDOFF_HUB`, which is
    /// never passed over for the URL in `config.json`, or `config.json`.
    #[error("the hub URL in {from} is not accepted: {source}")]
    HubUrl {
        /// `HANDOFF_HUB` or `config.json`.
        from: &'static str,
        /// What is wrong with the URL. It never repeats the URL.
        #[source]
        source: HubUrlError,
    },
    /// `config.json` is there, and the folder does not hold what setup left
    /// beside it. Nothing was created in its place: new keys would not be
    /// the keys the account's device list names.
    #[error("the handoff folder is set up, but {missing} is missing from it")]
    Incomplete {
        /// What is missing.
        missing: &'static str,
    },
    /// The handoff folder cannot be used, for example because other users
    /// can get into it.
    #[error(transparent)]
    Folder(#[from] PathError),
    /// The lock of the folder could not be asked for.
    #[error(transparent)]
    Lock(FolderLockError),
    /// `config.json` could not be read.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The storage key could not be loaded, for example because other users
    /// can read `device.key`.
    #[error(transparent)]
    StorageKey(#[from] StorageKeyError),
    /// The store could not be opened or read.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The client of the hub could not be set up.
    #[error(transparent)]
    Hub(#[from] HubError),
}

impl From<FolderLockError> for CoreError {
    fn from(error: FolderLockError) -> Self {
        match error {
            FolderLockError::Folder(folder) => Self::Folder(folder),
            other => Self::Lock(other),
        }
    }
}

/// Store metadata key holding the local own-account trust setting (`"1"`/`"0"`).
const TRUST_OWN_ACCOUNT_META: &str = "trust_own_account";

/// The handles of one device that is set up, for every part of the daemon.
///
/// Cloning it is cheap, and all clones are the same device: one store, one
/// client of the hub, one processing lock.
///
/// A folder is opened by one `Core` at a time, in one process: [`Core::open`]
/// takes the folder's lock, and keeps it until [`Core::close`] or until the
/// last clone is dropped.
#[derive(Clone)]
pub struct Core {
    inner: Arc<Inner>,
}

struct Inner {
    home: Home,
    config: Config,
    hub: HubClient,
    address: Address,
    signing_key: Arc<SigningKey>,
    identity: DeviceIdentity,
    account_pk: VerifyingKey,
    processing: Arc<tokio::sync::Mutex<()>>,
    list_refusals: Refusals,
    /// Messages currently downloading attachment blobs outside the
    /// processing lock so `sync` does not treat their hub claim as stale.
    active_accepts: std::sync::Mutex<BTreeSet<MessageId>>,
    /// Local opt-in trust for verified messages from this account's own
    /// current devices (`handoff trust own-account [on|off]`).
    trust_own_account: AtomicBool,
    // The store is declared before the lock, so that it is dropped first.
    store: Store,
    /// The lock of the folder. `None` once the core is closed.
    lock: std::sync::Mutex<Option<FolderLock>>,
}

/// RAII guard registering an in-flight accept download on [`Core`].
pub(crate) struct AcceptingGuard {
    core: Core,
    id: MessageId,
}

impl Drop for AcceptingGuard {
    fn drop(&mut self) {
        self.core
            .inner
            .active_accepts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// The processing lock of a [`Core`], held. It is given back when this is
/// dropped. See [`Core::exclusive`].
#[must_use = "the processing lock is given back as soon as this is dropped"]
pub struct Exclusive {
    _guard: OwnedMutexGuard<()>,
}

impl fmt::Debug for Exclusive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exclusive").finish_non_exhaustive()
    }
}

impl fmt::Debug for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Core")
            .field("address", &self.inner.address.to_string())
            .field("device", &self.inner.config.device_id.as_str())
            .field("hub", &self.inner.hub.hub().as_str())
            .finish_non_exhaustive()
    }
}

impl Core {
    /// Opens the folder of a device that is set up, with the environment of
    /// this process.
    ///
    /// Fails with [`CoreError::NotSignedIn`] when there is no `config.json`,
    /// and then creates nothing. Fails with [`CoreError::FolderInUse`] when
    /// another daemon has the folder open. Refuses a folder that other users
    /// can get into, and a `device.key` or a `store.db` that other users can
    /// read (section 9, Rules).
    ///
    /// The hub is the one `HANDOFF_HUB` names when that variable is set, and
    /// the one in `config.json` otherwise (section 9, Rules).
    pub async fn open(home: &Home) -> Result<Core, CoreError> {
        Self::open_with(home, |name| std::env::var_os(name), StoreOptions::default()).await
    }

    /// [`Core::open`] with the environment and the store's options given by
    /// the caller. `env` is asked for a variable by name and answers `None`
    /// when it is not set, as for [`Home::resolve`].
    ///
    /// The daemon uses [`Core::open`]. This exists for tests: they name
    /// another hub without changing the environment of the process, and they
    /// pass [`StoreOptions::for_tests`].
    pub async fn open_with(
        home: &Home,
        env: impl Fn(&str) -> Option<OsString>,
        store: StoreOptions,
    ) -> Result<Core, CoreError> {
        // A folder without config.json is not set up. Nothing is made in it.
        let Some(config) = Config::load(home)? else {
            return Err(CoreError::NotSignedIn);
        };
        let hub_url = hub_url_for(&config, &env)?;

        // Only the holder of the folder's lock opens its store (section 9).
        // This also refuses a folder that other users can get into.
        let lock = FolderLock::try_acquire(home)?.ok_or(CoreError::FolderInUse)?;

        // What setup left beside config.json has to be there. Nothing is
        // made in the place of something missing: a new storage key would
        // open nothing, and new device keys would not be the keys the
        // account's device list names.
        let key = StorageKey::load(home)?.ok_or(CoreError::Incomplete {
            missing: "the storage key",
        })?;
        if !home.store_db().exists() {
            return Err(CoreError::Incomplete {
                missing: "store.db",
            });
        }
        let store = Store::open_with_options(home, key, store).await?;
        let (device, account_pk, stored_trust) = match read_account(&store).await {
            Ok(account) => account,
            Err(error) => {
                store.close().await;
                return Err(error);
            }
        };
        // Section 7: the setting "lives only in `store.db` on this device".
        // Nothing in `config.json`, which anything on the machine can write
        // without a terminal, turns it on.
        let trust_own_account = stored_trust.unwrap_or(false);

        let signing_key = Arc::new(device.signing_key);
        let hub = match HubClient::new(hub_url) {
            Ok(hub) => hub.with_device(config.device_id.clone(), signing_key.clone()),
            Err(error) => {
                store.close().await;
                return Err(error.into());
            }
        };
        Ok(Core {
            inner: Arc::new(Inner {
                home: home.clone(),
                address: hub.hub().address(&config.handle),
                config,
                hub,
                signing_key,
                identity: device.identity,
                account_pk,
                processing: Arc::default(),
                list_refusals: Refusals::default(),
                active_accepts: std::sync::Mutex::default(),
                trust_own_account: AtomicBool::new(trust_own_account),
                store,
                lock: std::sync::Mutex::new(Some(lock)),
            }),
        })
    }

    /// The handoff folder.
    pub fn home(&self) -> &Home {
        &self.inner.home
    }

    /// `config.json` as it was read when the folder was opened. Its `hub` is
    /// the URL in the file: [`Core::hub_url`] is the hub in use.
    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    /// The client of the hub. It signs every request as this device.
    pub fn hub(&self) -> &HubClient {
        &self.inner.hub
    }

    /// The URL of the hub in use: `HANDOFF_HUB` when it was set, and the URL
    /// in `config.json` otherwise.
    pub fn hub_url(&self) -> &HubUrl {
        self.inner.hub.hub()
    }

    /// The store. Read and write it in transactions, and keep each short.
    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    /// The account's address: its handle at the host of the hub in use.
    pub fn address(&self) -> &Address {
        &self.inner.address
    }

    /// The account's handle.
    pub fn handle(&self) -> &Handle {
        &self.inner.config.handle
    }

    /// This device's id on the account's device list.
    pub fn device_id(&self) -> &DeviceId {
        &self.inner.config.device_id
    }

    /// The name the person gave this device.
    pub fn device_name(&self) -> &str {
        &self.inner.config.device_name
    }

    /// This device's Ed25519 signing key, whose public half is its `sign_pk`.
    /// It signs envelopes, pins, pre-key uploads and requests.
    pub fn signing_key(&self) -> &SigningKey {
        &self.inner.signing_key
    }

    /// This device's libsignal identity key pair, whose public half is its
    /// `box_pk`.
    pub fn identity(&self) -> &DeviceIdentity {
        &self.inner.identity
    }

    /// The account's public key, which this device learned when it was set
    /// up: the pin for the own account. The own device lists are verified
    /// against it (section 4).
    pub fn account_pk(&self) -> &VerifyingKey {
        &self.inner.account_pk
    }

    /// What `lists` remembers of the device lists it refused because their
    /// version was used twice, so that the log says it once a minute and not
    /// with every request (section 4).
    pub(crate) fn list_refusals(&self) -> &Refusals {
        &self.inner.list_refusals
    }

    /// Marks `id` as actively fetching attachments outside the processing lock.
    pub(crate) fn begin_accepting(&self, id: &MessageId) -> AcceptingGuard {
        self.inner
            .active_accepts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone());
        AcceptingGuard {
            core: self.clone(),
            id: id.clone(),
        }
    }

    /// True while a task on this device is fetching `id`'s attachments after
    /// winning a hub claim.
    pub(crate) fn is_accepting(&self, id: &MessageId) -> bool {
        self.inner
            .active_accepts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(id)
    }

    /// Whether verified own-account messages offered to a session may be read
    /// via `accept.approved` / `handoff_read_approved` without prompting.
    pub(crate) fn trust_own_account(&self) -> bool {
        self.inner.trust_own_account.load(Ordering::Acquire)
    }

    /// Updates local own-account trust in `store.db` and in memory.
    pub(crate) async fn set_trust_own_account(&self, enabled: bool) -> Result<(), StoreError> {
        let mut tx = self.inner.store.begin().await?;
        tx.set_meta(TRUST_OWN_ACCOUNT_META, if enabled { "1" } else { "0" })
            .await?;
        tx.commit().await?;
        self.inner
            .trust_own_account
            .store(enabled, Ordering::Release);
        Ok(())
    }

    /// This device as one end of a ratchet session.
    pub fn peer(&self) -> Peer<'_> {
        Peer {
            account: self.handle(),
            device: self.device_id(),
        }
    }

    /// Takes the processing lock, waiting until it is free. There is one for
    /// the device, shared by every clone.
    ///
    /// Whoever touches ratchet state or processes a message holds it for the
    /// whole of that operation, so that two operations never interleave:
    /// receiving one message, composing and sending one, re-keying a device.
    /// It is given back when the returned value is dropped.
    ///
    /// Never hold it while waiting for a person, as the approval of a message
    /// does: nothing else could be received or sent meanwhile. And it is not
    /// taken twice by one task: the second call would wait for the first.
    pub async fn exclusive(&self) -> Exclusive {
        Exclusive {
            _guard: self.inner.processing.clone().lock_owned().await,
        }
    }

    /// Closes the store and then gives the folder's lock back, so that the
    /// folder can be opened again. A transaction that is still open is
    /// waited for.
    ///
    /// Afterwards every use of the store fails, through this value and
    /// through every clone of it. Dropping the last clone lets go of both as
    /// well, without waiting for the store to have closed.
    ///
    /// This does not wait for the processing lock. An operation that is
    /// under way finds the store closed at its next transaction and fails
    /// there, and what it committed before stays committed. Whoever shuts
    /// the daemon down takes [`Core::exclusive`] first when the operation
    /// under way should finish.
    pub async fn close(&self) {
        self.inner.store.close().await;
        self.inner
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

/// The hub to talk to: the one `HANDOFF_HUB` names when that variable is set,
/// and the one in `config.json` otherwise (section 9, Rules).
///
/// A variable that is set to something unusable is an error, and never a
/// silent return to the URL in the file. Both are checked the same way: the
/// client refuses a hub URL that is not `https`, except `localhost` (section
/// 11, requirement 11).
fn hub_url_for(
    config: &Config,
    env: &impl Fn(&str) -> Option<OsString>,
) -> Result<HubUrl, CoreError> {
    match env(HUB_VAR) {
        Some(value) => {
            // A value that is not Unicode text is no URL at all.
            let text = value.to_str().ok_or(CoreError::HubUrl {
                from: HUB_VAR,
                source: HubUrlError::Malformed("it is not Unicode text"),
            })?;
            HubUrl::parse(text).map_err(|source| CoreError::HubUrl {
                from: HUB_VAR,
                source,
            })
        }
        None => HubUrl::parse(&config.hub).map_err(|source| CoreError::HubUrl {
            from: "config.json",
            source,
        }),
    }
}

/// The device's keys, the pin for its own account, and any locally saved
/// `trust_own_account` setting as stored in SQLite.
async fn read_account(
    store: &Store,
) -> Result<(DeviceAccount, VerifyingKey, Option<bool>), CoreError> {
    let mut tx = store.begin().await?;
    let device = tx.device_account().await?.ok_or(CoreError::Incomplete {
        missing: "the device's keys",
    })?;
    let account_pk = tx.own_account_pk().await?.ok_or(CoreError::Incomplete {
        missing: "the account's public key",
    })?;
    let stored_trust = match tx.meta(TRUST_OWN_ACCOUNT_META).await?.as_deref() {
        Some("1" | "true" | "on") => Some(true),
        Some("0" | "false" | "off") => Some(false),
        _ => None,
    };
    Ok((device, account_pk, stored_trust))
}

/// Why the lock of a folder could not be asked for. That another process
/// holds it is not an error: [`FolderLock::try_acquire`] then answers `None`.
#[derive(Debug, thiserror::Error)]
pub enum FolderLockError {
    /// The handoff folder cannot be used.
    #[error(transparent)]
    Folder(#[from] PathError),
    /// The file system refused.
    #[error("{path:?}: {source}")]
    Io {
        /// The lock file.
        path: PathBuf,
        /// What the file system said.
        #[source]
        source: io::Error,
    },
}

/// The lock of a handoff folder: an exclusive lock on `daemon.lock` (section
/// 9, "Only one daemon runs for a folder").
///
/// Only the holder opens `store.db`. The daemon takes the lock before it
/// listens and keeps it for as long as it runs, and a second daemon that
/// does not get it exits. Setup takes it for as long as it has the store
/// open, so it never works on a folder a daemon is running for.
///
/// The lock is given back when this value is dropped, and by the operating
/// system when the process ends, however it ends. The file itself stays.
///
/// Do not take it only to find out whether a daemon is running. While it is
/// held, even for a moment, a daemon that starts finds its folder in use and
/// exits. A command learns whether a daemon runs by connecting to its
/// socket.
#[derive(Debug)]
pub struct FolderLock {
    file: File,
}

impl FolderLock {
    /// Takes the lock of the folder, without waiting.
    ///
    /// `Ok(None)` means that someone else holds it: a daemon is running for
    /// this folder, or a setup is under way. That someone may be in this
    /// same process.
    ///
    /// The folder and `daemon.lock` are created first when they are missing,
    /// with modes 0700 and 0600. A folder that other users can get into is
    /// refused, as [`Home::ensure`] refuses it.
    pub fn try_acquire(home: &Home) -> Result<Option<Self>, FolderLockError> {
        home.ensure()?;
        let path = home.daemon_lock();
        let failed = |source| FolderLockError::Io {
            path: path.clone(),
            source,
        };
        // The file is opened as it is, and made when it is missing. What it
        // holds does not matter: it is only something to hold a lock on.
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(failed)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(source)) => Err(failed(source)),
        }
    }
}

impl Drop for FolderLock {
    fn drop(&mut self) {
        // Closing the file gives the lock back as well. This says so.
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::{home_in, names_in};

    #[test]
    fn the_lock_is_held_by_one_holder_at_a_time_and_free_again_when_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());

        let first = FolderLock::try_acquire(&home).unwrap();
        assert!(first.is_some(), "nobody holds the lock of a new folder");
        // A second holder gets nothing, however often it asks.
        for _ in 0..3 {
            assert!(FolderLock::try_acquire(&home).unwrap().is_none());
        }

        drop(first);
        let second = FolderLock::try_acquire(&home).unwrap();
        assert!(second.is_some(), "the lock was given back");
        assert!(FolderLock::try_acquire(&home).unwrap().is_none());
    }

    /// Names the folder whose lock the helper below holds, in the process
    /// that the test of two processes starts.
    const HOLD_LOCK_OF: &str = "HANDOFF_TEST_HOLD_LOCK_OF";
    /// What that process prints once it holds the lock.
    const LOCK_HELD: &str = "the-lock-is-held";

    /// Not a test of its own: the second process of the test below. Run
    /// with the variable set, it takes the lock of that folder, says so, and
    /// holds it until it is killed, or until the process that started it is
    /// gone. Run as a test, it does nothing.
    #[test]
    fn helper_process_that_holds_the_lock_of_a_folder() {
        let Some(folder) = std::env::var_os(HOLD_LOCK_OF) else {
            return;
        };
        let home =
            Home::resolve(|name| (name == crate::paths::HOME_VAR).then(|| folder.clone())).unwrap();
        let _lock = FolderLock::try_acquire(&home).unwrap().unwrap();
        println!("\n{LOCK_HELD}");
        // Nothing is ever written to this process's input. The read ends
        // when the other end is closed, which is when the test is over.
        let mut never_comes = String::new();
        let _ = std::io::stdin().read_line(&mut never_comes);
    }

    #[test]
    fn a_lock_held_by_another_process_is_not_given_and_is_free_once_that_process_has_ended() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        // This same test program, running the helper above and nothing else.
        let mut other_process = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "daemon::core::tests::helper_process_that_holds_the_lock_of_a_folder",
                "--nocapture",
            ])
            .env(HOLD_LOCK_OF, home.root())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut said = BufReader::new(other_process.stdout.take().unwrap()).lines();
        let held = said.any(|line| line.is_ok_and(|line| line.trim_end().ends_with(LOCK_HELD)));
        assert!(held, "the other process never took the lock");

        // A daemon is running for this folder, as far as this process can
        // tell.
        for _ in 0..3 {
            assert!(FolderLock::try_acquire(&home).unwrap().is_none());
        }

        // It is killed, and gives nothing back by itself. The operating
        // system does.
        other_process.kill().unwrap();
        other_process.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let lock = loop {
            if let Some(lock) = FolderLock::try_acquire(&home).unwrap() {
                break lock;
            }
            assert!(
                Instant::now() < deadline,
                "the lock of a process that ended stayed held"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        drop(lock);
    }

    #[test]
    fn the_lock_of_one_folder_is_not_the_lock_of_another() {
        let dir = tempfile::tempdir().unwrap();
        let one = home_in(&dir.path().join("one"));
        let other = home_in(&dir.path().join("other"));
        let _held = FolderLock::try_acquire(&one).unwrap().unwrap();
        assert!(FolderLock::try_acquire(&other).unwrap().is_some());
    }

    #[test]
    fn taking_the_lock_creates_the_folder_and_daemon_lock_and_leaves_the_file_there() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        assert!(!home.root().exists());

        let lock = FolderLock::try_acquire(&home).unwrap().unwrap();
        assert!(home.daemon_lock().is_file());
        assert!(names_in(home.root()).contains(&"daemon.lock".to_owned()));

        drop(lock);
        assert!(
            home.daemon_lock().is_file(),
            "the file stays: only the lock on it is given back"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_and_the_lock_file_are_closed_to_other_users() {
        use crate::paths::testing::mode_of;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let _lock = FolderLock::try_acquire(&home).unwrap().unwrap();
        assert_eq!(mode_of(home.root()), 0o700);
        assert_eq!(mode_of(&home.daemon_lock()), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_open_to_other_users_is_refused_and_nothing_is_made_in_it() {
        use crate::paths::testing::set_mode;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        std::fs::create_dir(home.root()).unwrap();
        set_mode(home.root(), 0o755);

        let error = FolderLock::try_acquire(&home).unwrap_err();
        assert!(
            matches!(error, FolderLockError::Folder(PathError::NotPrivate { .. })),
            "{error:?}"
        );
        assert!(names_in(home.root()).is_empty());
    }

    #[test]
    fn a_folder_where_the_lock_file_should_be_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        std::fs::create_dir(home.daemon_lock()).unwrap();

        let error = FolderLock::try_acquire(&home).unwrap_err();
        assert!(matches!(error, FolderLockError::Io { .. }), "{error:?}");
    }

    #[test]
    fn what_the_lock_file_holds_is_left_as_it_is() {
        // The file is only something to hold a lock on. Taking the lock
        // never empties it.
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        std::fs::write(home.daemon_lock(), b"left by an earlier version").unwrap();

        let lock = FolderLock::try_acquire(&home).unwrap().unwrap();
        // On Windows nobody but the holder can read the file while the lock
        // is held, so it is read there only once the lock is given back.
        if cfg!(not(windows)) {
            assert_eq!(
                std::fs::read(home.daemon_lock()).unwrap(),
                b"left by an earlier version"
            );
        }
        drop(lock);
        assert_eq!(
            std::fs::read(home.daemon_lock()).unwrap(),
            b"left by an earlier version"
        );
    }
}
