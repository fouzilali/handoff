//! The handoff folder and the private files in it (section 9, "Local files"
//! and "Rules").
//!
//! Everything the client keeps on disk lives in one folder: `~/.handoff`, or
//! the folder named by `HANDOFF_HOME`. [`Home`] knows the path of every file
//! and folder of section 9, and [`Home::ensure`] creates the folder with mode
//! 0700.
//!
//! The functions below it write files the way section 9 asks: with mode 0600
//! from the moment they exist, and atomically, as a temporary file in the same
//! folder that is then renamed.
//!
//! A temporary file is named `.tmp-` and 32 hex characters, and lies in the
//! folder of the file being written: the handoff folder itself, `state/`, or
//! the folder of a message or of its files under `inbox/` and `outbox/`. It
//! is removed when a write fails. Only a process that is killed in the middle
//! of a write leaves one behind, and it may then hold all of what was being
//! written. The daemon should delete the `.tmp-` files it finds in those
//! folders when it starts. None of them can be an attachment: no valid
//! attachment name starts with a dot (section 5).
//!
//! Modes are Unix modes. On Windows nothing here sets or checks who may read
//! a file, and [`is_private`] is always true. The default folder is inside
//! the user's profile, which Windows closes to other users. A folder named by
//! `HANDOFF_HOME` is only as private as the place it was put in.

#![warn(missing_docs)]

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use handoff_core::encoding::hex_encode;
use handoff_core::ids::MessageId;
use handoff_core::sodium;

/// The environment variable that overrides the folder (section 9, Rules).
pub const HOME_VAR: &str = "HANDOFF_HOME";

/// The environment variable that names the user's home directory.
#[cfg(not(windows))]
const USER_HOME_VAR: &str = "HOME";
/// The environment variable that names the user's home directory.
#[cfg(windows)]
const USER_HOME_VAR: &str = "USERPROFILE";

/// The name of the default folder inside the user's home directory.
const DEFAULT_FOLDER: &str = ".handoff";

/// The name of the Markdown file in a message's folder.
const MESSAGE_FILE: &str = "message.md";
/// The name of the attachments folder in a message's folder.
const FILES_FOLDER: &str = "files";

/// How often a temporary file name is tried before giving up. A name holds
/// 128 random bits, so a second try is already unheard of.
const TEMP_NAME_TRIES: usize = 4;

/// Why the handoff folder cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum PathError {
    /// The folder would be a relative path, or the variable is set but empty.
    ///
    /// The CLI, the daemon and every MCP server must agree on the folder
    /// whatever their working directories are, so a relative path is refused.
    #[error("{variable} must be an absolute path")]
    NotAbsolute {
        /// The environment variable that held the path.
        variable: &'static str,
    },
    /// The folder's path is not Unicode text. SQLite takes the path of
    /// `store.db` as UTF-8, so such a folder could never hold a store.
    #[error("{variable} must be a path of Unicode text")]
    NotUnicode {
        /// The environment variable that held the path.
        variable: &'static str,
    },
    /// `HANDOFF_HOME` is not set and the user's home directory is unknown.
    #[error(
        "cannot find the home directory: set {variable}, or set HANDOFF_HOME to the folder to use"
    )]
    NoUserHome {
        /// The environment variable that should name the home directory.
        variable: &'static str,
    },
    /// The folder exists and group or others can get into it. Its mode is
    /// left as it is: the person decides whether to close it.
    #[error("{path:?} is open to other users. To fix it, run: chmod 700 {path:?}")]
    NotPrivate {
        /// The folder.
        path: PathBuf,
    },
    /// Something that is not a folder is where the folder should be.
    #[error("{path:?} is not a folder")]
    NotAFolder {
        /// The path.
        path: PathBuf,
    },
    /// The file system refused.
    #[error("{path:?}: {source}")]
    Io {
        /// The folder that was being checked or created.
        path: PathBuf,
        /// What the file system said.
        #[source]
        source: io::Error,
    },
}

/// The handoff folder: `~/.handoff`, or the folder `HANDOFF_HOME` names.
///
/// A `Home` is only a path. Making one touches nothing on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Home {
    root: PathBuf,
    default: bool,
}

impl Home {
    /// The folder for this process, from its environment.
    pub fn from_env() -> Result<Self, PathError> {
        Self::resolve(|name| std::env::var_os(name))
    }

