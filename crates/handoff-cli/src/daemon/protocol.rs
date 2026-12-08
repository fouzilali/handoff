//! The local protocol between the daemon and its clients: the CLI and, from
//! stage 4, each MCP server (section 9, Daemon).
//!
//! It runs over `daemon.sock` (a named pipe on Windows), which only the same
//! user can reach. Each side writes one JSON object per line.
//!
//! - A client sends [`Request`]s. The first one on a connection is `hello`.
//! - The daemon answers each with a [`Response`] that carries the same `id`.
//! - To a session, the daemon may also send [`Push`] lines at any time.
//!
//! The account key never travels on this protocol (section 11, requirement 2).
//!
//! # `Debug`
//!
//! A request or an answer can hold a message body, a subject, the path of a
//! file or an invite link. None of these may ever reach a log (section 9,
//! Daemon; section 11, requirement 1). So every type here that holds one
//! writes its `Debug` output by hand: it shows a size, a count or
//! `<not shown>` in the place of such a value, and everything else as it is.

use std::fmt;
use std::path::PathBuf;

use handoff_core::api::{MessageState, SessionInfo};
use handoff_core::devicelist::SignedDeviceList;
use handoff_core::header::Status;
use handoff_core::ids::{Address, DeviceId, Handle, MessageId, SessionId};
use handoff_core::invite::InviteId;
use handoff_core::time::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The longest request, in bytes, as one line without its line feed. A
/// client sends no longer one, and the daemon closes a connection that does.
///
/// It is 2 MiB because of the largest request there is: a message file may
/// be 256 KiB (section 5), and JSON writes a control character of its body
/// as six bytes, which makes more than 1.5 MiB of it.
pub const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;

/// What `Debug` shows in the place of a subject, a path or an invite link.
const NOT_SHOWN: &str = "<not shown>";

/// The recipient as `Debug` shows it: an address as people write it may
/// name a device and a session, whose names end with the name of a folder
/// (section 4), so what stands before its `@` is not shown.
fn shown_to(to: &str) -> String {
    match to.rsplit_once('@') {
        Some((_, after)) => format!("{NOT_SHOWN}@{after}"),
        None => to.to_owned(),
    }
}

/// One request from a client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Chosen by the client and echoed in the answer.
    pub id: u64,
    /// What is asked.
    #[serde(flatten)]
    pub call: Call,
}

/// The methods of the local protocol.
///
/// `Debug` shows the method and which message, contact or device it is
/// about, and never a subject, a body, a path or an invite link.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    /// Says who the client is. Always the first request. Answer: [`Welcome`].
    #[serde(rename = "hello")]
    Hello(Hello),
    /// Identity, hub, live sessions and pending counts. Answer: [`StatusInfo`].
    #[serde(rename = "status")]
    Status,
    /// Makes a one-time invite link. Answer: [`InviteLinkMade`].
    #[serde(rename = "invite")]
    Invite,
    /// Lists contacts. Answer: [`ContactList`].
    #[serde(rename = "contacts.list")]
    ContactsList,
    /// Checks an invite link with its secret and names the account that
    /// made it, so that a person can be asked about that account. Nothing
    /// is pinned and the invite is not used up. Answer: [`InviterChecked`].
    #[serde(rename = "contacts.check")]
    ContactsCheck {
        /// The whole link, including the part after `#`.
        link: String,
    },
    /// Accepts an invite link whose inviter a person approved (section 10,
    /// Connecting). Answer: [`ContactInfo`].
    #[serde(rename = "contacts.add")]
    ContactsAdd {
        /// The whole link, including the part after `#`.
        link: String,
        /// The account the person was asked about and approved. The link is
        /// refused when it names another.
        approved: Handle,
    },
    /// Pins the account that used an invite of this device, which a person
    /// approved (section 4, step 3). Answer: [`ContactInfo`].
    #[serde(rename = "contacts.approve")]
    ContactsApprove {
        /// The connection's id, which is the invite's.
        id: InviteId,
        /// The account the person was asked about and approved.
        approved: Handle,
    },
    /// Drops a connection that waits on this device, and pins nobody.
    /// Answer: [`Done`].
    #[serde(rename = "contacts.decline")]
    ContactsDecline {
        /// The connection's id, which is the invite's.
        id: InviteId,
    },
    /// Removes a contact. Answer: [`Done`].
    #[serde(rename = "contacts.remove")]
    ContactsRemove {
        /// The contact's handle.
        handle: Handle,
    },
    /// Sends a new message. Answer: [`SendOutcome`].
    #[serde(rename = "send")]
    Send(SendParams),
    /// What a person is shown before they approve, where it is sent, a
    /// message to one device of their own account (section 7, "Approved
    /// where it was sent"). Nothing is sent and nothing is changed. A
    /// message that could not be approved so is refused: one without a
    /// device, one to another account, and one whose device is not on the
    /// account's verified list. Answer: [`SendApproval`].
    #[serde(rename = "send.describe")]
    DescribeSend(SendTarget),
    /// Sends a new message to one device of the own account, with
    /// `approved: sender` in its header: a session on that device is then
    /// given it without anybody being asked there, once (section 7,
    /// "Approved where it was sent"). The caller has asked a person first,
    /// just now, and got an explicit yes for exactly this message: the CLI
    /// at an interactive terminal, the MCP server through its form (section
    /// 10). `device` is the device id that `send.describe` answered, so
    /// that what the person was shown is where the message goes. Answer:
    /// [`SendOutcome`].
    #[serde(rename = "send.approved")]
    SendApproved(ApprovedSend),
    /// Lists waiting, held and sent messages, never a body. Answer: [`InboxView`].
    #[serde(rename = "inbox")]
    Inbox,
    /// What the approval prompt shows for a message. Answer: [`Approval`].
    #[serde(rename = "describe")]
    Describe {
        /// The message.
        id: MessageId,
    },
    /// Claims a message for this connection, decrypts it and saves it under
    /// `inbox/`. The caller has obtained a person's approval for exactly this
    /// message first: the CLI at an interactive terminal, the MCP server
    /// through the accept gate of section 10. Answer: [`Accepted`].
    #[serde(rename = "accept")]
    Accept {
        /// The message.
        id: MessageId,
        /// True when the caller asked nobody, because `describe` said that
        /// a person approved this message at the terminal of this device
        /// ([`Approval::approved_at_terminal`]). Only a session sends it:
        /// it takes over what the accept at the terminal left (section 7,
        /// "Taking over"; section 10, Accept gate).
        ///
        /// That approval may have been used up since `describe` answered:
        /// the person gave the message back. So the daemon looks again, in
        /// one step with the claim, under the lock that a release takes
        /// too. When the approval stands no longer, the answer is
        /// `approval_needed`, and nothing is claimed or returned (section
        /// 7, "An approval ends with its claim").
        ///
        /// A chat of the web device (section 14) always sends it. It is
        /// then given the content the device's own accept saved, and nothing
        /// is claimed: the claim stays with the device.
        ///
        /// Left out when the caller asked a person itself.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        taking_over: bool,
    },
    /// [`Call::Accept`] for a session that asked nobody, because `describe`
    /// said that a person of this account approved the message where it was
    /// sent, for this device ([`Approval::approved_where_sent`]; section 7,
    /// "Approved where it was sent"). Only a session sends it.
    ///
    /// What the session says counts for nothing by itself. The daemon looks
    /// at its own record of that approval again, in one step with the
    /// claim. When none stands, because the message was claimed since or
    /// was never approved so, the answer is `approval_needed`, and nothing
    /// is claimed or returned. Answer: [`Accepted`].
    #[serde(rename = "accept.approved_where_sent")]
    AcceptApprovedWhereSent {
        /// The message.
        id: MessageId,
    },
    /// Accepts/reads a message ONLY when standing approval already exists on
    /// this device (`approved_at_terminal`, `approved_where_sent`, active
    /// `approved_threads` lease, or local `trust own-account` for a verified
    /// own-account message). Refuses all other messages with
    /// `approval_needed`. Answer: [`Accepted`].
    #[serde(rename = "accept.approved")]
    AcceptApproved {
        /// The message.
        id: MessageId,
    },
    /// Chronological thread view (`outbox/` and verified accepted `inbox/`
    /// copies, plus metadata-only notices for unaccepted waiting messages).
    /// A body is in the answer only for a connection that may be shown it
    /// (section 10, "Reading already-approved messages and threads"): who
    /// asks decides, and the same thread reads differently to the session
    /// that sent a message, to another session, to a chat of the web device
    /// and at the terminal. Answer: [`ThreadView`].
    #[serde(rename = "thread")]
    Thread {
        /// A message id or thread id in the conversation.
        id: MessageId,
    },
    /// Waits via daemon push for a matching new message, reply, or state
    /// change (timeout clamped to `1..=300` seconds). Answer: [`WaitResult`].
    #[serde(rename = "wait")]
    Wait {
        /// Optional message or thread id to match; `None` matches any waiting
        /// message offered to the caller.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<MessageId>,
        /// Timeout in seconds (`1..=300`, default 60).
        #[serde(default = "default_wait_timeout")]
        timeout_secs: u64,
    },
    /// Ends a `wait` that this connection sent and that is still under way,
    /// named by the `id` of that request (section 10: "A call that the
    /// client cancels, or whose request the client drops, ends the wait at
    /// once"). The wait is then answered at once, as one that matched
    /// nothing. Answer: [`Done`], also when no such wait is under way.
    #[serde(rename = "wait.cancel")]
    WaitCancel {
        /// The `id` of the `wait` request to end.
        request: u64,
    },
    /// Returns an accepted message again, to a command: `handoff show` is for
    /// a person at a terminal. A session is answered `forbidden`: it is given
    /// a message as the answer to `accept`. Answer: [`Accepted`].
    #[serde(rename = "show")]
    Show {
        /// The message.
        id: MessageId,
    },
    /// Replies in a message's thread. A session sends the status `working`,
    /// `done`, `declined` or `failed` only for a message it holds itself.
    /// Answer: [`SendOutcome`].
    #[serde(rename = "reply")]
    Reply(ReplyParams),
    /// Gives a claimed message back. Answer: [`Released`].
    #[serde(rename = "release")]
    Release {
        /// The message.
        id: MessageId,
    },
    /// Deletes the folders of messages that are over from `inbox/` and
    /// `outbox/` (section 9, `clean`). Only a command asks it: a session is
    /// answered `forbidden`. Answer: [`Cleaned`].
    #[serde(rename = "clean")]
    Clean,
    /// Lists the account's devices. Answer: [`DeviceList`].
    #[serde(rename = "devices.list")]
    DevicesList,
    /// Names the contacts a device of the account had added: the contacts
    /// whose pins it signed (section 4). `devices revoke` asks this before
    /// it asks whether they are kept (section 9). Answer: [`ContactsAdded`].
    #[serde(rename = "devices.contacts_added")]
    DevicesContactsAdded {
        /// The device that is being revoked.
        device: DeviceId,
    },
    /// Signs, with this device's key, what a device being revoked had
    /// signed, before the new device list is published (section 4): its
    /// pins again, a removal for each contact of it that is named in
    /// `remove`, and its removals again. Answer: [`PinsResigned`].
    #[serde(rename = "devices.resign_pins")]
    DevicesResignPins {
        /// The device that is being revoked.
        revoked: DeviceId,
        /// The contacts that device had added which the person chose not to
        /// keep. Each is removed with a signed removal. Every other contact
        /// of that device is kept, and its pin signed again.
        #[serde(default)]
        remove: Vec<Handle>,
    },
    /// The daemon's part of `handoff doctor`. Answer: [`DoctorReport`].
    #[serde(rename = "doctor")]
    Doctor,
    /// Reads or changes local own-account trust (sections 7 and 9). Only a
    /// command may set `enabled: Some(_)`; sessions and web chats are answered
    /// `forbidden`. Answer: [`TrustStatus`].
    #[serde(rename = "trust.own_account")]
    TrustOwnAccount {
        /// `None` to query; `Some(true|false)` to update.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        enabled: Option<bool>,
    },
    /// Updates this connected session's live `activity` and `summary` on the
    /// hub stream (section 8, Live events). Only an MCP session sends it; a CLI
    /// or web chat is answered `forbidden`. Answer: [`Done`].
    #[serde(rename = "presence.set")]
    SetPresence {
        /// What the session is doing (`idle`, `working`, or `waiting`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        activity: Option<handoff_core::api::SessionActivity>,
        /// Short summary (at most 120 characters, no control or direction chars).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
}

