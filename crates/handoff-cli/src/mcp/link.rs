//! The session's connection to the daemon (sections 4, 9 and 10).
//!
//! An MCP server process is one session (section 4). It is a thin client of
//! the daemon, as the commands are: it holds no key and no message, and
//! everything it does is a request on the local protocol.
//!
//! - The session has an id, drawn once when the process starts, and a label:
//!   the device name plus the base name of the working directory (section
//!   8, Live events).
//! - It registers with the daemon only once the client has opened a session
//!   with `initialize`, when the client's name is known (section 10, Other
//!   rules). The connection is made then, and again by the next tool call
//!   whenever it was lost: that starts a daemon if none runs, and registers
//!   the same session id again.
//! - A folder that is not signed in is never connected for: no daemon is
//!   started and nothing is created (section 10, Other rules).
//! - What the daemon pushes is passed on: a new notice to whoever sends the
//!   channel notification, and a cancelled message to the next tool result
//!   (section 10, Notices).
//!
//! # One request at a time, but for a wait
//!
//! The session has one connection to the daemon, and its requests go out
//! one after the other, in the order the tools made them. A request waits
//! its turn while an earlier one is being answered.
//!
//! A `wait` is the exception (section 10, `handoff_wait`: "While it waits,
//! the session's other tool calls are answered"). It is sent in its turn,
//! and then gives the connection back: the daemon answers it when it is
//! over, minutes later perhaps, and the session's other requests go out
//! and are answered meanwhile ([`Link::wait`]). A call that is given up
//! tells the daemon to end its wait.
//!
//! # The ways to be given content
//!
//! Two requests have the daemon return the content of a message, and both
//! are made by a [`ForCall`], in this file and nowhere else in this module
//! tree:
//!
//! - [`ForCall::accept`] sends an `accept`, or an
//!   `accept.approved_where_sent`, and it takes a [`gate::Approved`], which
//!   only the accept gate makes.
//! - [`ForCall::accept_approved`] sends an `accept.approved`, for
//!   `handoff_read_approved`. It carries no approval of this server's: the
//!   daemon gives the content only on an approval the device recorded
//!   itself, and refuses every other message (section 10, "Reading
//!   already-approved messages and threads").
//!
//! An approval is used only while somebody is there to give the content
//! to. So both ask whether the agent's call is still waited for at the last
//! moment there is: when the request's turn has come, and not before it
//! began to wait.
//!
//! # The one way to send as approved
//!
//! [`ForCall::send_approved`] is the only place in this module tree that
//! sends the daemon a `send.approved`, and it takes a
//! [`gate::ApprovedToSend`], which only the gate makes, from a person's
//! explicit yes (section 7, "Approved where it was sent"). The message goes
//! to the device that approval names. [`Link::send`] sends a plain `send`,
//! which carries no approval.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use handoff_core::api::SessionActivity;
use handoff_core::ids::{MessageId, SessionId};
use handoff_core::invite::InviteId;
use serde::de::DeserializeOwned;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::cli::INIT_HINT;
use crate::client::{ClientError, DaemonClient, Launch};
use crate::config::Config;
use crate::daemon::protocol::{
    Accepted, Approval, ApprovedSend, Call, ContactInfo, ContactList, Done, ErrorCode, Hello,
    InboxView, InviteLinkMade, InviterChecked, NoticeKind, Push, Released, ReplyParams,
    SendApproval, SendOutcome, SendParams, SendTarget, StatusInfo, ThreadView, WaitResult,
};
use crate::mcp::gate;
use crate::paths::Home;

/// A notice for the agent that a message waits: what the channel
/// notification of section 10 is made from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewNotice {
    /// The message id.
    pub(crate) id: MessageId,
    /// The sender's address.
    pub(crate) sender: String,
    /// The one-line notice, as the daemon made it. Never a body.
    pub(crate) line: String,
}

/// Why a tool could not be answered by the daemon.
#[derive(Debug)]
pub(crate) enum Failure {
    /// The device is not signed in. Section 9, Rules: the tool answers with
    /// the hint, so that the account key never enters a model's context.
    NotSignedIn,
    /// The handoff folder cannot be used. The text says why.
    Unusable(String),
    /// The daemon refused, or could not be reached.
    Client(ClientError),
    /// The daemon answered about another message than the one asked for.
    AnotherMessage,
    /// The agent's call was given up before the daemon was asked: nobody
    /// is there to give the content to. The daemon was not asked.
    NotWanted(gate::Refusal),
    /// The agent's call was given up before the daemon was asked to send a
    /// message a person approved where it is sent. Nothing was sent.
    NotSent(gate::Refusal),
    /// The agent's call of `handoff_wait` was given up while it waited:
    /// the call was cancelled, or the client went away. The wait was ended.
    WaitGivenUp,
}

impl Failure {
    /// What the agent is told, as an error result (section 10, Other rules:
    /// "What the daemon refuses is an error result with the daemon's text").
    ///
    /// The daemon's own text comes after the word of its reason, such as
    /// `already_claimed`, which is how sections 7 and 12 name a refusal.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::NotSignedIn => INIT_HINT.to_owned(),
            Self::Unusable(why) => why.clone(),
            Self::Client(ClientError::Daemon(error)) if error.code == ErrorCode::NotSignedIn => {
                INIT_HINT.to_owned()
            }
            Self::Client(ClientError::Daemon(error)) => {
                format!("{}: {}", reason_word(error.code), error.message)
            }
            // The request was sent, and its answer never came. The agent
            // must not take it for refused, nor send it again blindly.
            Self::Client(lost @ ClientError::Disconnected { .. }) => format!(
                "{lost}. Whether the daemon carried this request out is not known: call \
                 handoff_inbox to see where things stand"
            ),
            Self::Client(other) => other.to_string(),
            Self::AnotherMessage => {
                "the daemon answered about another message than the one asked for. Nothing of \
                 it was returned"
                    .to_owned()
            }
            Self::NotWanted(why) => why.text().to_owned(),
            Self::NotSent(why) => why.not_sent().to_owned(),
            Self::WaitGivenUp => {
                "The wait was ended: the call was cancelled, or the client went away.".to_owned()
            }
        }
    }
}

