//! The daemon's side of the local protocol (section 9, Daemon).
//!
//! The CLI and each MCP server are thin clients of the daemon. A client
//! connects to the daemon's socket (`platform`), and from then on each side
//! writes one JSON object per line, as `protocol` defines them.
//!
//! The rules of a connection:
//!
//! - The first request is `hello`. Anything else first is answered with
//!   `invalid`, and the connection is closed.
//! - A line that is not a request of the protocol, or that names a method
//!   the daemon does not have, is answered with `invalid`, under the
//!   request's id when it can be read and under 0 otherwise. The connection
//!   stays open.
//! - A line of more than 2 MiB (`protocol::MAX_LINE_BYTES`) closes the
//!   connection.
//! - Requests on one connection are answered one after the other, in the
//!   order they came. Each connection has a task of its own, so a request
//!   that takes long on one holds up no other.
//! - A `wait` is the one request that is not answered in its turn. It is
//!   answered when it is over, under its id like any request, and the
//!   connection's other requests are read and answered meanwhile (section
//!   10, `handoff_wait`: "While it waits, the session's other tool calls
//!   are answered"). A connection has at most [`MAX_WAITS`] of them under
//!   way, and one more is answered `invalid` at once. `wait.cancel` ends
//!   one, which is then answered as a wait that matched nothing, and all of
//!   them end with the connection.
//! - A session is sent its pushes at any time, also while one of its
//!   requests is being worked on.
//!
//! A `hello` with the role `session` puts the connection into the list of
//! sessions (`sessions`), and the task that owns the stream reports it to
//! the hub. When that connection ends, for whatever reason, what the
//! session holds is given back, the session is taken out again and the hub
//! is told `bye`.
//!
//! # Who may do what
//!
//! What a connection may do follows from its `hello`, whatever its later
//! requests say (sections 7, 9 and 10):
//!
//! - A session sends files from its own working directory only: the one its
//!   `hello` named. What a request says about that is not looked at. A
//!   message it sends is recorded as sent by it, so that one to the own
//!   account is not offered to it.
//! - A session gives back only a message it holds itself, and only for such
//!   a message does it send a reply with the status `working`, `done`,
//!   `declined` or `failed`. A command does both for whatever the device or
//!   any of its sessions holds.
//! - `show` is for a person at a terminal, and a session is refused it. A
//!   session gets the content of a message as the answer to one of the
//!   accepts (`accept`, `accept.approved_where_sent` and
//!   `accept.approved`), and in a `thread`, which shows what section 10
//!   lets it show.
//! - A session is described and given only a message that is offered to it
//!   (section 7, Targets): one that names another device, or another
//!   session's label, is refused, and the refusal holds nothing of the
//!   message but its id. A command is not held to a target: the target
//!   chooses among sessions, and never keeps the device's owner from a
//!   message. A message a session sends carries its label as the return
//!   address. A chat of the web device is a session for all of this
//!   (section 14, Sessions): it is offered what a session with its label is
//!   offered and nothing else, also among what the device holds.
//! - A session that asks nobody, because the daemon described the message
//!   as approved at the terminal of this device, says so in its `accept`
//!   (`taking_over`). The engine then looks again whether that approval
//!   still stands, in one step with the claim, and a command has nothing to
//!   take over (section 7, "An approval ends with its claim").
//! - A session that asks nobody, because the daemon described the message
//!   as approved where it was sent, asks with `accept.approved_where_sent`.
//!   The engine then looks again at the record this device made of that
//!   approval itself, in one step with the claim. The message must be
//!   offered to the session all the same, and a command is refused: a
//!   person at the terminal is asked (section 7, "Approved where it was
//!   sent").
//! - `send.approved` is `send` for a message a person approved where it is
//!   sent. The client asked the person first, as it does before `accept`.
//!   The engine refuses such a message unless it goes to one device of the
//!   own account, named by its id.
//! - A chat of the web device (section 14) is a session that claims nothing.
//!   The owner approves a message on the device, and the claim stays with
//!   the device. Such a session is given the content of a message the device
//!   holds by that approval, replies to it and gives it back. It is never
//!   given what a session of an agent tool holds, it cannot make the device
//!   claim by saying that a person approved, and it sends no file. For a
//!   message the device recorded as approved where it was sent, the device
//!   claims on that record when a chat the message is offered to asks, and
//!   the chat reads what the device then holds.
//!
//! # Work that goes on when the client is gone
//!
//! Composing, accepting and releasing a message run in tasks of their own
//! (`operations`). A client that hangs up in the middle does not stop them:
//! the claim that was made is recorded, and the message that was composed
//! is sent.
//!
//! Nothing that passes through here is logged: a request can hold a
//! subject, a body or an invite link.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use handoff_core::api::MessageState;
use handoff_core::header::Status;
use handoff_core::ids::{MessageId, SessionId};
use serde::Serialize;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;
use zeroize::Zeroizing;

use crate::daemon::platform::Connection;
use crate::daemon::protocol::{
    Accepted, Call, Done, ErrorCode, Hello, IpcError, LineState, MAX_LINE_BYTES, Push, Released,
    Request, Response, SendOutcome, SendState, WaitNotice, WaitResult, Welcome,
};
use crate::daemon::send::{self, Draft, Kind, Now, Progress, reasons};
use crate::daemon::sessions::RegisterError;
use crate::daemon::{
    Shared, accept, clean, contacts, lists, named, notices, sync, targets, threads, views,
};
use crate::hub::codes;
use crate::store::{Direction, Holder, Message, Phase, StoreError};

/// Who is at the other end of a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// A `handoff` command.
    Cli,
    /// An agent session.
    Session(SessionId),
    /// A chat connected to the web device (section 14): a session that
    /// claims nothing itself.
    Web(SessionId),
}

impl Role {
    /// Who holds the messages this connection works on: the device for a
    /// command, the session for a session (section 7), and the device for a
    /// chat of the web device, where the claim stays with the device
    /// (section 14).
    pub(crate) fn holder(&self) -> Holder {
        match self {
            Self::Cli | Self::Web(_) => Holder::Device,
            Self::Session(session) => Holder::Session(session.clone()),
        }
    }

    /// Who asks, for what a connection may be shown: a session is not
    /// offered a message to the own account that it sent itself (section 7,
    /// "Own sessions").
    pub(crate) fn asker(&self) -> Holder {
        match self {
            Self::Cli => Holder::Device,
            Self::Session(session) | Self::Web(session) => Holder::Session(session.clone()),
        }
    }

    /// The session of this connection, when it is one.
    pub(crate) fn session(&self) -> Option<&SessionId> {
        match self {
            Self::Cli => None,
            Self::Session(session) | Self::Web(session) => Some(session),
        }
    }
}

/// Serves one connection until it ends.
pub(crate) async fn serve_connection(shared: Arc<Shared>, connection: Connection) {
    let Connection { reader, mut writer } = connection;
    let mut reader = BufReader::new(reader);
    let mut line = Zeroizing::new(Vec::new());

    let Some((role, mut pushes)) = greet(&shared, &mut reader, &mut writer, &mut line).await else {
        return;
    };
    tracing::info!(
        reason = "client_connected",
        session = role.session().is_some(),
        "a client connected"
    );

    let _ = serve_requests(
        &shared,
        &role,
        &mut reader,
        &mut writer,
        &mut line,
        &mut pushes,
    )
    .await;

    if let Some(session) = role.session() {
        session_ended(&shared, session).await;
    }
    tracing::info!(reason = "client_disconnected", "a client disconnected");
}

/// Reads the first request, which must be `hello`, and answers it. `None`
/// means the connection is over.
async fn greet<R, W>(
    shared: &Shared,
    reader: &mut R,
    writer: &mut W,
    line: &mut Vec<u8>,
) -> Option<(Role, Option<mpsc::Receiver<Push>>)>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    match read_line(reader, line).await {
        Ok(LineEnd::Complete) => {}
        Ok(LineEnd::Closed | LineEnd::TooLong) | Err(_) => return None,
    }
    let parsed = parse(line);
    line.clear();
    let (id, hello) = match parsed {
        Parsed::Request(Request {
            id,
            call: Call::Hello(hello),
        }) => (id, hello),
        Parsed::Request(Request { id, .. }) | Parsed::Bad { id } => {
            let refusal = invalid("the first request on a connection must be hello");
            let _ = write_line(writer, &Response::error(id, refusal)).await;
            return None;
        }
    };

    let welcome = Welcome {
        address: shared.core.address().clone(),
        device: shared.core.device_id().clone(),
    };
    let (session, client, cwd, custom_name, web) = match hello {
        Hello::Cli => {
            write_line(writer, &Response::ok(id, &welcome)).await.ok()?;
            return Some((Role::Cli, None));
        }
        Hello::Session {
            session,
            client,
            cwd,
            custom_name,
        } => (session, client, cwd, custom_name, false),
        // Section 14: a chat has no working directory on the web device.
        Hello::Web { session, client } => (session, client, PathBuf::new(), None, true),
    };
    let custom_name = match named::normalize_custom_name(custom_name.as_deref()) {
        Ok(name) => name,
        Err(refusal) => {
            let _ = write_line(writer, &Response::error(id, refusal)).await;
            return None;
        }
    };
    // Section 4, Named sessions: the session belongs to the named session of
    // `(canonical cwd, custom_name)`, or a chat to its own.
    let named = if web {
        named::for_chat(&shared.core, &session, &client).await
    } else {
        named::for_folder_named(&shared.core, &cwd, custom_name.as_deref()).await
    };
    let named = match named {
        Ok(named) => named,
        Err(_) => {
            let refusal = IpcError::new(
                ErrorCode::Internal,
                "the store could not say which named session this session belongs to",
            );
            let _ = write_line(writer, &Response::error(id, refusal)).await;
            return None;
        }
    };
    let label = named::label(&shared.core, &named).await;
    let (announcement, pushes) =
        match shared
            .sessions
            .register(session.clone(), &label, &client, cwd, named.id)
        {
            Ok(registered) => registered,
            Err(refused) => {
                let refusal = invalid(match refused {
                    RegisterError::AlreadyConnected => {
                        "a session with this id is connected already"
                    }
                    RegisterError::TooMany => {
                        "64 sessions are connected to this daemon already, and it takes no more"
                    }
                });
                let _ = write_line(writer, &Response::error(id, refusal)).await;
                return None;
            }
        };
    if write_line(writer, &Response::ok(id, &welcome))
        .await
        .is_err()
    {
        shared.sessions.remove(&session);
        return None;
    }
    shared.tell_sync(sync::Command::Hello(announcement));
    // Section 7: the recipient's live sessions have been notified, "or will
    // be when one starts".
    notify_of_waiting(shared, &session).await;
    let role = if web {
        Role::Web(session)
    } else {
        Role::Session(session)
    };
    Some((role, Some(pushes)))
}

