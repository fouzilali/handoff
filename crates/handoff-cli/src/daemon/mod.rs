//! The daemon (section 9): the one background process per handoff folder
//! that owns the device keys, the ratchet state, the local message store and
//! the single WebSocket to the hub.
//!
//! [`run`] is the whole process: `handoff daemon` calls it and exits when
//! it returns. [`serve`] is the same daemon over a folder that is already
//! open, until it exits by itself or is asked to stop.
//!
//! # What a daemon does when it starts
//!
//! 1. It opens the folder ([`Core::open`]), which takes the folder's lock
//!    on `daemon.lock` before anything else of the folder is opened. A
//!    folder without `config.json` is not signed in: nothing is created and
//!    the error says how to sign in. A folder whose lock is held has its
//!    daemon already: this one exits at once, and touches neither the
//!    socket nor the log of the other. A folder whose path is so long that
//!    `daemon.sock` in it could not be a socket is refused before that, with
//!    the limit and what to do (`platform::check_socket_path`). A folder
//!    that cannot be opened for any other reason gets the reason code in its
//!    `daemon.log`, when this process can take the folder's lock to write
//!    it: a command that waited for the daemon in vain points there.
//! 2. It opens `daemon.log`, writes its process id into `daemon.lock`, and
//!    deletes what a daemon that was killed left behind: the temporary
//!    files of an interrupted write, the folder a message was being
//!    accepted into, and the folder of a message that was never stored.
//! 3. It removes a socket file that is there, which only a daemon that died
//!    can have left, and listens (`ipc`).
//! 4. It starts its tasks: the stream to the hub (`sync`), the outbox
//!    (`outbox`) and the sweep of expired messages.
//!
//! # When it exits
//!
//! By itself, once no client has been connected for 10 minutes and the
//! outbox is empty (section 9, Daemon), and when it is asked to: `SIGTERM`
//! or Ctrl-C for [`run`], the `stop` future for [`serve`]. Either way it
//! stops listening, removes its socket, lets the operation under way
//! finish, closes the stream and the store, and gives the lock back.
//!
//! All state is in `store.db` and the folder. A daemon that is killed
//! leaves a socket file and nothing else that the next one has to know
//! about.
//!
//! # Work that is not dropped half way
//!
//! Composing, sending, receiving, accepting and releasing a message run in
//! tasks of their own (`operations`), and the outbox in its own. A client
//! that hangs up, or a stream that is lost, does not stop such work, and
//! nothing sets it a time limit. Only the daemon's exit ends it: the work
//! under way gets 5 seconds, and what is left is dropped as a kill would
//! drop it, which the store and the folder are made to take.
//!
//! When a daemon is asked to stop while sessions are connected, it does not
//! give back what they hold. Their MCP servers start the next daemon and
//! say `hello` again, and a session that does not come back loses its
//! claim when its lease runs out (section 7, Lease).

pub mod accept;
pub mod clean;
pub mod contacts;
pub mod core;
pub mod ipc;
pub mod lists;
mod log;
pub mod named;
pub mod notices;
mod operations;
mod outbox;
pub mod platform;
pub mod prekeys;
pub mod protocol;
pub mod receive;
pub mod send;
pub mod sessions;
pub mod sync;
mod targets;
mod threads;
mod views;

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use handoff_core::ids::MessageId;
use handoff_core::time::Timestamp;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::daemon::core::{Core, CoreError, FolderLock};
use crate::daemon::log::DaemonLog;
use crate::daemon::notices::Notices;
use crate::daemon::operations::Operations;
use crate::daemon::platform::{Accepted, Listener};
use crate::daemon::sessions::Sessions;
use crate::daemon::sync::Link;
use crate::hub::unix_now;
use crate::paths::Home;
use crate::storage_key::StorageKeyError;
use crate::store::StoreError;