/// The word of a reason, as the local protocol writes it: `already_claimed`,
/// `not_contacts`, `closed` and so on.
fn reason_word(code: ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|word| word.as_str().map(str::to_owned))
        .unwrap_or_else(|| "refused".to_owned())
}

/// How often a chat's session says `hello` before it gives up, when the
/// daemon refuses it: see [`Link::connect`].
const CHAT_HELLO_TRIES: usize = 20;

/// The pause between two of those tries.
const CHAT_HELLO_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

/// What the forwarding task and the server share.
struct Shared {
    /// New notices, for the channel notification.
    notices: mpsc::UnboundedSender<NewNotice>,
    /// Messages this session held that their sender cancelled, until a tool
    /// result has said so.
    cancelled: Mutex<Vec<MessageId>>,
}

/// How much longer than its own time a `wait` is given before its answer
/// is taken for lost: the daemon ends a wait when its time is up.
const WAIT_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// One connection to the daemon, as this session.
struct Connected {
    client: DaemonClient,
    /// Which of the session's connections this is: the first, the second
    /// and so on. A request id means something on its own connection only.
    number: u64,
    /// False once the daemon has closed the connection.
    alive: Arc<AtomicBool>,
    /// Passes the daemon's pushes on until the connection ends.
    forwarder: JoinHandle<()>,
}

