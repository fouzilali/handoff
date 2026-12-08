//! What differs between Unix and Windows in the daemon (section 9, Daemon):
//! where it listens, who may connect, and how it is asked to stop.
//!
//! Everything else in the daemon is the same on every system. This module
//! has one interface, `Listener`, with two implementations.
//!
//! # Unix
//!
//! The daemon listens on `daemon.sock` in the handoff folder. The socket
//! file gets mode 0600 and lies in a folder of mode 0700, and a connection
//! is accepted only when the user at its other end is the owner of the
//! socket file.
//!
//! The system limits how long the path of a socket may be, to about 100
//! bytes. A folder whose `daemon.sock` would have a longer path cannot be
//! used, and [`check_socket_path`] says so, with the limit, for the daemon
//! and for its clients alike.
//!
//! # Windows
//!
//! The daemon listens on a named pipe whose name is made from the folder's
//! path ([`pipe_name`]). The Windows half was written against the
//! documentation of the pinned `tokio` and has never been compiled or run.
//!
//! What it enforces: the pipe is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`,
//! so no other process can have made a pipe of that name first, and with
//! `PIPE_REJECT_REMOTE_CLIENTS`, so only this machine connects.
//!
//! What it does not enforce: that the client is the same user. A pipe made
//! without a security descriptor gets the default one, which lets every
//! local user open it for reading and only the creator, administrators and
//! the system for writing. Another user can therefore connect, and can
//! neither send a request nor be sent anything, because a client is only
//! answered after its `hello`. Closing the pipe to other users altogether
//! needs a security descriptor or a look at the client's token, and the
//! pinned `tokio` offers both only through calls that are not safe Rust,
//! which this crate forbids.

use std::io;
use std::path::PathBuf;

use handoff_core::encoding::hex_encode;
use handoff_core::sodium;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::paths::Home;

/// One connection from a client: what it sends, and where its answers go.
pub(crate) struct Connection {
    /// The client's requests.
    pub(crate) reader: Box<dyn AsyncRead + Send + Unpin>,
    /// The daemon's answers and pushes.
    pub(crate) writer: Box<dyn AsyncWrite + Send + Unpin>,
}

/// What [`Listener::accept`] found at the door.
pub(crate) enum Accepted {
    /// A client that may talk to the daemon.
    Client(Connection),
    /// A connection of another user. It was closed, and nothing was read
    /// from it. The Windows half cannot tell, and never answers this.
    #[cfg_attr(not(unix), allow(dead_code))]
    Refused,
}

/// The name of the named pipe the daemon of a folder listens on, on Windows:
/// `\\.\pipe\handoff-<hex>`. `<hex>` is the first 16 bytes, in hex, of the
/// libsodium generic hash (BLAKE2b, 32-byte output, no key) of the folder's
/// path as UTF-8 (section 9, Daemon).
///
/// This is the one place the name is made. The daemon listens on it, and its
/// clients connect to it through `client::pipe_name`, which is this function.
/// Both must spell the folder's path the same way: they take it from
/// [`Home::from_env`]. Other systems use `daemon.sock` in the folder.
pub fn pipe_name(home: &Home) -> String {
    // The path of a handoff folder is Unicode text: `Home` refuses any other.
    let path = home.root().to_string_lossy();
    let hash = sodium::generichash(path.as_bytes());
    format!(r"\\.\pipe\handoff-{}", hex_encode(&hash[..16]))
}

/// The most bytes the path of the daemon's socket may have.
///
/// The operating system keeps the path of a Unix socket in an array of a
/// fixed size, with one byte for the end of the text: the array has 108
/// bytes on Linux, and 104 on macOS and the BSDs.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub const MAX_SOCKET_PATH_BYTES: usize = 107;

/// The most bytes the path of the daemon's socket may have.
///
/// The operating system keeps the path of a Unix socket in an array of a
/// fixed size, with one byte for the end of the text: the array has 108
/// bytes on Linux, and 104 on macOS and the BSDs.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
pub const MAX_SOCKET_PATH_BYTES: usize = 103;