    /// The folder for the environment that `env` describes. `env` is asked
    /// for a variable by name and answers `None` when it is not set.
    ///
    /// `HANDOFF_HOME` wins when it is set, also when it is set to something
    /// unusable: that is an error, never a silent return to `~/.handoff`.
    /// Otherwise the folder is `.handoff` in the user's home directory, which
    /// is `HOME`, or `USERPROFILE` on Windows.
    ///
    /// The folder's path has to be absolute, and Unicode text.
    pub fn resolve(env: impl Fn(&str) -> Option<OsString>) -> Result<Self, PathError> {
        if let Some(value) = env(HOME_VAR) {
            if value.to_str().is_none() {
                return Err(PathError::NotUnicode { variable: HOME_VAR });
            }
            let root = PathBuf::from(value);
            if !root.is_absolute() {
                return Err(PathError::NotAbsolute { variable: HOME_VAR });
            }
            return Ok(Self {
                root,
                default: false,
            });
        }
        let user_home =
            env(USER_HOME_VAR)
                .filter(|value| !value.is_empty())
                .ok_or(PathError::NoUserHome {
                    variable: USER_HOME_VAR,
                })?;
        if user_home.to_str().is_none() {
            return Err(PathError::NotUnicode {
                variable: USER_HOME_VAR,
            });
        }
        let user_home = PathBuf::from(user_home);
        if !user_home.is_absolute() {
            return Err(PathError::NotAbsolute {
                variable: USER_HOME_VAR,
            });
        }
        Ok(Self {
            root: user_home.join(DEFAULT_FOLDER),
            default: true,
        })
    }

    /// The folder itself.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// True for `~/.handoff`. False whenever `HANDOFF_HOME` was set, also when
    /// it names that same folder.
    ///
    /// Section 9 keeps the storage key in the operating system's keychain only
    /// for the default folder. A relocated folder carries its own key.
    pub fn is_default(&self) -> bool {
        self.default
    }

    /// `config.json`: the hub URL, the handle, the device id and its name.
    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.json")
    }

    /// `device.key`: the storage key, where the keychain is not used.
    pub fn device_key_file(&self) -> PathBuf {
        self.root.join("device.key")
    }

    /// `store.db`: the device account, ratchet sessions, contacts and message
    /// state.
    pub fn store_db(&self) -> PathBuf {
        self.root.join("store.db")
    }

    /// `daemon.sock`: the daemon's local socket.
    pub fn daemon_socket(&self) -> PathBuf {
        self.root.join("daemon.sock")
    }

    /// `daemon.lock`: held by the running daemon.
    pub fn daemon_lock(&self) -> PathBuf {
        self.root.join("daemon.lock")
    }

    /// `daemon.log`: the daemon's log.
    pub fn daemon_log(&self) -> PathBuf {
        self.root.join("daemon.log")
    }

    /// `invites.json`: the secrets of invites not yet accepted.
    pub fn invites_file(&self) -> PathBuf {
        self.root.join("invites.json")
    }

    /// `inbox/`: one folder for each accepted message.
    pub fn inbox_dir(&self) -> PathBuf {
        self.root.join("inbox")
    }

    /// `outbox/`: one folder for each sent or queued message.
    pub fn outbox_dir(&self) -> PathBuf {
        self.root.join("outbox")
    }

    /// `state/`: pending notices and per-session markers.
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    /// `bin/`: where `init` puts the binary that agent tools start.
    pub fn bin_dir(&self) -> PathBuf {
        self.root.join("bin")
    }

    /// `inbox/<id>/`: the folder of one accepted message.
    pub fn inbox_message_dir(&self, id: &MessageId) -> PathBuf {
        self.inbox_dir().join(id.as_str())
    }

    /// `inbox/<id>/message.md`: an accepted message.
    pub fn inbox_message_file(&self, id: &MessageId) -> PathBuf {
        self.inbox_message_dir(id).join(MESSAGE_FILE)
    }

    /// `inbox/<id>/files/`: the one folder the attachments of an accepted
    /// message are saved in (section 11, requirement 7).
    pub fn inbox_files_dir(&self, id: &MessageId) -> PathBuf {
        self.inbox_message_dir(id).join(FILES_FOLDER)
    }

    /// `outbox/<id>/`: the folder of one sent or queued message.
    pub fn outbox_message_dir(&self, id: &MessageId) -> PathBuf {
        self.outbox_dir().join(id.as_str())
    }

    /// `outbox/<id>/message.md`: a sent or queued message.
    pub fn outbox_message_file(&self, id: &MessageId) -> PathBuf {
        self.outbox_message_dir(id).join(MESSAGE_FILE)
    }

    /// `outbox/<id>/files/`: the files sent with a message.
    pub fn outbox_files_dir(&self, id: &MessageId) -> PathBuf {
        self.outbox_message_dir(id).join(FILES_FOLDER)
    }

    /// Creates the folder and `inbox/`, `outbox/`, `state/` and `bin/` in it,
    /// each with mode 0700. What is already there is left alone.
    ///
    /// A folder that exists and that group or others can get into is refused
    /// with [`PathError::NotPrivate`], which says how to close it. Its mode is
    /// not changed here.
    pub fn ensure(&self) -> Result<(), PathError> {
        let failed = |path: &Path, source: io::Error| PathError::Io {
            path: path.to_path_buf(),
            source,
        };
        match fs::metadata(&self.root) {
            Ok(metadata) if !metadata.is_dir() => {
                return Err(PathError::NotAFolder {
                    path: self.root.clone(),
                });
            }
            Ok(metadata) if !metadata_is_private(&metadata) => {
                return Err(PathError::NotPrivate {
                    path: self.root.clone(),
                });
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                create_private_dir(&self.root).map_err(|error| failed(&self.root, error))?;
            }
            Err(error) => return Err(failed(&self.root, error)),
        }
        for folder in [
            self.inbox_dir(),
            self.outbox_dir(),
            self.state_dir(),
            self.bin_dir(),
        ] {
            create_private_dir(&folder).map_err(|error| failed(&folder, error))?;
        }
        Ok(())
    }
}