/// The timings of a daemon that a test has to shorten, and nothing else.
/// [`Options::default`] gives the values of the specification, and the
/// binary always uses those: no environment variable and no flag changes
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// How long after its last client disconnected the daemon exits
    /// (section 9, Daemon: 10 minutes).
    pub idle: Duration,
    /// How often the stream sends its `ping`, the heartbeat of every
    /// session (section 8, Live events: 60 seconds).
    pub ping_interval: Duration,
    /// The first wait before the stream is opened again after it was lost
    /// (section 8, Delivery guarantees: 1 second). Each further wait is
    /// twice as long, and each has jitter.
    pub backoff_min: Duration,
    /// The longest wait before the stream is opened again (5 minutes).
    pub backoff_max: Duration,
    /// How long `send` waits for the hub to accept a message before it
    /// answers `queued` (section 10, Tools: 10 seconds).
    pub send_wait: Duration,
    /// How often the daemon looks for messages that have expired (section
    /// 7, "Expiry is exact"). The hub looks every 15 seconds too.
    pub sweep_interval: Duration,
    /// The least time between two checks of the pre-keys on the hub that
    /// are made because messages were received (section 6, "Keeping
    /// pre-keys stocked": 1 minute).
    pub prekey_check_interval: Duration,
    /// How old this device's set of pre-keys on the hub gets before a fresh
    /// one takes its place, whatever counts the hub reports (section 6,
    /// "Replacing pre-keys by time": 7 days).
    pub prekey_max_age: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(10 * 60),
            ping_interval: Duration::from_secs(60),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(5 * 60),
            send_wait: Duration::from_secs(10),
            sweep_interval: Duration::from_secs(15),
            prekey_check_interval: Duration::from_secs(60),
            prekey_max_age: prekeys::MAX_AGE,
        }
    }
}