/// Pushes a notice for every message that waits to a session that has just
/// connected, but not for a message to the own account that it sent itself,
/// and not for one that is for another device or for a session with another
/// label (section 7, Targets: "a session that opens with that label is told
/// of it").
async fn notify_of_waiting(shared: &Shared, session: &SessionId) {
    let waiting = async {
        let mut tx = shared.core.store().begin().await?;
        let waiting = notices::waiting(&mut tx, shared.now()).await?;
        // Section 7, "Approved where it was sent": what the notices say of
        // that comes from the device's own record, as it stands now.
        let approved =
            accept::approved_where_sent_among(&mut tx, &waiting, shared.core.device_id()).await?;
        Ok::<_, StoreError>((waiting, approved))
    };
    let Ok((waiting, approved)) = waiting.await else {
        tracing::warn!(
            reason = "store_failed",
            "a new session was not told what waits"
        );
        return;
    };
    shared.sessions.these_are_approved_where_sent(approved);
    shared
        .sessions
        .tell_of_waiting(session, shared.core.device_id(), &waiting);
}

/// Answers requests one after the other until the connection ends, and
/// writes the session's pushes in between and meanwhile. A `wait` is
/// answered apart from them, when it is over: see [`Waits`].
async fn serve_requests<R, W>(
    shared: &Arc<Shared>,
    role: &Role,
    reader: &mut R,
    writer: &mut W,
    line: &mut Vec<u8>,
    pushes: &mut Option<mpsc::Receiver<Push>>,
) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    // They end with the connection: with this function.
    let mut waits = Waits::new();
    loop {
        // A read that is dropped here for a push, or for the answer of a
        // wait, loses nothing: what it took off the connection is in `line`.
        let end = tokio::select! {
            end = read_line(reader, line) => end?,
            push = next_push(pushes) => {
                write_line(writer, &push).await?;
                continue;
            }
            over = waits.next_over() => {
                write_line(writer, &over).await?;
                continue;
            }
        };
        match end {
            LineEnd::Complete => {}
            LineEnd::Closed | LineEnd::TooLong => return Ok(()),
        }
        let parsed = parse(line);
        line.clear();
        let response = match parsed {
            Parsed::Bad { id } => Response::error(
                id,
                invalid("this is not a request of the local protocol, or its method is not known"),
            ),
            Parsed::Request(Request {
                id,
                call:
                    Call::Wait {
                        id: about,
                        timeout_secs,
                    },
            }) => match waits.begin(shared, role, id, about, timeout_secs) {
                // It is answered when it is over.
                Ok(()) => continue,
                Err(refused) => Response::error(id, refused),
            },
            Parsed::Request(Request {
                id,
                call: Call::WaitCancel { request },
            }) => {
                // The wait gets its one answer first, and then this request.
                if let Some(ended) = waits.end(request) {
                    write_line(writer, &ended).await?;
                }
                Response::ok(id, &Done {})
            }
            Parsed::Request(Request { id, call }) => {
                let answering = answer(shared, role, call);
                tokio::pin!(answering);
                let result = loop {
                    tokio::select! {
                        result = &mut answering => break result,
                        push = next_push(pushes) => write_line(writer, &push).await?,
                        over = waits.next_over() => write_line(writer, &over).await?,
                    }
                };
                match result {
                    Ok(value) => Response {
                        id,
                        ok: Some(value),
                        error: None,
                    },
                    Err(error) => Response::error(id, error),
                }
            }
        };
        write_line(writer, &response).await?;
    }
}

/// The most `wait` requests a connection has under way at one time (section
/// 10, `handoff_wait`: "A session has at most four calls of `handoff_wait`
/// waiting at one time, and one more is an error result").
pub(crate) const MAX_WAITS: usize = 4;

/// The `wait` requests of one connection that are under way (section 10,
/// `handoff_wait`).
///
/// Each runs in a task of its own, so the connection goes on reading and
/// answering its other requests while they wait. Every wait gets exactly
/// one answer, under the id of its request: what it found when it is over
/// ([`Waits::next_over`]), or a result that matched nothing when the client
/// ended it first ([`Waits::end`]). Dropping this ends them all, which is
/// what the end of the connection does.
struct Waits {
    /// Each wait that has no answer yet, by the id of its request: which
    /// wait of the connection it is, and its task.
    under_way: HashMap<u64, (u64, tokio::task::AbortHandle)>,
    /// How many waits the connection has begun. A client chooses its
    /// request ids, and may use one again: this tells the waits apart.
    begun: u64,
    /// Where a wait that is over leaves its answer.
    over: mpsc::UnboundedSender<WaitOver>,
    /// The answers of the waits that are over, until they are written.
    answers: mpsc::UnboundedReceiver<WaitOver>,
}

/// What a wait that is over leaves: the id of its request, which wait of
/// the connection it was, and what it found.
type WaitOver = (u64, u64, Result<WaitResult, IpcError>);

impl Waits {
    fn new() -> Self {
        let (over, answers) = mpsc::unbounded_channel();
        Self {
            under_way: HashMap::new(),
            begun: 0,
            over,
            answers,
        }
    }

    /// Starts the wait of the request `id`. `Err` is what the request is
    /// answered at once when the connection has [`MAX_WAITS`] under way
    /// already, or one under this very id.
    fn begin(
        &mut self,
        shared: &Arc<Shared>,
        role: &Role,
        id: u64,
        about: Option<MessageId>,
        timeout_secs: u64,
    ) -> Result<(), IpcError> {
        if self.under_way.contains_key(&id) {
            return Err(invalid("a wait is under way under this request id already"));
        }
        if self.under_way.len() >= MAX_WAITS {
            return Err(invalid(
                "four calls of handoff_wait wait already for this session, and no more than four \
                 wait at one time. Call it again when one of them has returned",
            ));
        }
        let (shared, role) = (shared.clone(), role.clone());
        self.begin_with(id, async move {
            wait_for(&shared, &role, about, timeout_secs).await
        });
        Ok(())
    }

    /// Starts `waiting` in a task of its own as the wait of the request
    /// `id`, which has none under way.
    fn begin_with(
        &mut self,
        id: u64,
        waiting: impl Future<Output = Result<WaitResult, IpcError>> + Send + 'static,
    ) {
        self.begun += 1;
        let which = self.begun;
        let over = self.over.clone();
        let task = tokio::spawn(async move {
            let found = waiting.await;
            // Nobody takes it when the connection is over.
            let _ = over.send((id, which, found));
        });
        self.under_way.insert(id, (which, task.abort_handle()));
    }

    /// Ends the wait of the request `request` when it is under way, and
    /// returns its answer: a wait that matched nothing. `None` when no such
    /// wait is under way: it was answered already, or never began.
    fn end(&mut self, request: u64) -> Option<Response> {
        let (_, task) = self.under_way.remove(&request)?;
        task.abort();
        Some(Response::ok(
            request,
            &WaitResult {
                matched: false,
                notices: Vec::new(),
            },
        ))
    }

    /// The answer of the next wait that is over. Never completes while none
    /// is.
    ///
    /// A call that is dropped before it returns loses nothing: an answer is
    /// taken off the channel only by the call that returns it.
    async fn next_over(&mut self) -> Response {
        loop {
            // The channel does not close: this holds a sender of it.
            let Some((id, which, found)) = self.answers.recv().await else {
                return std::future::pending().await;
            };
            // A wait that was ended first has its answer already, also
            // when another wait has begun under its id since.
            if self
                .under_way
                .get(&id)
                .is_none_or(|(other, _)| *other != which)
            {
                continue;
            }
            self.under_way.remove(&id);
            return match found {
                Ok(found) => Response::ok(id, &found),
                Err(error) => Response::error(id, error),
            };
        }
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        for (_, task) in self.under_way.values() {
            task.abort();
        }
    }
}

/// The next push for this connection. Never completes for a connection
/// that gets none.
async fn next_push(pushes: &mut Option<mpsc::Receiver<Push>>) -> Push {
    loop {
        match pushes {
            Some(receiver) => match receiver.recv().await {
                Some(push) => return push,
                None => *pushes = None,
            },
            None => std::future::pending::<()>().await,
        }
    }
}

