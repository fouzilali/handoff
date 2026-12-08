//! The storage key: the one key under which the daemon encrypts what it keeps
//! in `store.db` (section 9, "Daemon").
//!
//! The device's private keys, every ratchet record and every message key are
//! stored encrypted under this key. It is 32 random bytes, made on the device
//! and kept in one of two places:
//!
//! - in the operating system's keychain, on macOS and on Windows, and only
//!   for the default folder `~/.handoff`;
//! - in `device.key`, mode 0600, on Linux and whenever `HANDOFF_HOME` is set.
//!   A static Linux binary cannot count on a desktop keyring, and a relocated
//!   folder has to carry its own key.
//!
//! [`StorageKey::seal`] and [`StorageKey::open`] are the only way anything is
//! encrypted with it. Each value is sealed for one named slot, and opens only
//! under that name, so a value copied to another place in the database does
//! not open there.

#![warn(missing_docs)]

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;

use handoff_core::sodium;
use zeroize::{Zeroize, Zeroizing};

use crate::paths::{Home, PathError, metadata_is_private, write_private_new};

/// Length of the storage key.
pub const KEY_LEN: usize = sodium::AEAD_KEY_LEN;

/// Bytes sealing adds to a value: the nonce in front and the tag behind.
pub const SEAL_OVERHEAD: usize = sodium::AEAD_NONCE_LEN + sodium::AEAD_TAG_LEN;

/// The keychain service the storage key is kept under.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
const KEYCHAIN_SERVICE: &str = "handoff.md";

/// The name of the storage key's entry in that service.
#[cfg(any(target_os = "macos", target_os = "windows", test))]
const KEYCHAIN_ENTRY: &str = "storage-key";

/// Why the storage key could not be loaded or made.
///
/// No variant ever holds a byte of a key.
#[derive(Debug, thiserror::Error)]
pub enum StorageKeyError {
    /// The handoff folder cannot be used.
    #[error(transparent)]
    Folder(#[from] PathError),
    /// `device.key` can be read, changed or run by other users, so the key in
    /// it may be known to them. Section 9: refuse to run. The message says
    /// how to close the file. Its mode is not changed here.
    #[error("{path:?} is readable by other users. To fix it, run: chmod 600 {path:?}")]
    NotPrivate {
        /// The key file.
        path: PathBuf,
    },
    /// `device.key` does not hold exactly one key. It is left as it is.
    #[error("{path:?} does not hold a storage key")]
    Malformed {
        /// The key file.
        path: PathBuf,
    },
    /// The file system refused.
    #[error("{path:?}: {source}")]
    Io {
        /// The key file.
        path: PathBuf,
        /// What the file system said.
        #[source]
        source: io::Error,
    },
    /// The operating system's keychain refused or failed. The text says what
    /// it reported, and never what an entry holds.
    #[error("the keychain could not be used: {0}")]
    Keychain(String),
    /// The keychain's entry does not hold exactly one key. It is left as it
    /// is.
    #[error("the keychain entry of handoff.md does not hold a storage key")]
    KeychainMalformed,
}

/// A sealed value did not open: it was changed, it was sealed for another
/// slot, or it was sealed with another storage key. Nothing of it is returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a sealed value does not open with this storage key in this slot")]
pub struct OpenError;

/// The storage key. It is wiped from memory when dropped, and `Debug` never
/// shows it.
///
/// The bytes are in an allocation of their own from the moment the key is
/// made. Moving a `StorageKey` therefore moves a pointer, and no copy of the
/// key stays behind where the value was before.
pub struct StorageKey(Box<[u8; KEY_LEN]>);

impl Drop for StorageKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl StorageKey {
    /// A key of zeros, to be filled where it lies.
    fn blank() -> Self {
        Self(Box::new([0u8; KEY_LEN]))
    }

    /// Makes a new key from 32 random bytes of libsodium. The key is kept
    /// nowhere: [`StorageKey::load_or_create`] is what the daemon calls.
    pub fn generate() -> Self {
        let mut key = Self::blank();
        sodium::random_bytes(key.0.as_mut_slice());
        key
    }