/// Why a daemon did not run, or stopped.
#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    /// The folder has no `config.json`. Nothing was created. Section 9:
    /// sign-in happens only in a terminal.
    #[error("this device is not set up. Run `npx @handoffmd/cli init` in a terminal")]
    NotSignedIn,
    /// Someone holds the lock of the folder: its daemon is running already,
    /// or a setup is under way. Nothing of the folder was touched.
    #[error("a daemon is already running for this handoff folder")]
    AlreadyRunning,
    /// The folder could not be opened.
    #[error(transparent)]
    Folder(CoreError),
    /// `daemon.log` could not be opened.
    #[error("the daemon's log could not be opened: {0}")]
    Log(#[source] io::Error),
    /// The folder's path is so long that `daemon.sock` in it could not be a
    /// socket (section 9, Daemon). Nothing of the folder was touched. The
    /// text names the limit and says to choose a shorter `HANDOFF_HOME`.
    #[error(transparent)]
    SocketPath(#[from] platform::SocketPathTooLong),
    /// The daemon could not listen for its clients.
    #[error("the daemon could not listen on its socket: {0}")]
    Listen(#[source] io::Error),
    /// A part of the daemon stopped that never should. The daemon exited
    /// in good order, and the next command starts a new one.
    #[error("a part of the daemon stopped unexpectedly: {part}")]
    Stopped {
        /// Which part.
        part: &'static str,
    },
}

/// Runs the daemon for this folder until it exits by itself. `handoff
/// daemon` calls this.
///
/// It exits with `Ok` when it was idle for [`Options::idle`], and when the
/// process is asked to stop with `SIGTERM` or Ctrl-C.
pub async fn run(home: Home, options: Options) -> Result<(), DaemonError> {
    // Section 9: a folder whose socket would have too long a path cannot be
    // used. This comes first, so that nothing of such a folder is opened.
    platform::check_socket_path(&home)?;
    let core = match Core::open(&home).await {
        Ok(core) => core,
        Err(CoreError::NotSignedIn) => return Err(DaemonError::NotSignedIn),
        Err(CoreError::FolderInUse) => return Err(DaemonError::AlreadyRunning),
        Err(error) => {
            log_start_failure(&home, start_failure_code(&error));
            return Err(DaemonError::Folder(error));
        }
    };
    serve(core, options, platform::stop_signal()).await
}

/// What the log says of a daemon that could not start. A command that
/// started the daemon looks for these words, so that it need not wait for a
/// daemon that has already said it will not come up.
pub(crate) const COULD_NOT_START: &str = "the daemon could not start";

/// Writes to `daemon.log` that this daemon could not start, with the reason
/// code (section 9, Daemon), so that a command that waited for it in vain
/// can point there.
///
/// The log is the log of the one daemon of the folder, and that is whoever
/// holds the folder's lock. So the lock is taken for the moment the line is
/// written. When someone else holds it, a daemon runs for the folder or a
/// setup is under way, and nothing is written: the line would land in the
/// log of the other. Nothing is written either into a folder that is not
/// there or that other users can get into, which the lock refuses.
fn log_start_failure(home: &Home, code: &'static str) {
    if !home.root().is_dir() {
        return;
    }
    let Ok(Some(_lock)) = FolderLock::try_acquire(home) else {
        return;
    };
    let Ok(log) = DaemonLog::open(home) else {
        return;
    };
    log.within(|| tracing::error!(reason = code, "{COULD_NOT_START}"));
}

/// The reason code of a folder that could not be opened, for the log. It is
/// never the text of the error: that names files, and the log holds reason
/// codes only (section 9, Daemon).
fn start_failure_code(error: &CoreError) -> &'static str {
    match error {
        CoreError::NotSignedIn => "not_signed_in",
        CoreError::FolderInUse => "folder_in_use",
        CoreError::HubUrl { .. } => "hub_url_not_accepted",
        CoreError::Incomplete { .. } => "folder_incomplete",
        CoreError::Folder(_) => "folder_unusable",
        CoreError::Lock(_) => "lock_failed",
        CoreError::Config(_) => "config_unusable",
        CoreError::StorageKey(StorageKeyError::NotPrivate { .. }) => "device_key_open_to_others",
        CoreError::StorageKey(_) => "storage_key_unusable",
        CoreError::Store(StoreError::NotPrivate { .. }) => "store_open_to_others",
        CoreError::Store(StoreError::WrongStorageKey) => "store_wrong_storage_key",
        CoreError::Store(StoreError::NewerSchema { .. }) => "store_newer_schema",
        CoreError::Store(_) => "store_failed",
        CoreError::Hub(_) => "hub_client_failed",
    }
}

/// Runs the daemon over a folder that is open, until it exits by itself or
/// `stop` completes.
///
/// The folder's lock is the one `core` holds. When this returns, the
/// daemon's socket is gone and `core` is closed, so the lock is free.
///
/// Dropping the returned future half way ends the daemon the way a killed
/// process ends: every task stops where it stands, and the socket file
/// stays behind for the next daemon to remove.
pub async fn serve(
    core: Core,
    options: Options,
    stop: impl Future<Output = ()> + Send,
) -> Result<(), DaemonError> {
    if let Err(too_long) = platform::check_socket_path(core.home()) {
        core.close().await;
        return Err(DaemonError::SocketPath(too_long));
    }
    let log = match DaemonLog::open(core.home()) {
        Ok(log) => log,
        Err(error) => {
            core.close().await;
            return Err(DaemonError::Log(error));
        }
    };
    let outcome = log
        .scope(serve_in_scope(core.clone(), options, stop, log.clone()))
        .await;
    // The socket is gone by now. The note goes too, and only then is the
    // lock given back.
    let _ = platform::clear_process_id(core.home());
    core.close().await;
    outcome
}

/// Push event broadcast inside the daemon when a message arrives or its state
/// changes, waking [`crate::daemon::protocol::Call::Wait`] callers without
/// polling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DaemonEvent {
    /// The message whose arrival or state changed.
    pub(crate) id: MessageId,
    /// Its raw thread id (`thread`).
    pub(crate) thread: MessageId,
}

