//! The client side of the local protocol: connecting to the daemon and
//! starting it (section 9, Daemon).
//!
//! Every `handoff` command except `init`, and from stage 4 every MCP server,
//! is a thin client of the daemon. [`DaemonClient`] is that client: one
//! connection to the daemon of one handoff folder, over `daemon.sock`, or
//! over a named pipe on Windows.
//!
//! - [`DaemonClient::connect`] connects as a command. When no daemon answers
//!   for the folder it starts one, as section 9 asks of every command, and
//!   keeps trying to connect until that daemon listens.
//! - [`DaemonClient::call`] sends one request and returns its answer, as the
//!   type that method returns.
//! - [`DaemonClient::call_apart`] sends a request whose answer comes when
//!   the daemon has it, which may be minutes later, and returns at once: a
//!   `wait`. The connection's other requests go on meanwhile.
//!
//! Each side writes one JSON object per line (`daemon/protocol.rs`). The
//! first request is `hello`. An answer is matched to its request by its id.
//! A line that is not an answer, which is what a push to a session is, is
//! skipped unless the caller took the pushes with
//! [`DaemonClient::take_pushes`].
//!
//! # What never goes to the daemon
//!
//! The account key never travels on this protocol, and it is not left in
//! the environment of a daemon this client starts: `HANDOFF_ACCOUNT_KEY` is
//! removed from it (section 11, requirement 2). A daemon started by
//! `HANDOFF_ACCOUNT_KEY=... handoff devices revoke` would otherwise keep the
//! key for as long as it runs.

#![warn(missing_docs)]

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// The name of the named pipe the daemon of a folder listens on, on Windows.
/// It is the daemon's own function, so that both sides name the same pipe.
/// Other systems use `daemon.sock` in the folder and never call it.
pub use crate::daemon::platform::pipe_name;
use crate::daemon::platform::{SocketPathTooLong, check_socket_path};
use crate::daemon::protocol::{
    Call, ErrorCode, Hello, IpcError, MAX_LINE_BYTES, Push, Request, Response, Welcome,
};
use crate::paths::{Home, PathError, is_private};
use crate::terminal::ACCOUNT_KEY_VARIABLE;

/// How long a client keeps trying to connect after it started the daemon.
pub const START_WAIT: Duration = Duration::from_secs(10);

/// The pause between two tries to connect.
const RETRY_EVERY: Duration = Duration::from_millis(50);

/// The least time a daemon that accepted the connection has to answer
/// `hello`.
const HELLO_AT_LEAST: Duration = Duration::from_secs(1);

/// How long after the daemon a client started has gone the client starts
/// another, the first time. The pause doubles with every further start.
const RESTART_AFTER: Duration = Duration::from_millis(250);

/// The longest line this client reads from the daemon. The daemon is the
/// person's own process, so this is only a bound on memory: several times
/// the largest answer there is, a message body of 256 KiB written as JSON.
const MAX_ANSWER_BYTES: usize = 64 * 1024 * 1024;

/// What is said about an answer this client cannot read. It is the text
/// [`Response::into_result`] gives for an answer of the wrong shape.
const UNREADABLE: &str =
    "the daemon's answer is not what this command expects. Is an older daemon running?";