    /// The key of this folder, made and stored first when there is none yet.
    ///
    /// The handoff folder is created first when it is missing. A `device.key`
    /// that other users can read is refused with
    /// [`StorageKeyError::NotPrivate`], and a key that is already stored is
    /// never replaced.
    ///
    /// Call it while holding the lock of the folder
    /// (`daemon::core::FolderLock`), as setup does: the holder is the only
    /// process at work in its folder (section 9). Two processes that make the
    /// first key at the same moment agree on one only where the key is kept
    /// in `device.key`.
    pub fn load_or_create(home: &Home) -> Result<Self, StorageKeyError> {
        Self::load_or_create_with(home, os_keychain().as_deref())
    }

    /// The key of this folder, or `None` when none was made yet. Nothing is
    /// created or changed.
    ///
    /// A `device.key` that other users can read is refused with
    /// [`StorageKeyError::NotPrivate`].
    pub fn load(home: &Home) -> Result<Option<Self>, StorageKeyError> {
        Self::load_with(home, os_keychain().as_deref())
    }

    /// Encrypts `plaintext` for the slot named `slot`.
    ///
    /// The result is a fresh random 24-byte nonce followed by the output of
    /// `crypto_aead_xchacha20poly1305_ietf_encrypt` under this key, with the
    /// slot's name as associated data (section 9). It is [`SEAL_OVERHEAD`]
    /// bytes longer than the plaintext.
    pub fn seal(&self, slot: &str, plaintext: &[u8]) -> Vec<u8> {
        let nonce: [u8; sodium::AEAD_NONCE_LEN] = sodium::random_array();
        let ciphertext = sodium::aead_encrypt(plaintext, slot.as_bytes(), &nonce, &self.0);
        let mut sealed = Vec::with_capacity(nonce.len() + ciphertext.len());
        sealed.extend_from_slice(&nonce);
        sealed.extend_from_slice(&ciphertext);
        sealed
    }

    /// Decrypts what [`StorageKey::seal`] made for the same slot with the
    /// same key. The plaintext is wiped from memory when dropped.
    pub fn open(&self, slot: &str, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        let (nonce, ciphertext) = sealed
            .split_first_chunk::<{ sodium::AEAD_NONCE_LEN }>()
            .ok_or(OpenError)?;
        sodium::aead_decrypt(ciphertext, slot.as_bytes(), nonce, &self.0)
            .map(Zeroizing::new)
            .ok_or(OpenError)
    }

    /// [`StorageKey::load_or_create`] with the keychain given by the caller:
    /// `None` on a system that has none.
    fn load_or_create_with(
        home: &Home,
        keychain: Option<&dyn Keychain>,
    ) -> Result<Self, StorageKeyError> {
        home.ensure()?;
        match (keychain, place_of(home, keychain.is_some())) {
            (Some(keychain), Place::Keychain) => {
                if let Some(key) = Self::from_keychain(keychain)? {
                    return Ok(key);
                }
                let key = Self::generate();
                keychain
                    .set(key.0.as_slice())
                    .map_err(StorageKeyError::Keychain)?;
                Ok(key)
            }
            _ => {
                if let Some(key) = Self::from_file(home)? {
                    return Ok(key);
                }
                let key = Self::generate();
                let path = home.device_key_file();
                match write_private_new(&path, key.0.as_slice()) {
                    Ok(()) => Ok(key),
                    // Another process made the file first. Its key is the
                    // key of this folder, and the one made here is dropped.
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        Self::from_file(home)?.ok_or(StorageKeyError::Io {
                            path,
                            source: error,
                        })
                    }
                    Err(source) => Err(StorageKeyError::Io { path, source }),
                }
            }
        }
    }

    /// [`StorageKey::load`] with the keychain given by the caller: `None` on
    /// a system that has none.
    fn load_with(
        home: &Home,
        keychain: Option<&dyn Keychain>,
    ) -> Result<Option<Self>, StorageKeyError> {
        match (keychain, place_of(home, keychain.is_some())) {
            (Some(keychain), Place::Keychain) => Self::from_keychain(keychain),
            _ => Self::from_file(home),
        }
    }