/// A handoff folder that cannot be used, because `daemon.sock` in it would
/// have a longer path than the system allows a socket (section 9, Daemon).
/// The daemon could never listen for it.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "the handoff folder {folder:?} cannot be used: the path of its socket, daemon.sock, would be \
     {length} bytes long, and this system allows a socket's path at most {limit} bytes. Choose a \
     folder with a shorter path, with HANDOFF_HOME"
)]
pub struct SocketPathTooLong {
    /// The folder.
    pub folder: PathBuf,
    /// How long the path of `daemon.sock` in it would be, in bytes.
    pub length: usize,
    /// The most the system allows.
    pub limit: usize,
}

/// Checks that a socket can have the path of `daemon.sock` in this folder.
/// It looks at the path only, and touches nothing on disk.
///
/// The daemon checks this before it listens, and a client before it connects
/// or starts a daemon, so that both say the same thing about such a folder.
#[cfg(unix)]
pub fn check_socket_path(home: &Home) -> Result<(), SocketPathTooLong> {
    use std::os::unix::ffi::OsStrExt;
    let length = home.daemon_socket().as_os_str().as_bytes().len();
    if length > MAX_SOCKET_PATH_BYTES {
        return Err(SocketPathTooLong {
            folder: home.root().to_path_buf(),
            length,
            limit: MAX_SOCKET_PATH_BYTES,
        });
    }
    Ok(())
}

/// On Windows the daemon listens on a named pipe, whose name has the same
/// length for every folder: there is nothing to check.
#[cfg(not(unix))]
pub fn check_socket_path(_home: &Home) -> Result<(), SocketPathTooLong> {
    Ok(())
}

/// True when a connection's user is the owner of the socket: the one user
/// the daemon serves (section 9, Daemon).
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn same_user(peer_uid: u32, owner_uid: u32) -> bool {
    peer_uid == owner_uid
}

/// Writes this process's id into `daemon.lock`, as one line of text.
///
/// Only the holder of the folder's lock calls this, after it has taken the
/// lock. The number is a convenience for whoever wants to stop a daemon,
/// such as a test. It decides nothing: the lock itself says whether a
/// daemon runs.
///
/// On Windows the lock is a mandatory one, and this fails: only the handle
/// that holds the lock may write to the file there.
pub(crate) fn note_process_id(home: &Home) -> io::Result<()> {
    write_lock_note(home, format!("{}\n", std::process::id()).as_bytes())
}

/// Empties `daemon.lock` again, when the daemon exits by itself.
pub(crate) fn clear_process_id(home: &Home) -> io::Result<()> {
    write_lock_note(home, b"")
}

/// Replaces what `daemon.lock` holds. The file is there already, with mode
/// 0600: whoever holds the lock on it made it.
fn write_lock_note(home: &Home, note: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(home.daemon_lock())?;
    file.write_all(note)
}

/// Completes when the process is asked to stop: Ctrl-C, or `SIGTERM` where
/// there is one. Never completes when no handler can be installed.
pub(crate) async fn stop_signal() {
    let interrupt = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    () = interrupt => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => interrupt.await,
        }
    }
    #[cfg(not(unix))]
    interrupt.await;
}

pub(crate) use imp::Listener;

#[cfg(unix)]
mod imp {
    use std::fs;
    use std::io;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::PathBuf;

    use tokio::net::UnixListener;

    use super::{Accepted, Connection, same_user};
    use crate::paths::Home;

    /// The daemon's socket, listening.
    pub(crate) struct Listener {
        listener: UnixListener,
        path: PathBuf,
        /// The owner of the socket file: the one user who may connect.
        owner: u32,
    }

    impl Listener {
        /// Listens on `daemon.sock`, mode 0600.
        ///
        /// Only the holder of the folder's lock calls this. A socket file
        /// that is there already was therefore left by a daemon that died,
        /// and is removed first.
        pub(crate) fn bind(home: &Home) -> io::Result<Self> {
            let path = home.daemon_socket();
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let listener = UnixListener::bind(&path)?;
            // Until this line the file has the mode the process's mask gave
            // it. Nobody else can reach it meanwhile: it lies in the handoff
            // folder, which is closed to other users.
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            let owner = fs::metadata(&path)?.uid();
            Ok(Self {
                listener,
                path,
                owner,
            })
        }