/// What every part of a running daemon shares.
pub(crate) struct Shared {
    /// The folder, its store, the device's keys and the client of the hub.
    pub(crate) core: Core,
    /// The daemon's timings.
    pub(crate) options: Options,
    /// The sessions that are connected now.
    pub(crate) sessions: Sessions,
    /// Keeps `state/notices/` equal to the store.
    pub(crate) notices: Notices,
    /// How the stream to the hub stands.
    pub(crate) link: Link,
    /// Wakes the outbox.
    pub(crate) outbox: outbox::Outbox,
    /// What is remembered between two checks of the pre-keys on the hub.
    pub(crate) prekeys: prekeys::Stock,
    /// Held by whoever changes the contacts, for the whole of the change,
    /// its requests to the hub included. Without it, a listing of the pins
    /// that was fetched before a contact was added would remove that
    /// contact again.
    pub(crate) contacts: tokio::sync::Mutex<()>,
    /// Held while `invites.json` is read, changed and written.
    pub(crate) invites: tokio::sync::Mutex<()>,
    /// Held by a client's request that changes who holds a message on this
    /// device, or that depends on it: accepting, releasing, and a reply
    /// whose status only the holder may set. So what such a request has
    /// checked about the holder is still true when it acts (section 7).
    pub(crate) claims: tokio::sync::Mutex<()>,
    /// Starts the work that must not be dropped half way.
    pub(crate) operations: Operations,
    /// What connections tell the task that owns the stream.
    to_sync: mpsc::UnboundedSender<sync::Command>,
    /// Broadcast channel for event-driven `Call::Wait` subscribers.
    events: broadcast::Sender<DaemonEvent>,
}

impl Shared {
    /// Tells the task that owns the stream something. It is not an error
    /// when that task is gone: the daemon is then on its way out.
    pub(crate) fn tell_sync(&self, command: sync::Command) {
        let _ = self.to_sync.send(command);
    }

    /// Subscribes to arrival/state-change events for event-driven `Call::Wait`.
    pub(crate) fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.events.subscribe()
    }

    /// Notifies any active `Call::Wait` waiters of an arrival or state change.
    pub(crate) fn notify_event(&self, id: &MessageId, thread: &MessageId) {
        let _ = self.events.send(DaemonEvent {
            id: id.clone(),
            thread: thread.clone(),
        });
    }

    /// The current time, to the second.
    pub(crate) fn now(&self) -> Timestamp {
        now()
    }

    /// Brings what follows from the store's messages up to date, after a
    /// change to one: the files in `state/notices/`, and which messages the
    /// sessions count as told of. A message that waits no more is one a
    /// session is told of again when it returns to `waiting` (section 7,
    /// Lease and Release).
    pub(crate) async fn refresh_notices(&self) {
        if let Some(waiting) = self.notices.refresh(&self.core).await {
            self.sessions.only_these_wait(&waiting.ids);
            self.sessions
                .these_are_approved_where_sent(waiting.approved_where_sent);
        }
    }
}

/// The current time, to the second.
pub(crate) fn now() -> Timestamp {
    let seconds = unix_now().clamp(0, Timestamp::MAX_UNIX);
    Timestamp::from_unix(seconds).expect("the time was brought into the range of a timestamp")
}

/// How long the daemon waits for an operation under way before it stops.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How often an idle daemon whose outbox still holds a message looks again.
const IDLE_RECHECK: Duration = Duration::from_secs(1);
/// The pause after a connection could not be accepted.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