impl fmt::Debug for Call {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let about = |f: &mut fmt::Formatter<'_>, name: &str, id: &MessageId| {
            f.debug_struct(name).field("id", id).finish()
        };
        match self {
            Self::Hello(hello) => f.debug_tuple("Hello").field(hello).finish(),
            Self::Status => f.write_str("Status"),
            Self::Invite => f.write_str("Invite"),
            Self::ContactsList => f.write_str("ContactsList"),
            // The link holds the invite secret.
            Self::ContactsCheck { .. } => f
                .debug_struct("ContactsCheck")
                .field("link", &NOT_SHOWN)
                .finish(),
            Self::ContactsAdd { approved, .. } => f
                .debug_struct("ContactsAdd")
                .field("link", &NOT_SHOWN)
                .field("approved", approved)
                .finish(),
            Self::ContactsApprove { id, approved } => f
                .debug_struct("ContactsApprove")
                .field("id", id)
                .field("approved", approved)
                .finish(),
            Self::ContactsDecline { id } => {
                f.debug_struct("ContactsDecline").field("id", id).finish()
            }
            Self::ContactsRemove { handle } => f
                .debug_struct("ContactsRemove")
                .field("handle", handle)
                .finish(),
            Self::Send(params) => f.debug_tuple("Send").field(params).finish(),
            Self::DescribeSend(target) => f.debug_tuple("DescribeSend").field(target).finish(),
            Self::SendApproved(params) => f.debug_tuple("SendApproved").field(params).finish(),
            Self::Inbox => f.write_str("Inbox"),
            Self::Describe { id } => about(f, "Describe", id),
            Self::Accept { id, taking_over } => f
                .debug_struct("Accept")
                .field("id", id)
                .field("taking_over", taking_over)
                .finish(),
            Self::AcceptApprovedWhereSent { id } => about(f, "AcceptApprovedWhereSent", id),
            Self::AcceptApproved { id } => about(f, "AcceptApproved", id),
            Self::Thread { id } => about(f, "Thread", id),
            Self::Wait { id, timeout_secs } => f
                .debug_struct("Wait")
                .field("id", id)
                .field("timeout_secs", timeout_secs)
                .finish(),
            Self::WaitCancel { request } => f
                .debug_struct("WaitCancel")
                .field("request", request)
                .finish(),
            Self::Show { id } => about(f, "Show", id),
            Self::Reply(params) => f.debug_tuple("Reply").field(params).finish(),
            Self::Release { id } => about(f, "Release", id),
            Self::Clean => f.write_str("Clean"),
            Self::DevicesList => f.write_str("DevicesList"),
            Self::DevicesContactsAdded { device } => f
                .debug_struct("DevicesContactsAdded")
                .field("device", device)
                .finish(),
            Self::DevicesResignPins { revoked, remove } => f
                .debug_struct("DevicesResignPins")
                .field("revoked", revoked)
                .field("remove", remove)
                .finish(),
            Self::Doctor => f.write_str("Doctor"),
            Self::TrustOwnAccount { enabled } => f
                .debug_struct("TrustOwnAccount")
                .field("enabled", enabled)
                .finish(),
            Self::SetPresence { activity, summary } => f
                .debug_struct("SetPresence")
                .field("activity", activity)
                .field("has_summary", &summary.is_some())
                .finish(),
        }
    }
}

/// Who a client is.
///
/// `Debug` does not show the working directory.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Hello {
    /// A `handoff` command. A claim it makes is held by the device.
    Cli,
    /// An MCP server: one agent session. The daemon reports it to the hub,
    /// sends its heartbeat, and releases what it holds when it disconnects.
    Session {
        /// The session id the MCP server chose.
        session: SessionId,
        /// The agent tool's name, as it reported it.
        client: String,
        /// The session's working directory. Files it sends must be inside it,
        /// and the session belongs to the named session of this folder
        /// (section 4, Named sessions).
        cwd: PathBuf,
        /// Optional custom session name (`HANDOFF_SESSION_NAME`), distinguishing
        /// multiple sessions within the same working folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_name: Option<String>,
    },
    /// A chat connected to the web device (section 14): one session of that
    /// device, which `handoff web` connects for it. The daemon reports it to
    /// the hub and sends its heartbeat, as for any session.
    ///
    /// It claims nothing. A message is approved on the device, in the card,
    /// on the device's page or at its terminal, and the claim stays with the
    /// device. Such a session reads a message the device holds, replies to it
    /// and gives it back, and it sends no file: it has no working directory.
    ///
    /// For every rule of section 7, Targets and "Own sessions", it is a
    /// session: it is offered what a session of its named session is offered
    /// and nothing else, also among what the device holds, and what it sends
    /// carries its named session in `from_session` (section 14, Sessions).
    Web {
        /// The session id of the chat, which lives as long as its grant.
        session: SessionId,
        /// The client's name as it registered. The chat's named session is
        /// named after it.
        client: String,
    },
}