    /// The key in the keychain, if there is one.
    fn from_keychain(keychain: &dyn Keychain) -> Result<Option<Self>, StorageKeyError> {
        let Some(bytes) = keychain.get().map_err(StorageKeyError::Keychain)? else {
            return Ok(None);
        };
        if bytes.len() != KEY_LEN {
            return Err(StorageKeyError::KeychainMalformed);
        }
        let mut key = Self::blank();
        key.0.copy_from_slice(&bytes);
        Ok(Some(key))
    }

    /// The key in `device.key`, if the file is there.
    ///
    /// The mode is read from the open file, so the file that is checked is
    /// the file that is read.
    fn from_file(home: &Home) -> Result<Option<Self>, StorageKeyError> {
        let path = home.device_key_file();
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(StorageKeyError::Io { path, source }),
        };
        let metadata = match file.metadata() {
            Ok(metadata) => metadata,
            Err(source) => return Err(StorageKeyError::Io { path, source }),
        };
        if !metadata_is_private(&metadata) {
            return Err(StorageKeyError::NotPrivate { path });
        }

        // One byte more than a key, to notice a file that holds too much.
        let mut buffer = Zeroizing::new([0u8; KEY_LEN + 1]);
        let mut len = 0;
        while len < buffer.len() {
            match file.read(&mut buffer[len..]) {
                Ok(0) => break,
                Ok(read) => len += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(source) => return Err(StorageKeyError::Io { path, source }),
            }
        }
        if len != KEY_LEN {
            return Err(StorageKeyError::Malformed { path });
        }
        let mut key = Self::blank();
        key.0.copy_from_slice(&buffer[..KEY_LEN]);
        Ok(Some(key))
    }
}

impl fmt::Debug for StorageKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StorageKey(..)")
    }
}

/// Where the storage key of a folder is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// In the operating system's keychain.
    Keychain,
    /// In `device.key` in the folder.
    File,
}

/// Section 9: the keychain on macOS and on Windows, and only for the default
/// folder. `device.key` on Linux, and whenever `HANDOFF_HOME` is set.
fn place_of(home: &Home, has_keychain: bool) -> Place {
    if has_keychain && home.is_default() {
        Place::Keychain
    } else {
        Place::File
    }
}

/// The one entry of a keychain that holds the storage key.
///
/// The trait exists so that the choice between the keychain and `device.key`
/// can be tested with a keychain held in memory. Errors are text for a
/// person, and never repeat what an entry holds.
trait Keychain {
    /// The bytes of the entry, or `None` when there is no entry.
    fn get(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String>;

    /// Stores `key` as the entry, replacing an earlier one.
    fn set(&self, key: &[u8]) -> Result<(), String>;
}

/// The keychain of this operating system, where section 9 uses one.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn os_keychain() -> Option<Box<dyn Keychain>> {
    Some(Box::new(OsKeychain))
}

/// The keychain of this operating system, where section 9 uses one. Linux
/// and every other system keep the key in `device.key`.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn os_keychain() -> Option<Box<dyn Keychain>> {
    None
}

/// The real keychain: Keychain Services on macOS, the Credential Manager on
/// Windows, both through the `keyring` crate.
///
/// No test runs this code. It would read and write the login keychain of
/// whoever runs the tests, so every test uses a folder named by
/// `HANDOFF_HOME`, whose key is kept in `device.key`, or a keychain held in
/// memory. As a second guard, a test build panics before it reaches the
/// keychain. What is checked here is checked by the compiler and by reading
/// the source of `keyring` 4.2 only.
#[cfg(any(target_os = "macos", target_os = "windows"))]
struct OsKeychain;

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl OsKeychain {
    /// The entry `storage-key` of the service `handoff.md`. Making it does
    /// not touch the keychain yet.
    fn entry() -> Result<keyring::Entry, String> {
        if cfg!(test) {
            panic!("a test must never touch the real keychain");
        }
        keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ENTRY).map_err(|error| describe(&error))
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl Keychain for OsKeychain {
    fn get(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        match Self::entry()?.get_secret() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(describe(&error)),
        }
    }

    fn set(&self, key: &[u8]) -> Result<(), String> {
        Self::entry()?
            .set_secret(key)
            .map_err(|error| describe(&error))
    }
}