/// Writes `bytes` to `path`, replacing any file that is there, so that a
/// reader sees the old content or the new and never a part of either.
///
/// The bytes go to a temporary file in the same folder, created with mode
/// 0600, and are flushed to disk before that file is renamed to `path`. The
/// temporary file is named `.tmp-` and 32 hex characters, and is removed again
/// when anything fails.
///
/// The last step flushes the folder, so that the new name outlasts a power
/// cut. If that step fails, the result is an error although the file already
/// holds the new content: after an error, count on neither the old content
/// nor the new.
///
/// The error never names the path, so it is safe to log also when the file
/// name was written by someone else (section 9: no file name in the log).
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    prepare_private(path, bytes)?.commit()
}

/// The first half of [`write_private`]: writes `bytes` to the temporary file
/// and flushes it to disk, and leaves `path` as it is.
///
/// [`PendingFile::commit`] is the second half. Between the two, everything
/// that can run out of space or fail to be written has already happened, so
/// a caller can do its last step of something that cannot be undone, and
/// then put the file in place with a rename alone.
pub fn prepare_private(path: &Path, bytes: &[u8]) -> io::Result<PendingFile> {
    let temporary = write_temporary(folder_of(path), bytes)?;
    Ok(PendingFile {
        temporary: Some(temporary),
        path: path.to_path_buf(),
    })
}

/// A private file that is written and flushed, and not yet in its place.
///
/// It is a temporary file in the folder of the file it will become. Dropping
/// it without [`PendingFile::commit`] removes that temporary file, and the
/// file it was meant to replace stays as it was.
#[derive(Debug)]
#[must_use = "the file is not in its place until it is committed"]
pub struct PendingFile {
    /// The temporary file. `None` once it has been renamed.
    temporary: Option<PathBuf>,
    /// The name the file is to get.
    path: PathBuf,
}

impl PendingFile {
    /// Renames the temporary file to its place, replacing any file that is
    /// there, and flushes the folder.
    ///
    /// As with [`write_private`], an error from the last flush of the folder
    /// comes when the file is already in place.
    pub fn commit(mut self) -> io::Result<()> {
        if let Some(temporary) = &self.temporary {
            // When this fails, dropping `self` removes the temporary file.
            fs::rename(temporary, &self.path)?;
            self.temporary = None;
        }
        sync_folder(folder_of(&self.path))
    }
}

impl Drop for PendingFile {
    fn drop(&mut self) {
        if let Some(temporary) = self.temporary.take() {
            let _ = fs::remove_file(temporary);
        }
    }
}

/// Like [`write_private`], but for a file that must not exist yet. When
/// something is already at `path`, also a folder or a symbolic link, the
/// result is an error of kind [`io::ErrorKind::AlreadyExists`] and nothing is
/// replaced or changed.
///
/// Attachments are saved with this, so one can never overwrite another or
/// anything else (section 11, requirement 7). The new file appears complete
/// or not at all.
///
/// As with [`write_private`], an error from the last flush of the folder
/// comes when the file is already there. A second call then answers
/// `AlreadyExists`, and the file it finds is the complete one.
///
/// It needs a file system with hard links. Those a home directory is
/// usually on have them (APFS, ext4, btrfs, XFS, NTFS). FAT and exFAT do
/// not, and there this fails with the error of the operating system and
/// writes nothing.
pub fn write_private_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = folder_of(path);
    let temporary = write_temporary(folder, bytes)?;
    // A hard link is the one way the standard library has to give a finished
    // file its name without ever replacing what holds that name: `link` fails
    // when anything is there, where `rename` would overwrite it.
    let linked = fs::hard_link(&temporary, path);
    let _ = fs::remove_file(&temporary);
    linked?;
    sync_folder(folder)
}

/// Creates the folder `path` with mode 0700, and any missing folder above it
/// with the same mode. A folder that is already there is left as it is.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// True when group and others have no access to `path` at all: no read, no
/// write and no execute bit. A symbolic link is followed. On Windows this is
/// true for everything that exists.
pub fn is_private(path: &Path) -> io::Result<bool> {
    Ok(metadata_is_private(&fs::metadata(path)?))
}