/// Why a request to the daemon failed.
///
/// What the daemon said is kept apart from everything that went wrong on the
/// way to it: only [`ClientError::Daemon`] is an answer.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// The daemon answered with an error. Its message is written for the
    /// person, and is shown as it is.
    #[error("{}", .0.message)]
    Daemon(IpcError),
    /// No daemon answers for this folder, and the one that was started did
    /// not come up. When that daemon wrote to its log why it could not start
    /// (section 9, Daemon), `reason` ends with what its last line reports.
    #[error(
        "could not reach the handoff daemon: {reason}. Look at {log:?} and try `handoff daemon` in the foreground"
    )]
    Unreachable {
        /// What went wrong, in one line.
        reason: String,
        /// The daemon's log, where it says why it stopped.
        log: PathBuf,
    },
    /// The connection ended before the answer arrived. Nothing is known
    /// about whether the daemon carried the request out.
    #[error("the connection to the handoff daemon was lost: {reason}")]
    Disconnected {
        /// What went wrong, in one line.
        reason: String,
    },
    /// The daemon sent something this client cannot read: it is an older or
    /// a newer daemon.
    #[error("{UNREADABLE}")]
    Unreadable,
    /// The request cannot be written as one line of the protocol: it is
    /// too large, or a path in it is not Unicode text. Nothing was sent.
    #[error("the request cannot be sent to the daemon: {reason}")]
    NotSent {
        /// What is wrong with the request, in one line.
        reason: String,
    },
    /// Other users can get into the handoff folder, so whatever listens on
    /// the socket in it may be anybody's. The daemon refuses to run for
    /// such a folder, and this client refuses to talk to one. Nothing was
    /// connected to, started or sent. The text says how to close the folder.
    #[error(transparent)]
    FolderOpen(PathError),
    /// The folder's path is so long that `daemon.sock` in it could not be a
    /// socket, so no daemon can listen for this folder (section 9, Daemon).
    /// Nothing was connected to or started. The text names the limit and
    /// says to choose a shorter `HANDOFF_HOME`, as the daemon's own does.
    #[error(transparent)]
    SocketPath(SocketPathTooLong),
}

impl ClientError {
    /// The daemon's error code, when the daemon answered with an error.
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Daemon(error) => Some(error.code),
            _ => None,
        }
    }
}

/// What a client starts when no daemon answers, and how long it then waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    /// The program, which is started as `<program> daemon`. It is `handoff`
    /// itself, unless a test names a stand-in.
    pub program: PathBuf,
    /// How long the client keeps trying to connect after starting it.
    pub wait: Duration,
}

impl Launch {
    /// The executable that is running, and [`START_WAIT`].
    pub fn this_program() -> io::Result<Self> {
        Ok(Self {
            program: std::env::current_exe()?,
            wait: START_WAIT,
        })
    }
}

/// One connection to the daemon of a handoff folder.
///
/// The connection closes when this is dropped. For a session, that is what
/// tells the daemon to release whatever the session held (section 9).
#[derive(Debug)]
pub struct DaemonClient {
    link: Link,
    welcome: Welcome,
}

impl DaemonClient {
    /// Connects to the daemon of this folder as a command, starting the
    /// daemon if it is not running.
    ///
    /// The caller has checked that the folder is set up: a daemon for a
    /// folder without `config.json` exits at once, and this then fails after
    /// [`START_WAIT`].
    pub async fn connect(home: &Home) -> Result<Self, ClientError> {
        let mut client = Self::connect_as(home, Hello::Cli).await?;
        // A command has no use for pushes: they are skipped.
        drop(client.take_pushes());
        Ok(client)
    }

    /// Connects to the daemon of this folder and says who the client is: a
    /// command, or an agent session. Starts the daemon if it is not running.
    pub async fn connect_as(home: &Home, hello: Hello) -> Result<Self, ClientError> {
        let launch = Launch::this_program().map_err(|error| ClientError::Unreachable {
            reason: format!("this program cannot find its own executable ({error})"),
            log: home.daemon_log(),
        })?;
        Self::connect_with(home, hello, &launch).await
    }