/// Why the daemon leaves its loop.
enum Exit {
    /// It was asked to stop.
    Asked,
    /// No client for the idle time, and nothing left to send.
    Idle,
    /// One of its tasks ended.
    Failed(&'static str),
}

/// The daemon itself, with its log in scope.
async fn serve_in_scope(
    core: Core,
    options: Options,
    stop: impl Future<Output = ()> + Send,
    log: DaemonLog,
) -> Result<(), DaemonError> {
    tracing::info!(reason = "started", "the daemon started");
    if platform::note_process_id(core.home()).is_err() {
        tracing::warn!(
            reason = "pid_not_written",
            "the process id is not in daemon.lock"
        );
    }
    let removed = remove_temporary_files(core.home());
    if removed > 0 {
        tracing::info!(
            reason = "temporary_files_removed",
            count = removed,
            "files of an interrupted write were removed"
        );
    }
    // Before anyone is served: nothing is being accepted or composed now.
    match remove_unfinished_folders(&core).await {
        Ok(0) => {}
        Ok(removed) => tracing::info!(
            reason = "unfinished_folders_removed",
            count = removed,
            "folders of an interrupted operation were removed"
        ),
        Err(_) => tracing::warn!(
            reason = "store_failed",
            "folders of an interrupted operation were not looked for"
        ),
    }

    let mut listener = match Listener::bind(core.home()) {
        Ok(listener) => listener,
        Err(error) => {
            // Section 9: a daemon that cannot start says so in its log.
            tracing::error!(reason = "listen_failed", "{COULD_NOT_START}");
            return Err(DaemonError::Listen(error));
        }
    };
    let (to_sync, from_connections) = mpsc::unbounded_channel();
    let (events, _) = broadcast::channel(256);
    let (operations, mut running) = Operations::new();
    let shared = Arc::new(Shared {
        link: Link::new(&core).await,
        core,
        options,
        sessions: Sessions::default(),
        notices: Notices::default(),
        outbox: outbox::Outbox::default(),
        prekeys: prekeys::Stock::default(),
        contacts: tokio::sync::Mutex::default(),
        invites: tokio::sync::Mutex::default(),
        claims: tokio::sync::Mutex::default(),
        operations,
        to_sync,
        events,
    });

    // What the store says is in `state/` before anyone is served.
    sync::sweep(&shared).await;

    let mut background: JoinSet<&'static str> = JoinSet::new();
    background.spawn(log.scope(named(
        "the stream to the hub",
        sync::run(shared.clone(), from_connections),
    )));
    background.spawn(log.scope(named("the outbox", outbox::run(shared.clone()))));
    background.spawn(log.scope(named(
        "the sweep of expired messages",
        sync::sweep_forever(shared.clone()),
    )));
    let mut connections: JoinSet<()> = JoinSet::new();
    let mut idle_at = Instant::now() + options.idle;

    tokio::pin!(stop);
    let exit = loop {
        tokio::select! {
            // In this order: a client that is at the door comes before the
            // idle time, so the daemon never exits past a client.
            biased;
            () = &mut stop => break Exit::Asked,
            accepted = listener.accept() => {
                if !welcome(&mut connections, &log, &shared, accepted) {
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                }
            }
            Some(_) = connections.join_next() => {
                // The idle time runs from the moment the last client left.
                idle_at = Instant::now() + options.idle;
            }
            Some(ended) = background.join_next() => {
                break Exit::Failed(ended.unwrap_or("a task of the daemon"));
            }
            // Work that was handed in is started, in a task this loop owns.
            () = running.turn() => {}
            () = tokio::time::sleep_until(idle_at),
                if connections.is_empty() && running.is_idle() =>
            {
                // Section 9: the daemon stays for as long as its outbox
                // holds a message it is still trying to send. A device that
                // was removed from its account tries nothing any more.
                if !shared.link.is_revoked() && !outbox::is_empty(&shared.core).await {
                    idle_at = Instant::now() + options.idle.min(IDLE_RECHECK);
                    continue;
                }
                // A client that came while the outbox was looked at.
                match listener.accept().now_or_never() {
                    Some(accepted) => {
                        welcome(&mut connections, &log, &shared, accepted);
                    }
                    None => break Exit::Idle,
                }
            }
        }
    };

    // Nobody connects from here on, and the socket goes while the lock is
    // still held.
    listener.close();
    // An operation under way gets a moment to finish: every engine holds
    // the processing lock for as long as it works. While the lock is held
    // here, none begins. What is left after that is dropped where it
    // stands, as when the process is killed.
    let finished = tokio::time::timeout(STOP_GRACE, shared.core.exclusive()).await;
    connections.shutdown().await;
    running.stop().await;
    background.shutdown().await;
    drop(finished);

    match exit {
        Exit::Asked => {
            tracing::info!(reason = "asked_to_stop", "the daemon stopped");
            Ok(())
        }
        Exit::Idle => {
            tracing::info!(reason = "idle", "the daemon stopped");
            Ok(())
        }
        Exit::Failed(part) => {
            tracing::error!(reason = "task_ended", "the daemon stopped");
            Err(DaemonError::Stopped { part })
        }
    }
}

/// Takes in what the listener gave: a client gets a task of its own.
/// Returns false when no connection could be accepted at all.
fn welcome(
    connections: &mut JoinSet<()>,
    log: &DaemonLog,
    shared: &Arc<Shared>,
    accepted: io::Result<Accepted>,
) -> bool {
    match accepted {
        Ok(Accepted::Client(connection)) => {
            connections.spawn(log.scope(ipc::serve_connection(shared.clone(), connection)));
            true
        }
        Ok(Accepted::Refused) => {
            tracing::warn!(
                reason = "other_user",
                "a connection of another user was refused"
            );
            true
        }
        Err(_) => {
            tracing::warn!(
                reason = "accept_failed",
                "a connection could not be accepted"
            );
            false
        }
    }
}

/// A task that reports its name when it ends.
async fn named(name: &'static str, task: impl Future<Output = ()>) -> &'static str {
    task.await;
    name
}

/// Deletes the temporary files that a daemon which was killed in the middle
/// of a write left behind, and returns how many there were.
///
/// A temporary file is named `.tmp-` and 32 hex characters, and lies in the
/// folder of the file that was being written (`paths`): the handoff folder
/// itself, `state/` and `state/notices/`, and the folder of each message
/// and of its files under `inbox/` and `outbox/`. Only the holder of the
/// folder's lock writes there, so nothing that is being written now is
/// deleted. A link or a folder of such a name is left alone.
fn remove_temporary_files(home: &Home) -> usize {
    let mut folders: Vec<PathBuf> = vec![
        home.root().to_path_buf(),
        home.state_dir(),
        notices::notices_dir(home),
    ];
    for messages in [home.inbox_dir(), home.outbox_dir()] {
        let Ok(entries) = fs::read_dir(&messages) else {
            continue;
        };
        for entry in entries.flatten() {
            // The folder of one message. A link is not followed.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(entry.path().join("files"));
                folders.push(entry.path());
            }
        }
    }

    let mut removed = 0;
    for folder in folders {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_temporary_name(&entry.file_name())
                && entry.file_type().is_ok_and(|kind| kind.is_file())
                && fs::remove_file(entry.path()).is_ok()
            {
                removed += 1;
            }
        }
    }
    removed
}