impl fmt::Debug for Hello {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cli => f.write_str("Cli"),
            Self::Session {
                session,
                client,
                custom_name,
                ..
            } => f
                .debug_struct("Session")
                .field("session", session)
                .field("client", client)
                .field("cwd", &NOT_SHOWN)
                .field("has_custom_name", &custom_name.is_some())
                .finish(),
            Self::Web {
                session, client, ..
            } => f
                .debug_struct("Web")
                .field("session", session)
                .field("client", client)
                .finish(),
        }
    }
}

/// The answer to `hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The account's address.
    pub address: Address,
    /// This device.
    pub device: DeviceId,
}

/// The parameters of `send`.
///
/// `Debug` shows the recipient, the size of the body, how many files there
/// are and whether a device id is given, and neither the subject, the body
/// nor a path.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendParams {
    /// An address as people write it (section 4): `jude`, or for the own
    /// account also `macbook@finley` or `macbook.api@finley`. A full address,
    /// `handle@<hub>`, is taken too.
    pub to: String,
    /// One line, at most 120 characters.
    pub subject: String,
    /// The Markdown body.
    pub body: String,
    /// Files to attach, as paths.
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// When set, every file must resolve inside this folder after following
    /// symlinks. The CLI leaves it out. For a session the daemon does not
    /// look at it: a session's files must be inside the working directory
    /// its `hello` named (section 10, "Other rules").
    #[serde(default)]
    pub restrict_to: Option<PathBuf>,
    /// For `send.approved`: the id of the device the person approved the
    /// message for, as `send.describe` gave it. It must be the device `to`
    /// names (section 7, "Approved where it was sent").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// Own-account multi-session visibility (`shared: true`), allowing offered
    /// sessions across the account to read without exclusive claim lockout.
    /// Refused on cross-account sends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

impl fmt::Debug for SendParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendParams")
            .field("to", &shown_to(&self.to))
            .field("subject", &NOT_SHOWN)
            .field("body_bytes", &self.body.len())
            .field("files", &self.files.len())
            .field("restricted", &self.restrict_to.is_some())
            .field("device_named", &self.device.is_some())
            .field("shared", &self.shared)
            .finish()
    }
}

/// The parameters of `send.approved`: those of `send`, and the id the
/// message is to have when the client made one before it asked the person.
///
/// A web device makes the id of a message a chat wants approved where it is
/// sent, keeps the message unsent, and names the id in the address of the
/// page its owner approves on (section 14, "Approving where a chat sends").
/// When the owner accepts, the message is sent under that id. Every other
/// client leaves `id` out, and the daemon makes the id, as for `send`.
///
/// `Debug` shows what [`SendParams`] shows, and the id.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedSend {
    /// What is sent, and to which device of the own account.
    #[serde(flatten)]
    pub params: SendParams,
    /// The id the message is to have, when the client made it. It must be
    /// one no message of this device has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<MessageId>,
}

impl From<SendParams> for ApprovedSend {
    /// A message whose id the daemon makes.
    fn from(params: SendParams) -> Self {
        Self { params, id: None }
    }
}

impl fmt::Debug for ApprovedSend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApprovedSend")
            .field("params", &self.params)
            .field("id", &self.id)
            .finish()
    }
}

/// The parameters of `send.describe`: what of a message says where it goes
/// and what a person is shown of it (section 7, "Approved where it was
/// sent").
///
/// `Debug` shows the recipient, and not the subject.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendTarget {
    /// An address of the own account that names a device, as in
    /// `macbook@finley` or `macbook.api@finley`.
    pub to: String,
    /// The subject of the message.
    pub subject: String,
}

impl fmt::Debug for SendTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendTarget")
            .field("to", &shown_to(&self.to))
            .field("subject", &NOT_SHOWN)
            .finish()
    }
}

/// The answer to `send.describe`: what a person is shown before they
/// approve a message where it is sent (section 7, "Approved where it was
/// sent"). The device is from this account's verified device list, and
/// the named session from what this device knows. The subject is what the
/// sender gave, made safe to show.
///
/// `Debug` does not show the subject.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendApproval {
    /// The id of the device the message is for, as the account's verified
    /// device list has it. It is what `send.approved` takes as `device`.
    pub device: DeviceId,
    /// The name of that device on that list, made safe to show.
    pub device_name: String,
    /// The address form of the device and the named session the message is
    /// for, as in `build-server.api`, when a named session was named.
    pub session: Option<String>,
    /// The subject, made safe to show.
    pub subject: String,
}

impl fmt::Debug for SendApproval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendApproval")
            .field("device", &self.device)
            .field("device_name", &self.device_name)
            .field("session_named", &self.session.is_some())
            .field("subject", &NOT_SHOWN)
            .finish()
    }
}

/// The parameters of `reply`.
///
/// `Debug` shows the message that is answered, the status, the size of the
/// body and how many files there are, and neither the body nor a path.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyParams {
    /// The message being answered.
    pub id: MessageId,
    /// The Markdown body.
    pub body: String,
    /// `done`, `declined` or `failed` close the answered message, `cancelled`
    /// withdraws a message this account sent, `working` reports progress.
    #[serde(default)]
    pub status: Option<Status>,
    /// Files to attach, as paths.
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// As in [`SendParams`].
    #[serde(default)]
    pub restrict_to: Option<PathBuf>,
    /// Own-account `shared` setting (`None` preserves the answered message's
    /// `shared` flag on own-account replies).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared: Option<bool>,
}

impl fmt::Debug for ReplyParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplyParams")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .field("files", &self.files.len())
            .field("restricted", &self.restrict_to.is_some())
            .field("shared", &self.shared)
            .finish()
    }
}

/// One answer from the daemon: `{"id": 1, "ok": ...}` or `{"id": 1, "error": ...}`.
///
/// `Debug` shows the id and the failure, and nothing of a result: the result
/// of `accept` holds a body, and that of `invite` holds the link.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// The id of the request this answers.
    pub id: u64,
    /// The result, on success. Its shape depends on the method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<serde_json::Value>,
    /// The failure, otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<IpcError>,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("id", &self.id)
            .field("ok", &self.ok.as_ref().map(|_| NOT_SHOWN))
            .field("error", &self.error)
            .finish()
    }
}

impl Response {
    /// A success answer.
    pub fn ok<T: Serialize>(id: u64, value: &T) -> Self {
        match serde_json::to_value(value) {
            Ok(value) => Self {
                id,
                ok: Some(value),
                error: None,
            },
            Err(_) => Self::error(
                id,
                IpcError::new(ErrorCode::Internal, "the answer could not be written"),
            ),
        }
    }

    /// A failure answer.
    pub fn error(id: u64, error: IpcError) -> Self {
        Self {
            id,
            ok: None,
            error: Some(error),
        }
    }

    /// Reads the result as the type the method returns.
    pub fn into_result<T: DeserializeOwned>(self) -> Result<T, IpcError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let value = self.ok.unwrap_or(serde_json::Value::Null);
        serde_json::from_value(value).map_err(|_| {
            IpcError::new(
                ErrorCode::Internal,
                "the daemon's answer is not what this command expects. Is an older daemon running?",
            )
        })
    }
}

/// Why a request failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// There is no account on this device yet.
    NotSignedIn,
    /// The request breaks a rule: a bad address, subject, file, link or state.
    Invalid,
    /// No such message, contact or device.
    NotFound,
    /// The other account is not a contact.
    NotContacts,
    /// Another session holds the message. Nothing of it is shown.
    AlreadyClaimed,
    /// The message is in a final state.
    Closed,
    /// This account or session may not do that.
    Forbidden,
    /// A person has not approved the message, or the approval a session
    /// counted on was used up (section 10, Accept gate; section 7, "An
    /// approval ends with its claim").
    ApprovalNeeded,
    /// The hub could not be reached.
    HubUnreachable,
    /// The hub refused. The message names its error code.
    Hub,
    /// The daemon failed.
    Internal,
}

/// A failure answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct IpcError {
    /// What kind of failure.
    pub code: ErrorCode,
    /// Text for a person. Never a key, a body or the content of a file.
    pub message: String,
}

