//! The daemon's log (section 9, Daemon): `daemon.log`, mode 0600.
//!
//! The log records connections, retries and reason codes. It never holds a
//! key, a body, a subject or a file name (section 11, requirement 1). Two
//! things see to that:
//!
//! - The daemon's own modules log through `tracing`, with a fixed sentence
//!   and a reason code, and never with a value a sender or the hub wrote.
//!   [`hub_code`] and [`list_code`] turn an error into its reason code.
//! - Nothing else reaches the file. Only events from this crate's own
//!   modules are accepted: the HTTP and WebSocket libraries log requests and
//!   frames at their debug levels, and a frame holds a signature. The `log`
//!   crate is not forwarded here at all.
//!
//! The log belongs to one daemon, not to the process. [`DaemonLog::scope`]
//! wraps a future so that what it logs goes to this daemon's file. Every
//! task of the daemon is wrapped that way. Nothing here sets a global
//! subscriber, so two daemons in one process, as in a test, each write
//! their own file.
//!
//! The file does not grow without bound. When it has passed 1 MiB, it is
//! renamed to `daemon.log.1`, replacing an earlier file of that name, and a
//! new `daemon.log` is started. So the folder holds at most two log files
//! and about 2 MiB of log.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tracing::instrument::{WithDispatch, WithSubscriber};
use tracing::{Dispatch, Level, Metadata};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::layer::SubscriberExt;

use crate::daemon::lists::{self, ListError};
use crate::hub::HubError;
use crate::paths::Home;

/// The size after which a new log file is started.
const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// What the name of every module of this crate starts with.
const OWN_CRATE: &str = "handoff_cli";

/// The log of one running daemon.
#[derive(Clone, Debug)]
pub(crate) struct DaemonLog {
    dispatch: Dispatch,
}

impl DaemonLog {
    /// Opens `daemon.log` in the folder for appending, creating it with mode
    /// 0600 when it is missing. An existing file that other users can read
    /// is closed to them first.
    pub(crate) fn open(home: &Home) -> io::Result<Self> {
        let path = home.daemon_log();
        let file = LogFile::open(&path, old_path(&path))?;
        let writer = LogWriter(Arc::new(Mutex::new(file)));
        let layer = tracing_subscriber::fmt::layer()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_filter(filter_fn(is_own_event));
        let subscriber = tracing_subscriber::registry().with(layer);
        Ok(Self {
            dispatch: Dispatch::new(subscriber),
        })
    }

    /// Wraps a future so that everything it logs goes to this log. A task
    /// that is spawned does not inherit this: wrap each one.
    pub(crate) fn scope<F: Future>(&self, future: F) -> WithDispatch<F> {
        future.with_subscriber(self.dispatch.clone())
    }

    /// Runs `work` with this log as the one in use, for code that is not a
    /// future.
    pub(crate) fn within<T>(&self, work: impl FnOnce() -> T) -> T {
        tracing::dispatcher::with_default(&self.dispatch, work)
    }
}

/// `daemon.log.1`: where the log goes when a new one is started.
fn old_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// True for an event of this crate's own modules, at level `INFO` or above.
///
/// Both the target and the module the event was written in must be this
/// crate's: a library cannot get into the log by naming a target of ours.
fn is_own_event(metadata: &Metadata<'_>) -> bool {
    metadata.is_event()
        && *metadata.level() <= Level::INFO
        && is_own_name(metadata.target())
        && metadata.module_path().is_some_and(is_own_name)
}