/// What a session's connection leaves behind when it ends (section 9: "When
/// an MCP server disconnects, the daemon releases whatever that session
/// held"): what it holds is given back, then the hub is told `bye`.
async fn session_ended(shared: &Arc<Shared>, session: &SessionId) {
    release_what_it_holds(shared, session).await;
    shared.sessions.remove(session);
    shared.tell_sync(sync::Command::Bye(session.clone()));
}

/// How reading a line ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineEnd {
    /// `line` holds one whole line, without its line feed.
    Complete,
    /// The connection ended. A line that was cut off is not a request.
    Closed,
    /// The line is longer than [`MAX_LINE_BYTES`].
    TooLong,
}

/// Reads up to the next line feed into `line`, which may already hold the
/// beginning of the line.
///
/// A call that is dropped before it returns loses nothing: every byte it
/// took off the connection is in `line`, and the next call goes on from
/// there.
async fn read_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
) -> std::io::Result<LineEnd> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(LineEnd::Closed);
        }
        let (taken, complete) = match available.iter().position(|byte| *byte == b'\n') {
            Some(at) => {
                line.extend_from_slice(&available[..at]);
                (at + 1, true)
            }
            None => {
                line.extend_from_slice(available);
                (available.len(), false)
            }
        };
        reader.consume(taken);
        if line.len() > MAX_LINE_BYTES {
            return Ok(LineEnd::TooLong);
        }
        if complete {
            return Ok(LineEnd::Complete);
        }
    }
}