impl IpcError {
    /// Builds a failure.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// An answer with nothing in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {}

/// The answer to `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusInfo {
    /// The account's address.
    pub address: Address,
    /// The hub's URL.
    pub hub: String,
    /// This device's id.
    pub device: DeviceId,
    /// This device's name.
    pub device_name: String,
    /// Whether the daemon's stream to the hub is open right now.
    pub connected: bool,
    /// Whether this device's pre-keys are on the hub, so that others can
    /// send to it (section 6, "Keeping pre-keys stocked").
    pub reachable: bool,
    /// Whether the daemon has taken this device for removed from its
    /// account: the hub refuses its signed requests while its clock agrees
    /// with the hub's (section 9, Daemon). The daemon then no longer talks
    /// to the hub, until it is started again.
    pub removed: bool,
    /// The account's contacts.
    pub contacts: Vec<Handle>,
    /// The account's devices, from the last device list of the account that
    /// this device verified: what `device` takes in `send` and `reply`
    /// (section 7, Targets). Empty when this device holds no such list, and
    /// from a daemon that does not send it.
    #[serde(default)]
    pub devices: Vec<DeviceInfo>,
    /// The account's live sessions, when the hub could be asked. The label
    /// of each is what `session` takes.
    pub sessions: Option<Vec<SessionInfo>>,
    /// Messages waiting for acceptance: for a session, those that are
    /// offered to it.
    pub waiting: usize,
    /// Messages a session on this device, or the device itself, holds.
    pub held: usize,
    /// Messages still in the outbox.
    pub queued: usize,
}

/// The answer to `trust.own_account`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStatus {
    /// Whether verified own-account messages offered to a session may be read
    /// via `accept.approved` without prompting.
    pub own_account: bool,
}

/// The answer to `invite`.
///
/// `Debug` does not show the link.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteLinkMade {
    /// The link to give to the other person. It holds the invite secret.
    pub link: String,
    /// When the invite stops working.
    pub expires_at: Timestamp,
}

impl fmt::Debug for InviteLinkMade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InviteLinkMade")
            .field("link", &NOT_SHOWN)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// One contact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactInfo {
    /// The contact's handle.
    pub handle: Handle,
    /// The contact's address.
    pub address: Address,
    /// When its account key was verified.
    pub pinned_at: Timestamp,
}

/// The answer to `contacts.check`: the account that made an invite link,
/// as its proof, checked with the link's secret, names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviterChecked {
    /// The inviter's handle.
    pub handle: Handle,
    /// The inviter's address.
    pub address: Address,
}

/// A connection that waits on this device: an invite of this device that
/// someone used, whose proof checked, and that no person has approved or
/// declined yet (section 9, "A connection that waits").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingConnection {
    /// The connection's id, which is the invite's.
    pub id: InviteId,
    /// The handle of the account that used the invite.
    pub handle: Handle,
    /// Its address.
    pub address: Address,
    /// When this device found that the invite was used.
    pub at: Timestamp,
}

/// The answer to `contacts.list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactList {
    /// The contacts, by handle.
    pub contacts: Vec<ContactInfo>,
    /// The connections that wait on this device.
    #[serde(default)]
    pub waiting: Vec<WaitingConnection>,
    /// Invites made on this device that nobody has accepted yet.
    pub open_invites: usize,
}

/// Whether the hub has a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendState {
    /// The hub accepted it.
    Sent,
    /// The daemon is still trying.
    Queued,
}

/// The answer to `send` and `reply`. A message the hub refuses for good
/// within that time is answered with an error instead, which names the
/// reason and the message's id: such a message is listed as `unsent`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendOutcome {
    /// The new message's id.
    pub id: MessageId,
    /// `sent` if the hub accepted it within 10 seconds, `queued` otherwise.
    pub state: SendState,
}

/// Where a message stands for the person looking at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineState {
    /// Still in the outbox.
    Queued,
    /// The hub refused it for good. It was never sent.
    Unsent,
    /// One of the hub's states (section 7).
    #[serde(untagged)]
    Hub(MessageState),
}

/// One message in a listing. Never a body.
///
/// `Debug` shows neither the subject nor what the message is for, which may
/// be a label.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageLine {
    /// The message id.
    pub id: MessageId,
    /// The id of the first message in the conversation, as the device shows
    /// it (section 7, "Threads as shown").
    pub thread: MessageId,
    /// The message it answers, for a reply, when section 7, "Threads as
    /// shown", lets the device show it.
    pub re: Option<MessageId>,
    /// The status it carries, for a reply.
    pub status: Option<Status>,
    /// The other party: the sender of an incoming message, the recipient of a sent one.
    pub peer: Address,
    /// The subject, sanitised for display.
    pub subject: String,
    /// Where it stands.
    pub state: LineState,
    /// When it was written.
    pub created: Timestamp,
    /// How many files it carries.
    pub files: usize,
    /// Their total size in bytes.
    pub bytes: u64,
    /// For a sent message: whether one of the recipient's devices has it.
    pub delivered: bool,
    /// For an incoming message that is claimed: whether this connection holds it.
    pub held_here: bool,
    /// Whether it is accepted on this device, or was closed while it was, so
    /// that `show` can print it (section 7, "An approval ends with its claim").
    pub accepted: bool,
    /// For a message with a target: what it is for, made safe to show. The
    /// label when it names a session, and otherwise the name of the device
    /// (section 9, `inbox`). `None` for a message without a target, and from
    /// a daemon that does not send it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// True for a waiting message that a person of this account approved
    /// where it was sent, for this device, while this device's own record of
    /// that approval stands: a session it is offered to is given it without
    /// anybody being asked here, once (section 7, "Approved where it was
    /// sent"). A listing then says `approved where it was sent`. Left out
    /// when it is false, and from a daemon that does not send it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved_where_sent: bool,
}

impl fmt::Debug for MessageLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageLine")
            .field("id", &self.id)
            .field("thread", &self.thread)
            .field("re", &self.re)
            .field("status", &self.status)
            .field("peer", &self.peer)
            .field("subject", &NOT_SHOWN)
            .field("state", &self.state)
            .field("created", &self.created)
            .field("files", &self.files)
            .field("bytes", &self.bytes)
            .field("delivered", &self.delivered)
            .field("held_here", &self.held_here)
            .field("accepted", &self.accepted)
            .field("targeted", &self.target.is_some())
            .field("approved_where_sent", &self.approved_where_sent)
            .finish()
    }
}

/// The answer to `inbox`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxView {
    /// Incoming messages nobody holds.
    pub waiting: Vec<MessageLine>,
    /// Incoming messages that are claimed: by this connection, or, for the
    /// CLI, by anything on this device.
    pub held: Vec<MessageLine>,
    /// Recently sent messages with their states.
    pub sent: Vec<MessageLine>,
    /// The connections that wait on this device, for a session of it and
    /// for the CLI. A chat of a web device is told of none (section 14).
    #[serde(default)]
    pub connections: Vec<WaitingConnection>,
}

/// The answer to `describe`: what a person sees before approving. All of it
/// is verified data except the subject, which the sender wrote.
///
/// `Debug` does not show the subject.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    /// The message id.
    pub id: MessageId,
    /// The sender's address.
    pub from: Address,
    /// The subject, sanitised for display.
    pub subject: String,
    /// How many files it carries.
    pub files: usize,
    /// Their total size in bytes.
    pub bytes: u64,
    /// The hub's state for it, as far as this device knows.
    pub state: MessageState,
    /// True when a person approved this message at the terminal of this
    /// device, with `handoff accept`, and that approval still stands: the
    /// device holds the claim it made there, or the message is a reply that
    /// carried a status, which that accept closed. It is what this device
    /// recorded itself when the command ran, never the hub's word (section
    /// 10, Accept gate). A session is given such a message without a second
    /// question.
    ///
    /// A daemon that does not send it has recorded no such approval.
    #[serde(default)]
    pub approved_at_terminal: bool,
    /// True when a person of this account approved this message where it
    /// was sent, for this device, and that approval still stands: the
    /// message waits, and it has not been claimed since it arrived (section
    /// 7, "Approved where it was sent"). It is what this device recorded
    /// itself, when it verified the message as sent by a device of its own
    /// account's device list and as naming this device, never the hub's
    /// word and never the header of a message from another account. A
    /// session the message is offered to is given it without anybody being
    /// asked here, once.
    ///
    /// A daemon that does not send it has recorded no such approval, and it
    /// is left out when there is none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved_where_sent: bool,
    /// True when the message names another device of this account than this
    /// one (section 7, Targets): it is offered there, and not here. A
    /// command is described it all the same, and `handoff inbox` lists it
    /// with the name of that device. The approval page of a web device says
    /// of such a message only that there is nothing to approve (section 14).
    ///
    /// Left out when it is false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_another_device: bool,
}

impl fmt::Debug for Approval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Approval")
            .field("id", &self.id)
            .field("from", &self.from)
            .field("subject", &NOT_SHOWN)
            .field("files", &self.files)
            .field("bytes", &self.bytes)
            .field("state", &self.state)
            .field("approved_at_terminal", &self.approved_at_terminal)
            .field("approved_where_sent", &self.approved_where_sent)
            .field("for_another_device", &self.for_another_device)
            .finish()
    }
}