/// True for the name of this crate or of one of its modules.
fn is_own_name(name: &str) -> bool {
    name.strip_prefix(OWN_CRATE)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

/// The open log file, and how much it holds.
struct LogFile {
    path: PathBuf,
    old: PathBuf,
    file: File,
    written: u64,
}

impl LogFile {
    fn open(path: &Path, old: PathBuf) -> io::Result<Self> {
        let file = open_private_for_append(path)?;
        let written = file.metadata()?.len();
        Ok(Self {
            path: path.to_path_buf(),
            old,
            file,
            written,
        })
    }

    /// Appends one event. A file that has passed its limit is put aside
    /// first, so a line is never cut in two.
    fn append(&mut self, line: &[u8]) -> io::Result<()> {
        if self.written >= MAX_LOG_BYTES {
            self.start_a_new_file()?;
        }
        self.file.write_all(line)?;
        self.written += line.len() as u64;
        Ok(())
    }

    fn start_a_new_file(&mut self) -> io::Result<()> {
        fs::rename(&self.path, &self.old)?;
        self.file = open_private_for_append(&self.path)?;
        self.written = 0;
        Ok(())
    }
}

/// Opens a log file for appending, with mode 0600 from the moment it exists.
fn open_private_for_append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // A file that was there already keeps the mode it had. The log is
        // the daemon's own, so it is closed to other users here.
        let metadata = file.metadata()?;
        if metadata.permissions().mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

/// What the formatter writes an event to. Each event arrives as one write.
#[derive(Clone)]
struct LogWriter(Arc<Mutex<LogFile>>);

impl Write for LogWriter {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .append(line)?;
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The reason code of a failed call to the hub: the hub's own error code
/// when it answered with one, and a word for the kind of failure otherwise.
/// Never the path, the hub's message or anything else of the answer.
pub(crate) fn hub_code(error: &HubError) -> &str {
    match error {
        HubError::Unreachable { .. } => "hub_unreachable",
        // A short word of `a-z`, `0-9` and `_`: the client of the hub
        // accepts no other code.
        HubError::Api { code, .. } => code,
        HubError::Unexpected { .. } => "unexpected_answer",
        HubError::NotSent { .. } => "not_sent",
    }
}

/// The reason code of a device list that could not be had.
pub(crate) fn list_code(error: &ListError) -> &str {
    match error {
        ListError::NotAContact => "not_a_contact",
        ListError::BadSignature => "list_bad_signature",
        ListError::WrongAccount => "list_wrong_account",
        ListError::RolledBack { .. } => "list_rolled_back",
        ListError::VersionReused { .. } => lists::VERSION_REUSED,
        ListError::NotLinked { .. } => lists::NOT_LINKED,
        ListError::Malformed => "list_malformed",
        ListError::Hub(error) => hub_code(error),
        ListError::Store(_) => "store_failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::home_in;

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn open_in(dir: &Path) -> (Home, DaemonLog) {
        let home = home_in(dir);
        home.ensure().unwrap();
        let log = DaemonLog::open(&home).unwrap();
        (home, log)
    }

    #[test]
    fn an_event_of_this_crate_is_written_as_one_line_with_its_reason_code() {
        let dir = tempfile::tempdir().unwrap();
        let (home, log) = open_in(dir.path());

        log.within(|| {
            tracing::info!(reason = "stream_connected", "the stream to the hub is open");
            tracing::warn!(reason = "hub_unreachable", wait_ms = 1500, "trying again");
        });

        let text = read(&home.daemon_log());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].contains(" INFO "), "{text}");
        assert!(lines[0].contains("handoff_cli::daemon::log"), "{text}");
        assert!(lines[0].contains("the stream to the hub is open"), "{text}");
        assert!(lines[0].contains("reason=\"stream_connected\""), "{text}");
        assert!(lines[1].contains(" WARN "), "{text}");
        assert!(lines[1].contains("wait_ms=1500"), "{text}");
    }

    #[test]
    fn req_01_an_event_of_another_crate_never_reaches_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let (home, log) = open_in(dir.path());

        log.within(|| {
            // What the HTTP and WebSocket libraries would write: a frame
            // with its signature, under their own targets.
            tracing::error!(target: "tungstenite::protocol", "frame sig=SECRET-ONE");
            tracing::info!(target: "hyper::proto", "request authorization=SECRET-TWO");
            tracing::info!(target: "handoff_cli_but_not_ours", "SECRET-THREE");
            tracing::info!(target: "sqlx::query", "SECRET-FOUR");
            tracing::info!(reason = "kept", "an event of this crate");
        });

        let text = read(&home.daemon_log());
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("an event of this crate"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
    }

    #[test]
    fn only_this_crate_and_its_modules_have_a_name_of_ours() {
        assert!(is_own_name("handoff_cli"));
        assert!(is_own_name("handoff_cli::daemon::sync"));
        assert!(!is_own_name("handoff_cli_other::daemon"));
        assert!(!is_own_name("handoff_hub::request"));
        assert!(!is_own_name("hyper"));
        assert!(!is_own_name(""));
    }

    #[test]
    fn debug_and_trace_events_are_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let (home, log) = open_in(dir.path());

        log.within(|| {
            tracing::debug!("a detail");
            tracing::trace!("a finer detail");
            tracing::error!(reason = "store_failed", "kept");
        });

        let text = read(&home.daemon_log());
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("ERROR"), "{text}");
    }

    #[test]
    fn nothing_is_written_outside_the_scope_of_a_log() {
        let dir = tempfile::tempdir().unwrap();
        let (home, log) = open_in(dir.path());

        tracing::info!("nobody listens to this");
        log.within(|| tracing::info!("inside"));
        tracing::info!("nor to this");

        let text = read(&home.daemon_log());
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains("inside"), "{text}");
    }

    #[test]
    fn two_logs_in_one_process_each_get_their_own_events() {
        let dir = tempfile::tempdir().unwrap();
        let (first_home, first) = open_in(&dir.path().join("first"));
        let (second_home, second) = open_in(&dir.path().join("second"));

        first.within(|| tracing::info!("for the first daemon"));
        second.within(|| tracing::info!("for the second daemon"));

        let first_text = read(&first_home.daemon_log());
        let second_text = read(&second_home.daemon_log());
        assert!(first_text.contains("for the first daemon"), "{first_text}");
        assert!(!first_text.contains("second"), "{first_text}");
        assert!(
            second_text.contains("for the second daemon"),
            "{second_text}"
        );
        assert!(!second_text.contains("first"), "{second_text}");
    }

    #[tokio::test]
    async fn a_future_in_the_scope_of_a_log_writes_to_it_also_after_it_has_waited() {
        let dir = tempfile::tempdir().unwrap();
        let (home, log) = open_in(dir.path());

        let task = tokio::spawn(log.scope(async {
            tracing::info!("before the wait");
            tokio::task::yield_now().await;
            tracing::info!("after the wait");
        }));
        // A task that was not wrapped logs nowhere.
        let bare = tokio::spawn(async {
            tracing::info!("from a task without a log");
        });
        task.await.unwrap();
        bare.await.unwrap();

        let text = read(&home.daemon_log());
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.contains("before the wait"), "{text}");
        assert!(text.contains("after the wait"), "{text}");
    }

    #[test]
    fn the_log_is_appended_to_and_kept_across_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (home, log) = open_in(dir.path());
        log.within(|| tracing::info!("the first run"));
        drop(log);

        let log = DaemonLog::open(&home).unwrap();
        log.within(|| tracing::info!("the second run"));

        let text = read(&home.daemon_log());
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.contains("the first run"), "{text}");
        assert!(text.contains("the second run"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn the_log_file_has_mode_0600_also_when_it_was_open_to_others_before() {
        use crate::paths::testing::{mode_of, set_mode};

        let dir = tempfile::tempdir().unwrap();
        let (home, log) = open_in(dir.path());
        log.within(|| tracing::info!("x"));
        assert_eq!(mode_of(&home.daemon_log()), 0o600);
        drop(log);

        set_mode(&home.daemon_log(), 0o644);
        let _log = DaemonLog::open(&home).unwrap();
        assert_eq!(mode_of(&home.daemon_log()), 0o600);
    }

    #[test]
    fn a_log_that_passed_its_limit_is_put_aside_and_one_older_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        let path = home.daemon_log();
        let old = old_path(&path);
        assert_eq!(old, home.root().join("daemon.log.1"));

        // A log that is already at its limit.
        fs::write(&path, vec![b'a'; MAX_LOG_BYTES as usize]).unwrap();
        let mut file = LogFile::open(&path, old.clone()).unwrap();
        file.append(b"the first line of the new file\n").unwrap();

        assert_eq!(read(&path), "the first line of the new file\n");
        assert_eq!(fs::read(&old).unwrap().len(), MAX_LOG_BYTES as usize);

        // The new file fills up in turn: the older one is replaced.
        let filler = vec![b'b'; MAX_LOG_BYTES as usize];
        file.append(&filler).unwrap();
        file.append(b"the third file\n").unwrap();

        assert_eq!(read(&path), "the third file\n");
        let put_aside = fs::read(&old).unwrap();
        assert!(put_aside.starts_with(b"the first line of the new file\n"));
        assert!(put_aside.ends_with(b"bbbb"));
        let mut names: Vec<String> = fs::read_dir(home.root())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("daemon.log"))
            .collect();
        names.sort();
        assert_eq!(names, ["daemon.log", "daemon.log.1"]);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_a_log_starts_anew_has_mode_0600() {
        use crate::paths::testing::mode_of;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        let path = home.daemon_log();
        fs::write(&path, vec![b'a'; MAX_LOG_BYTES as usize]).unwrap();
        let mut file = LogFile::open(&path, old_path(&path)).unwrap();
        file.append(b"x\n").unwrap();
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(mode_of(&old_path(&path)), 0o600);
    }

    #[test]
    fn the_reason_code_of_a_hub_error_is_a_word_and_never_its_text() {
        let unreachable = HubError::Unreachable {
            method: "GET",
            path: "/v1/invites/0123456789abcdef0123456789abcdef".to_owned(),
            reason: "connection refused".to_owned(),
        };
        assert_eq!(hub_code(&unreachable), "hub_unreachable");
        let api = HubError::Api {
            method: "POST",
            path: "/v1/messages".to_owned(),
            status: 409,
            code: "stale_devices".to_owned(),
            message: "a message from the hub".to_owned(),
        };
        assert_eq!(hub_code(&api), "stale_devices");
        let unexpected = HubError::Unexpected {
            method: "GET",
            path: "/v1/sessions".to_owned(),
            status: 200,
            reason: "the body is not the expected JSON".to_owned(),
        };
        assert_eq!(hub_code(&unexpected), "unexpected_answer");
        let not_sent = HubError::NotSent {
            reason: "x".to_owned(),
        };
        assert_eq!(hub_code(&not_sent), "not_sent");

        assert_eq!(
            list_code(&ListError::RolledBack { seen: 3, got: 2 }),
            "list_rolled_back"
        );
        assert_eq!(list_code(&ListError::BadSignature), "list_bad_signature");
        assert_eq!(
            list_code(&ListError::VersionReused { version: 3 }),
            "list_version_reused"
        );
        assert_eq!(
            list_code(&ListError::NotLinked { held: 3, got: 5 }),
            "list_not_linked"
        );
        assert_eq!(list_code(&ListError::Hub(api)), "stale_devices");
    }
}