/// What a keychain error says, without the bytes some of its variants carry:
/// `BadEncoding` and `BadDataFormat` hold what the entry held. The error is
/// never formatted with `Debug` for the same reason.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn describe(error: &keyring::Error) -> String {
    use keyring::Error;
    match error {
        Error::PlatformFailure(source) => format!("the system reported: {source}"),
        Error::NoStorageAccess(source) => format!("it cannot be reached: {source}"),
        Error::NoEntry => "there is no entry".to_owned(),
        Error::BadEncoding(_) | Error::BadDataFormat(_, _) => {
            "the entry is not in the expected form".to_owned()
        }
        Error::BadStoreFormat(_) => "the keychain is not in the expected form".to_owned(),
        Error::TooLong(attribute, limit) => {
            format!("{attribute} is longer than the limit of {limit}")
        }
        Error::Invalid(attribute, _) => format!("{attribute} is not valid"),
        Error::Ambiguous(entries) => format!("{} entries match", entries.len()),
        Error::NoDefaultStore => "this system has no keychain".to_owned(),
        Error::NotSupportedByStore(_) => "the keychain does not support this".to_owned(),
        _ => "an unknown error".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::fs;

    use super::*;
    use crate::paths::testing::{default_home_in, home_in, names_in};

    /// A keychain held in memory, standing in for the real one.
    #[derive(Default)]
    struct FakeKeychain {
        entry: RefCell<Option<Vec<u8>>>,
        fail_get: Cell<bool>,
        fail_set: Cell<bool>,
        gets: Cell<u32>,
        sets: Cell<u32>,
    }

    impl FakeKeychain {
        fn holding(bytes: &[u8]) -> Self {
            let keychain = Self::default();
            *keychain.entry.borrow_mut() = Some(bytes.to_vec());
            keychain
        }

        fn stored(&self) -> Option<Vec<u8>> {
            self.entry.borrow().clone()
        }

        fn calls(&self) -> u32 {
            self.gets.get() + self.sets.get()
        }
    }

    impl Keychain for FakeKeychain {
        fn get(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            self.gets.set(self.gets.get() + 1);
            if self.fail_get.get() {
                return Err("the keychain is locked".to_owned());
            }
            Ok(self.entry.borrow().clone().map(Zeroizing::new))
        }

        fn set(&self, key: &[u8]) -> Result<(), String> {
            self.sets.set(self.sets.get() + 1);
            if self.fail_set.get() {
                return Err("the keychain is read-only".to_owned());
            }
            *self.entry.borrow_mut() = Some(key.to_vec());
            Ok(())
        }
    }

    fn key_of(byte: u8) -> StorageKey {
        StorageKey(Box::new([byte; KEY_LEN]))
    }

    #[test]
    fn generated_keys_are_32_random_bytes() {
        let a = StorageKey::generate();
        let b = StorageKey::generate();
        assert_eq!(a.0.len(), 32);
        assert_ne!(*a.0, *b.0);
        assert_ne!(*a.0, [0u8; 32]);
    }

    #[test]
    fn req_01_debug_and_errors_never_show_the_key() {
        let key = key_of(0xAB);
        assert_eq!(format!("{key:?}"), "StorageKey(..)");
        assert_eq!(format!("{key:#?}"), "StorageKey(..)");

        // A sealed value that does not open says nothing about the key, the
        // slot or the bytes.
        let sealed = key.seal("slot-name", b"plaintext-value");
        let error = key_of(1).open("slot-name", &sealed).unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("slot-name"), "{shown}");
        assert!(!shown.contains("plaintext"), "{shown}");
    }

    #[test]
    fn section_9_chooses_the_keychain_only_with_a_keychain_and_the_default_folder() {
        let dir = tempfile::tempdir().unwrap();
        let default = default_home_in(dir.path());
        let relocated = home_in(dir.path());

        assert_eq!(place_of(&default, true), Place::Keychain);
        assert_eq!(place_of(&relocated, true), Place::File);
        assert_eq!(place_of(&default, false), Place::File);
        assert_eq!(place_of(&relocated, false), Place::File);
    }

    #[test]
    fn this_system_has_a_keychain_exactly_on_macos_and_windows() {
        let expected = cfg!(any(target_os = "macos", target_os = "windows"));
        assert_eq!(os_keychain().is_some(), expected);
    }

    #[test]
    fn the_keychain_entry_is_storage_key_of_the_service_handoff_md() {
        assert_eq!(KEYCHAIN_SERVICE, "handoff.md");
        assert_eq!(KEYCHAIN_ENTRY, "storage-key");
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    #[should_panic(expected = "a test must never touch the real keychain")]
    fn a_test_that_reaches_for_the_real_keychain_is_stopped_before_it_gets_there() {
        let _ = OsKeychain.get();
    }

    #[test]
    fn load_is_none_before_a_key_exists_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());

        assert!(StorageKey::load(&home).unwrap().is_none());
        assert!(!home.root().exists());

        home.ensure().unwrap();
        assert!(StorageKey::load(&home).unwrap().is_none());
        assert!(!home.device_key_file().exists());
    }

    #[test]
    fn load_or_create_makes_device_key_once_and_gives_the_same_key_from_then_on() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());

        let first = StorageKey::load_or_create(&home).unwrap();

        let on_disk = fs::read(home.device_key_file()).unwrap();
        assert_eq!(on_disk.len(), 32, "the file is the 32 bytes of the key");
        assert_eq!(on_disk, first.0.as_slice());
        assert!(
            names_in(home.root())
                .iter()
                .all(|name| !name.starts_with(".tmp-")),
            "{:?}",
            names_in(home.root())
        );

        let again = StorageKey::load_or_create(&home).unwrap();
        assert_eq!(*again.0, *first.0);
        let loaded = StorageKey::load(&home).unwrap().unwrap();
        assert_eq!(*loaded.0, *first.0);
        assert_eq!(fs::read(home.device_key_file()).unwrap(), on_disk);
    }

    #[test]
    fn many_callers_that_make_the_first_key_at_the_same_moment_all_get_the_same_one() {
        use std::sync::{Arc, Barrier};

        for _ in 0..8 {
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path());
            let start = Arc::new(Barrier::new(8));
            let callers: Vec<_> = (0..8)
                .map(|_| {
                    let (home, start) = (home.clone(), Arc::clone(&start));
                    std::thread::spawn(move || {
                        start.wait();
                        *StorageKey::load_or_create(&home).unwrap().0
                    })
                })
                .collect();
            let keys: Vec<[u8; KEY_LEN]> = callers
                .into_iter()
                .map(|caller| caller.join().unwrap())
                .collect();

            let on_disk = fs::read(home.device_key_file()).unwrap();
            for key in &keys {
                assert_eq!(key.as_slice(), on_disk, "one key, never replaced");
            }
            assert!(
                names_in(home.root())
                    .iter()
                    .all(|name| !name.starts_with(".tmp-")),
                "{:?}",
                names_in(home.root())
            );
        }
    }

    #[test]
    fn two_folders_get_two_different_keys() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = StorageKey::load_or_create(&home_in(dir_a.path())).unwrap();
        let b = StorageKey::load_or_create(&home_in(dir_b.path())).unwrap();
        assert_ne!(*a.0, *b.0);
    }

    #[cfg(unix)]
    #[test]
    fn load_or_create_makes_the_folder_0700_and_device_key_0600() {
        use crate::paths::testing::mode_of;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        StorageKey::load_or_create(&home).unwrap();
        assert_eq!(mode_of(home.root()), 0o700);
        assert_eq!(mode_of(&home.device_key_file()), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_device_key_readable_by_other_users_is_refused_with_the_way_to_fix_it() {
        use crate::paths::testing::{inode_of, mode_of, set_mode};

        for open_mode in [0o644, 0o640, 0o604, 0o660, 0o620, 0o601] {
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path());
            StorageKey::load_or_create(&home).unwrap();
            let path = home.device_key_file();
            let before = fs::read(&path).unwrap();
            let inode = inode_of(&path);
            set_mode(&path, open_mode);

            for result in [
                StorageKey::load(&home).map(|_| ()),
                StorageKey::load_or_create(&home).map(|_| ()),
            ] {
                let error = result.unwrap_err();
                assert!(
                    matches!(&error, StorageKeyError::NotPrivate { path: refused } if *refused == path),
                    "{open_mode:o}: {error:?}"
                );
                let message = error.to_string();
                assert!(message.contains("chmod 600"), "{message}");
                assert!(message.contains(path.to_str().unwrap()), "{message}");
            }

            assert_eq!(mode_of(&path), open_mode, "the mode is not changed");
            assert_eq!(inode_of(&path), inode, "the file is not replaced");
            assert_eq!(fs::read(&path).unwrap(), before, "the key is not replaced");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_device_key_that_was_closed_again_is_accepted() {
        use crate::paths::testing::set_mode;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let key = StorageKey::load_or_create(&home).unwrap();
        set_mode(&home.device_key_file(), 0o644);
        assert!(StorageKey::load(&home).is_err());

        set_mode(&home.device_key_file(), 0o600);
        assert_eq!(*StorageKey::load(&home).unwrap().unwrap().0, *key.0);
        // Read-only for the owner is private too.
        set_mode(&home.device_key_file(), 0o400);
        assert_eq!(*StorageKey::load(&home).unwrap().unwrap().0, *key.0);
    }

    #[test]
    fn a_device_key_of_the_wrong_length_is_refused_and_left_as_it_is() {
        for content in [&b""[..], &[7u8; 31], &[7u8; 33], &[7u8; 64], &[7u8; 5000]] {
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path());
            home.ensure().unwrap();
            crate::paths::write_private(&home.device_key_file(), content).unwrap();

            for result in [
                StorageKey::load(&home).map(|_| ()),
                StorageKey::load_or_create(&home).map(|_| ()),
            ] {
                let error = result.unwrap_err();
                assert!(
                    matches!(error, StorageKeyError::Malformed { .. }),
                    "{} bytes: {error:?}",
                    content.len()
                );
                // The error does not repeat what the file holds.
                let shown = format!("{error} {error:?}");
                assert!(!shown.contains("7, 7"), "{shown}");
            }
            assert_eq!(fs::read(home.device_key_file()).unwrap(), content);
        }
    }

    #[test]
    fn a_folder_where_device_key_should_be_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        crate::paths::create_private_dir(&home.device_key_file()).unwrap();

        assert!(StorageKey::load(&home).is_err());
        assert!(StorageKey::load_or_create(&home).is_err());
        assert!(home.device_key_file().is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn load_or_create_refuses_a_folder_open_to_other_users() {
        use crate::paths::testing::set_mode;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        fs::create_dir(home.root()).unwrap();
        set_mode(home.root(), 0o755);

        let error = StorageKey::load_or_create(&home).unwrap_err();
        assert!(
            matches!(error, StorageKeyError::Folder(PathError::NotPrivate { .. })),
            "{error:?}"
        );
        assert!(!home.device_key_file().exists());
    }

    #[test]
    fn with_a_keychain_the_default_folder_keeps_its_key_there_and_writes_no_device_key() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        let keychain = FakeKeychain::default();

        assert!(
            StorageKey::load_with(&home, Some(&keychain))
                .unwrap()
                .is_none()
        );
        assert!(!home.root().exists(), "load creates nothing");

        let key = StorageKey::load_or_create_with(&home, Some(&keychain)).unwrap();

        assert_eq!(keychain.stored().unwrap(), key.0.as_slice());
        assert_eq!(keychain.sets.get(), 1);
        assert!(!home.device_key_file().exists());

        let again = StorageKey::load_or_create_with(&home, Some(&keychain)).unwrap();
        assert_eq!(*again.0, *key.0);
        assert_eq!(keychain.sets.get(), 1, "the stored key is never replaced");
        let loaded = StorageKey::load_with(&home, Some(&keychain))
            .unwrap()
            .unwrap();
        assert_eq!(*loaded.0, *key.0);
        assert!(!home.device_key_file().exists());
    }

    #[test]
    fn with_a_keychain_a_folder_named_by_handoff_home_still_uses_device_key() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let keychain = FakeKeychain::default();

        assert!(
            StorageKey::load_with(&home, Some(&keychain))
                .unwrap()
                .is_none()
        );
        let key = StorageKey::load_or_create_with(&home, Some(&keychain)).unwrap();
        let loaded = StorageKey::load_with(&home, Some(&keychain))
            .unwrap()
            .unwrap();

        assert_eq!(*loaded.0, *key.0);
        assert_eq!(fs::read(home.device_key_file()).unwrap(), key.0.as_slice());
        assert_eq!(keychain.calls(), 0, "the keychain is never asked");
        assert_eq!(keychain.stored(), None);
    }

    #[test]
    fn without_a_keychain_the_default_folder_uses_device_key() {
        // Linux: also `~/.handoff` keeps its key in the file.
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());

        assert!(StorageKey::load_with(&home, None).unwrap().is_none());
        let key = StorageKey::load_or_create_with(&home, None).unwrap();

        assert_eq!(fs::read(home.device_key_file()).unwrap(), key.0.as_slice());
        let loaded = StorageKey::load_with(&home, None).unwrap().unwrap();
        assert_eq!(*loaded.0, *key.0);
    }

    #[test]
    fn a_key_in_the_keychain_is_not_looked_for_in_device_key_and_the_other_way_round() {
        // The place follows section 9 alone. A key in the other place is
        // not picked up, so two folders never share a key by accident.
        let dir = tempfile::tempdir().unwrap();
        let default = default_home_in(dir.path());
        let keychain = FakeKeychain::default();
        let in_keychain = StorageKey::load_or_create_with(&default, Some(&keychain)).unwrap();

        let relocated = home_in(dir.path());
        assert!(
            StorageKey::load_with(&relocated, Some(&keychain))
                .unwrap()
                .is_none()
        );
        let in_file = StorageKey::load_or_create_with(&relocated, Some(&keychain)).unwrap();
        assert_ne!(*in_file.0, *in_keychain.0);
        assert_eq!(keychain.stored().unwrap(), in_keychain.0.as_slice());
    }

    #[test]
    fn a_keychain_entry_of_the_wrong_length_is_refused_and_not_replaced() {
        for content in [&b""[..], &[7u8; 31], &[7u8; 33]] {
            let dir = tempfile::tempdir().unwrap();
            let home = default_home_in(dir.path());
            let keychain = FakeKeychain::holding(content);

            let error = StorageKey::load_with(&home, Some(&keychain)).unwrap_err();
            assert!(
                matches!(error, StorageKeyError::KeychainMalformed),
                "{error:?}"
            );
            let error = StorageKey::load_or_create_with(&home, Some(&keychain)).unwrap_err();
            assert!(
                matches!(error, StorageKeyError::KeychainMalformed),
                "{error:?}"
            );
            assert_eq!(keychain.stored().unwrap(), content);
            assert_eq!(keychain.sets.get(), 0);
        }
    }

    #[test]
    fn a_keychain_that_fails_is_an_error_and_no_key_is_made_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());

        let locked = FakeKeychain::default();
        locked.fail_get.set(true);
        let error = StorageKey::load_with(&home, Some(&locked)).unwrap_err();
        assert!(
            matches!(&error, StorageKeyError::Keychain(text) if text == "the keychain is locked"),
            "{error:?}"
        );
        let error = StorageKey::load_or_create_with(&home, Some(&locked)).unwrap_err();
        assert!(matches!(error, StorageKeyError::Keychain(_)), "{error:?}");
        assert_eq!(
            locked.sets.get(),
            0,
            "nothing is stored over a key that could not be read"
        );

        let read_only = FakeKeychain::default();
        read_only.fail_set.set(true);
        let error = StorageKey::load_or_create_with(&home, Some(&read_only)).unwrap_err();
        assert!(
            matches!(&error, StorageKeyError::Keychain(text) if text == "the keychain is read-only"),
            "{error:?}"
        );

        assert!(
            !home.device_key_file().exists(),
            "a keychain that fails is not replaced by a file"
        );
    }

    #[test]
    fn req_10_a_sealed_value_is_the_nonce_then_xchacha20_poly1305_with_the_slot_as_associated_data()
    {
        let key = key_of(9);
        let sealed = key.seal("account/sign-seed", b"thirty-two bytes of signing seed");

        assert_eq!(sealed.len(), 32 + SEAL_OVERHEAD);
        assert_eq!(SEAL_OVERHEAD, 24 + 16);
        // Opened with libsodium directly, as section 9 describes the layout.
        let (nonce, ciphertext) = sealed.split_first_chunk::<24>().unwrap();
        let opened = sodium::aead_decrypt(ciphertext, b"account/sign-seed", nonce, &[9u8; 32]);
        assert_eq!(
            opened.as_deref(),
            Some(&b"thirty-two bytes of signing seed"[..])
        );
        // And the other way round: what libsodium makes, `open` reads.
        let nonce = [5u8; 24];
        let mut made = nonce.to_vec();
        made.extend_from_slice(&sodium::aead_encrypt(b"value", b"slot", &nonce, &[9u8; 32]));
        assert_eq!(key.open("slot", &made).unwrap().as_slice(), b"value");
    }

    #[test]
    fn open_returns_what_was_sealed() {
        let key = StorageKey::generate();
        let large = vec![0x5a; 100_000];
        for plaintext in [&b""[..], b"k", &[0u8; 32], &large] {
            let sealed = key.seal("ratchet/session/finley/dev_7k2m9q4x1c8p", plaintext);
            assert_eq!(sealed.len(), plaintext.len() + SEAL_OVERHEAD);
            assert_eq!(
                key.open("ratchet/session/finley/dev_7k2m9q4x1c8p", &sealed)
                    .unwrap()
                    .as_slice(),
                plaintext
            );
        }
    }

    #[test]
    fn every_seal_uses_a_fresh_nonce() {
        let key = StorageKey::generate();
        let a = key.seal("slot", b"same value");
        let b = key.seal("slot", b"same value");
        assert_ne!(a[..24], b[..24], "the nonce is random");
        assert_ne!(a[24..], b[24..], "so the ciphertext differs too");
        assert!(!a.windows(10).any(|window| window == b"same value"));
    }

    #[test]
    fn a_sealed_value_moved_to_another_slot_does_not_open() {
        let key = StorageKey::generate();
        let sealed = key.seal("message-key/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", &[1u8; 32]);

        for other in [
            "message-key/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CW",
            "message-key/msg_01JDK5Z8Q4T7W9X2R6M3N0B1C",
            "message-key/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CVV",
            "account/sign-seed",
            "",
        ] {
            assert_eq!(key.open(other, &sealed), Err(OpenError), "{other:?}");
        }
        assert!(
            key.open("message-key/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", &sealed)
                .is_ok()
        );
    }

    #[test]
    fn a_tampered_sealed_value_does_not_open() {
        let key = StorageKey::generate();
        let sealed = key.seal("slot", b"a value worth protecting");

        for at in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[at] ^= 0x01;
            assert_eq!(key.open("slot", &changed), Err(OpenError), "byte {at}");
        }
        for len in [0, 1, 23, 24, 39, 40, sealed.len() - 1] {
            assert_eq!(
                key.open("slot", &sealed[..len]),
                Err(OpenError),
                "cut to {len} bytes"
            );
        }
        let mut longer = sealed.clone();
        longer.push(0);
        assert_eq!(key.open("slot", &longer), Err(OpenError));
    }

    #[test]
    fn a_value_sealed_with_another_key_does_not_open() {
        let sealed = key_of(1).seal("slot", b"value");
        assert_eq!(key_of(2).open("slot", &sealed), Err(OpenError));
        assert!(key_of(1).open("slot", &sealed).is_ok());
    }

    #[test]
    fn the_key_from_device_key_opens_what_it_sealed_before_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let sealed = StorageKey::load_or_create(&home)
            .unwrap()
            .seal("slot", b"kept across restarts");

        let after_restart = StorageKey::load(&home).unwrap().unwrap();
        assert_eq!(
            after_restart.open("slot", &sealed).unwrap().as_slice(),
            b"kept across restarts"
        );
    }
}