/// The answer to `accept` and `show`: an accepted message.
///
/// `Debug` shows the size of the body and how many files there are, and
/// neither the body nor a path.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    /// The message id.
    pub id: MessageId,
    /// The id of the first message in the conversation, as the device shows
    /// it (section 7, "Threads as shown"): the message's own id when the
    /// device does not know that conversation between the same two
    /// accounts.
    pub thread: MessageId,
    /// The sender's address.
    pub from: Address,
    /// True when the sender is this account itself.
    pub own_account: bool,
    /// The Markdown body. Written by someone else: untrusted.
    pub body: String,
    /// Where `message.md` was saved.
    pub message_file: PathBuf,
    /// Where the files were saved, in the order of the header.
    pub files: Vec<PathBuf>,
    /// The hub's state after the claim: `claimed`, or `done` for a reply
    /// that carried a status.
    pub state: MessageState,
}

impl fmt::Debug for Accepted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Accepted")
            .field("id", &self.id)
            .field("thread", &self.thread)
            .field("from", &self.from)
            .field("own_account", &self.own_account)
            .field("body_bytes", &self.body.len())
            .field("message_file", &NOT_SHOWN)
            .field("files", &self.files.len())
            .field("state", &self.state)
            .finish()
    }
}

/// The answer to `release`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Released {
    /// The message id.
    pub id: MessageId,
    /// Its state afterwards.
    pub state: MessageState,
}

fn default_wait_timeout() -> u64 {
    60
}

/// Where a verified body in a [`ThreadView`] was loaded from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThreadBodySource {
    /// Local `outbox/<id>/message.md`.
    Outbox,
    /// SHA-256 verified local `inbox/<id>/message.md`.
    Inbox,
}

/// Verified body and local paths of a message in a [`ThreadView`].
///
/// `Debug` shows only byte count, file count, and source — never body or paths.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadContent {
    /// The message body (without YAML frontmatter).
    pub body: String,
    /// Path to `message.md` on this device.
    pub message_file: PathBuf,
    /// Saved regular files beside `message.md`.
    pub files: Vec<PathBuf>,
    /// Whether loaded from `outbox/` or verified `inbox/`.
    pub source: ThreadBodySource,
}

impl fmt::Debug for ThreadContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThreadContent")
            .field("body_bytes", &self.body.len())
            .field("message_file", &NOT_SHOWN)
            .field("files", &self.files.len())
            .field("source", &self.source)
            .finish()
    }
}

/// One chronological entry of [`ThreadView`].
///
/// `Debug` hides the subject and body content.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadEntry {
    /// The message id.
    pub id: MessageId,
    /// The message it answers under `Threads as shown`, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub re: Option<MessageId>,
    /// Reply status, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    /// Verified sender address.
    pub from: Address,
    /// Recipient address.
    pub to: Address,
    /// True when sent within the own account.
    pub own_account: bool,
    /// True when composed/sent by this account rather than received from a peer.
    pub direction_sent: bool,
    /// Creation timestamp.
    pub created: Timestamp,
    /// Sanitised subject (`framing::notice_subject`).
    pub subject: String,
    /// Current state of the message.
    pub state: LineState,
    /// Number of attachments.
    pub files_count: usize,
    /// Total attachment bytes.
    pub bytes: u64,
    /// True when waiting and approved where it was sent for this device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved_where_sent: bool,
    /// True when the local copy folder was deleted by `handoff clean`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cleaned: bool,
    /// Body content, when it is present in `outbox/` or verified `inbox/`
    /// and the connection that asked may be shown it (section 10). `None`
    /// for every other entry, which is then metadata only and names no path:
    /// an unaccepted waiting message always, a message to the own account
    /// that is not accepted on this device for everyone but the session
    /// that sent it (unless local `trust own-account` is on), and, for a
    /// chat of the web device, a message that only a session on the stdio
    /// front accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<ThreadContent>,
}

impl fmt::Debug for ThreadEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ThreadEntry")
            .field("id", &self.id)
            .field("re", &self.re)
            .field("status", &self.status)
            .field("own_account", &self.own_account)
            .field("direction_sent", &self.direction_sent)
            .field("subject", &NOT_SHOWN)
            .field("state", &self.state)
            .field("files_count", &self.files_count)
            .field("bytes", &self.bytes)
            .field("approved_where_sent", &self.approved_where_sent)
            .field("cleaned", &self.cleaned)
            .field("content", &self.content)
            .finish()
    }
}

/// The answer to `thread`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadView {
    /// The id asked for.
    pub id: MessageId,
    /// The resolved root thread id under `Threads as shown`.
    pub thread: MessageId,
    /// Chronological entries (`created_at`, `id`).
    pub entries: Vec<ThreadEntry>,
}

/// One metadata-only notice returned by `wait` (never a body).
///
/// `Debug` hides the subject and notice line.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitNotice {
    /// The message id.
    pub id: MessageId,
    /// The resolved thread id.
    pub thread: MessageId,
    /// Answered message id, if shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub re: Option<MessageId>,
    /// Reply status, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    /// Sender address.
    pub from: Address,
    /// Sanitised subject (`framing::notice_subject`).
    pub subject: String,
    /// Message state.
    pub state: LineState,
    /// Creation timestamp.
    pub created: Timestamp,
    /// Number of attachments.
    pub files: usize,
    /// Total bytes.
    pub bytes: u64,
    /// True when approved where sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved_where_sent: bool,
    /// Pre-formatted metadata notice line.
    pub line: String,
}

impl fmt::Debug for WaitNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaitNotice")
            .field("id", &self.id)
            .field("thread", &self.thread)
            .field("re", &self.re)
            .field("status", &self.status)
            .field("state", &self.state)
            .field("files", &self.files)
            .field("bytes", &self.bytes)
            .field("approved_where_sent", &self.approved_where_sent)
            .field("subject", &NOT_SHOWN)
            .field("line", &NOT_SHOWN)
            .finish()
    }
}

/// The answer to `wait`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitResult {
    /// True when a matching message, reply, or state change arrived.
    pub matched: bool,
    /// Matching metadata-only notices (never unapproved bodies).
    #[serde(default)]
    pub notices: Vec<WaitNotice>,
}

/// The answer to `clean`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cleaned {
    /// How many folders were deleted.
    pub folders: u64,
    /// The bytes of the files they held.
    pub bytes: u64,
}

/// One device of the account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    /// The device id.
    pub id: DeviceId,
    /// Its name.
    pub name: String,
    /// When it was added.
    pub added_at: Timestamp,
    /// True for the device the daemon runs on.
    pub this_device: bool,
}

/// The answer to `devices.list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    /// The account's handle.
    pub handle: Handle,
    /// The version of the list these devices come from.
    pub version: u64,
    /// The devices.
    pub devices: Vec<DeviceInfo>,
    /// The list these devices come from, as the account key signed it: the
    /// exact bytes and the signature. It is the newest list this device has
    /// seen and verified. `devices revoke` holds the list the hub gives it
    /// against this one: with the same version it must be this same list,
    /// byte for byte (section 4).
    pub signed: SignedDeviceList,
}

/// The answer to `devices.contacts_added`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactsAdded {
    /// The contacts the device had added, in the order of their handles:
    /// those whose pin on the hub it signed, and which this device would
    /// sign again. `devices revoke` names them and asks whether they are
    /// kept (section 9).
    pub contacts: Vec<Handle>,
}

/// The answer to `devices.resign_pins`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinsResigned {
    /// How many pins were signed again.
    pub count: usize,
    /// The contacts whose pins were signed again, in the order of their
    /// handles: the contacts the device that is about to be revoked had
    /// added, which are kept (section 4). `devices revoke` names them, so
    /// that the person can remove one they do not know (section 9).
    pub contacts: Vec<Handle>,
    /// The contacts of that device that were removed, each with a removal
    /// this device signed, in the order of their handles (section 4).
    #[serde(default)]
    pub removed: Vec<Handle>,
    /// How many removals that device had signed were signed again.
    #[serde(default)]
    pub removals_resigned: usize,
}

/// One line of `handoff doctor`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// What was checked.
    pub name: String,
    /// Whether it is fine.
    pub ok: bool,
    /// What was found, and what to do when it is not fine.
    pub detail: String,
}

/// The answer to `doctor`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    /// The checks, in the order they were made.
    pub checks: Vec<Check>,
}

/// What a notice is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeKind {
    /// A message is waiting.
    New,
    /// A message this session holds was withdrawn by its sender. Stop work on it.
    Cancelled,
}