/// Writes one JSON object and a line feed.
async fn write_line<W: AsyncWrite + Unpin, T: Serialize>(
    writer: &mut W,
    value: &T,
) -> std::io::Result<()> {
    // An answer can hold an invite link or a message: the buffer is wiped.
    let mut line = Zeroizing::new(serde_json::to_vec(value).map_err(std::io::Error::other)?);
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

/// A line, read as a request.
enum Parsed {
    /// A request of the protocol.
    Request(Request),
    /// Something else. `id` is the request's id when the line is a JSON
    /// object that has one, and 0 otherwise.
    Bad {
        /// The id to answer under.
        id: u64,
    },
}

fn parse(line: &[u8]) -> Parsed {
    #[derive(serde::Deserialize)]
    struct IdOnly {
        id: u64,
    }
    match serde_json::from_slice::<Request>(line) {
        Ok(request) => Parsed::Request(request),
        Err(_) => Parsed::Bad {
            id: serde_json::from_slice::<IdOnly>(line).map_or(0, |only| only.id),
        },
    }
}

fn invalid(message: &str) -> IpcError {
    IpcError::new(ErrorCode::Invalid, message)
}

/// An answer as the JSON that goes into a response.
fn to_value<T: Serialize>(value: T) -> Result<serde_json::Value, IpcError> {
    serde_json::to_value(value)
        .map_err(|_| IpcError::new(ErrorCode::Internal, "the answer could not be written"))
}

/// What a device that was removed from its account answers to every
/// request that needs the hub (section 4: "A device missing from the
/// current list cannot authenticate to the hub and receives nothing").
pub(crate) fn removed_from_account() -> IpcError {
    IpcError::new(
        ErrorCode::Forbidden,
        "this device was removed from its account's device list. It can no longer send or receive",
    )
}

/// True for a request that cannot be answered without the hub.
fn needs_the_hub(call: &Call) -> bool {
    matches!(
        call,
        Call::Invite
            | Call::ContactsCheck { .. }
            | Call::ContactsAdd { .. }
            | Call::ContactsApprove { .. }
            | Call::ContactsRemove { .. }
            | Call::Send(_)
            | Call::DescribeSend(_)
            | Call::SendApproved(_)
            | Call::Reply(_)
            | Call::Accept { .. }
            | Call::AcceptApprovedWhereSent { .. }
            | Call::AcceptApproved { .. }
            | Call::Release { .. }
            | Call::DevicesContactsAdded { .. }
            | Call::DevicesResignPins { .. }
    )
}

/// Answers one request.
async fn answer(
    shared: &Arc<Shared>,
    role: &Role,
    call: Call,
) -> Result<serde_json::Value, IpcError> {
    if shared.link.is_revoked() && needs_the_hub(&call) {
        return Err(removed_from_account());
    }
    match call {
        Call::Hello(_) => Err(invalid("hello was already said on this connection")),
        Call::Status => to_value(views::status(shared, role).await?),
        Call::Inbox => to_value(views::inbox(shared, role).await?),
        Call::Doctor => to_value(views::doctor(shared).await),
        Call::DevicesList => to_value(views::devices(shared).await?),
        Call::Invite => to_value(contacts::invite(shared).await?),
        Call::ContactsList => to_value(contacts::list(shared).await?),
        Call::ContactsCheck { link } => {
            // The link holds the invite secret.
            let link = Zeroizing::new(link);
            to_value(contacts::check(shared, &link).await?)
        }
        Call::ContactsAdd { link, approved } => {
            // The link holds the invite secret.
            let link = Zeroizing::new(link);
            to_value(contacts::add(shared, &link, &approved).await?)
        }
        Call::ContactsApprove { id, approved } => {
            to_value(contacts::approve(shared, &id, &approved).await?)
        }
        Call::ContactsDecline { id } => to_value(contacts::decline(shared, &id).await?),
        Call::ContactsRemove { handle } => to_value(contacts::remove(shared, &handle).await?),
        Call::DevicesContactsAdded { device } => {
            to_value(contacts::contacts_added(shared, &device).await?)
        }
        Call::DevicesResignPins { revoked, remove } => {
            to_value(contacts::resign_pins(shared, &revoked, &remove).await?)
        }
        // Call site 1: the six requests that the engines answer.
        Call::Send(params) => {
            let kind = Kind::New {
                to: params.to,
                subject: params.subject,
            };
            let content = Content {
                body: params.body,
                files: params.files,
                asked_for: params.restrict_to,
                device: params.device,
                shared: Some(params.shared),
                approved_where_sent: false,
                made_id: None,
            };
            to_value(submit(shared, role, kind, content).await?)
        }
        // Section 7, "Approved where it was sent": what the person is
        // shown, from this account's own verified device list. Nothing is
        // sent.
        Call::DescribeSend(target) => {
            to_value(send::describe_approval(&shared.core, &target).await?)
        }
        // The client asked a person first, and got an explicit yes
        // (`protocol`). The engine refuses whatever cannot be approved so.
        Call::SendApproved(approved) => {
            let (params, made_id) = (approved.params, approved.id);
            let kind = Kind::New {
                to: params.to,
                subject: params.subject,
            };
            let content = Content {
                body: params.body,
                files: params.files,
                asked_for: params.restrict_to,
                device: params.device,
                shared: Some(params.shared),
                approved_where_sent: true,
                made_id,
            };
            to_value(submit(shared, role, kind, content).await?)
        }
        Call::Reply(params) => {
            let kind = Kind::Reply {
                to: params.id,
                status: params.status,
            };
            let content = Content {
                body: params.body,
                files: params.files,
                asked_for: params.restrict_to,
                device: None,
                shared: params.shared,
                approved_where_sent: false,
                made_id: None,
            };
            to_value(submit(shared, role, kind, content).await?)
        }
        Call::Describe { id } => {
            // Section 7, Targets: a session is told nothing of a message
            // that is not offered to it but which device it is for.
            offered_to(shared, role, &id).await?;
            // What the store holds: nothing is fetched and nothing changes.
            let asker = role.asker();
            to_value(accept::describe(&shared.core, &id, &asker, Now::system()).await?)
        }
        Call::Accept { id, taking_over } => {
            // Before anything is claimed: also a message that a person
            // approved at the terminal of this device is not given to a
            // session it is not offered to.
            offered_to(shared, role, &id).await?;
            let resting_on = if taking_over {
                RestingOn::Terminal
            } else {
                RestingOn::Asked
            };
            to_value(accept_message(shared, role, id, resting_on).await?)
        }
        Call::AcceptApprovedWhereSent { id } => {
            // Section 7, "Approved where it was sent": "in a session the
            // message is offered to". The target rules hold as for every
            // accept, before anything is claimed.
            offered_to(shared, role, &id).await?;
            to_value(accept_message(shared, role, id, RestingOn::WhereSent).await?)
        }
        Call::AcceptApproved { id } => {
            offered_to(shared, role, &id).await?;
            to_value(accept_message(shared, role, id, RestingOn::Standing).await?)
        }
        Call::Thread { id } => to_value(threads::load(shared, role, &id).await?),
        // Both are answered by the connection itself, apart from its other
        // requests: see [`Waits`].
        Call::Wait { .. } | Call::WaitCancel { .. } => Err(IpcError::new(
            ErrorCode::Internal,
            "a wait is not answered in the turn of a request",
        )),
        Call::Show { id } => match role {
            // Section 11, requirement 5: content reaches an agent as the
            // answer to an accept, or in a `thread`, and never through the
            // command a person reads a message with.
            Role::Session(_) | Role::Web(_) => Err(forbidden(
                "`show` is for a person at a terminal. A session is given a message when it \
                 accepts it",
            )),
            Role::Cli => match accept::show(&shared.core, &id).await {
                Ok(shown) => to_value(shown),
                Err(nothing) if nothing.code == ErrorCode::NotFound => {
                    Err(nothing_to_show(shared, &id, nothing).await)
                }
                Err(other) => Err(other),
            },
        },
        Call::Release { id } => to_value(release(shared, role, id).await?),
        Call::Clean => match role {
            // Section 9: `handoff clean` deletes folders when the person
            // runs it. Nothing else does, and no session.
            Role::Session(_) | Role::Web(_) => Err(forbidden(
                "`clean` is for a person, who runs `handoff clean`. A session does not delete \
                 the folders of messages",
            )),
            Role::Cli => to_value(clean::clean(&shared.core, shared.now()).await?),
        },
        Call::TrustOwnAccount { enabled } => match enabled {
            None => to_value(crate::daemon::protocol::TrustStatus {
                own_account: shared.core.trust_own_account(),
            }),
            Some(value) => match role {
                Role::Session(_) | Role::Web(_) => Err(forbidden(
                    "`handoff trust own-account` is for a person at an interactive terminal. A \
                     session cannot change trust settings",
                )),
                Role::Cli => {
                    shared
                        .core
                        .set_trust_own_account(value)
                        .await
                        .map_err(contacts::store_failed)?;
                    to_value(crate::daemon::protocol::TrustStatus {
                        own_account: shared.core.trust_own_account(),
                    })
                }
            },
        },
        Call::SetPresence { activity, summary } => {
            let session = match role {
                Role::Session(session) => session,
                Role::Cli | Role::Web(_) => {
                    return Err(forbidden(
                        "`presence.set` is only for an agent session connected over stdio",
                    ));
                }
            };
            if let Some(ref text) = summary {
                handoff_core::api::validate_summary(text)
                    .map_err(|err| invalid(&err.to_string()))?;
            }
            if !shared
                .sessions
                .set_presence(session, activity, summary.clone())
            {
                return Err(invalid("this session is no longer connected"));
            }
            shared.tell_sync(sync::Command::Presence {
                session: session.clone(),
                activity,
                summary,
            });
            to_value(crate::daemon::protocol::Done {})
        }
    }
}

/// What `show` answers when there is nothing saved to show (section 9,
/// `show`: it prints a message again from `inbox/<id>/`, which `accept`
/// writes).
///
/// For a message to this account that this device knows and nobody has
/// accepted here, the answer says so, and that `handoff accept` in a
/// terminal does it. When the message is over, it can no longer be
/// accepted, and the answer does not say to. For everything else it is what
/// the engine said: there is no such message.
///
/// The answer names the id and nothing else of the message.
async fn nothing_to_show(
    shared: &Shared,
    id: &MessageId,
    as_the_engine_said: IpcError,
) -> IpcError {
    let known = async {
        let mut tx = shared.core.store().begin().await?;
        tx.message(id).await
    };
    let known: Result<Option<Message>, StoreError> = known.await;
    let Ok(Some(message)) = known else {
        return as_the_engine_said;
    };
    if !message.direction.is_incoming() || message.phase == Phase::Rejected {
        return as_the_engine_said;
    }
    let over = message.phase == Phase::Closed
        || message.hub_state.is_final()
        || message.expires_at <= shared.now();
    let text = if over {
        format!(
            "{id} was not accepted on this device before it was closed, so nothing of it is \
             saved here to show"
        )
    } else {
        format!(
            "{id} has not been accepted on this device, so nothing of it is saved here to show. \
             `handoff accept {id}` in a terminal accepts it"
        )
    };
    IpcError::new(ErrorCode::NotFound, text)
}

// ----- The engines -----
//
// The functions below are where this module calls into `send` and `accept`.
// Whatever changes something runs in a task of its own (`operations`), so
// that a client that hangs up does not stop it half way.

fn forbidden(message: &str) -> IpcError {
    IpcError::new(ErrorCode::Forbidden, message)
}

/// What a client is told when the daemon stops before its request is done.
fn stopping() -> IpcError {
    IpcError::new(
        ErrorCode::Internal,
        "the daemon is stopping. Run the command again",
    )
}

/// The row of a message, if this device knows it.
async fn stored(shared: &Shared, id: &MessageId) -> Result<Option<Message>, StoreError> {
    let mut tx = shared.core.store().begin().await?;
    tx.message(id).await
}

/// Refuses a session a message that is not offered to it (section 7,
/// Targets): one whose `to_device` is another device, and on the named
/// device one whose `to_session` is another label than the session's. The
/// refusal says which device the message is for, by the name this account's
/// own verified device list has for it, and holds nothing else of the
/// message but its id.
///
/// A chat of the web device is such a session (section 14, Sessions: "it is
/// offered what a session with its label is offered and nothing else"). For
/// it this also stands before what the device holds: a message its owner
/// approved at the device is read, answered and given back only by a chat
/// it is offered to.
///
/// A command passes: a person at the terminal is not held to a target. So
/// does a message this device does not know, and one the session could not
/// accept anyway, which the engine answers as it does: a message this
/// account sent to someone else, one that failed its checks, and one to the
/// own account that this session sent itself.
///
/// A message's target is part of its header and never changes, so what is
/// found here still holds when the engine acts.
async fn offered_to(shared: &Shared, role: &Role, id: &MessageId) -> Result<(), IpcError> {
    let Some(session) = role.session() else {
        return Ok(());
    };
    let message = stored(shared, id).await.map_err(contacts::store_failed)?;
    let Some(message) = message else {
        return Ok(());
    };
    let never_this_sessions = !message.direction.is_incoming()
        || message.phase == Phase::Rejected
        || message.sent_by_session.as_ref() == Some(session);
    if never_this_sessions || (message.to_device.is_none() && message.offered_session().is_none()) {
        return Ok(());
    }
    let device = shared.core.device_id();
    // A session that is not in the list any more has no named session, and
    // is offered nothing that names one.
    let named = shared.sessions.named(session);
    let offered = named
        .as_ref()
        .is_some_and(|named| targets::is_offered_to(&message, device, named.as_str()));
    if offered {
        return Ok(());
    }
    let own_list = lists::stored(&shared.core, shared.core.handle())
        .await
        .ok()
        .flatten();
    let refusal = targets::refusal_for_session(
        &message,
        device,
        named.as_ref().map(|named| named.as_str()),
        own_list.as_ref().map(lists::Verified::list),
    );
    Err(refusal.unwrap_or_else(|| forbidden("this message is not offered to this session")))
}

/// What a client gave for a message it wants sent.
struct Content {
    /// The Markdown body.
    body: String,
    /// The files to attach, as paths.
    files: Vec<PathBuf>,
    /// The folder a command asked to be kept to.
    asked_for: Option<PathBuf>,
    /// The device id a person approved the message for, where it is sent.
    device: Option<String>,
    /// Own-account `shared` setting (`None` on reply inherits answered flag).
    shared: Option<bool>,
    /// True when the client says that a person approved the message where
    /// it is sent, just now (`send.approved`).
    approved_where_sent: bool,
    /// The id such a message is to have, when the client made it.
    made_id: Option<MessageId>,
}

/// `send` and `reply`: composes the message, and answers `sent` when the
/// hub has taken it within [`crate::daemon::Options::send_wait`], and
/// `queued` when the daemon is still trying (section 10, Tools).
///
/// The message is composed in a task of its own, and the outbox sends it,
/// whether or not the client is still there to hear of it.
async fn submit(
    shared: &Arc<Shared>,
    role: &Role,
    kind: Kind,
    content: Content,
) -> Result<SendOutcome, IpcError> {
    let Content {
        body,
        files,
        asked_for,
        device,
        shared: shared_flag,
        approved_where_sent,
        made_id,
    } = content;
    let (restrict_to, sent_by_session, from_session) = match role {
        // A person at the terminal may send any file. A command may still
        // ask to be kept to a folder.
        Role::Cli => (asked_for, None, None),
        // Section 10, "Other rules": a session sends files from its own
        // working directory only, whatever its request says.
        Role::Session(session) => {
            let folder = working_directory(shared, session, !files.is_empty())?;
            // Section 7, Targets: "A client writes `from_session` whenever a
            // session sends".
            let named = shared
                .sessions
                .named(session)
                .map(|named| named.to_string());
            (Some(folder), Some(session.clone()), named)
        }
        // Section 14, "What the tools do differently": a chat has no working
        // directory on the web device, so it sends no file.
        Role::Web(session) => {
            if !files.is_empty() {
                return Err(invalid(NO_FILES_FROM_A_CHAT));
            }
            // Section 14, Sessions: "what it sends carries its named
            // session's id in `from_session`".
            let named = shared
                .sessions
                .named(session)
                .map(|named| named.to_string());
            (None, Some(session.clone()), named)
        }
    };
    // Section 7: a claimed message is reported on, and closed, by the
    // session that holds it. On a web device the device holds it, and each
    // of its chats may report on it (section 14).
    let must_hold = match (role, &kind) {
        (
            Role::Session(_) | Role::Web(_),
            Kind::Reply {
                to,
                status: Some(Status::Working | Status::Done | Status::Declined | Status::Failed),
            },
        ) => Some((to.clone(), role.clone())),
        _ => None,
    };
    let draft = Draft {
        kind,
        body,
        files,
        restrict_to,
        sent_by_session,
        from_session,
        device,
        shared: shared_flag,
    };
    let composing = {
        let shared = shared.clone();
        async move {
            // Who holds the message does not change between the check and
            // the queueing of the reply.
            let _claims = match &must_hold {
                Some(_) => Some(shared.claims.lock().await),
                None => None,
            };
            if let Some((answered, asking)) = &must_hold {
                holds(&shared, answered, asking).await?;
            }
            let id = if approved_where_sent {
                send::compose_approved_as(&shared.core, draft, made_id, Now::system()).await?
            } else {
                send::compose(&shared.core, draft, Now::system()).await?
            };
            // The outbox tries it at once.
            shared.outbox.wake();
            Ok::<_, IpcError>(id)
        }
    };
    let id = shared
        .operations
        .run(composing)
        .await
        .ok_or_else(stopping)??;
    let state = sent_within(shared, &id, shared.options.send_wait).await?;
    Ok(SendOutcome { id, state })
}

/// The folder a session may send files from: the working directory its
/// `hello` named.
///
/// A path that is not absolute names no folder of the session's. It would
/// be read from the daemon's own working directory, which is the handoff
/// folder, so a session that gave one sends no files.
fn working_directory(
    shared: &Shared,
    session: &SessionId,
    with_files: bool,
) -> Result<PathBuf, IpcError> {
    let folder = shared
        .sessions
        .working_directory(session)
        .ok_or_else(|| IpcError::new(ErrorCode::Internal, "this session is not connected"))?;
    if with_files && !folder.is_absolute() {
        return Err(invalid(
            "the working directory of this session is not known, so no file can be sent from \
             it. To send a file, run `handoff send` in a terminal.",
        ));
    }
    Ok(folder)
}

/// What a chat of the web device is told when it names files.
const NO_FILES_FROM_A_CHAT: &str = "a chat has no working directory on the web device, so it can \
send no file. To send a file, run `handoff send` in a terminal.";

/// What a chat of the web device is told about a message the device does not
/// hold by an approval of its owner.
const NOT_HELD_BY_THE_WEB_DEVICE: &str = "the web device does not hold that message: its owner \
has to accept it first, in the card, on the device's approval page or at its terminal";

/// True for a message a chat of the web device may work on (section 14): the
/// device itself holds it, which only an approval of its owner at the device
/// brings about, and the chat did not send it itself (section 7, "Own
/// sessions"). A message that a session of an agent tool holds is not among
/// them.
fn held_for_chats(message: &Message, chat: &SessionId) -> bool {
    message.holder == Holder::Device && message.sent_by_session.as_ref() != Some(chat)
}

/// Refuses a session that does not hold the message `answered` itself, and a
/// chat of the web device when that device does not hold it. A message this
/// device does not know is left to the engine, which says so in its own
/// words.
async fn holds(shared: &Shared, answered: &MessageId, asking: &Role) -> Result<(), IpcError> {
    let message = stored(shared, answered)
        .await
        .map_err(contacts::store_failed)?;
    match (message, asking) {
        (Some(message), Role::Session(session))
            if message.shared && message.direction == Direction::Own =>
        {
            offered_to(shared, asking, answered).await?;
            if message.sent_by_session.as_ref() == Some(session) {
                return Err(accept::not_found());
            }
            if message.hub_state == MessageState::Claimed
                && message.phase != Phase::Closed
                && message.expires_at > shared.now()
            {
                Ok(())
            } else {
                Err(forbidden(
                    "claim the `shared` message first: it must currently be claimed by this \
                     account",
                ))
            }
        }
        (Some(message), Role::Session(session))
            if message.holder != Holder::Session(session.clone()) =>
        {
            Err(forbidden(
                "accept the message first: only the session that holds it can report on it or \
                 close it",
            ))
        }
        (Some(message), Role::Web(chat))
            if message.shared && message.direction == Direction::Own =>
        {
            offered_to(shared, asking, answered).await?;
            if message.sent_by_session.as_ref() == Some(chat) {
                return Err(accept::not_found());
            }
            if message.hub_state == MessageState::Claimed
                && message.phase != Phase::Closed
                && message.expires_at > shared.now()
            {
                Ok(())
            } else {
                Err(forbidden(NOT_HELD_BY_THE_WEB_DEVICE))
            }
        }
        (Some(message), Role::Web(chat)) => {
            // Section 14, Sessions: a chat works only on what is offered to
            // a session with its label, also among what the device holds.
            offered_to(shared, asking, answered).await?;
            if held_for_chats(&message, chat) {
                Ok(())
            } else {
                Err(forbidden(NOT_HELD_BY_THE_WEB_DEVICE))
            }
        }
        _ => Ok(()),
    }
}

/// Waits until the hub has taken a queued message, the message was given
/// up, or `wait` has passed. Only the waiting has a limit: the outbox goes
/// on trying whatever this answers.
async fn sent_within(
    shared: &Shared,
    id: &MessageId,
    wait: Duration,
) -> Result<SendState, IpcError> {
    let deadline = Instant::now() + wait;
    loop {
        let tried = shared.outbox.tried();
        tokio::pin!(tried);
        // From here on, a try that ends is not missed.
        tried.as_mut().enable();
        let entry = async {
            let mut tx = shared.core.store().begin().await?;
            tx.outbox_entry(id).await
        };
        let entry: Result<_, StoreError> = entry.await;
        match entry.map(|entry| send::progress_of(entry.as_ref())) {
            Ok(Progress::OnHub) => return Ok(SendState::Sent),
            Ok(Progress::Unsent { reason }) => return Err(not_sent(id, &reason)),
            // A store that cannot be read says nothing against that: the
            // message was queued, and the outbox goes on trying.
            Ok(Progress::Queued) | Err(_) => {}
        }
        tokio::select! {
            () = &mut tried => {}
            () = tokio::time::sleep_until(deadline) => return Ok(SendState::Queued),
        }
    }
}

/// What `send` and `reply` answer for a message that was given up before
/// the hub took it: it was not sent, and never will be. `reason` is the
/// code the engine kept: one of its own words, or an error code of the hub.
///
/// The message stays listed, as `unsent`, so the answer names its id.
fn not_sent(id: &MessageId, reason: &str) -> IpcError {
    let (code, why) = match reason {
        codes::NOT_CONTACTS => (
            ErrorCode::NotContacts,
            "that account is not a contact of yours any more".to_owned(),
        ),
        codes::CLOSED => (
            ErrorCode::Closed,
            "the message it answers is already closed, cancelled or expired".to_owned(),
        ),
        codes::FORBIDDEN => (
            ErrorCode::Forbidden,
            "this account may not send that reply".to_owned(),
        ),
        reasons::EXPIRED => (
            ErrorCode::Closed,
            "it expired before the hub took it".to_owned(),
        ),
        reasons::TARGET_GONE => (
            ErrorCode::Invalid,
            "the device it names is not on the recipient's verified device list".to_owned(),
        ),
        reasons::NO_PREKEYS | reasons::BAD_PREKEYS => (
            ErrorCode::Hub,
            format!(
                "a device of the recipient has no usable keys on the hub, so it cannot be \
                 reached ({reason})"
            ),
        ),
        reasons::OUTBOX_FILES | reasons::DAMAGED | reasons::NOT_SENT => (
            ErrorCode::Internal,
            format!("what this device kept of it can no longer be sent ({reason})"),
        ),
        "" => (ErrorCode::Hub, "the hub refused it".to_owned()),
        other => (ErrorCode::Hub, format!("the hub refused it: {other}")),
    };
    IpcError::new(
        code,
        format!("the message was not sent: {why}. It is listed as unsent, with the id {id}"),
    )
}

/// What a chat of the web device is told when it asks the device to claim a
/// message for it (section 14, "Approving on the web").
fn a_chat_cannot_approve() -> IpcError {
    IpcError::new(
        ErrorCode::ApprovalNeeded,
        "a chat of the web device cannot approve a message. Its owner approves it in the card, \
         on the device's approval page or at its terminal. Nothing was claimed",
    )
}

/// The approval a client says its `accept` rests on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestingOn {
    /// The client asked a person itself, who said yes.
    Asked,
    /// A person approved the message at the terminal of this device
    /// (`taking_over`).
    Terminal,
    /// A person of this account approved the message where it was sent
    /// (`accept.approved_where_sent`).
    WhereSent,
    /// Standing approval verified under lock (`accept.approved` /
    /// `handoff_read_approved`): terminal approval, `approved: sender`,
    /// active `approved_threads` lease, or local `trust own-account`.
    Standing,
}