/// The folder a file is in.
fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    }
}

/// Writes `bytes` to a new file in `folder`, created with mode 0600, flushes
/// it to disk and returns its path. Nothing is left behind on failure.
///
/// The name is `.tmp-` and 32 random hex characters. It does not depend on
/// the name of the file being written, which may already be as long as a name
/// can be, and its leading dot means it is never a valid attachment name
/// (section 5).
fn write_temporary(folder: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    for _ in 0..TEMP_NAME_TRIES {
        let random: [u8; 16] = sodium::random_array();
        let path = folder.join(format!(".tmp-{}", hex_encode(&random)));

        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok(path);
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

/// Flushes a folder to disk, so that a file just renamed or linked into it is
/// still there after a power cut.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> io::Result<()> {
    fs::File::open(folder)?.sync_all()
}

/// The standard library cannot flush a folder on Windows.
#[cfg(not(unix))]
fn sync_folder(_folder: &Path) -> io::Result<()> {
    Ok(())
}

/// The check of [`is_private`], on metadata the caller already has. Reading
/// the metadata from an open file rules out a swap between check and use.
#[cfg(unix)]
pub(crate) fn metadata_is_private(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o077 == 0
}

/// The check of [`is_private`], on metadata the caller already has.
#[cfg(not(unix))]
pub(crate) fn metadata_is_private(_metadata: &fs::Metadata) -> bool {
    true
}

/// Folders and file checks for the tests of this crate. Every folder made
/// here is inside a temporary directory the test owns: no test ever builds
/// the real `~/.handoff` or reads the real environment.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// An environment with just these variables.
    pub(crate) fn env_of(vars: &[(&'static str, &Path)]) -> impl Fn(&str) -> Option<OsString> {
        let vars: Vec<(&'static str, OsString)> = vars
            .iter()
            .map(|(name, value)| (*name, value.as_os_str().to_owned()))
            .collect();
        move |name| {
            vars.iter()
                .find(|(var, _)| *var == name)
                .map(|(_, value)| value.clone())
        }
    }

    /// The folder `<dir>/home`, named by `HANDOFF_HOME`. Its storage key is
    /// kept in `device.key`, never in a keychain.
    pub(crate) fn home_in(dir: &Path) -> Home {
        Home::resolve(env_of(&[(HOME_VAR, &dir.join("home"))])).unwrap()
    }

    /// The folder `<dir>/.handoff`, found the way the default folder is, as
    /// if `dir` were the user's home directory. [`Home::is_default`] is true
    /// for it, so on macOS and Windows its storage key belongs in the
    /// keychain: only hand it to code that was given a keychain of its own.
    pub(crate) fn default_home_in(dir: &Path) -> Home {
        Home::resolve(env_of(&[("HOME", dir), ("USERPROFILE", dir)])).unwrap()
    }

    /// The names of everything in a folder, sorted.
    pub(crate) fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// The permission bits of a file or folder.
    #[cfg(unix)]
    pub(crate) fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    /// Sets the permission bits of a file or folder.
    #[cfg(unix)]
    pub(crate) fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The inode of a file, which changes when the file is replaced by
    /// another one and stays when it is rewritten in place.
    #[cfg(unix)]
    pub(crate) fn inode_of(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).unwrap().ino()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    const ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";

    #[test]
    fn handoff_home_overrides_the_folder_and_is_not_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let chosen = dir.path().join("elsewhere");
        let user_home = dir.path().join("user");
        let home = Home::resolve(env_of(&[
            (HOME_VAR, &chosen),
            ("HOME", &user_home),
            ("USERPROFILE", &user_home),
        ]))
        .unwrap();
        assert_eq!(home.root(), chosen);
        assert!(!home.is_default());
    }

    #[test]
    fn without_handoff_home_the_folder_is_dot_handoff_in_the_user_home() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        assert_eq!(home.root(), dir.path().join(".handoff"));
        assert!(home.is_default());
    }

    #[test]
    fn handoff_home_set_to_the_default_folder_is_still_not_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let same = dir.path().join(".handoff");
        let home = Home::resolve(env_of(&[
            (HOME_VAR, &same),
            ("HOME", dir.path()),
            ("USERPROFILE", dir.path()),
        ]))
        .unwrap();
        assert_eq!(home.root(), same);
        assert!(!home.is_default());
    }

    #[test]
    fn an_empty_or_relative_handoff_home_is_refused_and_never_falls_back_to_the_default() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["", "relative/folder", ".", "./x"] {
            let result = Home::resolve(env_of(&[
                (HOME_VAR, Path::new(bad)),
                ("HOME", dir.path()),
                ("USERPROFILE", dir.path()),
            ]));
            assert!(
                matches!(result, Err(PathError::NotAbsolute { variable }) if variable == HOME_VAR),
                "{bad:?}: {result:?}"
            );
        }
    }

    #[test]
    fn a_missing_empty_or_relative_user_home_is_an_error() {
        let nothing = Home::resolve(|_| None);
        assert!(
            matches!(nothing, Err(PathError::NoUserHome { .. })),
            "{nothing:?}"
        );
        let message = nothing.unwrap_err().to_string();
        assert!(message.contains(HOME_VAR), "{message}");

        let empty = Home::resolve(env_of(&[
            ("HOME", Path::new("")),
            ("USERPROFILE", Path::new("")),
        ]));
        assert!(
            matches!(empty, Err(PathError::NoUserHome { .. })),
            "{empty:?}"
        );

        let relative = Home::resolve(env_of(&[
            ("HOME", Path::new("home/me")),
            ("USERPROFILE", Path::new("home/me")),
        ]));
        assert!(
            matches!(relative, Err(PathError::NotAbsolute { .. })),
            "{relative:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_whose_path_is_not_unicode_is_refused_before_anything_is_made_in_it() {
        use std::os::unix::ffi::OsStringExt;

        // SQLite takes the path of `store.db` as UTF-8. A folder with any
        // other path would get its configuration and its key and then fail
        // to open its store.
        let odd = OsString::from_vec(b"/tmp/handoff-\xff".to_vec());
        let named = Home::resolve(|name| (name == HOME_VAR).then(|| odd.clone()));
        assert!(
            matches!(named, Err(PathError::NotUnicode { variable }) if variable == HOME_VAR),
            "{named:?}"
        );
        let default = Home::resolve(|name| (name == "HOME").then(|| odd.clone()));
        assert!(
            matches!(default, Err(PathError::NotUnicode { variable: "HOME" })),
            "{default:?}"
        );
    }

    #[test]
    fn every_path_of_section_9_is_where_the_specification_puts_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let root = dir.path().join("home");
        let id = MessageId::parse(ID).unwrap();

        assert_eq!(home.config_file(), root.join("config.json"));
        assert_eq!(home.device_key_file(), root.join("device.key"));
        assert_eq!(home.store_db(), root.join("store.db"));
        assert_eq!(home.daemon_socket(), root.join("daemon.sock"));
        assert_eq!(home.daemon_lock(), root.join("daemon.lock"));
        assert_eq!(home.daemon_log(), root.join("daemon.log"));
        assert_eq!(home.invites_file(), root.join("invites.json"));
        assert_eq!(home.inbox_dir(), root.join("inbox"));
        assert_eq!(home.outbox_dir(), root.join("outbox"));
        assert_eq!(home.state_dir(), root.join("state"));
        assert_eq!(home.bin_dir(), root.join("bin"));
        assert_eq!(home.inbox_message_dir(&id), root.join("inbox").join(ID));
        assert_eq!(
            home.inbox_message_file(&id),
            root.join("inbox").join(ID).join("message.md")
        );
        assert_eq!(home.outbox_message_dir(&id), root.join("outbox").join(ID));
        assert_eq!(
            home.outbox_message_file(&id),
            root.join("outbox").join(ID).join("message.md")
        );
        assert_eq!(
            home.outbox_files_dir(&id),
            root.join("outbox").join(ID).join("files")
        );
    }

    #[test]
    fn req_07_attachments_of_a_message_go_under_inbox_id_files() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let id = MessageId::parse(ID).unwrap();
        let files = home.inbox_files_dir(&id);
        assert_eq!(files, home.root().join("inbox").join(ID).join("files"));
        assert!(files.starts_with(home.inbox_message_dir(&id)));
        // A message id holds no path separator and no dot, so the folder of one
        // message can never be the folder of another or lie outside inbox/.
        assert_eq!(
            files.strip_prefix(home.inbox_dir()).unwrap(),
            Path::new(ID).join("files")
        );
    }

    #[test]
    fn making_a_home_touches_nothing_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        assert!(!home.root().exists());
        assert!(names_in(dir.path()).is_empty());
    }

    #[test]
    fn ensure_creates_the_folder_and_its_subfolders() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();

        assert!(home.root().is_dir());
        assert_eq!(names_in(home.root()), ["bin", "inbox", "outbox", "state"]);
        for folder in [
            home.inbox_dir(),
            home.outbox_dir(),
            home.state_dir(),
            home.bin_dir(),
        ] {
            assert!(folder.is_dir(), "{folder:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_creates_every_folder_with_mode_0700() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();

        for folder in [
            home.root().to_path_buf(),
            home.inbox_dir(),
            home.outbox_dir(),
            home.state_dir(),
            home.bin_dir(),
        ] {
            assert_eq!(mode_of(&folder), 0o700, "{folder:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_creates_missing_folders_above_the_home_with_mode_0700_too() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("a").join("b").join("home");
        let home = Home::resolve(env_of(&[(HOME_VAR, &deep)])).unwrap();
        home.ensure().unwrap();
        assert_eq!(mode_of(&dir.path().join("a")), 0o700);
        assert_eq!(mode_of(&dir.path().join("a").join("b")), 0o700);
        assert_eq!(mode_of(&deep), 0o700);
    }

    #[test]
    fn ensure_twice_keeps_what_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        fs::write(home.config_file(), b"kept").unwrap();
        fs::write(home.inbox_dir().join("note"), b"kept too").unwrap();

        home.ensure().unwrap();

        assert_eq!(fs::read(home.config_file()).unwrap(), b"kept");
        assert_eq!(
            fs::read(home.inbox_dir().join("note")).unwrap(),
            b"kept too"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_refuses_a_folder_open_to_group_or_others_says_how_to_fix_it_and_changes_nothing() {
        for open_mode in [0o755, 0o750, 0o705, 0o770, 0o701, 0o710] {
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path());
            fs::create_dir(home.root()).unwrap();
            set_mode(home.root(), open_mode);

            let error = home.ensure().unwrap_err();

            assert!(
                matches!(&error, PathError::NotPrivate { path } if path == home.root()),
                "{open_mode:o}: {error:?}"
            );
            let message = error.to_string();
            assert!(message.contains("chmod 700"), "{message}");
            assert!(message.contains(home.root().to_str().unwrap()), "{message}");
            assert_eq!(
                mode_of(home.root()),
                open_mode,
                "the mode of an existing folder is never changed"
            );
            assert!(
                names_in(home.root()).is_empty(),
                "nothing is created in a folder that was refused"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_accepts_an_existing_private_folder_and_adds_what_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        fs::create_dir(home.root()).unwrap();
        set_mode(home.root(), 0o700);
        fs::create_dir(home.inbox_dir()).unwrap();
        set_mode(&home.inbox_dir(), 0o755);

        home.ensure().unwrap();

        assert_eq!(names_in(home.root()), ["bin", "inbox", "outbox", "state"]);
        assert_eq!(mode_of(&home.state_dir()), 0o700);
        assert_eq!(
            mode_of(&home.inbox_dir()),
            0o755,
            "an existing subfolder is left as it is: nobody else gets past the folder above it"
        );
    }

    #[test]
    fn ensure_refuses_a_file_where_the_folder_should_be() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        fs::write(home.root(), b"not a folder").unwrap();

        let error = home.ensure().unwrap_err();

        assert!(
            matches!(&error, PathError::NotAFolder { path } if path == home.root()),
            "{error:?}"
        );
        assert_eq!(fs::read(home.root()).unwrap(), b"not a folder");
    }

    #[test]
    fn write_private_writes_the_bytes_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        write_private(&path, b"first").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(names_in(dir.path()), ["config.json"]);

        write_private(&path, b"").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"");
        assert_eq!(names_in(dir.path()), ["config.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn write_private_creates_the_file_with_mode_0600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("device.key");
        write_private(&path, b"secret").unwrap();
        assert_eq!(mode_of(&path), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn write_private_replaces_a_file_by_renaming_a_new_one_over_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, b"old content, written some other way").unwrap();
        set_mode(&path, 0o644);
        let old_inode = inode_of(&path);
        // Someone still reading the old file keeps seeing all of it.
        let mut old_reader = fs::File::open(&path).unwrap();

        write_private(&path, b"new").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_ne!(
            inode_of(&path),
            old_inode,
            "the file is a new one, renamed into place, not the old one rewritten"
        );
        assert_eq!(
            mode_of(&path),
            0o600,
            "the new file is private whatever the old one was"
        );
        let mut still_old = Vec::new();
        io::Read::read_to_end(&mut old_reader, &mut still_old).unwrap();
        assert_eq!(still_old, b"old content, written some other way");
        assert_eq!(names_in(dir.path()), ["config.json"]);
    }

    #[test]
    fn write_private_is_atomic_for_a_concurrent_reader() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let a = vec![b'a'; 300_000];
        let b = vec![b'b'; 200_000];
        write_private(&path, &a).unwrap();

        let done = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicU32::new(0));
        let reader = {
            let (path, a, b) = (path.clone(), a.clone(), b.clone());
            let (done, reads) = (Arc::clone(&done), Arc::clone(&reads));
            std::thread::spawn(move || {
                while !done.load(Ordering::Acquire) {
                    let seen = fs::read(&path).expect("the file is always there");
                    assert!(
                        seen == a || seen == b,
                        "a reader saw {} bytes that are neither the old nor the new content",
                        seen.len()
                    );
                    reads.fetch_add(1, Ordering::Release);
                }
            })
        };

        // The writer goes on until the reader has read many times while
        // files were being replaced, however the two threads are scheduled.
        let mut rounds = 0u32;
        while rounds < 24 || reads.load(Ordering::Acquire) < 48 {
            if reader.is_finished() {
                // It saw something it must not see. Joining it says what.
                break;
            }
            let content = if rounds.is_multiple_of(2) { &b } else { &a };
            write_private(&path, content).unwrap();
            rounds += 1;
            assert!(rounds < 100_000, "the reader never got to read");
        }
        done.store(true, Ordering::Release);
        reader.join().unwrap();
        assert_eq!(names_in(dir.path()), ["state.json"]);
    }

    #[test]
    fn write_private_that_fails_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();

        // The folder to write into does not exist.
        let missing = dir.path().join("missing").join("file");
        assert!(write_private(&missing, b"x").is_err());
        assert!(names_in(dir.path()).is_empty());

        // A folder with something in it is where the file should go, so the
        // rename fails after the temporary file was written.
        let taken = dir.path().join("taken");
        fs::create_dir(&taken).unwrap();
        fs::write(taken.join("inside"), b"kept").unwrap();
        assert!(write_private(&taken, b"x").is_err());
        assert_eq!(names_in(dir.path()), ["taken"]);
        assert_eq!(fs::read(taken.join("inside")).unwrap(), b"kept");
    }

    #[test]
    fn a_prepared_file_is_not_in_its_place_until_it_is_committed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        let pending = prepare_private(&path, b"written before the last step").unwrap();

        assert!(!path.exists(), "nothing has the name yet");
        let names = names_in(dir.path());
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].starts_with(".tmp-"), "{names:?}");
        assert_eq!(
            fs::read(dir.path().join(&names[0])).unwrap(),
            b"written before the last step",
            "everything is written already"
        );

        pending.commit().unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"written before the last step");
        assert_eq!(names_in(dir.path()), ["config.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_prepared_file_is_private_before_and_after_it_is_committed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let pending = prepare_private(&path, b"x").unwrap();
        let temporary = dir.path().join(&names_in(dir.path())[0]);
        assert_eq!(mode_of(&temporary), 0o600);
        pending.commit().unwrap();
        assert_eq!(mode_of(&path), 0o600);
    }

    #[test]
    fn a_prepared_file_that_is_dropped_leaves_nothing_behind_and_replaces_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        drop(prepare_private(&path, b"never committed").unwrap());
        assert!(names_in(dir.path()).is_empty());

        fs::write(&path, b"the file that is there").unwrap();
        drop(prepare_private(&path, b"never committed").unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"the file that is there");
        assert_eq!(names_in(dir.path()), ["config.json"]);
    }

    #[cfg(unix)]
    #[test]
    fn committing_a_prepared_file_replaces_the_old_one_by_a_rename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        fs::write(&path, b"old").unwrap();
        let old_inode = inode_of(&path);

        let pending = prepare_private(&path, b"new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old", "still the old file");
        assert_eq!(inode_of(&path), old_inode);
        pending.commit().unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_ne!(inode_of(&path), old_inode);
        assert_eq!(names_in(dir.path()), ["config.json"]);
    }

    #[test]
    fn a_commit_that_fails_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        // A folder with something in it is where the file should go.
        let taken = dir.path().join("taken");
        let pending = prepare_private(&taken, b"x").unwrap();
        fs::create_dir(&taken).unwrap();
        fs::write(taken.join("inside"), b"kept").unwrap();

        assert!(pending.commit().is_err());

        assert_eq!(names_in(dir.path()), ["taken"]);
        assert_eq!(fs::read(taken.join("inside")).unwrap(), b"kept");
        // And the folder to write into may be missing altogether.
        let missing = dir.path().join("missing").join("file");
        assert!(prepare_private(&missing, b"x").is_err());
        assert_eq!(names_in(dir.path()), ["taken"]);
    }

    #[test]
    fn write_private_errors_do_not_name_the_path() {
        // The daemon may log these errors, and a file name is never logged
        // (section 9).
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join("no-such-folder")
            .join("name-written-by-a-sender.txt");
        let shown = |error: io::Error| format!("{error} {error:?}");
        for message in [
            shown(write_private(&path, b"x").unwrap_err()),
            shown(write_private_new(&path, b"x").unwrap_err()),
        ] {
            assert!(!message.contains("name-written-by-a-sender"), "{message}");
        }

        let existing = dir.path().join("name-written-by-a-sender.txt");
        fs::write(&existing, b"x").unwrap();
        let message = shown(write_private_new(&existing, b"y").unwrap_err());
        assert!(!message.contains("name-written-by-a-sender"), "{message}");
    }

    #[test]
    fn write_private_new_writes_a_file_that_was_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.csv");
        let content: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();

        write_private_new(&path, &content).unwrap();

        assert_eq!(fs::read(&path).unwrap(), content);
        assert_eq!(names_in(dir.path()), ["records.csv"]);
    }

    #[cfg(unix)]
    #[test]
    fn req_07_write_private_new_creates_a_private_file_that_cannot_be_executed() {
        use std::os::unix::fs::MetadataExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run-me.sh");
        write_private_new(&path, b"#!/bin/sh\necho no\n").unwrap();
        assert_eq!(mode_of(&path), 0o600, "no execute bit for anyone");
        assert_eq!(
            fs::metadata(&path).unwrap().nlink(),
            1,
            "the temporary name is gone"
        );
    }

    #[test]
    fn req_07_write_private_new_never_replaces_what_is_already_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.csv");
        write_private_new(&path, b"the first file").unwrap();

        let error = write_private_new(&path, b"a second file with the same name").unwrap_err();

        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"the first file");
        assert_eq!(names_in(dir.path()), ["records.csv"]);

        // A folder in the way is not replaced either.
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let error = write_private_new(&folder, b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(folder.is_dir());
        assert_eq!(names_in(dir.path()), ["folder", "records.csv"]);
    }

    #[cfg(unix)]
    #[test]
    fn req_07_write_private_new_keeps_the_inode_and_mode_of_the_file_it_refused_to_replace() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.csv");
        fs::write(&path, b"the first file").unwrap();
        set_mode(&path, 0o640);
        let inode = inode_of(&path);

        assert!(write_private_new(&path, b"other").is_err());

        assert_eq!(inode_of(&path), inode);
        assert_eq!(mode_of(&path), 0o640);
        assert_eq!(fs::read(&path).unwrap(), b"the first file");
    }

    #[cfg(unix)]
    #[test]
    fn req_07_write_private_new_does_not_write_through_a_symbolic_link() {
        // A link planted in files/ must not send an attachment somewhere else.
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        let files = dir.path().join("files");
        fs::create_dir(&files).unwrap();

        let dangling = files.join("report.txt");
        std::os::unix::fs::symlink(&outside, &dangling).unwrap();
        let error = write_private_new(&dangling, b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(!outside.exists(), "nothing was written outside files/");

        fs::write(&outside, b"someone else's file").unwrap();
        let error = write_private_new(&dangling, b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&outside).unwrap(), b"someone else's file");
        assert_eq!(names_in(&files), ["report.txt"]);
    }

    #[test]
    fn write_private_new_takes_a_name_as_long_as_an_attachment_name_may_be() {
        // Section 5 allows 255 bytes. The temporary file must not need more.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n".repeat(255));
        write_private_new(&path, b"long name").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"long name");
        write_private(&path, b"replaced").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replaced");
    }

    #[test]
    fn create_private_dir_makes_the_folder_and_those_above_it_and_may_be_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let files = dir.path().join("inbox").join(ID).join("files");

        create_private_dir(&files).unwrap();
        assert!(files.is_dir());

        fs::write(files.join("kept"), b"kept").unwrap();
        create_private_dir(&files).unwrap();
        assert_eq!(fs::read(files.join("kept")).unwrap(), b"kept");

        // A file in the way is an error, and stays.
        let file = dir.path().join("file");
        fs::write(&file, b"x").unwrap();
        assert!(create_private_dir(&file).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"x");
    }

    #[cfg(unix)]
    #[test]
    fn create_private_dir_uses_mode_0700_and_leaves_an_existing_folder_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let message = dir.path().join("inbox").join(ID);
        let files = message.join("files");

        create_private_dir(&files).unwrap();
        for folder in [&dir.path().join("inbox"), &message, &files] {
            assert_eq!(mode_of(folder), 0o700, "{folder:?}");
        }

        set_mode(&files, 0o755);
        create_private_dir(&files).unwrap();
        assert_eq!(mode_of(&files), 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn is_private_is_true_only_when_group_and_others_have_no_access() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"x").unwrap();
        for (mode, private) in [
            (0o600, true),
            (0o400, true),
            (0o700, true),
            (0o640, false),
            (0o604, false),
            (0o620, false),
            (0o602, false),
            (0o610, false),
            (0o601, false),
            (0o644, false),
            (0o666, false),
        ] {
            set_mode(&file, mode);
            assert_eq!(is_private(&file).unwrap(), private, "{mode:o}");
        }

        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        set_mode(&folder, 0o700);
        assert!(is_private(&folder).unwrap());
        set_mode(&folder, 0o750);
        assert!(!is_private(&folder).unwrap());

        // A link is as private as the file it leads to.
        set_mode(&file, 0o644);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(!is_private(&link).unwrap());
        set_mode(&file, 0o600);
        assert!(is_private(&link).unwrap());
    }

    #[test]
    fn is_private_of_a_missing_path_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let error = is_private(&dir.path().join("missing")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(windows)]
    #[test]
    fn is_private_is_always_true_on_windows() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, b"x").unwrap();
        assert!(is_private(&file).unwrap());
        assert!(is_private(dir.path()).unwrap());
    }
}