/// Removes the folders that a daemon which was killed in the middle of an
/// operation left behind, and returns how many there were.
///
/// - `inbox/.tmp-` and 32 hex characters: the folder a message is put
///   together in while it is accepted, before it gets its place (`accept`).
/// - `outbox/<id>` for an id the store has no message for. The folder of a
///   message is written before the message is stored: when it is composed
///   (`send`), and when a message that another device of the account sent
///   is received (`receive`).
///
/// Only the holder of the folder's lock writes there, and this runs before
/// the daemon serves anyone, so nothing that is being written now is
/// removed. A link is left alone, and so is everything of another name.
async fn remove_unfinished_folders(core: &Core) -> Result<usize, StoreError> {
    let home = core.home();
    let mut removed = 0;
    for folder in folders_in(&home.inbox_dir()) {
        if folder.file_name().is_some_and(is_temporary_name) && fs::remove_dir_all(&folder).is_ok()
        {
            removed += 1;
        }
    }
    let of_messages: Vec<(MessageId, PathBuf)> = folders_in(&home.outbox_dir())
        .into_iter()
        .filter_map(|folder| {
            let id = MessageId::parse(folder.file_name()?.to_str()?).ok()?;
            Some((id, folder))
        })
        .collect();
    if !of_messages.is_empty() {
        let mut tx = core.store().begin().await?;
        for (id, folder) in of_messages {
            if tx.message(&id).await?.is_none() && fs::remove_dir_all(&folder).is_ok() {
                removed += 1;
            }
        }
    }
    Ok(removed)
}