        /// Waits for the next connection. One from another user is closed
        /// and reported as [`Accepted::Refused`].
        ///
        /// Dropping a call that is still waiting loses no connection.
        pub(crate) async fn accept(&mut self) -> io::Result<Accepted> {
            let (stream, _) = self.listener.accept().await?;
            let peer = stream.peer_cred()?.uid();
            if !same_user(peer, self.owner) {
                return Ok(Accepted::Refused);
            }
            let (reader, writer) = stream.into_split();
            Ok(Accepted::Client(Connection {
                reader: Box::new(reader),
                writer: Box::new(writer),
            }))
        }

        /// Stops listening and removes the socket file. Call it while the
        /// folder's lock is still held: afterwards the next daemon may
        /// already have made a socket of its own.
        pub(crate) fn close(self) {
            drop(self.listener);
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::io;

    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    use super::{Accepted, Connection, pipe_name};
    use crate::paths::Home;

    /// The daemon's named pipe, listening.
    pub(crate) struct Listener {
        name: String,
        /// The instance the next client connects to. There is always one,
        /// so a client never finds the pipe missing.
        next: NamedPipeServer,
    }

    impl Listener {
        /// Creates the pipe. It must be the first of its name, and it takes
        /// no client from another machine.
        pub(crate) fn bind(home: &Home) -> io::Result<Self> {
            let name = pipe_name(home);
            let next = ServerOptions::new()
                .first_pipe_instance(true)
                .reject_remote_clients(true)
                .create(&name)?;
            Ok(Self { name, next })
        }

        /// Waits for the next connection.
        ///
        /// Dropping a call that is still waiting loses no connection.
        pub(crate) async fn accept(&mut self) -> io::Result<Accepted> {
            self.next.connect().await?;
            // The instance for the client after this one is made before
            // this one is handed on.
            let following = match ServerOptions::new()
                .reject_remote_clients(true)
                .create(&self.name)
            {
                Ok(following) => following,
                Err(error) => {
                    // This instance stays the one that listens.
                    let _ = self.next.disconnect();
                    return Err(error);
                }
            };
            let connected = std::mem::replace(&mut self.next, following);
            let (reader, writer) = tokio::io::split(connected);
            Ok(Accepted::Client(Connection {
                reader: Box::new(reader),
                writer: Box::new(writer),
            }))
        }

        /// Stops listening. The pipe is gone when its last instance closes.
        pub(crate) fn close(self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::home_in;

    #[test]
    fn only_the_owner_of_the_socket_is_the_same_user() {
        assert!(same_user(501, 501));
        assert!(same_user(0, 0));
        assert!(!same_user(502, 501));
        assert!(!same_user(0, 501));
        assert!(!same_user(501, 0));
    }

    /// Section 9, Daemon: the first 16 bytes, in hex, of BLAKE2b with a
    /// 32-byte output and no key, of the folder's path as UTF-8.
    #[test]
    fn the_pipe_name_is_made_from_the_folders_path_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let one = home_in(&dir.path().join("one"));
        let other = home_in(&dir.path().join("other"));

        let name = pipe_name(&one);
        let hash = name.strip_prefix(r"\\.\pipe\handoff-").unwrap();
        assert_eq!(hash.len(), 32, "16 bytes in hex: {name}");
        assert!(
            hash.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        let whole = sodium::generichash(one.root().to_str().unwrap().as_bytes());
        assert_eq!(whole.len(), 32);
        assert_eq!(hash, hex_encode(&whole[..16]));
        // The same folder gives the same name, another folder another one.
        assert_eq!(pipe_name(&one), name);
        assert_ne!(pipe_name(&other), name);
    }

    /// The daemon listens on the pipe its clients connect to: both sides
    /// make the name with this one function.
    #[test]
    fn the_daemon_and_its_clients_name_the_same_pipe() {
        // The folder `/home/a/.handoff`. On Windows a home directory is a
        // path that starts with a drive, and the folder is
        // `C:\home\a\.handoff`.
        //
        // Each name was worked out apart from this crate, with Python:
        // hashlib.blake2b(b"/home/a/.handoff", digest_size=32).hexdigest()[:32]
        // hashlib.blake2b(rb"C:\home\a\.handoff", digest_size=32).hexdigest()[:32]
        let (user_home, name) = if cfg!(windows) {
            (
                r"C:\home\a",
                r"\\.\pipe\handoff-0a9cbc1e611e12d5ccc82c28e5029f32",
            )
        } else {
            (
                "/home/a",
                r"\\.\pipe\handoff-534df5e225f55e32a896738e08e240d0",
            )
        };
        let home = crate::paths::testing::default_home_in(std::path::Path::new(user_home));
        assert_eq!(crate::client::pipe_name(&home), pipe_name(&home));
        assert_eq!(pipe_name(&home), name);
    }

    /// Section 9, Daemon: a folder whose `daemon.sock` would have a longer
    /// path than a socket can have cannot be used.
    #[cfg(unix)]
    #[test]
    fn a_socket_path_of_the_limit_fits_and_one_byte_more_does_not() {
        use crate::paths::HOME_VAR;

        let home_of = |root: String| {
            Home::resolve(move |name| (name == HOME_VAR).then(|| root.clone().into())).unwrap()
        };
        // The socket is "<folder>/daemon.sock".
        let longest = MAX_SOCKET_PATH_BYTES - "/daemon.sock".len();

        for fits in [1, 20, longest - 1, longest] {
            let home = home_of(format!("/{}", "a".repeat(fits - 1)));
            assert_eq!(check_socket_path(&home), Ok(()), "{fits} bytes");
        }
        for too_long in [longest + 1, longest + 2, 4096] {
            let home = home_of(format!("/{}", "a".repeat(too_long - 1)));
            let refused = check_socket_path(&home).unwrap_err();
            assert_eq!(refused.folder, home.root());
            assert_eq!(refused.length, too_long + "/daemon.sock".len());
            assert_eq!(refused.limit, MAX_SOCKET_PATH_BYTES);
        }
        // Bytes are counted, and not characters: these two folders have the
        // same number of characters.
        let plain = home_of(format!("/{}", "a".repeat(longest - 1)));
        let accented = home_of(format!("/{}", "\u{e9}".repeat(longest - 1)));
        assert_eq!(check_socket_path(&plain), Ok(()));
        assert!(check_socket_path(&accented).is_err());

        // What a person is told: the limit, and what to do about it.
        let home = home_of(format!("/{}", "a".repeat(longest)));
        let text = check_socket_path(&home).unwrap_err().to_string();
        assert!(
            text.contains(&format!(
                "would be {} bytes long, and this system allows a socket's path at most \
                 {MAX_SOCKET_PATH_BYTES} bytes",
                MAX_SOCKET_PATH_BYTES + 1
            )),
            "{text}"
        );
        assert!(text.contains("HANDOFF_HOME"), "{text}");
        assert!(text.contains("shorter"), "{text}");
        assert_eq!(text.lines().count(), 1, "{text}");
    }

    /// The limit is the system's own: a socket is made at a path of exactly
    /// that length, and the system refuses a path of one byte more.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_limit_on_the_path_of_a_socket_is_the_one_the_system_has() {
        let dir = tempfile::tempdir().unwrap();
        // The socket is "<dir>/<padding>/home/daemon.sock".
        let around = dir.path().as_os_str().len() + "/".len() + "/home/daemon.sock".len();
        assert!(
            around < MAX_SOCKET_PATH_BYTES,
            "the temporary folder {:?} has too long a path for this test",
            dir.path()
        );
        let padded = |extra: usize| {
            let padding = "p".repeat(MAX_SOCKET_PATH_BYTES - around + extra);
            home_in(&dir.path().join(padding))
        };

        let fits = padded(0);
        assert_eq!(
            fits.daemon_socket().as_os_str().len(),
            MAX_SOCKET_PATH_BYTES
        );
        fits.ensure().unwrap();
        assert_eq!(check_socket_path(&fits), Ok(()));
        let listener = Listener::bind(&fits).expect("the system takes a path of the limit");
        assert!(fits.daemon_socket().exists());
        listener.close();

        let too_long = padded(1);
        too_long.ensure().unwrap();
        assert!(check_socket_path(&too_long).is_err());
        // The check is not stricter than the system is.
        assert!(Listener::bind(&too_long).is_err());
        assert!(!too_long.daemon_socket().exists());
    }

    /// Section 9, Daemon: on macOS and Linux the file holds the daemon's
    /// process id while it runs. On Windows it holds none: there the lock
    /// keeps every handle but the one that holds it from writing to the
    /// file, so the note fails, and the daemon runs without it.
    #[test]
    fn the_process_id_is_one_line_in_daemon_lock_and_can_be_taken_out_again() {
        use crate::daemon::core::FolderLock;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let _lock = FolderLock::try_acquire(&home).unwrap().unwrap();

        if cfg!(windows) {
            assert!(note_process_id(&home).is_err(), "the note was written");
            // The lock is still held: the attempt did not give it up.
            assert!(FolderLock::try_acquire(&home).unwrap().is_none());
            return;
        }

        note_process_id(&home).unwrap();
        assert_eq!(
            std::fs::read_to_string(home.daemon_lock()).unwrap(),
            format!("{}\n", std::process::id())
        );
        // The lock is still held: writing the note did not give it up.
        assert!(FolderLock::try_acquire(&home).unwrap().is_none());

        clear_process_id(&home).unwrap();
        assert_eq!(std::fs::read(home.daemon_lock()).unwrap(), b"");
        assert!(FolderLock::try_acquire(&home).unwrap().is_none());
    }

    #[test]
    fn a_note_replaces_what_an_earlier_daemon_left_in_daemon_lock() {
        use crate::daemon::core::FolderLock;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        std::fs::write(home.daemon_lock(), b"4294967295\nand more\n").unwrap();
        let _lock = FolderLock::try_acquire(&home).unwrap().unwrap();

        // On Windows no note is written: see the test above.
        if cfg!(windows) {
            assert!(note_process_id(&home).is_err(), "the note was written");
            assert!(FolderLock::try_acquire(&home).unwrap().is_none());
            return;
        }

        note_process_id(&home).unwrap();
        assert_eq!(
            std::fs::read_to_string(home.daemon_lock()).unwrap(),
            format!("{}\n", std::process::id())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_socket_has_mode_0600_and_replaces_a_stale_file() {
        use crate::paths::testing::mode_of;
        use std::os::unix::fs::FileTypeExt;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        // What a daemon that was killed leaves behind.
        std::fs::write(home.daemon_socket(), b"stale").unwrap();

        let listener = Listener::bind(&home).unwrap();
        let metadata = std::fs::symlink_metadata(home.daemon_socket()).unwrap();
        assert!(metadata.file_type().is_socket());
        assert_eq!(mode_of(&home.daemon_socket()), 0o600);

        listener.close();
        assert!(!home.daemon_socket().exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_connection_of_the_same_user_is_accepted() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        let mut listener = Listener::bind(&home).unwrap();

        let mut client = tokio::net::UnixStream::connect(home.daemon_socket())
            .await
            .unwrap();
        let Accepted::Client(mut connection) = listener.accept().await.unwrap() else {
            panic!("a connection of this user was refused");
        };
        client.write_all(b"ping\n").await.unwrap();
        let mut read = [0u8; 5];
        connection.reader.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"ping\n");
        connection.writer.write_all(b"pong\n").await.unwrap();
        client.read_exact(&mut read).await.unwrap();
        assert_eq!(&read, b"pong\n");
    }
}