    /// [`DaemonClient::connect_as`] with the program to start named by the
    /// caller, so that a test can give a stand-in for `handoff daemon`.
    ///
    /// When nothing answers on the socket, `<program> daemon` is started, as
    /// a background process of its own:
    ///
    /// - with this process's environment, except `HANDOFF_ACCOUNT_KEY`
    ///   (section 11, requirement 2);
    /// - without standard input, output or error: the daemon writes its own
    ///   log;
    /// - in a process group of its own, so that Ctrl-C at the terminal of
    ///   the command does not stop it;
    /// - with the handoff folder as its working directory, so that it does
    ///   not keep the directory of the command in use.
    ///
    /// A folder that other users can get into is refused before anything is
    /// connected to or started: see [`ClientError::FolderOpen`]. So is a
    /// folder whose path is too long for a socket: see
    /// [`ClientError::SocketPath`].
    ///
    /// Then this keeps trying to connect for `launch.wait`. Two clients that
    /// start at the same moment may each start a daemon. The daemon itself
    /// makes sure that only one stays for a folder, and both clients end up
    /// connected to that one.
    ///
    /// A daemon that is on its way out has removed its socket and may hold
    /// the folder's lock a moment longer. A daemon started in that moment
    /// finds the folder in use and exits. So when the daemon this client
    /// started has gone and still nothing answers, another is started, after
    /// a pause that doubles each time.
    pub async fn connect_with(
        home: &Home,
        hello: Hello,
        launch: &Launch,
    ) -> Result<Self, ClientError> {
        // Section 9: the folder has mode 0700. Only then is the socket in
        // it the one its owner's daemon put there. A request may hold a
        // message body or an invite link, which must not go to anyone else.
        if matches!(is_private(home.root()), Ok(false)) {
            return Err(ClientError::FolderOpen(PathError::NotPrivate {
                path: home.root().to_path_buf(),
            }));
        }
        // Section 9: a folder whose socket would have too long a path cannot
        // be used. The length is checked here, and not left to the system,
        // so that the person is told the limit and what to do.
        check_socket_path(home).map_err(ClientError::SocketPath)?;
        let unreachable = |reason: String| ClientError::Unreachable {
            reason,
            log: home.daemon_log(),
        };
        let cannot_start = |error: io::Error| {
            unreachable(format!(
                "{:?} could not be started ({error})",
                launch.program
            ))
        };
        // What the log holds before this client starts a daemon. Only what
        // is added after that can say why that daemon did not come up.
        let log_before = log_length(home);
        // The daemon this client started, once it has started one.
        let mut started: Option<Started> = None;
        let outcome = loop {
            let failure = match platform::connect(home).await {
                Ok(stream) => {
                    let mut link = Link::over(stream);
                    // A daemon that was reached just before the time ran
                    // out still gets a moment to answer.
                    let limit = started.as_ref().map_or_else(
                        || Instant::now() + launch.wait,
                        |daemon| daemon.deadline.max(Instant::now() + HELLO_AT_LEAST),
                    );
                    let greeting = link.call::<Welcome>(Call::Hello(hello.clone()));
                    match tokio::time::timeout_at(limit, greeting).await {
                        Ok(Ok(welcome)) => break Ok(Self { link, welcome }),
                        // A daemon that was on its way out. The next try
                        // finds its successor, or starts one.
                        Ok(Err(ClientError::Disconnected { reason })) => reason,
                        // The daemon answered. That is the end of it.
                        Ok(Err(other)) => break Err(other),
                        Err(_) => {
                            break Err(unreachable(
                                "a daemon accepted the connection and did not answer".to_owned(),
                            ));
                        }
                    }
                }
                Err(error) if platform::is_final(&error) => {
                    break Err(unreachable(error.to_string()));
                }
                Err(error) => error.to_string(),
            };
            let now = Instant::now();
            match &mut started {
                None => match start(home, launch) {
                    Ok(child) => {
                        started = Some(Started {
                            child,
                            deadline: now + launch.wait,
                            gone_since: None,
                            pause: RESTART_AFTER,
                        });
                    }
                    Err(error) => break Err(cannot_start(error)),
                },
                Some(daemon) if now >= daemon.deadline => {
                    let mut reason = format!(
                        "no daemon came up within {} seconds ({failure})",
                        launch.wait.as_secs()
                    );
                    // Section 9: a daemon that cannot start writes the
                    // reason code to its log. What the daemons this client
                    // started wrote there is passed on.
                    if let Some(said) = last_report_since(home, log_before) {
                        reason.push_str(". The last line of its log says: ");
                        reason.push_str(&said);
                    }
                    break Err(unreachable(reason));
                }
                Some(daemon) => {
                    if matches!(daemon.child.try_wait(), Ok(Some(_))) {
                        // Section 9: a daemon that cannot start writes the
                        // reason to its log. Once the daemon this client
                        // started has ended and said so, another start would
                        // end the same way, and the person need not wait.
                        // (A daemon that ended because another one holds the
                        // folder writes nothing, and that one is waited for.)
                        if let Some(said) = last_report_since(home, log_before)
                            && said.contains(crate::daemon::COULD_NOT_START)
                        {
                            break Err(unreachable(format!(
                                "the daemon ended as soon as it was started. The last line of its log says: {said}"
                            )));
                        }
                        let since = *daemon.gone_since.get_or_insert(now);
                        if now >= since + daemon.pause {
                            match start(home, launch) {
                                Ok(child) => {
                                    daemon.child = child;
                                    daemon.gone_since = None;
                                    daemon.pause *= 2;
                                }
                                Err(error) => break Err(cannot_start(error)),
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(RETRY_EVERY).await;
        };
        if let Some(daemon) = started {
            leave_running(daemon.child);
        }
        outcome
    }

    /// What the daemon answered to `hello`: the account's address and this
    /// device.
    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    /// Hands over the pushes of this connection: the lines the daemon sends
    /// to a session without being asked. They arrive on the returned channel
    /// in the order they were sent, from the first one after `hello`, also
    /// while no request is under way. The channel ends when the connection
    /// does.
    ///
    /// This answers `Some` once. When the receiver is dropped, pushes are
    /// skipped from then on, which is what [`DaemonClient::connect`] does
    /// for a command.
    pub fn take_pushes(&mut self) -> Option<mpsc::UnboundedReceiver<Push>> {
        self.link.pushes.take()
    }

    /// Sends one request and reads its answer, as the type that method
    /// returns.
    ///
    /// Requests on one connection are made one after the other. A call that
    /// is dropped before it has returned leaves the connection usable: its
    /// answer is skipped when it arrives.
    pub async fn call<T: DeserializeOwned>(&mut self, call: Call) -> Result<T, ClientError> {
        self.link.call(call).await
    }

    /// Sends one request whose answer is waited for apart from the
    /// connection's other requests, and returns as soon as it is sent.
    ///
    /// It is for a `wait`, which the daemon answers when it is over and not
    /// in the turn of its request (`daemon/ipc.rs`). The connection is free
    /// for other requests as soon as this returns, and [`Apart::answer`]
    /// gives the answer when it has come.
    pub async fn call_apart(&mut self, call: Call) -> Result<Apart, ClientError> {
        self.link.call_apart(call).await
    }
}

/// The answers that are waited for apart from the connection's requests, by
/// the id of the request each answers. The reading task hands an answer
/// with such an id to whoever waits here, and every other answer to the
/// call that is under way.
type WaitedApart = Arc<Mutex<HashMap<u64, oneshot::Sender<Response>>>>;

/// The answer to a request that was sent with [`DaemonClient::call_apart`],
/// which is still to come.
///
/// Dropping it gives the answer up: it is skipped when it arrives. The
/// daemon goes on with the request all the same, until it is told to stop.
#[derive(Debug)]
pub struct Apart {
    id: u64,
    answer: oneshot::Receiver<Response>,
    waited: WaitedApart,
}

impl Apart {
    /// The id the request was sent under, which is what names it to the
    /// daemon afterwards.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Waits for the answer and reads it as the type the method returns.
    /// When the connection ends first, the answer is
    /// [`ClientError::Disconnected`].
    pub async fn answer<T: DeserializeOwned>(mut self) -> Result<T, ClientError> {
        match (&mut self.answer).await {
            Ok(response) => {
                if let Some(error) = response.error {
                    return Err(ClientError::Daemon(error));
                }
                response
                    .into_result::<T>()
                    .map_err(|_| ClientError::Unreadable)
            }
            Err(_) => Err(ClientError::Disconnected {
                reason: "the daemon closed it".to_owned(),
            }),
        }
    }
}

impl Drop for Apart {
    fn drop(&mut self) {
        // Nobody waits for this answer any more.
        self.waited
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// Forgets every answer that is waited for apart when the reading task
/// ends, however it ends: whoever waits then learns that the connection is
/// over.
struct EndsWaiting(WaitedApart);

impl Drop for EndsWaiting {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// The daemon a client started, while the client waits for it to listen.
struct Started {
    child: Child,
    /// When the client stops trying to connect.
    deadline: Instant,
    /// When the client saw that this daemon had gone.
    gone_since: Option<Instant>,
    /// How long after that another one is started.
    pause: Duration,
}

/// Starts `<program> daemon` in the background.
fn start(home: &Home, launch: &Launch) -> io::Result<Child> {
    let mut command = Command::new(&launch.program);
    command
        .arg("daemon")
        // Section 11, requirement 2: the account key is never sent to the
        // daemon, and that includes the environment it is started with.
        .env_remove(ACCOUNT_KEY_VARIABLE)
        // The daemon writes its own log.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if home.root().is_dir() {
        command.current_dir(home.root());
    }
    platform::detach(&mut command);
    command.spawn()
}

/// The most of the end of `daemon.log` that is read to find its last line.
const LOG_TAIL_BYTES: u64 = 16 * 1024;

/// The most characters of a line of the log that are passed on to the person.
const LOG_REPORT_CHARS: usize = 300;

/// How many bytes `daemon.log` holds. Zero when it is not there.
fn log_length(home: &Home) -> u64 {
    std::fs::metadata(home.daemon_log()).map_or(0, |metadata| metadata.len())
}

/// What the last line reports that `daemon.log` gained since it held
/// `before` bytes: what happened and its reason code, without the time, the
/// level and the module the line starts with. `None` when nothing was added
/// or the file cannot be read.
///
/// A line that was there before is never returned: an earlier daemon wrote
/// it, and it says nothing about the one that did not come up now.
///
/// The text is printed in a terminal, so control characters are left out and
/// it is cut after [`LOG_REPORT_CHARS`] characters.
fn last_report_since(home: &Home, before: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(home.daemon_log()).ok()?;
    let length = file.metadata().ok()?.len();
    // A log that is shorter than it was has been started anew (section 9:
    // after 1 MiB). All of it is new then.
    let from = if length < before { 0 } else { before };
    let from = from.max(length.saturating_sub(LOG_TAIL_BYTES));
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut added = Vec::new();
    file.take(LOG_TAIL_BYTES).read_to_end(&mut added).ok()?;
    let added = String::from_utf8_lossy(&added);
    let line = added.lines().rev().find(|line| !line.trim().is_empty())?;
    // A line is `<time> <level> <module>: <what happened> <reason code>`.
    let said = line.split_once(": ").map_or(line, |(_, said)| said);
    let said: String = said
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(LOG_REPORT_CHARS)
        .collect();
    (!said.is_empty()).then_some(said)
}

/// Lets go of a daemon this client started. Nobody waits for the daemon to
/// finish. A thread only collects its exit status when it ends, so that a
/// client that lives long, as an MCP server does, is not left with a dead
/// child. The thread ends with the daemon or with this process, whichever
/// comes first.
fn leave_running(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("handoff-daemon-exit".to_owned())
        .spawn(move || {
            let _ = child.wait();
        });
}

/// What the reading task hands to the call that waits.
#[derive(Debug)]
enum Incoming {
    /// An answer, to this request or to an earlier one.
    Answer(Response),
    /// A line that is neither an answer nor a push.
    Unreadable,
    /// The connection failed.
    Failed(String),
}

/// One line from the daemon.
enum Line {
    Answer(Response),
    Push(Push),
    /// A push this version does not know. A newer daemon may send one.
    Skipped,
    Unreadable,
}

/// The connection itself: a writing half, and a task that reads lines.
#[derive(Debug)]
struct Link {
    writer: WriteHalf<platform::Stream>,
    incoming: mpsc::UnboundedReceiver<Incoming>,
    /// The pushes, until the caller takes them.
    pushes: Option<mpsc::UnboundedReceiver<Push>>,
    /// The answers that are waited for apart: see [`WaitedApart`].
    waited: WaitedApart,
    reader: JoinHandle<()>,
    next_id: u64,
}

impl Drop for Link {
    fn drop(&mut self) {
        // The reading half goes with the task, and the connection closes.
        self.reader.abort();
    }
}

impl Link {
    fn over(stream: platform::Stream) -> Self {
        let (reading, writer) = tokio::io::split(stream);
        let (answers, incoming) = mpsc::unbounded_channel();
        let (pushed, pushes) = mpsc::unbounded_channel();
        let waited = WaitedApart::default();
        let reader = tokio::spawn(read_lines(reading, answers, pushed, waited.clone()));
        Self {
            writer,
            incoming,
            pushes: Some(pushes),
            waited,
            reader,
            next_id: 1,
        }
    }

    /// Writes one request as a line, and returns the id it was sent under.
    async fn send(&mut self, call: Call) -> Result<u64, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        // The one thing that cannot be written as JSON is a path that is
        // not Unicode text.
        let mut line =
            serde_json::to_vec(&Request { id, call }).map_err(|error| ClientError::NotSent {
                reason: error.to_string(),
            })?;
        // The daemon closes a connection that sends a longer line.
        if line.len() > MAX_LINE_BYTES {
            return Err(ClientError::NotSent {
                reason: format!(
                    "it is larger than the {} MiB the daemon reads as one line",
                    MAX_LINE_BYTES / (1024 * 1024)
                ),
            });
        }
        line.push(b'\n');
        // What arrived before this request was sent cannot be its answer.
        while let Ok(stale) = self.incoming.try_recv() {
            if let Incoming::Failed(reason) = stale {
                return Err(ClientError::Disconnected { reason });
            }
        }
        let sent = async {
            self.writer.write_all(&line).await?;
            self.writer.flush().await
        };
        if let Err(error) = sent.await {
            return Err(ClientError::Disconnected {
                reason: error.to_string(),
            });
        }
        Ok(id)
    }

    /// Sends one request whose answer is waited for apart: see
    /// [`DaemonClient::call_apart`].
    async fn call_apart(&mut self, call: Call) -> Result<Apart, ClientError> {
        // Whoever waits is noted before the request is sent, under the id
        // the request will have: its answer cannot come before that.
        let (answered, answer) = oneshot::channel();
        let apart = Apart {
            id: self.next_id,
            answer,
            waited: self.waited.clone(),
        };
        self.waited
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(apart.id, answered);
        // When it cannot be sent, dropping `apart` takes the note away.
        let id = self.send(call).await?;
        debug_assert_eq!(id, apart.id);
        Ok(apart)
    }

    async fn call<T: DeserializeOwned>(&mut self, call: Call) -> Result<T, ClientError> {
        let id = self.send(call).await?;
        loop {
            match self.incoming.recv().await {
                Some(Incoming::Answer(response)) if response.id == id => {
                    if let Some(error) = response.error {
                        return Err(ClientError::Daemon(error));
                    }
                    return response
                        .into_result::<T>()
                        .map_err(|_| ClientError::Unreadable);
                }
                // The answer to a request that was given up.
                Some(Incoming::Answer(_)) => {}
                Some(Incoming::Unreadable) => return Err(ClientError::Unreadable),
                Some(Incoming::Failed(reason)) => {
                    return Err(ClientError::Disconnected { reason });
                }
                None => {
                    return Err(ClientError::Disconnected {
                        reason: "the daemon closed it".to_owned(),
                    });
                }
            }
        }
    }
}

/// Reads the daemon's lines until the connection ends, and sorts them into
/// answers and pushes. An answer that is waited for apart goes to whoever
/// waits for it, and every other answer to the call that is under way.
async fn read_lines(
    reading: ReadHalf<platform::Stream>,
    answers: mpsc::UnboundedSender<Incoming>,
    pushes: mpsc::UnboundedSender<Push>,
    waited: WaitedApart,
) {
    // Also when this task is stopped from outside.
    let _ends_waiting = EndsWaiting(waited.clone());
    let mut reader = BufReader::new(reading);
    let mut line = Vec::new();
    loop {
        line.clear();
        let limit = MAX_ANSWER_BYTES as u64 + 1;
        match (&mut reader).take(limit).read_until(b'\n', &mut line).await {
            // The daemon closed the connection.
            Ok(0) => return,
            Ok(_) if line.last() != Some(&b'\n') => {
                // The connection ended in the middle of a line, or the line
                // is longer than anything the daemon sends.
                if line.len() > MAX_ANSWER_BYTES {
                    let _ = answers.send(Incoming::Failed(
                        "the daemon sent a line that is too long".to_owned(),
                    ));
                }
                return;
            }
            Ok(_) => {}
            Err(error) => {
                let _ = answers.send(Incoming::Failed(error.to_string()));
                return;
            }
        }
        let incoming = match classify(&line) {
            Line::Answer(response) => {
                let apart = waited
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&response.id);
                match apart {
                    // Nobody is there any more: the answer is skipped.
                    Some(waiting) => {
                        let _ = waiting.send(response);
                        continue;
                    }
                    None => Incoming::Answer(response),
                }
            }
            Line::Push(push) => {
                // Nobody listens: the push is skipped.
                let _ = pushes.send(push);
                continue;
            }
            Line::Skipped => continue,
            Line::Unreadable => Incoming::Unreadable,
        };
        if answers.send(incoming).is_err() {
            return;
        }
    }
}

/// Tells what one line from the daemon is. A push is marked by its `event`
/// member (`daemon/protocol.rs`). Everything else has to be an answer.
fn classify(line: &[u8]) -> Line {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
        return Line::Unreadable;
    };
    if value.get("event").is_some() {
        return match serde_json::from_value::<Push>(value) {
            Ok(push) => Line::Push(push),
            Err(_) => Line::Skipped,
        };
    }
    match serde_json::from_value::<Response>(value) {
        Ok(response) => Line::Answer(response),
        Err(_) => Line::Unreadable,
    }
}

/// Everything that differs between the systems: how the daemon is reached,
/// which failures of that are final, and how a process is started apart from
/// the terminal. The same three items on each.
#[cfg(unix)]
mod platform {
    use std::io;
    use std::process::Command;

    use crate::paths::Home;

    /// A connection to the daemon: its socket, `daemon.sock` in the folder.
    pub(super) type Stream = tokio::net::UnixStream;

    /// Connects to the daemon of the folder.
    pub(super) async fn connect(home: &Home) -> io::Result<Stream> {
        Stream::connect(home.daemon_socket()).await
    }

    /// True for a failure that no daemon could change by starting: this
    /// user may not reach the socket, or its path cannot name one.
    pub(super) fn is_final(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidInput
        )
    }

    /// Puts the process in a process group of its own, so that a signal
    /// sent to the terminal's foreground group does not reach it.
    pub(super) fn detach(command: &mut Command) {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

/// The Windows half. It is written against the documentation of the pinned
/// tokio, and has not been compiled.
#[cfg(windows)]
mod platform {
    use std::io;
    use std::process::Command;

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

    use crate::paths::Home;

    /// `DETACHED_PROCESS`: the process gets no console.
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    /// `CREATE_NEW_PROCESS_GROUP`: Ctrl-C at the console of the command is
    /// not delivered to the process.
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    /// A connection to the daemon: the client end of its named pipe.
    pub(super) type Stream = NamedPipeClient;

    /// Connects to the daemon of the folder.
    ///
    /// When no daemon listens the pipe does not exist and the error is of
    /// kind `NotFound`. While the daemon is busy taking another connection
    /// the error is `ERROR_PIPE_BUSY`. The caller tries again after both.
    ///
    /// `ClientOptions::new` opens the pipe for reading and writing with the
    /// impersonation level `SECURITY_IDENTIFICATION`, so that the process
    /// at the other end cannot act as this user.
    pub(super) async fn connect(home: &Home) -> io::Result<Stream> {
        ClientOptions::new().open(super::pipe_name(home))
    }

    /// True for a failure that no daemon could change by starting.
    pub(super) fn is_final(error: &io::Error) -> bool {
        error.kind() == io::ErrorKind::PermissionDenied
    }

    /// Starts the process without a console and in a process group of its
    /// own.
    pub(super) fn detach(command: &mut Command) {
        use std::os::windows::process::CommandExt;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kind(line: &str) -> &'static str {
        match classify(line.as_bytes()) {
            Line::Answer(_) => "answer",
            Line::Push(_) => "push",
            Line::Skipped => "skipped",
            Line::Unreadable => "unreadable",
        }
    }

    #[test]
    fn a_line_is_an_answer_a_push_or_neither() {
        assert_eq!(kind(&json!({ "id": 1, "ok": {} }).to_string()), "answer");
        assert_eq!(
            kind(&json!({ "id": 1, "error": { "code": "invalid", "message": "m" } }).to_string()),
            "answer"
        );
        // Members a newer daemon adds to an answer are ignored.
        assert_eq!(
            kind(&json!({ "id": 1, "ok": {}, "took_ms": 3 }).to_string()),
            "answer"
        );
        assert_eq!(
            kind(
                &json!({
                    "event": "notice", "kind": "new", "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
                    "from": "finley@hub.example", "line": "l"
                })
                .to_string()
            ),
            "push"
        );
        // A push of a kind this version does not know is skipped, not an error.
        assert_eq!(kind(&json!({ "event": "later" }).to_string()), "skipped");
        assert_eq!(
            kind(&json!({ "event": "notice", "kind": "unheard-of" }).to_string()),
            "skipped"
        );
        for unreadable in [
            "",
            "\n",
            "not json",
            "[]",
            "7",
            "{}",
            "{\"ok\": {}}",
            "{\"id\": \"one\", \"ok\": {}}",
            "{\"id\": 1, \"error\": {\"code\": \"brand_new\", \"message\": \"m\"}}",
        ] {
            assert_eq!(kind(unreadable), "unreadable", "{unreadable:?}");
        }
    }

    #[test]
    fn the_text_for_an_unreadable_answer_is_the_protocols_own() {
        let from_protocol = Response {
            id: 1,
            ok: Some(json!({ "unexpected": true })),
            error: None,
        }
        .into_result::<Welcome>()
        .unwrap_err();
        assert_eq!(ClientError::Unreadable.to_string(), from_protocol.message);
    }

    #[test]
    fn only_the_daemons_own_error_has_a_code() {
        let said = ClientError::Daemon(IpcError::new(ErrorCode::NotContacts, "not a contact"));
        assert_eq!(said.code(), Some(ErrorCode::NotContacts));
        assert_eq!(said.to_string(), "not a contact");
        for other in [
            ClientError::Unreachable {
                reason: "r".to_owned(),
                log: PathBuf::from("/h/daemon.log"),
            },
            ClientError::Disconnected {
                reason: "r".to_owned(),
            },
            ClientError::Unreadable,
            ClientError::NotSent {
                reason: "r".to_owned(),
            },
            ClientError::FolderOpen(PathError::NotPrivate {
                path: PathBuf::from("/h"),
            }),
            ClientError::SocketPath(SocketPathTooLong {
                folder: PathBuf::from("/h"),
                length: 200,
                limit: 103,
            }),
        ] {
            assert_eq!(other.code(), None, "{other}");
            assert_eq!(other.to_string().lines().count(), 1, "{other}");
        }
    }

    #[test]
    fn the_program_a_client_starts_is_the_one_that_runs() {
        let launch = Launch::this_program().unwrap();
        assert_eq!(launch.program, std::env::current_exe().unwrap());
        assert_eq!(launch.wait, Duration::from_secs(10));
    }
}