/// The folders that lie directly in `folder`. A link to a folder is not one
/// of them, and a folder that is not there holds none.
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// True for the name `paths` gives a temporary file: `.tmp-` and 32 hex
/// characters.
fn is_temporary_name(name: &OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix(".tmp-"))
        .is_some_and(|rest| {
            rest.len() == 32
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::{home_in, names_in};
    use handoff_core::ids::MessageId;

    const TEMPORARY: &str = ".tmp-0123456789abcdef0123456789abcdef";

    #[test]
    fn the_defaults_are_the_timings_of_the_specification() {
        let options = Options::default();
        assert_eq!(options.idle, Duration::from_secs(600));
        assert_eq!(options.ping_interval, Duration::from_secs(60));
        assert_eq!(options.backoff_min, Duration::from_secs(1));
        assert_eq!(options.backoff_max, Duration::from_secs(300));
        assert_eq!(options.send_wait, Duration::from_secs(10));
        assert_eq!(options.prekey_check_interval, Duration::from_secs(60));
        assert_eq!(
            options.prekey_max_age,
            Duration::from_secs(7 * 24 * 60 * 60)
        );
    }

    #[test]
    fn a_temporary_name_is_the_one_a_private_write_makes_and_no_other() {
        assert!(is_temporary_name(OsStr::new(TEMPORARY)));
        for other in [
            ".tmp-",
            ".tmp-0123456789abcdef0123456789abcde",
            ".tmp-0123456789abcdef0123456789abcdef0",
            ".tmp-0123456789ABCDEF0123456789ABCDEF",
            ".tmp-0123456789abcdef0123456789abcdeg",
            "tmp-0123456789abcdef0123456789abcdef",
            ".tmp-notes-of-mine",
            "config.json",
            "",
        ] {
            assert!(!is_temporary_name(OsStr::new(other)), "{other:?}");
        }
    }

    #[test]
    fn temporary_files_are_removed_from_every_folder_the_daemon_writes_and_nothing_else_is() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let folders = [
            home.root().to_path_buf(),
            home.state_dir(),
            notices::notices_dir(&home),
            home.inbox_message_dir(&id),
            home.inbox_files_dir(&id),
            home.outbox_message_dir(&id),
            home.outbox_files_dir(&id),
        ];
        for folder in &folders {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join(TEMPORARY), b"half a file").unwrap();
            fs::write(folder.join("kept.txt"), b"kept").unwrap();
            fs::write(folder.join(".tmp-not-ours"), b"kept").unwrap();
        }
        // Not a folder the daemon writes to.
        fs::write(home.bin_dir().join(TEMPORARY), b"kept").unwrap();
        // A folder of that name is not a file of an interrupted write. It is
        // `remove_unfinished_folders` that removes it.
        fs::create_dir(home.inbox_dir().join(TEMPORARY)).unwrap();

        assert_eq!(remove_temporary_files(&home), folders.len());

        for folder in &folders {
            let names = names_in(folder);
            assert!(!names.contains(&TEMPORARY.to_owned()), "{folder:?}");
            assert!(names.contains(&"kept.txt".to_owned()), "{folder:?}");
            assert!(names.contains(&".tmp-not-ours".to_owned()), "{folder:?}");
        }
        assert!(home.bin_dir().join(TEMPORARY).is_file());
        assert!(home.inbox_dir().join(TEMPORARY).is_dir());
        assert_eq!(remove_temporary_files(&home), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_with_a_temporary_name_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, b"someone else's file").unwrap();
        std::os::unix::fs::symlink(&outside, home.root().join(TEMPORARY)).unwrap();

        assert_eq!(remove_temporary_files(&home), 0);
        assert_eq!(fs::read(&outside).unwrap(), b"someone else's file");
    }

    #[test]
    fn the_folders_in_a_folder_are_its_folders_and_no_file_and_no_link() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("inbox");
        assert!(folders_in(&folder).is_empty(), "it is not there");
        fs::create_dir_all(folder.join("one")).unwrap();
        fs::create_dir_all(folder.join(TEMPORARY).join("files")).unwrap();
        fs::write(folder.join("a-file"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.join("one"), folder.join("a-link")).unwrap();

        let mut found = folders_in(&folder);
        found.sort();
        assert_eq!(found, [folder.join(TEMPORARY), folder.join("one")]);
    }

    #[test]
    fn a_folder_that_is_not_there_holds_no_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        assert_eq!(remove_temporary_files(&home), 0);
        assert!(!home.root().exists(), "looking creates nothing");
    }
}