/// `accept`: claims the message for this connection and returns its content
/// (section 7, "Accepting is approval plus claim"). The client has obtained
/// a person's approval for exactly this message first (`protocol`).
///
/// A claim is held by the device for a command, and by the session for a
/// session. The engine decides what each may take.
///
/// `resting_on` is the approval the client says the accept rests on. A
/// session that asked nobody says which approval it counts on, and the
/// engine then looks again whether that approval still stands, in one step
/// with the claim (section 7, "An approval ends with its claim" and
/// "Approved where it was sent").
async fn accept_message(
    shared: &Arc<Shared>,
    role: &Role,
    id: MessageId,
    resting_on: RestingOn,
) -> Result<Accepted, IpcError> {
    // Section 14, "Approving on the web": a chat approves nothing and claims
    // nothing. It is given what the device holds by its owner's approval,
    // and a request of a chat that says it asked a person itself is refused
    // whatever else it says.
    let chat = match role {
        Role::Web(_) if resting_on == RestingOn::Asked => {
            return Err(a_chat_cannot_approve());
        }
        Role::Web(chat) => Some(Holder::Session(chat.clone())),
        Role::Cli | Role::Session(_) => None,
    };
    let holder = role.holder();
    let work = {
        let shared = shared.clone();
        async move {
            let _claims = shared.claims.lock().await;
            let (core, now) = (&shared.core, Now::system());
            let accepted = match (&chat, resting_on) {
                // Section 14: a chat reads what the device holds by its
                // owner's approval there.
                (Some(chat), RestingOn::Terminal) => {
                    accept::read_approved(core, &id, chat, now).await
                }
                // Section 7, "Approved where it was sent", on a web device:
                // the device accepts on its own record of that approval, as
                // it does when its owner accepts on its page, and the chat
                // reads what the device then holds. The claim stays with the
                // device (section 14).
                (Some(chat), RestingOn::WhereSent) => {
                    accept::accept_approved_where_sent_for_a_chat(core, &id, chat, now).await
                }
                // A chat cannot say that it asked a person itself.
                (Some(_), RestingOn::Asked) => Err(a_chat_cannot_approve()),
                (Some(chat), RestingOn::Standing) => {
                    accept::accept_approved(core, &id, &Holder::Device, chat, now).await
                }
                (None, RestingOn::Asked) => accept::accept(core, &id, &holder, now).await,
                (None, RestingOn::Terminal) => accept::take_over(core, &id, &holder, now).await,
                (None, RestingOn::WhereSent) => {
                    accept::accept_approved_where_sent(core, &id, &holder, now).await
                }
                (None, RestingOn::Standing) => {
                    accept::accept_approved(core, &id, &holder, &holder, now).await
                }
            };
            // Whatever came of it: a message that was claimed waits no
            // longer, and one whose claim was given back waits again.
            shared.refresh_notices().await;
            if let Ok(ref got) = accepted {
                shared.notify_event(&got.id, &got.thread);
            }
            accepted
        }
    };
    shared.operations.run(work).await.ok_or_else(stopping)?
}