impl Drop for Connected {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

/// The session's connection to the daemon.
pub(crate) struct Link {
    /// The handoff folder, or why none can be named.
    home: Result<Home, String>,
    /// What is started when no daemon answers. `None`: this program.
    launch: Option<Launch>,
    session: SessionId,
    cwd: PathBuf,
    custom_name: Option<String>,
    /// True for a chat connected to the web device (section 14): a session
    /// without a working directory, which claims nothing itself.
    chat: bool,
    /// The client's name, from its `initialize`. Until it is known, nothing
    /// is registered.
    client_name: OnceLock<String>,
    daemon: tokio::sync::Mutex<Option<Connected>>,
    /// How many connections the session has made so far.
    connections: AtomicU64,
    /// Whether the session has ever been connected. Until it has, asking how
    /// many messages wait registers it: see [`Link::waiting`].
    ever_connected: AtomicBool,
    shared: Arc<Shared>,
}

impl Link {
    /// A session that is not connected yet. `notices` is given every new
    /// notice the daemon pushes.
    pub(crate) fn new(
        home: Result<Home, String>,
        cwd: PathBuf,
        launch: Option<Launch>,
        notices: mpsc::UnboundedSender<NewNotice>,
    ) -> Self {
        Self {
            home,
            launch,
            // Section 4: random characters, from libsodium.
            session: SessionId::generate(),
            cwd,
            custom_name: None,
            chat: false,
            client_name: OnceLock::new(),
            daemon: tokio::sync::Mutex::new(None),
            connections: AtomicU64::new(0),
            ever_connected: AtomicBool::new(false),
            shared: Arc::new(Shared {
                notices,
                cancelled: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Sets the optional `HANDOFF_SESSION_NAME` value passed at `Hello`.
    pub(crate) fn with_custom_name(mut self, custom_name: Option<String>) -> Self {
        self.custom_name = custom_name;
        self
    }

    /// The session of a chat connected to the web device, not connected yet
    /// (section 14, Sessions). `session` is the id the chat keeps for as long
    /// as its grant lives, and `client_name` the name its client registered
    /// under. Such a session has no working directory, and nobody is pushed
    /// a notice: the server sends a chat no request and no notification.
    pub(crate) fn for_chat(
        home: Result<Home, String>,
        launch: Option<Launch>,
        session: SessionId,
        client_name: &str,
    ) -> Self {
        let (notices, _nobody) = mpsc::unbounded_channel();
        let link = Self {
            session,
            chat: true,
            ..Self::new(home, PathBuf::new(), launch, notices)
        };
        link.client_is(client_name);
        link
    }

    /// The session's working directory: the directory the server was
    /// started in (section 10, Other rules).
    pub(crate) fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Notes the client's name, as its `initialize` gave it. The first name
    /// stays: a session is registered under one name.
    pub(crate) fn client_is(&self, name: &str) {
        let _ = self.client_name.set(name.to_owned());
    }

    /// The configuration of the folder when it is signed in. Reading it
    /// creates nothing.
    fn signed_in(&self) -> Result<(&Home, Config), Failure> {
        let home = self
            .home
            .as_ref()
            .map_err(|why| Failure::Unusable(why.clone()))?;
        match Config::load(home) {
            Ok(Some(config)) => Ok((home, config)),
            Ok(None) => Err(Failure::NotSignedIn),
            // A file that is there and cannot be read is an error of its
            // own, never taken for a folder that is not signed in (section
            // 9, Rules).
            Err(error) => Err(Failure::Unusable(error.to_string())),
        }
    }

    /// What an address `to` names for the own account, as in `macbook` or
    /// `macbook.api`, read against this folder's hub (section 4, How people
    /// write an address). `None` when it names no device, or cannot be read.
    pub(crate) fn target_in(&self, to: &str) -> Option<String> {
        let (_, config) = self.signed_in().ok()?;
        let hub = crate::hub_url::HubUrl::parse(&config.hub).ok()?;
        let written = handoff_core::address::Written::parse(to, hub.domain()).ok()?;
        let device = written.device?;
        Some(match written.session {
            Some(session) => format!("{device}.{session}"),
            None => device,
        })
    }

    /// `Ok` when the device is signed in. Otherwise what every tool answers.
    pub(crate) fn check_signed_in(&self) -> Result<(), Failure> {
        self.signed_in().map(|_| ())
    }

    /// Connects to the daemon and registers the session, unless that is
    /// done already. Does nothing for a folder that is not signed in, and
    /// nothing before the client's name is known.
    pub(crate) async fn register(&self) {
        let mut daemon = self.daemon.lock().await;
        let _ = self.connected(&mut daemon).await;
    }

    /// The live connection, made now when there is none.
    async fn connected<'a>(
        &self,
        daemon: &'a mut Option<Connected>,
    ) -> Result<&'a mut Connected, Failure> {
        if daemon
            .as_ref()
            .is_some_and(|connected| !connected.alive.load(Ordering::Acquire))
        {
            // The daemon went away. The next request connects again.
            *daemon = None;
        }
        if daemon.is_none() {
            *daemon = Some(self.connect().await?);
            self.ever_connected.store(true, Ordering::Release);
        }
        daemon
            .as_mut()
            .ok_or_else(|| Failure::Unusable("the handoff daemon is not connected".to_owned()))
    }

    /// Connects to the daemon as this session, starting the daemon if none
    /// runs.
    async fn connect(&self) -> Result<Connected, Failure> {
        // Section 10, Other rules: nothing is started and nothing is
        // created for a folder that is not signed in.
        let (home, _) = self.signed_in()?;
        let Some(client) = self.client_name.get() else {
            return Err(Failure::Unusable(
                "this session was not opened with initialize, so it is not registered".to_owned(),
            ));
        };
        let hello = if self.chat {
            Hello::Web {
                session: self.session.clone(),
                client: client.clone(),
            }
        } else {
            Hello::Session {
                session: self.session.clone(),
                client: client.clone(),
                // A path that is not Unicode text cannot be sent to the
                // daemon. Such a session has no working directory it could
                // send files from, and says so by naming none.
                cwd: match self.cwd.to_str() {
                    Some(_) => self.cwd.clone(),
                    None => PathBuf::new(),
                },
                custom_name: self.custom_name.clone(),
            }
        };
        // A chat keeps its session id for as long as its grant lives, and
        // its connection is closed while it calls no tool (section 14,
        // Sessions). The daemon learns that a connection has closed a moment
        // after it did, and until then it has the id as connected. A chat
        // that calls again in that moment is refused its `hello`, and tries
        // again. An agent tool's session draws a new id with every process.
        let mut tries = if self.chat { CHAT_HELLO_TRIES } else { 1 };
        let mut client = loop {
            let connecting = match &self.launch {
                Some(launch) => DaemonClient::connect_with(home, hello.clone(), launch).await,
                None => DaemonClient::connect_as(home, hello.clone()).await,
            };
            match connecting {
                Err(ClientError::Daemon(refused))
                    if tries > 1 && refused.code == ErrorCode::Invalid =>
                {
                    tries -= 1;
                    tokio::time::sleep(CHAT_HELLO_PAUSE).await;
                }
                connected => break connected.map_err(Failure::Client)?,
            }
        };
        let alive = Arc::new(AtomicBool::new(true));
        let forwarder = tokio::spawn(forward(
            client.take_pushes(),
            self.shared.clone(),
            alive.clone(),
        ));
        Ok(Connected {
            client,
            number: self.connections.fetch_add(1, Ordering::AcqRel) + 1,
            alive,
            forwarder,
        })
    }

    /// Waits for the session's turn, sends the daemon one request and
    /// returns its answer: see [`Link::request`].
    async fn ask<T: DeserializeOwned>(&self, call: Call, repeatable: bool) -> Result<T, Failure> {
        let mut daemon = self.daemon.lock().await;
        self.request(&mut daemon, call, repeatable).await
    }

    /// Sends the daemon one request and returns its answer. `daemon` is the
    /// session's connection, which the caller holds: its turn has come.
    ///
    /// `repeatable` is true for a request that only reads. When the
    /// connection turns out to be gone, such a request is made again on a
    /// new one. Any other is not: nothing is known about whether the daemon
    /// carried it out, and the agent is told so.
    async fn request<T: DeserializeOwned>(
        &self,
        daemon: &mut Option<Connected>,
        call: Call,
        repeatable: bool,
    ) -> Result<T, Failure> {
        let mut tries = if repeatable { 2 } else { 1 };
        loop {
            let connected = self.connected(daemon).await?;
            let error = match connected.client.call::<T>(call.clone()).await {
                Ok(answer) => return Ok(answer),
                Err(error) => error,
            };
            tries -= 1;
            let lost = matches!(
                error,
                ClientError::Disconnected { .. } | ClientError::Unreadable
            );
            if lost {
                *daemon = None;
                if tries > 0 {
                    continue;
                }
            }
            return Err(Failure::Client(error));
        }
    }

    /// `status`: identity, contacts and the account's live sessions.
    pub(crate) async fn status(&self) -> Result<StatusInfo, Failure> {
        self.ask(Call::Status, true).await
    }

    /// `inbox`: what waits, what this session holds, and what was sent.
    pub(crate) async fn inbox(&self) -> Result<InboxView, Failure> {
        self.ask(Call::Inbox, true).await
    }

    /// `describe`: what a person is shown before approving a message.
    pub(crate) async fn describe(&self, id: &MessageId) -> Result<Approval, Failure> {
        let approval: Approval = self.ask(Call::Describe { id: id.clone() }, true).await?;
        // What the person approves has to be the message that is asked for.
        if approval.id != *id {
            return Err(Failure::AnotherMessage);
        }
        Ok(approval)
    }

    /// `send`: a new message. It carries no approval: a message is sent as
    /// approved only by [`ForCall::send_approved`].
    pub(crate) async fn send(&self, params: SendParams) -> Result<SendOutcome, Failure> {
        self.ask(Call::Send(params), false).await
    }

    /// `send.describe`: what a person is shown before they approve a
    /// message where it is sent (section 7, "Approved where it was sent").
    /// Nothing is sent.
    pub(crate) async fn describe_send(&self, target: SendTarget) -> Result<SendApproval, Failure> {
        self.ask(Call::DescribeSend(target), true).await
    }

    /// `reply`: an answer in a message's thread.
    pub(crate) async fn reply(&self, params: ReplyParams) -> Result<SendOutcome, Failure> {
        self.ask(Call::Reply(params), false).await
    }

    /// `invite`: a one-time invite link (section 10, Connecting).
    pub(crate) async fn invite(&self) -> Result<InviteLinkMade, Failure> {
        self.ask(Call::Invite, false).await
    }

    /// `contacts.check`: the account that made an invite link, checked with
    /// its secret. Nothing is pinned.
    pub(crate) async fn check_link(&self, link: &str) -> Result<InviterChecked, Failure> {
        self.ask(
            Call::ContactsCheck {
                link: link.to_owned(),
            },
            true,
        )
        .await
    }

    /// `contacts.add`, for an inviter a person approved in the form.
    pub(crate) async fn add_contact(
        &self,
        link: &str,
        approved: &gate::ApprovedContact,
    ) -> Result<ContactInfo, Failure> {
        self.ask(
            Call::ContactsAdd {
                link: link.to_owned(),
                approved: approved.handle().clone(),
            },
            false,
        )
        .await
    }

    /// `contacts.list`: the contacts and the connections that wait.
    pub(crate) async fn contacts(&self) -> Result<ContactList, Failure> {
        self.ask(Call::ContactsList, true).await
    }

    /// `contacts.approve`, for an account a person approved in the form.
    pub(crate) async fn approve_contact(
        &self,
        id: &InviteId,
        approved: &gate::ApprovedContact,
    ) -> Result<ContactInfo, Failure> {
        self.ask(
            Call::ContactsApprove {
                id: id.clone(),
                approved: approved.handle().clone(),
            },
            false,
        )
        .await
    }

    /// `contacts.decline`: drops a connection that waits, after a person
    /// chose Decline in the form.
    pub(crate) async fn decline_contact(&self, id: &InviteId) -> Result<Done, Failure> {
        self.ask(Call::ContactsDecline { id: id.clone() }, false)
            .await
    }

    /// `release`: gives a message this session holds back.
    pub(crate) async fn release(&self, id: &MessageId) -> Result<Released, Failure> {
        self.ask(Call::Release { id: id.clone() }, false).await
    }

    /// `thread`: chronological view of local outbox and accepted verified
    /// inbox copies plus metadata-only notices for unaccepted messages.
    pub(crate) async fn thread(&self, id: &MessageId) -> Result<ThreadView, Failure> {
        self.ask(Call::Thread { id: id.clone() }, true).await
    }

    /// `wait`: waits via daemon push for a matching incoming message, reply,
    /// or state change, returning metadata/notices only.
    ///
    /// The request is sent when the session's turn has come, and then the
    /// connection is given back: the answer is waited for apart, so the
    /// session's other requests go out and are answered meanwhile (section
    /// 10, `handoff_wait`: "While it waits, the session's other tool calls
    /// are answered").
    ///
    /// `given_up` resolves when the agent's call is given up: it was
    /// cancelled, or the client went away. The daemon is then told to end
    /// the wait, and the answer is [`Failure::WaitGivenUp`] ("A call that
    /// the client cancels, or whose request the client drops, ends the wait
    /// at once").
    pub(crate) async fn wait(
        &self,
        id: Option<MessageId>,
        timeout_secs: u64,
        given_up: impl Future<Output = ()>,
    ) -> Result<WaitResult, Failure> {
        let (waiting, connection) = {
            let mut daemon = self.daemon.lock().await;
            let connected = self.connected(&mut daemon).await?;
            let connection = connected.number;
            match connected
                .client
                .call_apart(Call::Wait { id, timeout_secs })
                .await
            {
                Ok(waiting) => (waiting, connection),
                Err(error) => {
                    if matches!(
                        error,
                        ClientError::Disconnected { .. } | ClientError::Unreadable
                    ) {
                        *daemon = None;
                    }
                    return Err(Failure::Client(error));
                }
            }
        };
        let request = waiting.id();
        // The daemon ends the wait itself when its time is up. An answer
        // that has not come some time after that will not come.
        let too_long = tokio::time::sleep(
            std::time::Duration::from_secs(timeout_secs).saturating_add(WAIT_GRACE),
        );
        tokio::select! {
            answer = waiting.answer::<WaitResult>() => answer.map_err(Failure::Client),
            () = given_up => {
                self.end_wait(connection, request).await;
                Err(Failure::WaitGivenUp)
            }
            () = too_long => {
                self.end_wait(connection, request).await;
                Err(Failure::Client(ClientError::Disconnected {
                    reason: "the daemon did not answer the wait".to_owned(),
                }))
            }
        }
    }

    /// Tells the daemon to end the `wait` that was sent as `request` on the
    /// session's connection number `connection`. Nothing is told when that
    /// connection is no more: its waits ended with it, and on a later
    /// connection the id would name another request.
    async fn end_wait(&self, connection: u64, request: u64) {
        let mut daemon = self.daemon.lock().await;
        let Some(connected) = daemon.as_mut().filter(|connected| {
            connected.number == connection && connected.alive.load(Ordering::Acquire)
        }) else {
            return;
        };
        let ended = connected
            .client
            .call::<Done>(Call::WaitCancel { request })
            .await;
        if matches!(
            ended,
            Err(ClientError::Disconnected { .. } | ClientError::Unreadable)
        ) {
            *daemon = None;
        }
    }

    /// `presence.set`: sets live activity and optional short summary for a
    /// stdio session.
    pub(crate) async fn set_presence(
        &self,
        activity: Option<SessionActivity>,
        summary: Option<String>,
    ) -> Result<Done, Failure> {
        self.ask(Call::SetPresence { activity, summary }, false)
            .await
    }

    /// The link, for one call of a tool. `given_up` says, whenever it is
    /// asked, whether the agent's call was cancelled and whether the client
    /// has gone away, in this order.
    pub(crate) fn for_call<F: Fn() -> (bool, bool)>(&self, given_up: F) -> ForCall<'_, F> {
        ForCall {
            link: self,
            given_up,
        }
    }

    /// How many messages wait for this session, when the daemon can be
    /// asked without connecting anew. `None` when it cannot.
    ///
    /// A session that has never been connected is registered first. Its
    /// registration runs beside the serving, and the first result of a
    /// tool can come before it has begun: that result, too, ends with the
    /// line of section 10, Notices, item 1.
    pub(crate) async fn waiting(&self) -> Option<usize> {
        self.listing().await.map(|view| view.waiting.len())
    }

    /// The daemon's listing for this session, when the daemon can be asked
    /// without connecting anew: [`Link::waiting`] counts what waits in it.
    /// `None` when it cannot.
    ///
    /// It is asked once after a tool has answered. A result ends with how
    /// many messages wait in it, and the card of a message that was just
    /// sent is told from it whom the device recorded as the recipient
    /// (section 10, Notices and Cards). A listing holds no body.
    pub(crate) async fn listing(&self) -> Option<InboxView> {
        let mut daemon = self.daemon.lock().await;
        if daemon.is_none() && !self.ever_connected.load(Ordering::Acquire) {
            let _ = self.connected(&mut daemon).await;
        }
        let connected = daemon
            .as_mut()
            .filter(|connected| connected.alive.load(Ordering::Acquire))?;
        match connected.client.call::<InboxView>(Call::Inbox).await {
            Ok(view) => Some(view),
            Err(ClientError::Disconnected { .. } | ClientError::Unreadable) => {
                *daemon = None;
                None
            }
            Err(_) => None,
        }
    }

    /// The messages this session held that their sender cancelled, since
    /// this was last asked. Each is told once.
    pub(crate) fn take_cancelled(&self) -> Vec<MessageId> {
        std::mem::take(
            &mut *self
                .shared
                .cancelled
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// Puts back messages that [`Link::take_cancelled`] gave out, for a
    /// result that never reached the agent: the next result tells of them.
    /// They come before what was cancelled since, and none is there twice.
    pub(crate) fn tell_again(&self, mut told: Vec<MessageId>) {
        if told.is_empty() {
            return;
        }
        let mut cancelled = self
            .shared
            .cancelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for id in cancelled.drain(..) {
            if !told.contains(&id) {
                told.push(id);
            }
        }
        *cancelled = told;
    }
}

/// The link, as one call of a tool uses it to accept: [`Link::for_call`].
pub(crate) struct ForCall<'a, F> {
    link: &'a Link,
    /// Whether the agent's call was cancelled, and whether the client has
    /// gone away, at the moment this is asked.
    given_up: F,
}

impl<F: Fn() -> (bool, bool)> ForCall<'_, F> {
    /// `accept`: claims the message a person approved, for this session,
    /// and returns its content.
    ///
    /// It cannot be made without an [`gate::Approved`], which names the
    /// message (section 11, requirement 5). The one other request for
    /// content is [`ForCall::accept_approved`], which the daemon answers
    /// only on an approval the device recorded itself.
    ///
    /// The request waits its turn behind the session's earlier requests.
    /// The agent's call may be cancelled meanwhile, or the client may go
    /// away. So whether the call is still waited for is decided when the
    /// turn has come ([`gate::still_wanted`]): the daemon is not asked to
    /// accept for a call whose result would reach nobody (section 10: "the
    /// agent's call being cancelled" leaves the message `waiting`).
    ///
    /// An approval that was given at the terminal is one the daemon told of
    /// when it described the message, and the person may have taken it back
    /// since. The request says that it rests on that approval, and the
    /// daemon looks again whether it still stands, in one step with the
    /// claim (section 7, "An approval ends with its claim").
    pub(crate) async fn accept(&self, approved: gate::Approved) -> Result<Accepted, Failure> {
        let mut daemon = self.link.daemon.lock().await;
        let (cancelled, gone) = (self.given_up)();
        let approved = gate::still_wanted(approved, cancelled, gone).map_err(Failure::NotWanted)?;
        let id = approved.id().clone();
        // The request says which approval it rests on. For the two the
        // device recorded itself, the daemon looks at its record again, in
        // one step with the claim.
        let (how, taking_over) = (approved.how(), approved.how() == gate::How::AtTerminal);
        let call = match how {
            gate::How::WhereSent => Call::AcceptApprovedWhereSent { id },
            gate::How::AtTerminal | gate::How::InForm => Call::Accept { id, taking_over },
        };
        let accepted: Accepted = self.link.request(&mut daemon, call, false).await?;
        if accepted.id != *approved.id() {
            return Err(Failure::AnotherMessage);
        }
        Ok(accepted)
    }

    /// `accept.approved`, for `handoff_read_approved`: reads the content of
    /// a message, claiming and saving it when it waits, only when an
    /// approval that already stands covers it. Nobody is asked, and the
    /// daemon decides: it refuses every message without such an approval
    /// (section 10, "Reading already-approved messages and threads").
    ///
    /// As for [`ForCall::accept`], whether the call is still waited for is
    /// decided when the request's turn has come: "a call that was
    /// cancelled, or whose client has gone, before the daemon is asked
    /// claims nothing and uses up no approval." A call that is given up
    /// once the daemon has the request is carried out all the same: the
    /// session then holds the message, as after any accept.
    pub(crate) async fn accept_approved(&self, id: &MessageId) -> Result<Accepted, Failure> {
        let mut daemon = self.link.daemon.lock().await;
        let (cancelled, gone) = (self.given_up)();
        gate::still_to_be_read(cancelled, gone).map_err(Failure::NotWanted)?;
        let call = Call::AcceptApproved { id: id.clone() };
        let accepted: Accepted = self.link.request(&mut daemon, call, false).await?;
        if accepted.id != *id {
            return Err(Failure::AnotherMessage);
        }
        Ok(accepted)
    }

    /// `send.approved`: sends a message that a person approved where it is
    /// sent, to the device that approval names (section 7, "Approved where
    /// it was sent").
    ///
    /// This is the only request that has a message carry an approval, and
    /// it cannot be made without a [`gate::ApprovedToSend`], which only the
    /// gate makes, from an explicit Accept in the form. `params.device` is
    /// set from it: the message goes to the device the person was shown,
    /// by its id, whatever the call named.
    ///
    /// As for [`ForCall::accept`], whether the call is still waited for is
    /// decided when the request's turn has come. For a call that was given
    /// up, nothing is sent.
    ///
    /// The approval is one of the two kinds of [`gate::ApprovalToSend`]:
    /// the form's Accept, or the approval of the owner of a web device,
    /// which also names the id the message was kept under (section 14,
    /// "Approving where a chat sends").
    pub(crate) async fn send_approved(
        &self,
        mut params: SendParams,
        approved: impl gate::ApprovalToSend,
    ) -> Result<SendOutcome, Failure> {
        let mut daemon = self.link.daemon.lock().await;
        let (cancelled, gone) = (self.given_up)();
        let approved = gate::still_to_send(approved, cancelled, gone).map_err(Failure::NotSent)?;
        params.device = Some(approved.device().to_string());
        let id = approved.made_id().cloned();
        let approved = ApprovedSend { params, id };
        self.link
            .request(&mut daemon, Call::SendApproved(approved), false)
            .await
    }
}

/// Passes the daemon's pushes on until the connection ends, and then notes
/// that it has ended.
async fn forward(
    pushes: Option<mpsc::UnboundedReceiver<Push>>,
    shared: Arc<Shared>,
    alive: Arc<AtomicBool>,
) {
    if let Some(mut pushes) = pushes {
        while let Some(push) = pushes.recv().await {
            match push {
                Push::Notice {
                    kind: NoticeKind::New,
                    id,
                    from,
                    line,
                } => {
                    // Nobody listens: the notice is skipped. The agent sees
                    // what waits at the end of its next tool result.
                    let _ = shared.notices.send(NewNotice {
                        id,
                        sender: from.to_string(),
                        line,
                    });
                }
                Push::Notice {
                    kind: NoticeKind::Cancelled,
                    id,
                    ..
                } => {
                    let mut cancelled = shared
                        .cancelled
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if !cancelled.contains(&id) {
                        cancelled.push(id);
                    }
                }
            }
        }
    }
    alive.store(false, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::protocol::IpcError;

    /// Section 14, Sessions: "for example `web/Claude`".
    /// Section 9, Rules: when not signed in, every tool answers with the
    /// hint, and with nothing else.
    #[test]
    fn e2e_15_a_device_that_is_not_signed_in_is_answered_with_the_hint() {
        assert_eq!(
            Failure::NotSignedIn.text(),
            "Run `npx @handoffmd/cli init` in a terminal"
        );
        let from_the_daemon = Failure::Client(ClientError::Daemon(IpcError::new(
            ErrorCode::NotSignedIn,
            "there is no account on this device",
        )));
        assert_eq!(
            from_the_daemon.text(),
            "Run `npx @handoffmd/cli init` in a terminal"
        );
    }

    /// Section 10, Other rules: what the daemon refuses is an error result
    /// with the daemon's text.
    #[test]
    fn a_refusal_is_the_word_of_its_reason_and_the_daemons_text() {
        for (code, word) in [
            (ErrorCode::AlreadyClaimed, "already_claimed"),
            (ErrorCode::NotContacts, "not_contacts"),
            (ErrorCode::Closed, "closed"),
            (ErrorCode::Forbidden, "forbidden"),
            (ErrorCode::NotFound, "not_found"),
            (ErrorCode::Invalid, "invalid"),
            (ErrorCode::HubUnreachable, "hub_unreachable"),
            (ErrorCode::Hub, "hub"),
            (ErrorCode::Internal, "internal"),
        ] {
            let failure = Failure::Client(ClientError::Daemon(IpcError::new(
                code,
                "what the daemon said",
            )));
            assert_eq!(failure.text(), format!("{word}: what the daemon said"));
        }
        let lost = Failure::Client(ClientError::Disconnected {
            reason: "the daemon closed it".to_owned(),
        });
        assert_eq!(
            lost.text(),
            "the connection to the handoff daemon was lost: the daemon closed it. Whether the \
             daemon carried this request out is not known: call handoff_inbox to see where \
             things stand"
        );
        assert_eq!(
            Failure::Unusable("HANDOFF_HOME must be an absolute path".to_owned()).text(),
            "HANDOFF_HOME must be an absolute path"
        );
    }

    /// A folder that is not signed in is never connected for: nothing is
    /// started, and nothing is created.
    #[tokio::test]
    async fn e2e_15_nothing_is_connected_or_created_for_a_folder_that_is_not_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("handoff");
        let named = folder.clone();
        let home = Home::resolve(move |name| {
            (name == crate::paths::HOME_VAR).then(|| named.clone().into_os_string())
        })
        .unwrap();
        let (notices, _kept) = mpsc::unbounded_channel();
        // A program that cannot be started: starting it would be an error
        // of another kind.
        let launch = Launch {
            program: dir.path().join("no-such-program"),
            wait: std::time::Duration::from_secs(5),
        };
        let link = Link::new(Ok(home), PathBuf::from("/work/api"), Some(launch), notices);
        link.client_is("test-client");

        link.register().await;
        assert!(matches!(link.check_signed_in(), Err(Failure::NotSignedIn)));
        assert!(matches!(link.status().await, Err(Failure::NotSignedIn)));
        assert!(matches!(link.inbox().await, Err(Failure::NotSignedIn)));
        assert_eq!(link.waiting().await, None);
        assert!(link.take_cancelled().is_empty());
        assert!(!folder.exists(), "nothing was created");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_named_is_what_every_request_says() {
        let (notices, _kept) = mpsc::unbounded_channel();
        let link = Link::new(
            Err("HANDOFF_HOME must be an absolute path".to_owned()),
            PathBuf::new(),
            None,
            notices,
        );
        link.client_is("test-client");
        let Err(failure) = link.status().await else {
            panic!("no folder, no status");
        };
        assert_eq!(failure.text(), "HANDOFF_HOME must be an absolute path");
    }

    /// What the accept gate decides for a message that a person approved at
    /// the terminal: to proceed, with nobody asked.
    fn decided_at_the_terminal() -> gate::Decision {
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let described = gate::Described {
            approved_at_terminal: true,
            approved_where_sent: false,
            over: false,
        };
        gate::decide(&id, described, None, None)
    }

    /// Section 10: "the agent's call being cancelled" and "a client that
    /// goes away" leave the message waiting. Whether the call is still
    /// waited for is asked when the request's turn has come, and a call
    /// that was given up is refused before the daemon is asked: nothing is
    /// connected for it.
    #[tokio::test]
    async fn req_05_a_call_that_was_given_up_when_its_turn_comes_asks_the_daemon_nothing() {
        let (notices, _kept) = mpsc::unbounded_channel();
        let link = Link::new(
            Err("no folder in this test".to_owned()),
            PathBuf::new(),
            None,
            notices,
        );
        link.client_is("test-client");

        for (given_up, why) in [
            ((true, false), gate::Refusal::CallCancelled),
            ((false, true), gate::Refusal::ClientGone),
            ((true, true), gate::Refusal::CallCancelled),
        ] {
            let asked = std::sync::atomic::AtomicUsize::new(0);
            let call = link.for_call(|| {
                asked.fetch_add(1, Ordering::AcqRel);
                given_up
            });
            let gate::Decision::Proceed(approved) = decided_at_the_terminal() else {
                panic!("approved at the terminal");
            };
            let Err(Failure::NotWanted(refusal)) = call.accept(approved).await else {
                panic!("{given_up:?}: the call was given up");
            };
            assert_eq!(refusal, why);
            assert_eq!(Failure::NotWanted(refusal).text(), why.text());
            assert_eq!(asked.load(Ordering::Acquire), 1);
        }

        // A call that is still waited for goes on to the daemon, which
        // this link has none of.
        let gate::Decision::Proceed(approved) = decided_at_the_terminal() else {
            panic!("approved at the terminal");
        };
        let still_wanted = link.for_call(|| (false, false));
        let Err(Failure::Unusable(why)) = still_wanted.accept(approved).await else {
            panic!("there is no folder");
        };
        assert_eq!(why, "no folder in this test");
    }

    /// The question is asked when the turn has come, not when the request
    /// began to wait: a call that is given up while an earlier request of
    /// the session is under way is refused.
    #[tokio::test]
    async fn req_05_whether_a_call_is_still_wanted_is_asked_when_its_turn_has_come() {
        let (notices, _kept) = mpsc::unbounded_channel();
        let link = Link::new(
            Err("no folder in this test".to_owned()),
            PathBuf::new(),
            None,
            notices,
        );
        let cancelled = AtomicBool::new(false);
        let asked = AtomicBool::new(false);
        let call = link.for_call(|| {
            asked.store(true, Ordering::Release);
            (cancelled.load(Ordering::Acquire), false)
        });

        // An earlier request of the session has the connection.
        let earlier = link.daemon.lock().await;
        let gate::Decision::Proceed(approved) = decided_at_the_terminal() else {
            panic!("approved at the terminal");
        };
        let accepting = call.accept(approved);
        tokio::pin!(accepting);
        let waited = tokio::time::timeout(std::time::Duration::from_millis(50), &mut accepting);
        assert!(waited.await.is_err(), "the request waits its turn");
        assert!(!asked.load(Ordering::Acquire), "nothing is decided yet");

        // The agent's call is cancelled, and then the turn comes.
        cancelled.store(true, Ordering::Release);
        drop(earlier);
        let Err(Failure::NotWanted(refusal)) = accepting.await else {
            panic!("the call was cancelled while it waited");
        };
        assert_eq!(refusal, gate::Refusal::CallCancelled);
    }

    /// Section 10, `handoff_read_approved`: "As for `handoff_accept`, a call
    /// that was cancelled, or whose client has gone, before the daemon is
    /// asked claims nothing and uses up no approval." Such a call is refused
    /// before the daemon is asked: nothing is connected for it.
    #[tokio::test]
    async fn req_05_a_read_that_was_given_up_when_its_turn_comes_asks_the_daemon_nothing() {
        let (notices, _kept) = mpsc::unbounded_channel();
        let link = Link::new(
            Err("no folder in this test".to_owned()),
            PathBuf::new(),
            None,
            notices,
        );
        link.client_is("test-client");
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();

        for (given_up, why) in [
            ((true, false), gate::Refusal::CallCancelled),
            ((false, true), gate::Refusal::ClientGone),
            ((true, true), gate::Refusal::CallCancelled),
        ] {
            let asked = std::sync::atomic::AtomicUsize::new(0);
            let call = link.for_call(|| {
                asked.fetch_add(1, Ordering::AcqRel);
                given_up
            });
            let Err(Failure::NotWanted(refusal)) = call.accept_approved(&id).await else {
                panic!(
                    "{given_up:?}: the call was given up, and the daemon was asked all the same"
                );
            };
            assert_eq!(refusal, why);
            assert_eq!(asked.load(Ordering::Acquire), 1);
        }

        // A call that is still waited for goes on to the daemon, which this
        // link has none of.
        let still_wanted = link.for_call(|| (false, false));
        let Err(Failure::Unusable(why)) = still_wanted.accept_approved(&id).await else {
            panic!("there is no folder");
        };
        assert_eq!(why, "no folder in this test");
    }

    /// As for an accept, the question is asked when the turn has come: a
    /// read that is given up while an earlier request of the session is
    /// under way is refused.
    #[tokio::test]
    async fn req_05_whether_a_read_is_still_wanted_is_asked_when_its_turn_has_come() {
        let (notices, _kept) = mpsc::unbounded_channel();
        let link = Link::new(
            Err("no folder in this test".to_owned()),
            PathBuf::new(),
            None,
            notices,
        );
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let cancelled = AtomicBool::new(false);
        let asked = AtomicBool::new(false);
        let call = link.for_call(|| {
            asked.store(true, Ordering::Release);
            (cancelled.load(Ordering::Acquire), false)
        });

        // An earlier request of the session has the connection.
        let earlier = link.daemon.lock().await;
        let reading = call.accept_approved(&id);
        tokio::pin!(reading);
        let waited = tokio::time::timeout(std::time::Duration::from_millis(50), &mut reading);
        assert!(waited.await.is_err(), "the request waits its turn");
        assert!(!asked.load(Ordering::Acquire), "nothing is decided yet");

        // The agent's call is cancelled, and then the turn comes.
        cancelled.store(true, Ordering::Release);
        drop(earlier);
        let Err(Failure::NotWanted(refusal)) = reading.await else {
            panic!("the call was cancelled while it waited, and the daemon was asked all the same");
        };
        assert_eq!(refusal, gate::Refusal::CallCancelled);
    }

    /// Section 10, Notices, item 1: a cancelled message is told once. What
    /// was given out for a result that reached nobody is put back, before
    /// what was cancelled since, and nothing is told twice.
    #[tokio::test]
    async fn what_was_told_to_nobody_is_told_again_once() {
        let (notices, _kept) = mpsc::unbounded_channel();
        let link = Link::new(
            Err("no folder in this test".to_owned()),
            PathBuf::new(),
            None,
            notices,
        );
        let id = |n: u64| MessageId::generate(n);
        let cancel = |id: MessageId| Push::Notice {
            kind: NoticeKind::Cancelled,
            id,
            from: handoff_core::ids::Address::parse("elena@hub.example").unwrap(),
            line: String::new(),
        };
        let (first, second, third) = (id(1), id(2), id(3));

        // The daemon pushes two, one of them twice.
        let (pushes, pushed) = mpsc::unbounded_channel();
        for message in [&first, &second, &first] {
            pushes.send(cancel(message.clone())).unwrap();
        }
        drop(pushes);
        let alive = Arc::new(AtomicBool::new(true));
        forward(Some(pushed), link.shared.clone(), alive.clone()).await;
        assert!(!alive.load(Ordering::Acquire));

        let told = link.take_cancelled();
        assert_eq!(told, [first.clone(), second.clone()]);
        assert!(link.take_cancelled().is_empty(), "each is told once");

        // That result reached nobody. Meanwhile another message was
        // cancelled, and one of the two once more.
        let (pushes, pushed) = mpsc::unbounded_channel();
        for message in [&third, &second] {
            pushes.send(cancel(message.clone())).unwrap();
        }
        drop(pushes);
        forward(Some(pushed), link.shared.clone(), alive).await;
        link.tell_again(told);
        assert_eq!(link.take_cancelled(), [first, second, third.clone()]);
        assert!(link.take_cancelled().is_empty());

        // Nothing to put back changes nothing.
        link.tell_again(Vec::new());
        assert!(link.take_cancelled().is_empty());
        link.tell_again(vec![third.clone()]);
        link.tell_again(Vec::new());
        assert_eq!(link.take_cancelled(), [third]);
    }

    /// A session that was not opened with `initialize` has no client name,
    /// and registers nothing (section 10, Other rules).
    #[tokio::test]
    async fn a_session_without_a_client_name_is_not_registered() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("handoff");
        let named = folder.clone();
        let home = Home::resolve(move |name| {
            (name == crate::paths::HOME_VAR).then(|| named.clone().into_os_string())
        })
        .unwrap();
        Config {
            hub: "http://localhost:9".to_owned(),
            handle: handoff_core::ids::Handle::parse("finley").unwrap(),
            device_id: handoff_core::ids::DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            device_name: "macbook".to_owned(),
        }
        .save(&home)
        .unwrap();
        let (notices, _kept) = mpsc::unbounded_channel();
        let launch = Launch {
            program: dir.path().join("no-such-program"),
            wait: std::time::Duration::from_secs(5),
        };
        let link = Link::new(Ok(home.clone()), PathBuf::new(), Some(launch), notices);

        link.register().await;
        assert!(link.check_signed_in().is_ok());
        let Err(Failure::Unusable(why)) = link.status().await else {
            panic!("nothing is registered before initialize");
        };
        assert!(why.contains("initialize"), "{why}");
        assert!(!home.daemon_socket().exists());
        assert!(!home.daemon_log().exists());
    }
}