/// A line the daemon sends to a session without being asked.
///
/// `Debug` does not show the notice's line, which holds the subject.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Push {
    /// A notice for the session's agent (section 10, Notices).
    Notice {
        /// What it is about.
        kind: NoticeKind,
        /// The message id.
        id: MessageId,
        /// The sender's address.
        from: Address,
        /// The one-line notice text, already sanitised.
        line: String,
    },
}

impl fmt::Debug for Push {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Notice { kind, id, from, .. } => f
                .debug_struct("Notice")
                .field("kind", kind)
                .field("id", id)
                .field("from", from)
                .field("line", &NOT_SHOWN)
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn id() -> MessageId {
        MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap()
    }

    #[test]
    fn requests_are_one_json_object_with_id_method_and_params() {
        let request = Request {
            id: 7,
            call: Call::Accept {
                id: id(),
                taking_over: false,
            },
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "id": 7, "method": "accept", "params": { "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV" } })
        );
        // A session that asked nobody says so.
        let request = Request {
            id: 8,
            call: Call::Accept {
                id: id(),
                taking_over: true,
            },
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({
                "id": 8, "method": "accept",
                "params": { "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "taking_over": true }
            })
        );
        // A request that does not say so is one whose caller asked a person.
        let line = r#"{"id":9,"method":"accept","params":{"id":"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"}}"#;
        assert_eq!(
            serde_json::from_str::<Request>(line).unwrap().call,
            Call::Accept {
                id: id(),
                taking_over: false
            }
        );
        let request = Request {
            id: 1,
            call: Call::Status,
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "id": 1, "method": "status" })
        );
        let request = Request {
            id: 2,
            call: Call::ContactsAdd {
                link: "handoff:invite/x#s".to_owned(),
                approved: Handle::parse("elena").unwrap(),
            },
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "id": 2, "method": "contacts.add", "params": { "link": "handoff:invite/x#s", "approved": "elena" } })
        );
    }

    #[test]
    fn every_method_round_trips() {
        let calls = vec![
            Call::Hello(Hello::Cli),
            Call::Hello(Hello::Session {
                session: SessionId::parse("ses_7k2m9q4x1c8p").unwrap(),
                client: "claude-code".to_owned(),
                cwd: PathBuf::from("/work/api"),
                custom_name: Some("auth".to_owned()),
            }),
            Call::Hello(Hello::Web {
                session: SessionId::parse("ses_7k2m9q4x1c8p").unwrap(),
                client: "Claude".to_owned(),
            }),
            Call::Status,
            Call::Invite,
            Call::ContactsList,
            Call::ContactsCheck {
                link: "l".to_owned(),
            },
            Call::ContactsAdd {
                link: "l".to_owned(),
                approved: Handle::parse("elena").unwrap(),
            },
            Call::ContactsApprove {
                id: InviteId::parse("0123456789abcdef0123456789abcdef").unwrap(),
                approved: Handle::parse("elena").unwrap(),
            },
            Call::ContactsDecline {
                id: InviteId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            },
            Call::ContactsRemove {
                handle: Handle::parse("elena").unwrap(),
            },
            Call::Send(SendParams {
                to: "elena".to_owned(),
                subject: "s".to_owned(),
                body: "b".to_owned(),
                files: vec![PathBuf::from("a.txt")],
                restrict_to: Some(PathBuf::from("/work")),
                device: None,
                shared: false,
            }),
            Call::Send(SendParams {
                to: "finley".to_owned(),
                subject: "s".to_owned(),
                body: "b".to_owned(),
                files: Vec::new(),
                restrict_to: None,
                device: Some("build server".to_owned()),
                shared: true,
            }),
            Call::DescribeSend(SendTarget {
                to: "finley".to_owned(),
                subject: "s".to_owned(),
            }),
            Call::DescribeSend(SendTarget {
                to: "finley".to_owned(),
                subject: "s".to_owned(),
            }),
            Call::SendApproved(
                SendParams {
                    to: "finley".to_owned(),
                    subject: "s".to_owned(),
                    body: "b".to_owned(),
                    files: Vec::new(),
                    restrict_to: None,
                    device: Some("dev_7k2m9q4x1c8p".to_owned()),
                    shared: false,
                }
                .into(),
            ),
            Call::SendApproved(ApprovedSend {
                params: SendParams {
                    to: "finley".to_owned(),
                    subject: "s".to_owned(),
                    body: "b".to_owned(),
                    files: Vec::new(),
                    restrict_to: None,
                    device: Some("dev_7k2m9q4x1c8p".to_owned()),
                    shared: true,
                },
                id: Some(id()),
            }),
            Call::Inbox,
            Call::Describe { id: id() },
            Call::Accept {
                id: id(),
                taking_over: false,
            },
            Call::Accept {
                id: id(),
                taking_over: true,
            },
            Call::AcceptApprovedWhereSent { id: id() },
            Call::AcceptApproved { id: id() },
            Call::Thread { id: id() },
            Call::Wait {
                id: Some(id()),
                timeout_secs: 30,
            },
            Call::Wait {
                id: None,
                timeout_secs: 60,
            },
            Call::WaitCancel { request: 7 },
            Call::Show { id: id() },
            Call::Reply(ReplyParams {
                id: id(),
                body: "b".to_owned(),
                status: Some(Status::Done),
                files: Vec::new(),
                restrict_to: None,
                shared: None,
            }),
            Call::Reply(ReplyParams {
                id: id(),
                body: "b".to_owned(),
                status: None,
                files: Vec::new(),
                restrict_to: None,
                shared: Some(false),
            }),
            Call::Release { id: id() },
            Call::Clean,
            Call::DevicesList,
            Call::DevicesContactsAdded {
                device: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            },
            Call::DevicesResignPins {
                revoked: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
                remove: Vec::new(),
            },
            Call::DevicesResignPins {
                revoked: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
                remove: vec![Handle::parse("elena").unwrap()],
            },
            Call::Doctor,
        ];
        for (n, call) in calls.into_iter().enumerate() {
            let request = Request { id: n as u64, call };
            let line = serde_json::to_string(&request).unwrap();
            assert!(!line.contains('\n'), "one request is one line");
            assert_eq!(
                serde_json::from_str::<Request>(&line).unwrap(),
                request,
                "{line}"
            );
        }
    }

    #[test]
    fn hello_names_the_role() {
        assert_eq!(
            serde_json::to_value(Call::Hello(Hello::Cli)).unwrap(),
            json!({ "method": "hello", "params": { "role": "cli" } })
        );
        let session: Call = serde_json::from_value(json!({
            "method": "hello",
            "params": { "role": "session", "session": "ses_7k2m9q4x1c8p", "client": "c", "cwd": "/w" }
        }))
        .unwrap();
        assert!(matches!(session, Call::Hello(Hello::Session { .. })));
        // Section 14: a chat connected to the web device.
        assert_eq!(
            serde_json::to_value(Call::Hello(Hello::Web {
                session: SessionId::parse("ses_7k2m9q4x1c8p").unwrap(),
                client: "Claude".to_owned(),
            }))
            .unwrap(),
            json!({
                "method": "hello",
                "params": {
                    "role": "web", "session": "ses_7k2m9q4x1c8p", "client": "Claude"
                }
            })
        );
    }

    #[test]
    fn send_and_reply_params_default_their_optional_members() {
        let call: Call = serde_json::from_value(json!({
            "method": "send",
            "params": { "to": "elena", "subject": "s", "body": "b" }
        }))
        .unwrap();
        let Call::Send(params) = call else {
            panic!("not a send")
        };
        assert!(params.files.is_empty());
        assert_eq!(params.restrict_to, None);
    }

    #[test]
    fn answers_carry_ok_or_error_and_the_request_id() {
        let ok = Response::ok(
            3,
            &Released {
                id: id(),
                state: MessageState::Waiting,
            },
        );
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            json!({ "id": 3, "ok": { "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "state": "waiting" } })
        );
        let released: Released = ok.into_result().unwrap();
        assert_eq!(released.state, MessageState::Waiting);

        let failed = Response::error(
            4,
            IpcError::new(ErrorCode::AlreadyClaimed, "another session holds it"),
        );
        assert_eq!(
            serde_json::to_value(&failed).unwrap(),
            json!({ "id": 4, "error": { "code": "already_claimed", "message": "another session holds it" } })
        );
        let error = failed.into_result::<Released>().unwrap_err();
        assert_eq!(error.code, ErrorCode::AlreadyClaimed);
    }

    #[test]
    fn an_answer_of_the_wrong_shape_is_an_internal_error_not_a_panic() {
        let odd = Response {
            id: 1,
            ok: Some(json!({ "unexpected": true })),
            error: None,
        };
        assert_eq!(
            odd.into_result::<Released>().unwrap_err().code,
            ErrorCode::Internal
        );
        let empty = Response {
            id: 1,
            ok: None,
            error: None,
        };
        assert_eq!(
            empty.into_result::<Done>().unwrap_err().code,
            ErrorCode::Internal
        );
        // An answer with nothing to say still carries an empty object.
        let done = Response::ok(2, &Done {});
        assert_eq!(
            serde_json::to_value(&done).unwrap(),
            json!({ "id": 2, "ok": {} })
        );
        assert_eq!(done.into_result::<Done>().unwrap(), Done {});
    }

    #[test]
    fn error_codes_are_snake_case_words() {
        for (code, text) in [
            (ErrorCode::NotSignedIn, "not_signed_in"),
            (ErrorCode::Invalid, "invalid"),
            (ErrorCode::NotFound, "not_found"),
            (ErrorCode::NotContacts, "not_contacts"),
            (ErrorCode::AlreadyClaimed, "already_claimed"),
            (ErrorCode::Closed, "closed"),
            (ErrorCode::Forbidden, "forbidden"),
            (ErrorCode::ApprovalNeeded, "approval_needed"),
            (ErrorCode::HubUnreachable, "hub_unreachable"),
            (ErrorCode::Hub, "hub"),
            (ErrorCode::Internal, "internal"),
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), json!(text));
        }
    }

    #[test]
    fn a_line_state_is_a_local_word_or_one_of_the_hubs_states() {
        assert_eq!(
            serde_json::to_value(LineState::Queued).unwrap(),
            json!("queued")
        );
        assert_eq!(
            serde_json::to_value(LineState::Unsent).unwrap(),
            json!("unsent")
        );
        assert_eq!(
            serde_json::to_value(LineState::Hub(MessageState::Claimed)).unwrap(),
            json!("claimed")
        );
        assert_eq!(
            serde_json::from_value::<LineState>(json!("done")).unwrap(),
            LineState::Hub(MessageState::Done)
        );
        assert_eq!(
            serde_json::from_value::<LineState>(json!("queued")).unwrap(),
            LineState::Queued
        );
        assert!(serde_json::from_value::<LineState>(json!("nonsense")).is_err());
    }

    /// Section 11, requirement 1, and section 9, Daemon: a log never holds a
    /// body, a subject or a file name. So nothing of the protocol shows one
    /// when it is written with `{:?}`, and no invite link either.
    #[test]
    fn req_01_debug_output_shows_no_body_no_subject_no_path_and_no_link() {
        const MARKER: &str = "MARKER";
        let address = Address::parse("finley@hub.example").unwrap();
        let path = |text: &str| PathBuf::from(text.replace("{}", MARKER));
        let send = SendParams {
            to: "elena".to_owned(),
            subject: format!("subject {MARKER}"),
            body: format!("body {MARKER}"),
            files: vec![path("/work/{}.csv"), path("/work/{}.txt")],
            restrict_to: Some(path("/work/{}")),
            // A device name and a label, which ends with a folder's name.
            device: Some(format!("device {MARKER}")),
            shared: false,
        };
        let reply = ReplyParams {
            id: id(),
            body: format!("body {MARKER}"),
            status: Some(Status::Done),
            files: vec![path("/work/{}.csv")],
            restrict_to: Some(path("/work/{}")),
            shared: None,
        };
        let hello = Hello::Session {
            session: SessionId::parse("ses_7k2m9q4x1c8p").unwrap(),
            client: "claude-code".to_owned(),
            cwd: path("/work/{}"),
            custom_name: Some(format!("name {MARKER}")),
        };
        let add = Call::ContactsAdd {
            link: format!("handoff:invite/0123456789abcdef#{MARKER}"),
            approved: Handle::parse("elena").unwrap(),
        };
        let check = Call::ContactsCheck {
            link: format!("handoff:invite/0123456789abcdef#{MARKER}"),
        };
        let made = InviteLinkMade {
            link: format!("handoff:invite/0123456789abcdef#{MARKER}"),
            expires_at: Timestamp::from_unix(1_800_000_000).unwrap(),
        };
        let accepted = Accepted {
            id: id(),
            thread: id(),
            from: address.clone(),
            own_account: false,
            body: format!("body {MARKER}"),
            message_file: path("/{}/inbox/msg_x/message.md"),
            files: vec![path("/h/inbox/msg_x/files/{}.csv")],
            state: MessageState::Claimed,
        };
        let approval = Approval {
            id: id(),
            from: address.clone(),
            subject: format!("subject {MARKER}"),
            files: 1,
            bytes: 2048,
            state: MessageState::Waiting,
            approved_at_terminal: false,
            approved_where_sent: false,
            for_another_device: false,
        };
        let line = MessageLine {
            id: id(),
            thread: id(),
            re: None,
            status: None,
            peer: address.clone(),
            subject: format!("subject {MARKER}"),
            state: LineState::Queued,
            created: Timestamp::from_unix(1_800_000_000).unwrap(),
            files: 1,
            bytes: 2048,
            delivered: false,
            held_here: false,
            accepted: false,
            target: Some(format!("macbook/{MARKER}")),
            approved_where_sent: false,
        };
        let view = InboxView {
            waiting: vec![line.clone()],
            held: vec![line.clone()],
            sent: vec![line.clone()],
            connections: Vec::new(),
        };
        let push = Push::Notice {
            kind: NoticeKind::New,
            id: id(),
            from: address.clone(),
            line: format!("Handoff from finley@hub.example: \"{MARKER}\""),
        };
        let thread_view = ThreadView {
            id: id(),
            thread: id(),
            entries: vec![ThreadEntry {
                id: id(),
                re: None,
                status: None,
                from: address.clone(),
                to: address.clone(),
                own_account: true,
                direction_sent: false,
                created: Timestamp::from_unix(1_800_000_000).unwrap(),
                subject: format!("subject {MARKER}"),
                state: LineState::Hub(MessageState::Waiting),
                files_count: 1,
                bytes: 2048,
                approved_where_sent: false,
                cleaned: false,
                content: Some(ThreadContent {
                    body: format!("body {MARKER}"),
                    message_file: path("/{}/inbox/msg_x/message.md"),
                    files: vec![path("/h/inbox/msg_x/files/{}.csv")],
                    source: ThreadBodySource::Inbox,
                }),
            }],
        };
        let wait_result = WaitResult {
            matched: true,
            notices: vec![WaitNotice {
                id: id(),
                thread: id(),
                re: None,
                status: None,
                from: address,
                subject: format!("subject {MARKER}"),
                state: LineState::Hub(MessageState::Waiting),
                created: Timestamp::from_unix(1_800_000_000).unwrap(),
                files: 1,
                bytes: 2048,
                approved_where_sent: false,
                line: format!("Handoff from finley@hub.example: \"{MARKER}\""),
            }],
        };

        let both = |value: &dyn std::fmt::Debug| [format!("{value:?}"), format!("{value:#?}")];
        let shown = [
            both(&send),
            both(&Call::Send(send.clone())),
            both(&Request {
                id: 1,
                call: Call::Send(send.clone()),
            }),
            both(&reply),
            both(&Call::Reply(reply.clone())),
            both(&hello),
            both(&Call::Hello(hello.clone())),
            both(&add),
            both(&check),
            both(&Request { id: 2, call: add }),
            both(&made),
            both(&Response::ok(3, &made)),
            both(&accepted),
            both(&Response::ok(4, &accepted)),
            both(&approval),
            both(&Response::ok(5, &approval)),
            both(&line),
            both(&view),
            both(&Response::ok(6, &view)),
            both(&push),
            both(&thread_view),
            both(&Response::ok(7, &thread_view)),
            both(&wait_result),
            both(&Response::ok(8, &wait_result)),
        ];
        for text in shown.iter().flatten() {
            assert!(!text.contains(MARKER), "{text}");
        }

        // What tells one request or answer from another is still shown: the
        // method, the message, sizes and counts, and an error as it is.
        let shown = format!("{send:?}");
        assert!(shown.contains("to: \"elena\""), "{shown}");
        assert!(shown.contains("body_bytes: 11"), "{shown}");
        assert!(shown.contains("files: 2"), "{shown}");
        assert!(shown.contains("restricted: true"), "{shown}");
        let shown = format!("{:?}", Call::Reply(reply));
        assert!(shown.contains("Reply"), "{shown}");
        assert!(shown.contains("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"), "{shown}");
        assert!(shown.contains("Done"), "{shown}");
        let shown = format!("{hello:?}");
        assert!(shown.contains("ses_7k2m9q4x1c8p"), "{shown}");
        assert!(shown.contains("claude-code"), "{shown}");
        let shown = format!("{accepted:?}");
        assert!(shown.contains("body_bytes: 11"), "{shown}");
        assert!(shown.contains("files: 1"), "{shown}");
        let accept = Call::Accept {
            id: id(),
            taking_over: true,
        };
        let shown = format!("{accept:?}");
        assert!(shown.contains("Accept"), "{shown}");
        assert!(shown.contains("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"), "{shown}");
        assert!(shown.contains("taking_over: true"), "{shown}");
        let failed = Response::error(7, IpcError::new(ErrorCode::Closed, "it is closed"));
        let shown = format!("{failed:?}");
        assert!(shown.contains("id: 7"), "{shown}");
        assert!(shown.contains("Closed"), "{shown}");
        assert!(shown.contains("it is closed"), "{shown}");
    }

    /// Section 10, Accept gate: an approval at the terminal is something the
    /// daemon says in so many words. An answer that does not say it, as an
    /// older daemon's, is read as no approval.
    #[test]
    fn req_05_an_approval_at_the_terminal_is_said_or_it_is_not_there() {
        let said = json!({
            "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "from": "elena@hub.example", "subject": "s",
            "files": 0, "bytes": 0, "state": "claimed", "approved_at_terminal": true
        });
        let approval: Approval = serde_json::from_value(said.clone()).unwrap();
        assert!(approval.approved_at_terminal);
        assert_eq!(serde_json::to_value(&approval).unwrap(), said);

        let mut silent = said;
        silent
            .as_object_mut()
            .unwrap()
            .remove("approved_at_terminal");
        let approval: Approval = serde_json::from_value(silent).unwrap();
        assert!(!approval.approved_at_terminal);
        assert!(format!("{approval:?}").contains("approved_at_terminal: false"));
    }

    /// Section 7, "Approved where it was sent": that a message was approved
    /// where it was sent is something the daemon says in so many words, from
    /// its own record. An answer that does not say it, as an older daemon's,
    /// is read as no approval, and a daemon that has none does not write
    /// the member.
    #[test]
    fn req_05_an_approval_where_it_was_sent_is_said_or_it_is_not_there() {
        let said = json!({
            "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "from": "finley@hub.example", "subject": "s",
            "files": 0, "bytes": 0, "state": "waiting", "approved_at_terminal": false,
            "approved_where_sent": true
        });
        let approval: Approval = serde_json::from_value(said.clone()).unwrap();
        assert!(approval.approved_where_sent && !approval.approved_at_terminal);
        assert_eq!(serde_json::to_value(&approval).unwrap(), said);
        assert!(format!("{approval:?}").contains("approved_where_sent: true"));

        let mut silent = said;
        silent
            .as_object_mut()
            .unwrap()
            .remove("approved_where_sent");
        let approval: Approval = serde_json::from_value(silent.clone()).unwrap();
        assert!(!approval.approved_where_sent);
        assert_eq!(serde_json::to_value(&approval).unwrap(), silent);
        // Nothing but the JSON Boolean `true` says it.
        for not_true in [json!("true"), json!(1), json!("sender"), json!(null)] {
            let mut odd = silent.clone();
            odd["approved_where_sent"] = not_true;
            assert!(serde_json::from_value::<Approval>(odd).is_err());
        }
    }

    /// The requests of section 7, "Approved where it was sent", as they are
    /// on the local protocol. A plain `send` and a plain `accept` are other
    /// methods: neither can be read as one that carries or rests on such an
    /// approval, and no member of theirs makes them one.
    #[test]
    fn req_05_the_requests_about_an_approval_where_it_is_sent_are_methods_of_their_own() {
        let params = SendParams {
            to: "finley".to_owned(),
            subject: "s".to_owned(),
            body: "b".to_owned(),
            files: Vec::new(),
            restrict_to: None,
            device: Some("dev_7k2m9q4x1c8p".to_owned()),
            shared: false,
        };
        let approved = Request {
            id: 1,
            call: Call::SendApproved(params.clone().into()),
        };
        assert_eq!(
            serde_json::to_value(&approved).unwrap(),
            json!({
                "id": 1, "method": "send.approved",
                "params": {
                    "to": "finley", "subject": "s", "body": "b", "files": [],
                    "restrict_to": null, "device": "dev_7k2m9q4x1c8p"
                }
            })
        );
        // A web device names the id the message is to have (section 14,
        // "Approving where a chat sends"). It is one more member, and a
        // request without it reads as one whose id the daemon makes.
        let kept = Request {
            id: 6,
            call: Call::SendApproved(ApprovedSend {
                params: params.clone(),
                id: Some(id()),
            }),
        };
        let line = serde_json::to_value(&kept).unwrap();
        assert_eq!(line["method"], "send.approved");
        assert_eq!(line["params"]["id"], "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV");
        assert_eq!(line["params"]["device"], "dev_7k2m9q4x1c8p");
        assert_eq!(
            serde_json::from_value::<Request>(line).unwrap(),
            kept,
            "it reads back as it was written"
        );
        let line = r#"{"id":7,"method":"send.approved","params":{"to":"finley","subject":"s","body":"b","device":"dev_7k2m9q4x1c8p"}}"#;
        assert_eq!(
            serde_json::from_str::<Request>(line).unwrap().call,
            Call::SendApproved(params.clone().into())
        );
        let unasked = Request {
            id: 2,
            call: Call::AcceptApprovedWhereSent { id: id() },
        };
        assert_eq!(
            serde_json::to_value(&unasked).unwrap(),
            json!({
                "id": 2, "method": "accept.approved_where_sent",
                "params": { "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV" }
            })
        );
        let describe = Request {
            id: 3,
            call: Call::DescribeSend(SendTarget {
                to: "finley".to_owned(),
                subject: "s".to_owned(),
            }),
        };
        assert_eq!(
            serde_json::to_value(&describe).unwrap(),
            json!({
                "id": 3, "method": "send.describe",
                "params": { "to": "finley", "subject": "s" }
            })
        );

        // A `send` that holds members named like an approval is a plain
        // `send`, and an `accept` that holds them is a plain `accept`.
        let line = r#"{"id":4,"method":"send","params":{"to":"finley","subject":"s","body":"b","device":"dev_7k2m9q4x1c8p","approved":true,"approve":true,"approved_where_sent":true}}"#;
        assert_eq!(
            serde_json::from_str::<Request>(line).unwrap().call,
            Call::Send(params)
        );
        let line = r#"{"id":5,"method":"accept","params":{"id":"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV","approved_where_sent":true,"sender_approved":true}}"#;
        assert_eq!(
            serde_json::from_str::<Request>(line).unwrap().call,
            Call::Accept {
                id: id(),
                taking_over: false
            }
        );
    }

    /// Section 11, requirement 1: what the person is shown at the sender
    /// holds a subject and the name of a session, which ends with the name
    /// of a folder, and `Debug` shows neither.
    #[test]
    fn req_01_debug_output_of_a_send_approval_shows_no_subject_and_no_label() {
        const MARKER: &str = "MARKER";
        let target = SendTarget {
            to: format!("macbook.{MARKER}@finley"),
            subject: format!("subject {MARKER}"),
        };
        let described = SendApproval {
            device: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            device_name: "build server".to_owned(),
            session: Some(format!("macbook/{MARKER}")),
            subject: format!("subject {MARKER}"),
        };
        for shown in [
            format!("{target:?}"),
            format!("{:?}", Call::DescribeSend(target.clone())),
            format!("{described:?}"),
            format!("{:?}", Response::ok(1, &described)),
        ] {
            assert!(!shown.contains(MARKER), "{shown}");
        }
        let shown = format!("{:?}", Call::DescribeSend(target));
        assert!(shown.contains("DescribeSend"), "{shown}");
        assert!(shown.contains("@finley"), "{shown}");
        let shown = format!("{described:?}");
        assert!(shown.contains("dev_7k2m9q4x1c8p"), "{shown}");
        assert!(shown.contains("build server"), "{shown}");
        let unasked = Call::AcceptApprovedWhereSent { id: id() };
        let shown = format!("{unasked:?}");
        assert!(shown.contains("AcceptApprovedWhereSent"), "{shown}");
        assert!(shown.contains("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"), "{shown}");
    }

    #[test]
    fn a_push_is_marked_by_its_event_member() {
        let push = Push::Notice {
            kind: NoticeKind::Cancelled,
            id: id(),
            from: Address::parse("finley@hub.example").unwrap(),
            line: "Handoff from finley@hub.example was cancelled".to_owned(),
        };
        let value = serde_json::to_value(&push).unwrap();
        assert_eq!(value["event"], "notice");
        assert_eq!(value["kind"], "cancelled");
        assert_eq!(serde_json::from_value::<Push>(value).unwrap(), push);
    }
}