/// `release`: gives a claimed message back (section 9, `release`). A session
/// gives back only what it holds itself. A command gives back what the
/// device holds, and what any session on this device holds.
///
/// A chat of the web device gives back what that device holds itself
/// (section 14), and nothing that a session of an agent tool holds.
async fn release(shared: &Arc<Shared>, role: &Role, id: MessageId) -> Result<Released, IpcError> {
    let holder = role.holder();
    let chat = match role {
        Role::Web(chat) => Some(chat.clone()),
        Role::Cli | Role::Session(_) => None,
    };
    let work = {
        let shared = shared.clone();
        let role = role.clone();
        async move {
            let _claims = shared.claims.lock().await;
            if let Some(chat) = &chat {
                // Section 14, Sessions: a chat gives back only what is
                // offered to a session with its label.
                offered_to(&shared, &role, &id).await?;
                let message = stored(&shared, &id).await.map_err(contacts::store_failed)?;
                match message {
                    Some(message) if held_for_chats(&message, chat) => {}
                    // A message it sent itself is none it is shown.
                    Some(message) if message.sent_by_session.as_ref() == Some(chat) => {
                        return Err(accept::not_found());
                    }
                    Some(_) => return Err(forbidden(NOT_HELD_BY_THE_WEB_DEVICE)),
                    // The engine says in its own words that there is none.
                    None => {}
                }
            } else if matches!(role, Role::Session(_)) {
                let message = stored(&shared, &id).await.map_err(contacts::store_failed)?;
                if matches!(message, Some(ref m) if m.shared && m.direction == Direction::Own) {
                    offered_to(&shared, &role, &id).await?;
                }
            }
            give_back(&shared, &id, &holder).await
        }
    };
    shared.operations.run(work).await.ok_or_else(stopping)?
}

/// Gives one message back for `holder`, with `accept::release`, and tells
/// the sessions that it waits again (section 7: "the recipient's other
/// sessions are notified again"). The session that gave it back knows. When
/// nobody held the message here, nothing has changed and nobody is told.
///
/// The caller holds the lock on claims, so who holds the message is still
/// what is read here when the engine acts.
async fn give_back(shared: &Shared, id: &MessageId, holder: &Holder) -> Result<Released, IpcError> {
    let was_held = matches!(
        stored(shared, id).await,
        Ok(Some(message)) if message.holder != Holder::Nobody
    );
    let released = accept::release(&shared.core, id, holder).await?;
    shared.refresh_notices().await;
    if let Ok(Some(message)) = stored(shared, id).await {
        shared.notify_event(&message.id, &message.thread);
    }
    if was_held
        && released.state == MessageState::Waiting
        && let Ok(Some(message)) = stored(shared, id).await
        && message.phase == Phase::Pending
        && message.expires_at > shared.now()
    {
        let gave_it_back = match holder {
            Holder::Session(session) => Some(session),
            Holder::Device | Holder::Nobody => None,
        };
        shared
            .sessions
            .announce_except(&message, shared.core.device_id(), gave_it_back);
    }
    Ok(released)
}

/// Call site 1, when a session's connection ends: every message the session
/// holds is given back with `accept::release`.
///
/// A message the hub cannot be reached for stays claimed there. The session
/// is gone, and its heartbeat with it, so the hub gives that message back
/// itself when the lease has run out (section 7, Lease).
async fn release_what_it_holds(shared: &Arc<Shared>, session: &SessionId) {
    // A device that left its account no longer talks to the hub.
    if shared.link.is_revoked() {
        return;
    }
    let holder = Holder::Session(session.clone());
    let work = {
        let shared = shared.clone();
        async move {
            let _claims = shared.claims.lock().await;
            let held = async {
                let mut tx = shared.core.store().begin().await?;
                tx.messages_held_by(&holder).await
            };
            let held: Result<Vec<Message>, StoreError> = held.await;
            let Ok(held) = held else {
                tracing::warn!(
                    reason = "store_failed",
                    "what a session held was not given back"
                );
                return;
            };
            for message in held {
                match give_back(&shared, &message.id, &holder).await {
                    Ok(_) => tracing::info!(
                        reason = "released",
                        "a message was given back because its session ended"
                    ),
                    Err(error) => tracing::warn!(
                        reason = "release_failed",
                        code = ?error.code,
                        "a message a session held was not given back"
                    ),
                }
            }
        }
    };
    // The daemon may be on its way out: then nothing is given back, and
    // the lease covers it.
    let _ = shared.operations.run(work).await;
}

/// Snapshot of the target resolved at the start of `Call::Wait`.
struct WaitTarget {
    seed: Message,
    thread_root: MessageId,
    initial_state: LineState,
}

/// Waits via daemon push for a matching waiting message, reply, or state
/// change (`Call::Wait`), returning metadata and notices only (never
/// unapproved bodies). Timeout is clamped to `1..=300` seconds.
async fn wait_for(
    shared: &Arc<Shared>,
    role: &Role,
    id: Option<MessageId>,
    timeout_secs: u64,
) -> Result<WaitResult, IpcError> {
    let wait_duration = Duration::from_secs(timeout_secs.clamp(1, 300));
    let deadline = Instant::now() + wait_duration;
    // Subscribe BEFORE scanning the store so no event is missed in between.
    let mut rx = shared.subscribe_events();

    let session_named = role
        .session()
        .and_then(|s| shared.sessions.named(s))
        .map(|n| n.to_string());
    let own_list = lists::stored(&shared.core, shared.core.handle())
        .await
        .ok()
        .flatten()
        .map(|v| v.list().clone());

    let target = match &id {
        Some(target_id) => {
            let mut tx = shared
                .core
                .store()
                .begin()
                .await
                .map_err(contacts::store_failed)?;
            let Some(seed) = tx
                .message(target_id)
                .await
                .map_err(contacts::store_failed)?
            else {
                return Err(accept::not_found());
            };
            if seed.phase == Phase::Rejected {
                return Err(accept::not_found());
            }
            if let Some(session) = role.session()
                && seed.direction.is_incoming()
                && seed.sent_by_session.as_ref() != Some(session)
                && let Some(refusal) = targets::refusal_for_session(
                    &seed,
                    shared.core.device_id(),
                    session_named.as_deref(),
                    own_list.as_ref(),
                )
            {
                return Err(refusal);
            }
            let thread_root = threads::shown(&mut tx, &seed)
                .await
                .map_err(contacts::store_failed)?
                .thread;
            let outbox = tx
                .outbox_entry(target_id)
                .await
                .map_err(contacts::store_failed)?;
            let initial_state = threads::line_state_of(&seed, outbox.as_ref(), shared.now());
            Some(WaitTarget {
                seed,
                thread_root,
                initial_state,
            })
        }
        None => None,
    };

    let mut changed_ids: BTreeSet<MessageId> = BTreeSet::new();
    loop {
        if let Some(result) = wait_scan(
            shared,
            role,
            target.as_ref(),
            session_named.as_deref(),
            own_list.as_ref(),
            &changed_ids,
        )
        .await?
        {
            return Ok(result);
        }

        tokio::select! {
            recv = rx.recv() => match recv {
                Ok(event) => {
                    let relevant = match (&id, &target) {
                        (Some(tid), Some(t)) => {
                            event.id == *tid
                                || event.thread == t.thread_root
                                || event.thread == *tid
                        }
                        _ => true,
                    };
                    if relevant {
                        changed_ids.insert(event.id);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if let Some(tid) = &id {
                        changed_ids.insert(tid.clone());
                    }
                }
                Err(broadcast::error::RecvError::Closed) => {
                    return Ok(WaitResult {
                        matched: false,
                        notices: Vec::new(),
                    });
                }
            },
            () = tokio::time::sleep_until(deadline) => {
                return Ok(WaitResult {
                    matched: false,
                    notices: Vec::new(),
                });
            }
        }
    }
}

async fn wait_scan(
    shared: &Shared,
    role: &Role,
    target: Option<&WaitTarget>,
    session_named: Option<&str>,
    own_list: Option<&handoff_core::devicelist::DeviceList>,
    changed_ids: &BTreeSet<MessageId>,
) -> Result<Option<WaitResult>, IpcError> {
    let core = &shared.core;
    let this_device = core.device_id();
    let now = shared.now();
    let mut tx = core.store().begin().await.map_err(contacts::store_failed)?;
    let waiting = notices::waiting(&mut tx, now)
        .await
        .map_err(contacts::store_failed)?;
    let approved_set = accept::approved_where_sent_among(&mut tx, &waiting, this_device)
        .await
        .map_err(contacts::store_failed)?;

    let mut matched: Vec<WaitNotice> = Vec::new();
    let mut matched_ids: BTreeSet<MessageId> = BTreeSet::new();

    for m in &waiting {
        if !targets::is_offered_here(m, this_device) {
            continue;
        }
        if role.session().is_some()
            && !threads::visible_to_role(m, this_device, role, session_named, own_list)
        {
            continue;
        }
        if m.sent_by_session.as_ref() == role.session() && role.session().is_some() {
            continue;
        }
        let shown = threads::shown(&mut tx, m)
            .await
            .map_err(contacts::store_failed)?;
        if let Some(t) = target {
            if !threads::between_the_same_accounts(&t.seed, m) || shown.thread != t.thread_root {
                continue;
            }
            if m.id == t.seed.id
                && m.direction == Direction::Own
                && m.from_device == *this_device
                && !changed_ids.contains(&m.id)
            {
                continue;
            }
        }
        let outbox = tx
            .outbox_entry(&m.id)
            .await
            .map_err(contacts::store_failed)?;
        let approved = m.hub_state == MessageState::Waiting && approved_set.contains(&m.id);
        matched_ids.insert(m.id.clone());
        matched.push(threads::wait_notice_of(
            core.address(),
            m,
            &shown,
            outbox.as_ref(),
            approved,
            now,
        ));
    }

    if let Some(t) = target {
        for cid in changed_ids {
            if matched_ids.contains(cid) {
                continue;
            }
            let Some(m) = tx.message(cid).await.map_err(contacts::store_failed)? else {
                continue;
            };
            if m.phase == Phase::Rejected {
                continue;
            }
            if role.session().is_some()
                && !threads::visible_to_role(&m, this_device, role, session_named, own_list)
            {
                continue;
            }
            let shown = threads::shown(&mut tx, &m)
                .await
                .map_err(contacts::store_failed)?;
            let outbox = tx
                .outbox_entry(&m.id)
                .await
                .map_err(contacts::store_failed)?;
            let current_state = threads::line_state_of(&m, outbox.as_ref(), now);
            let is_seed_change = m.id == t.seed.id && current_state != t.initial_state;
            let is_thread_reply = m.id != t.seed.id
                && threads::between_the_same_accounts(&t.seed, &m)
                && shown.thread == t.thread_root;
            if is_seed_change || is_thread_reply {
                matched_ids.insert(m.id.clone());
                matched.push(threads::wait_notice_of(
                    core.address(),
                    &m,
                    &shown,
                    outbox.as_ref(),
                    false,
                    now,
                ));
            }
        }
    }

    if matched.is_empty() {
        Ok(None)
    } else {
        matched.sort_by(|a, b| a.created.cmp(&b.created).then_with(|| a.id.cmp(&b.id)));
        Ok(Some(WaitResult {
            matched: true,
            notices: matched,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    async fn lines_of(input: &[u8], capacity: usize) -> Vec<(LineEnd, Vec<u8>)> {
        let mut reader = BufReader::with_capacity(capacity, input);
        let mut line = Vec::new();
        let mut seen = Vec::new();
        loop {
            let end = read_line(&mut reader, &mut line).await.unwrap();
            seen.push((end, std::mem::take(&mut line)));
            if end != LineEnd::Complete {
                return seen;
            }
        }
    }

    fn found(matched: bool) -> Result<WaitResult, IpcError> {
        Ok(WaitResult {
            matched,
            notices: Vec::new(),
        })
    }

    fn matched(answer: Response) -> (u64, bool) {
        let id = answer.id;
        (id, answer.into_result::<WaitResult>().unwrap().matched)
    }

    /// Every wait gets exactly one answer: what it found, or a result that
    /// matched nothing when it was ended first.
    #[tokio::test]
    async fn a_wait_gets_one_answer_what_it_found_or_nothing_when_it_was_ended() {
        let mut waits = Waits::new();
        waits.begin_with(3, async { found(true) });
        waits.begin_with(4, std::future::pending());
        assert_eq!(matched(waits.next_over().await), (3, true));
        // The one that still waits is ended: its answer says so.
        assert_eq!(matched(waits.end(4).unwrap()), (4, false));
        // Neither is under way any more, and nothing more comes.
        assert!(waits.end(3).is_none() && waits.end(4).is_none());
        assert!(waits.under_way.is_empty());
        let nothing = tokio::time::timeout(Duration::from_millis(50), waits.next_over());
        assert!(nothing.await.is_err());
    }

    /// A client chooses its request ids. A wait is over, and before its
    /// answer is written the client ends it and begins another under the
    /// same id. The answer the first one left is not taken for the second
    /// one's, and the second stays under way.
    #[tokio::test]
    async fn what_an_ended_wait_left_is_not_taken_for_the_wait_that_began_under_its_id() {
        let mut waits = Waits::new();
        waits.begin_with(7, async { found(true) });
        // The first is over: what it found is on its way to be written.
        while waits.answers.is_empty() {
            tokio::task::yield_now().await;
        }
        assert_eq!(matched(waits.end(7).unwrap()), (7, false));
        waits.begin_with(7, std::future::pending());

        let nothing = tokio::time::timeout(Duration::from_millis(50), waits.next_over());
        assert!(
            nothing.await.is_err(),
            "what the first wait found was written as the second one's answer"
        );
        assert_eq!(
            waits.under_way.len(),
            1,
            "the second wait is still under way"
        );
        // The second gets its own answer when it is ended.
        assert_eq!(matched(waits.end(7).unwrap()), (7, false));
    }

    /// The waits of a connection end with it.
    #[tokio::test]
    async fn the_waits_of_a_connection_end_with_it() {
        let (ended, mut seen) = mpsc::unbounded_channel::<()>();
        struct Tells(mpsc::UnboundedSender<()>);
        impl Drop for Tells {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let mut waits = Waits::new();
        for id in 1..=2 {
            let tells = Tells(ended.clone());
            waits.begin_with(id, async move {
                let _tells = tells;
                std::future::pending().await
            });
        }
        drop(waits);
        // Each task was stopped, and what it held was dropped.
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(10), seen.recv())
                .await
                .expect("a wait went on after its connection ended")
                .unwrap();
        }
    }

    #[tokio::test]
    async fn lines_are_split_at_line_feeds_whatever_the_size_of_the_reads() {
        for capacity in [1, 2, 3, 7, 8192] {
            let seen = lines_of(b"one\n\ntwo two\nthree", capacity).await;
            assert_eq!(
                seen,
                [
                    (LineEnd::Complete, b"one".to_vec()),
                    (LineEnd::Complete, b"".to_vec()),
                    (LineEnd::Complete, b"two two".to_vec()),
                    // Cut off by the end of the connection: not a request.
                    (LineEnd::Closed, b"three".to_vec()),
                ],
                "capacity {capacity}"
            );
        }
        assert_eq!(lines_of(b"", 16).await, [(LineEnd::Closed, Vec::new())]);
    }

    #[tokio::test]
    async fn a_line_of_exactly_the_limit_is_read_and_one_byte_more_is_too_long() {
        let mut exact = vec![b'a'; MAX_LINE_BYTES];
        exact.push(b'\n');
        exact.extend_from_slice(b"next\n");
        let seen = lines_of(&exact, 8192).await;
        assert_eq!(seen[0].0, LineEnd::Complete);
        assert_eq!(seen[0].1.len(), MAX_LINE_BYTES);
        assert_eq!(seen[1], (LineEnd::Complete, b"next".to_vec()));

        let mut over = vec![b'a'; MAX_LINE_BYTES + 1];
        over.push(b'\n');
        let seen = lines_of(&over, 8192).await;
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, LineEnd::TooLong);

        // A line that never ends is given up as soon as it is too long,
        // and is not read to its end first.
        let endless = vec![b'a'; MAX_LINE_BYTES * 3];
        let mut reader = BufReader::with_capacity(8192, endless.as_slice());
        let mut line = Vec::new();
        assert_eq!(
            read_line(&mut reader, &mut line).await.unwrap(),
            LineEnd::TooLong
        );
        assert!(line.len() <= MAX_LINE_BYTES + 8192, "{}", line.len());
    }

    #[tokio::test]
    async fn a_read_that_is_dropped_half_way_loses_nothing() {
        let (mut client, daemon) = tokio::io::duplex(64);
        let mut reader = BufReader::new(daemon);
        let mut line = Vec::new();

        client.write_all(b"the first ha").await.unwrap();
        // The line is not complete, so this read waits, and is dropped.
        let waited = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            read_line(&mut reader, &mut line),
        )
        .await;
        assert!(waited.is_err(), "the read should still be waiting");

        client.write_all(b"lf and the rest\nnext\n").await.unwrap();
        assert_eq!(
            read_line(&mut reader, &mut line).await.unwrap(),
            LineEnd::Complete
        );
        assert_eq!(line, b"the first half and the rest");
        line.clear();
        assert_eq!(
            read_line(&mut reader, &mut line).await.unwrap(),
            LineEnd::Complete
        );
        assert_eq!(line, b"next");
    }

    #[test]
    fn a_line_is_a_request_or_bad_with_the_id_that_could_be_read() {
        let id_of = |line: &str| match parse(line.as_bytes()) {
            Parsed::Request(request) => panic!("{line} was read as {request:?}"),
            Parsed::Bad { id } => id,
        };
        assert!(matches!(
            parse(br#"{"id":7,"method":"status"}"#),
            Parsed::Request(Request {
                id: 7,
                call: Call::Status
            })
        ));
        assert!(matches!(
            parse(br#"{"id":1,"method":"hello","params":{"role":"cli"}}"#),
            Parsed::Request(Request {
                id: 1,
                call: Call::Hello(Hello::Cli)
            })
        ));
        // An unknown method and wrong parameters keep their id.
        assert_eq!(id_of(r#"{"id":9,"method":"no.such.method"}"#), 9);
        assert_eq!(
            id_of(r#"{"id":10,"method":"accept","params":{"id":"x"}}"#),
            10
        );
        assert_eq!(id_of(r#"{"id":11}"#), 11);
        // Without an id that can be read, the answer goes under 0.
        assert_eq!(id_of(r#"{"method":"status"}"#), 0);
        assert_eq!(id_of(r#"{"id":"seven","method":"status"}"#), 0);
        assert_eq!(id_of(r#"{"id":-1,"method":"status"}"#), 0);
        assert_eq!(id_of("not json"), 0);
        assert_eq!(id_of(""), 0);
        assert_eq!(id_of("[1,2,3]"), 0);
        assert_eq!(id_of("\u{fffd}\u{0}"), 0);
    }

    #[test]
    fn the_requests_that_need_the_hub_are_the_ones_that_talk_to_it() {
        use handoff_core::ids::{DeviceId, Handle, MessageId};

        use crate::daemon::protocol::{ReplyParams, SendParams};

        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let with_hub = [
            Call::Invite,
            Call::ContactsCheck {
                link: String::new(),
            },
            Call::ContactsAdd {
                link: String::new(),
                approved: Handle::parse("elena").unwrap(),
            },
            Call::ContactsApprove {
                id: handoff_core::invite::InviteId::parse("0123456789abcdef0123456789abcdef")
                    .unwrap(),
                approved: Handle::parse("elena").unwrap(),
            },
            Call::ContactsRemove {
                handle: Handle::parse("elena").unwrap(),
            },
            Call::Send(SendParams {
                to: String::new(),
                subject: String::new(),
                body: String::new(),
                files: Vec::new(),
                restrict_to: None,
                device: None,
                shared: false,
            }),
            Call::Reply(ReplyParams {
                id: id.clone(),
                body: String::new(),
                status: None,
                files: Vec::new(),
                restrict_to: None,
                shared: None,
            }),
            Call::Accept {
                id: id.clone(),
                taking_over: false,
            },
            Call::Accept {
                id: id.clone(),
                taking_over: true,
            },
            Call::AcceptApprovedWhereSent { id: id.clone() },
            Call::AcceptApproved { id: id.clone() },
            Call::Release { id: id.clone() },
            Call::DevicesContactsAdded {
                device: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            },
            Call::DevicesResignPins {
                revoked: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
                remove: Vec::new(),
            },
        ];
        for call in &with_hub {
            assert!(needs_the_hub(call), "{call:?}");
        }
        // What the store and the folder answer by themselves.
        let without = [
            Call::Hello(Hello::Cli),
            Call::Status,
            Call::ContactsList,
            Call::ContactsDecline {
                id: handoff_core::invite::InviteId::parse("0123456789abcdef0123456789abcdef")
                    .unwrap(),
            },
            Call::Inbox,
            Call::Describe { id: id.clone() },
            Call::Show { id: id.clone() },
            Call::Thread { id: id.clone() },
            Call::Wait {
                id: Some(id),
                timeout_secs: 60,
            },
            Call::WaitCancel { request: 3 },
            Call::Clean,
            Call::DevicesList,
            Call::Doctor,
            Call::TrustOwnAccount { enabled: None },
            Call::TrustOwnAccount {
                enabled: Some(true),
            },
            Call::SetPresence {
                activity: Some(handoff_core::api::SessionActivity::Working),
                summary: Some("indexing".to_owned()),
            },
        ];
        for call in &without {
            assert!(!needs_the_hub(call), "{call:?}");
        }
    }

    #[test]
    fn a_command_claims_for_the_device_and_a_session_for_itself() {
        assert_eq!(Role::Cli.holder(), Holder::Device);
        let session = SessionId::parse("ses_7k2m9q4x1c8p").unwrap();
        assert_eq!(
            Role::Session(session.clone()).holder(),
            Holder::Session(session.clone())
        );
        assert_eq!(Role::Cli.asker(), Holder::Device);
        assert_eq!(
            Role::Session(session.clone()).asker(),
            Holder::Session(session.clone())
        );
        assert_eq!(Role::Cli.session(), None);
        assert_eq!(Role::Session(session.clone()).session(), Some(&session));
    }

    /// Section 14: on a web device the claim stays with the device. A chat
    /// works on what the device holds, and is asked about as the session it
    /// is.
    #[test]
    fn a_chat_of_the_web_device_works_on_what_the_device_holds() {
        use crate::store::testing::{Party, message};

        let chat = SessionId::parse("ses_7k2m9q4x1c8p").unwrap();
        let other = SessionId::parse("ses_000000000001").unwrap();
        let role = Role::Web(chat.clone());
        assert_eq!(role.holder(), Holder::Device);
        assert_eq!(role.asker(), Holder::Session(chat.clone()));
        assert_eq!(role.session(), Some(&chat));

        let (sender, me) = (Party::new("elena"), Party::new("finley"));
        let mut held = message(
            &sender,
            &me,
            crate::store::Direction::Incoming,
            1,
            "2026-11-23T10:15:00Z",
        );
        // Nobody holds it: the owner has not approved it.
        held.holder = Holder::Nobody;
        assert!(!held_for_chats(&held, &chat));
        // The device holds it.
        held.holder = Holder::Device;
        assert!(held_for_chats(&held, &chat));
        assert!(held_for_chats(&held, &other));
        // A session of an agent tool holds it: that is not the chat's.
        held.holder = Holder::Session(other.clone());
        assert!(!held_for_chats(&held, &chat));
        held.holder = Holder::Session(chat.clone());
        assert!(!held_for_chats(&held, &chat));
        // What the chat sent to its own account is not offered to it.
        held.holder = Holder::Device;
        held.sent_by_session = Some(chat.clone());
        assert!(!held_for_chats(&held, &chat));
        assert!(held_for_chats(&held, &other));
    }

    #[test]
    fn a_message_that_was_given_up_is_answered_with_its_reason_and_its_id() {
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        for (reason, code) in [
            (codes::NOT_CONTACTS, ErrorCode::NotContacts),
            (codes::CLOSED, ErrorCode::Closed),
            (codes::FORBIDDEN, ErrorCode::Forbidden),
            (reasons::EXPIRED, ErrorCode::Closed),
            (reasons::TARGET_GONE, ErrorCode::Invalid),
            (reasons::NO_PREKEYS, ErrorCode::Hub),
            (reasons::BAD_PREKEYS, ErrorCode::Hub),
            (reasons::OUTBOX_FILES, ErrorCode::Internal),
            (reasons::DAMAGED, ErrorCode::Internal),
            (reasons::NOT_SENT, ErrorCode::Internal),
            // What the hub refuses for any other reason keeps the hub's code.
            (codes::BAD_REQUEST, ErrorCode::Hub),
            (codes::TOO_LARGE, ErrorCode::Hub),
            (codes::UNAUTHORIZED, ErrorCode::Hub),
            ("a_code_of_a_newer_hub", ErrorCode::Hub),
            ("", ErrorCode::Hub),
        ] {
            let answer = not_sent(&id, reason);
            assert_eq!(answer.code, code, "{reason}");
            assert!(
                answer.message.starts_with("the message was not sent: "),
                "{answer:?}"
            );
            assert!(
                answer
                    .message
                    .ends_with(&format!("It is listed as unsent, with the id {id}")),
                "{answer:?}"
            );
            assert_eq!(answer.message.lines().count(), 1, "{answer:?}");
        }
        // A code that has no words of its own is named.
        assert!(
            not_sent(&id, codes::TOO_LARGE)
                .message
                .contains("the hub refused it: too_large")
        );
        // Section 7, Targets: a device that left the recipient's verified
        // list before the hub took the message. The hub refused nothing.
        let gone = not_sent(&id, reasons::TARGET_GONE).message;
        assert!(
            gone.contains("the device it names is not on the recipient's verified device list"),
            "{gone}"
        );
        assert!(!gone.contains("the hub refused"), "{gone}");
    }
}
