//! The twelve tools of section 10: their names, what `tools/list` says of
//! each, and how their arguments are read (nine of them served by a web
//! device, section 14).
//!
//! The input schemas are written out here as plain JSON Schema: an object
//! with string members, `files` as an array of strings, `status` and
//! `activity` as string enums, `timeout_seconds` as a bounded integer, and
//! booleans for `approve` and `shared`. No type arrays, no `anyOf`, no `$ref`
//! and no `$defs`, which a schema derived from the Rust types would hold for
//! the optional members. Some of the agent tools of section 9 pass a tool's
//! schema on to a model API that takes only this plain form.
//!
//! No tool has an input that could carry the account key (section 11,
//! requirement 2), and `handoff_accept` has none but the id: nothing in a
//! tool's arguments can approve a message (section 10, Accept gate).
//!
//! `handoff_send` has the one input that is not a string or a list of them:
//! `approve`, a boolean. It approves nothing. It has the server ask the
//! person, now, to approve the message for the named device of their own
//! account, and only the person's explicit yes is an approval (section 7,
//! "Approved where it was sent").
//!
//! The entry of `handoff_accept`, and of no other tool, carries the mark
//! that has Claude Code show its own permission prompt on every call
//! ([`REQUIRES_USER_INTERACTION`]). That prompt is a second barrier in
//! Claude Code only. It is never the approval: the form, or `handoff
//! accept` at a terminal, stays that.
//!
//! The entries of `handoff_inbox`, `handoff_send`, `handoff_reply`,
//! `handoff_accept` and `handoff_status` name the card in
//! `_meta.ui.resourceUri` (section 10, Cards). `handoff_release` names none.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use handoff_core::api::{SessionActivity, validate_summary};
use handoff_core::header::Status;
use handoff_core::ids::MessageId;
use rmcp::model::{JsonObject, MetaObject, Tool, ToolAnnotations};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::mcp::card;

/// One of the twelve tools of section 10.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolName {
    /// `handoff_send`.
    Send,
    /// `handoff_inbox`.
    Inbox,
    /// `handoff_accept`.
    Accept,
    /// `handoff_read_approved`.
    ReadApproved,
    /// `handoff_thread`.
    Thread,
    /// `handoff_wait`.
    Wait,
    /// `handoff_reply`.
    Reply,
    /// `handoff_release`.
    Release,
    /// `handoff_status`.
    Status,
    /// `handoff_presence`.
    Presence,
    /// `handoff_invite`.
    Invite,
    /// `handoff_connect`.
    Connect,
}

/// The member of a tool's `_meta` in `tools/list` that marks it for Claude
/// Code's own prompt (section 10, Accept gate).
///
/// Claude Code's documentation of 30 November 2026
/// (<https://code.claude.com/docs/en/mcp.md>, "Require approval for a
/// specific tool") says: "you can mark a tool as requiring explicit approval
/// by setting `_meta["anthropic/requiresUserInteraction"]` to `true` in the
/// tool's `tools/list` response entry. The value must be the JSON Boolean
/// `true`; any other value is ignored." Of a tool marked so it says that
/// its permission prompt is shown on every call, also in the permissive
/// modes, that no allow rule skips it, and that where nobody can answer,
/// as in `claude -p`, the call is denied. Other clients ignore the member.
///
/// A tool's `_meta` is in MCP's schema from revision 2025-06-18 on. The
/// schemas of 2025-03-26 and 2024-11-05 do not name it for a tool and do
/// not forbid a member they do not name, so the entry is the same in every
/// revision the server answers.
pub(crate) const REQUIRES_USER_INTERACTION: &str = "anthropic/requiresUserInteraction";

/// The member of a tool's `_meta` in `tools/list` that the MCP Apps
/// extension reads (section 10, Cards). Its member `resourceUri` names the
/// resource a host shows with the tool's result.
///
/// The extension's specification of 26 January 2026 has it as
/// `_meta.ui.resourceUri`, and says of the flat `_meta["ui/resourceUri"]`
/// that it is deprecated. Only the first is sent. A tool that does not say
/// who may see it is seen by the model and by the card: "`visibility`
/// defaults to `["model", "app"]` if omitted".
pub(crate) const UI: &str = "ui";

/// What `tools/list` says of an id.
const ID: &str = "The id of the message, as handoff_inbox lists it: msg_ and 26 characters.";

/// What `tools/list` says of `approve`.
const APPROVE: &str = "Optional. Set it to true to ask your user, now, to approve this message \
for the device of their own account that to names: a session on that device is then given it \
without anyone being asked there, once. For a machine nobody is at. It asks, and approves nothing \
by itself: if your user does not say yes, nothing is sent. Only when to names one of your own \
devices, as in macbook@you or macbook.api@you.";

/// What `tools/list` says of `files`.
const FILES: &str = "Paths of files to send with it, each at most 100 MB. Each must be inside the \
working directory of this session.";

impl ToolName {
    /// The twelve, in the order of section 10's table: what the stdio front
    /// serves.
    pub(crate) const ALL: [Self; 12] = [
        Self::Send,
        Self::Inbox,
        Self::Accept,
        Self::ReadApproved,
        Self::Thread,
        Self::Wait,
        Self::Reply,
        Self::Release,
        Self::Status,
        Self::Presence,
        Self::Invite,
        Self::Connect,
    ];

    /// The nine a web device serves: all but `handoff_presence`,
    /// `handoff_invite` and `handoff_connect` (section 14).
    pub(crate) const ON_THE_WEB: [Self; 9] = [
        Self::Send,
        Self::Inbox,
        Self::Accept,
        Self::ReadApproved,
        Self::Thread,
        Self::Wait,
        Self::Reply,
        Self::Release,
        Self::Status,
    ];

    /// The tool's name. Section 10 fixes them.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Send => "handoff_send",
            Self::Inbox => "handoff_inbox",
            Self::Accept => "handoff_accept",
            Self::ReadApproved => "handoff_read_approved",
            Self::Thread => "handoff_thread",
            Self::Wait => "handoff_wait",
            Self::Reply => "handoff_reply",
            Self::Release => "handoff_release",
            Self::Status => "handoff_status",
            Self::Presence => "handoff_presence",
            Self::Invite => "handoff_invite",
            Self::Connect => "handoff_connect",
        }
    }

    /// The tool with this name.
    pub(crate) fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    /// The tool with this name, among those a web device serves.
    pub(crate) fn named_on_the_web(name: &str) -> Option<Self> {
        Self::ON_THE_WEB
            .into_iter()
            .find(|tool| tool.name() == name)
    }

    /// What the tool does, for the agent that chooses among them.
    fn description(self) -> &'static str {
        match self {
            Self::Send => {
                "Send a new message to a contact by their handle, or to your own account to reach \
                 your other sessions. A contact's message reaches whichever of their sessions they \
                 accept it in. In your own account you may name one device or one session in to, \
                 as handoff_status lists them. With approve, your user is asked now to approve it \
                 for that device. With shared true on an own-account message, offered sessions \
                 across the account coordinate without exclusive claim lockout. Returns the \
                 message id, marked sent if the hub accepted it within 10 seconds, or queued if \
                 the daemon is still retrying."
            }
            Self::Inbox => {
                "List the messages that wait and are offered to this session (id, sender, \
                 subject, age, file count and size), the messages this session holds, the states \
                 of recently sent messages, and waiting connections. Never a body."
            }
            Self::Accept => {
                "Accept a waiting message after your user approves it: claims it, saves it under \
                 the inbox folder, and returns its content and saved files info. Call it only \
                 when your user asks you to accept."
            }
            Self::ReadApproved => {
                "Read (and claim/save if waiting) content only when approval already stands \
                 (approved at terminal, approved where it was sent, active own-account thread \
                 continuation lease, or local trust own-account on a verified own-account \
                 message); refuses all others without prompting."
            }
            Self::Thread => {
                "Read the chronological thread history for a message or thread id from local \
                 outbox and accepted verified inbox copies, showing unaccepted waiting messages \
                 as metadata-only notices."
            }
            Self::Wait => {
                "Wait via daemon push for a matching incoming message, reply, or state change; \
                 returns metadata notices only (never unapproved bodies), or a timeout notice \
                 when none arrives."
            }
            Self::Reply => {
                "Reply in the thread of a message. The status done, declined or failed closes a \
                 message this session holds. cancelled withdraws a message this account sent. \
                 working reports progress and changes nothing. Optional shared is allowed on \
                 own-account replies."
            }
            Self::Release => {
                "Give a message this session holds back, so that it waits again and another \
                 session can accept it."
            }
            Self::Status => {
                "Show this account's address, its contacts, whether this device is signed in, \
                 the account's devices, and the account's live sessions, each with its address, \
                 such as macbook.api@you, plus activity and summary when set."
            }
            Self::Presence => {
                "Update this stdio session's live activity (idle, working, or waiting) and \
                 optional short summary (at most 120 characters) shown in handoff_status."
            }
            Self::Invite => {
                "Make a one-time invite link for your user to send to the person they want to \
                 connect with. It works once and for 7 days. Nobody is added until your user \
                 approves the person who used it."
            }
            Self::Connect => {
                "Add a contact after your user approves it. With link: the person who made that \
                 handoff invite link, when your user gives you one. With id: a person who used \
                 an invite of your user's, as handoff_inbox lists them. Give exactly one. Call \
                 it only when your user asks you to connect."
            }
        }
    }

    /// The tool's input, as JSON Schema.
    fn input_schema(self) -> Value {
        let text = |description: &str| json!({ "type": "string", "description": description });
        let files = json!({
            "type": "array",
            "items": { "type": "string" },
            "description": FILES,
        });
        match self {
            Self::Send => json!({
                "type": "object",
                "properties": {
                    "to": text(
                        "Who it is for, as people write it: a contact's handle, like jude, which \
                         reaches whichever of their sessions they choose. Or your own account: \
                         your handle for all your sessions, a device like macbook@you, or a \
                         session on it like macbook.api@you."
                    ),
                    "subject": text(
                        "One line, at most 120 characters. The recipient sees it before \
                         accepting."
                    ),
                    "body": text(
                        "The message, as Markdown. Make it self-contained: the recipient's \
                         agent has none of this conversation."
                    ),
                    "files": files,
                    "approve": { "type": "boolean", "description": APPROVE },
                    "shared": {
                        "type": "boolean",
                        "description":
                            "Optional. Only for messages to your own account: set true to mark a \
                             shared own-account thread so offered sessions coordinate without \
                             exclusive claim lockout."
                    },
                },
                "required": ["to", "subject", "body"],
            }),
            Self::Reply => json!({
                "type": "object",
                "properties": {
                    "id": text("The id of the message you answer: msg_ and 26 characters."),
                    "body": text("The reply, as Markdown."),
                    "status": {
                        "type": "string",
                        "enum": STATUSES.map(Status::as_str),
                        "description":
                            "done, declined or failed closes the message you answer, which this \
                             session must hold. cancelled withdraws a message this account \
                             sent. working reports progress. Leave it out to ask a question \
                             back.",
                    },
                    "files": files,
                    "shared": {
                        "type": "boolean",
                        "description":
                            "Optional. Only for own-account replies: set false to narrow back \
                             to exclusive claim or true to mark shared. Omit to preserve an \
                             existing shared thread."
                    },
                },
                "required": ["id", "body"],
            }),
            Self::Accept | Self::ReadApproved | Self::Thread | Self::Release => json!({
                "type": "object",
                "properties": { "id": text(ID) },
                "required": ["id"],
            }),
            Self::Wait => json!({
                "type": "object",
                "properties": {
                    "id": text(
                        "Optional. The message or thread id to watch: msg_ and 26 characters. \
                         Leave it out to wait for any waiting message offered to this session."
                    ),
                    "timeout_seconds": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 300,
                        "description":
                            "Optional. Seconds to wait via daemon push (1 to 300, default 60)."
                    },
                },
            }),
            Self::Presence => json!({
                "type": "object",
                "properties": {
                    "activity": {
                        "type": "string",
                        "enum": ["idle", "working", "waiting"],
                        "description": "What this session is doing: idle, working or waiting.",
                    },
                    "summary": text(
                        "Optional short summary of current work, at most 120 characters."
                    ),
                },
                "required": ["activity"],
            }),
            Self::Connect => json!({
                "type": "object",
                "properties": {
                    "link": text(
                        "A handoff invite link your user gave you: handoff:invite/<id>#<secret>, \
                         whole."
                    ),
                    "id": text(
                        "The id of a connection that waits, as handoff_inbox lists it: 32 \
                         characters."
                    ),
                },
            }),
            Self::Inbox | Self::Status | Self::Invite => {
                json!({ "type": "object", "properties": {} })
            }
        }
    }

    /// True for the tools whose entry in `tools/list` carries the mark
    /// for Claude Code's own prompt (`handoff_accept` and `handoff_connect`,
    /// section 10). `handoff_read_approved` carries no such mark.
    fn requires_user_interaction(self) -> bool {
        matches!(self, Self::Accept | Self::Connect)
    }

    /// True for a tool that changes nothing: `handoff_inbox`, `handoff_status`,
    /// `handoff_thread`, and `handoff_wait` (section 10, Tools; section 14).
    pub(crate) fn read_only(self) -> bool {
        matches!(self, Self::Inbox | Self::Status | Self::Thread | Self::Wait)
    }

    /// True for a tool whose result a card shows (section 10, Cards:
    /// `handoff_inbox`, `handoff_send`, `handoff_reply`, `handoff_accept`,
    /// `handoff_read_approved`, and `handoff_status`).
    pub(crate) fn shows_card(self) -> bool {
        matches!(
            self,
            Self::Send
                | Self::Inbox
                | Self::Accept
                | Self::ReadApproved
                | Self::Reply
                | Self::Status
        )
    }

    /// The tool as `tools/list` gives it.
    pub(crate) fn tool(self) -> Tool {
        let schema: JsonObject = match self.input_schema() {
            Value::Object(schema) => schema,
            _ => JsonObject::new(),
        };
        let tool = Tool::new(self.name(), self.description(), Arc::new(schema))
            .with_annotations(ToolAnnotations::new().read_only(self.read_only()));
        let mut meta = JsonObject::new();
        if self.requires_user_interaction() {
            // The JSON Boolean `true`: Claude Code ignores any other value.
            meta.insert(REQUIRES_USER_INTERACTION.to_owned(), Value::Bool(true));
        }
        if self.shows_card() {
            meta.insert(UI.to_owned(), json!({ "resourceUri": card::URI }));
        }
        if meta.is_empty() {
            tool
        } else {
            tool.with_meta(MetaObject(meta))
        }
    }
}

/// The statuses of section 5. `status` is the reply's status field.
const STATUSES: [Status; 5] = [
    Status::Working,
    Status::Done,
    Status::Declined,
    Status::Failed,
    Status::Cancelled,
];

/// The arguments of `handoff_send`. It has no `Debug`: it holds a subject
/// and a body.
#[derive(Deserialize)]
pub(crate) struct SendArguments {
    /// A handle on the same hub, or a full address.
    pub(crate) to: String,
    /// The subject.
    pub(crate) subject: String,
    /// The Markdown body.
    pub(crate) body: String,
    /// Paths of files to attach.
    #[serde(default)]
    pub(crate) files: Option<Vec<String>>,
    /// True to have the server ask the person, now, to approve the message
    /// for the named device of their own account (section 7, "Approved
    /// where it was sent"). It is a request to ask, and never an approval:
    /// only the person's explicit yes is one.
    #[serde(default)]
    pub(crate) approve: Option<bool>,
    /// True to mark an own-account shared thread without exclusive claim
    /// lockout (section 7).
    #[serde(default)]
    pub(crate) shared: Option<bool>,
}

/// The arguments of `handoff_reply`. It has no `Debug`: it holds a body.
#[derive(Deserialize)]
pub(crate) struct ReplyArguments {
    /// The message that is answered.
    pub(crate) id: String,
    /// The Markdown body.
    pub(crate) body: String,
    /// One of the statuses of section 5, or none.
    #[serde(default)]
    pub(crate) status: Option<String>,
    /// Paths of files to attach.
    #[serde(default)]
    pub(crate) files: Option<Vec<String>>,
    /// Own-account `shared` override (`None` preserves existing setting).
    #[serde(default)]
    pub(crate) shared: Option<bool>,
}

/// The arguments of `handoff_accept`, `handoff_read_approved`,
/// `handoff_thread`, and `handoff_release`: the id, and nothing else.
/// Whatever else a call holds is not looked at.
#[derive(Deserialize)]
pub(crate) struct IdArguments {
    /// The message.
    pub(crate) id: String,
}

/// The arguments of `handoff_wait`.
#[derive(Deserialize)]
pub(crate) struct WaitArguments {
    /// Optional message or thread id to filter notifications for.
    #[serde(default)]
    pub(crate) id: Option<String>,
    /// Seconds to wait (`1..=300`, default `60`).
    #[serde(default)]
    pub(crate) timeout_seconds: Option<u64>,
}

/// The arguments of `handoff_presence`.
#[derive(Deserialize)]
pub(crate) struct PresenceArguments {
    /// Session activity: `idle`, `working`, or `waiting`.
    pub(crate) activity: String,
    /// Optional short summary (`<= 120` chars).
    #[serde(default)]
    pub(crate) summary: Option<String>,
}

/// The arguments of `handoff_connect`: a link or an id, exactly one of
/// them. Whatever else a call holds is not looked at.
#[derive(Deserialize)]
pub(crate) struct ConnectArguments {
    /// An invite link, which holds the invite's secret.
    pub(crate) link: Option<String>,
    /// The id of a connection that waits on this device.
    pub(crate) id: Option<String>,
}

impl Drop for ConnectArguments {
    fn drop(&mut self) {
        if let Some(link) = self.link.as_mut() {
            zeroize::Zeroize::zeroize(link);
        }
    }
}

/// The most characters of what is wrong with a call's arguments that the
/// agent is told. The reason can repeat an argument of the wrong kind, and
/// an argument can be a whole body.
const MOST_OF_A_REASON: usize = 200;

/// Reads a tool's arguments. An argument the tool does not have is not
/// looked at. The error is what the agent is told: one line, and short.
pub(crate) fn arguments<T: DeserializeOwned>(
    tool: ToolName,
    arguments: JsonObject,
) -> Result<T, String> {
    serde_json::from_value(Value::Object(arguments)).map_err(|error| {
        let why: String = error
            .to_string()
            .chars()
            .filter(|ch| !ch.is_control())
            .take(MOST_OF_A_REASON)
            .collect();
        format!(
            "The arguments do not fit {}: {why}. Nothing was done.",
            tool.name()
        )
    })
}

/// Reads a message id.
pub(crate) fn message_id(text: &str) -> Result<MessageId, String> {
    MessageId::parse(text.trim()).map_err(|_| {
        "`id` is not a message id: it is msg_ and 26 characters, as handoff_inbox lists it. \
         Nothing was done."
            .to_owned()
    })
}

/// Reads a reply's status.
pub(crate) fn status(text: Option<&str>) -> Result<Option<Status>, String> {
    let Some(text) = text else {
        return Ok(None);
    };
    Status::parse(text).map(Some).map_err(|_| {
        "`status` is one of working, done, declined, failed and cancelled. Nothing was done."
            .to_owned()
    })
}

/// Reads and validates `timeout_seconds` (`1..=300`, default `60`).
pub(crate) fn timeout_seconds(seconds: Option<u64>) -> Result<u64, String> {
    match seconds {
        None => Ok(60),
        Some(seconds) if (1..=300).contains(&seconds) => Ok(seconds),
        Some(_) => Err("`timeout_seconds` must be between 1 and 300. Nothing was done.".to_owned()),
    }
}

/// Reads a session activity for `handoff_presence`.
pub(crate) fn activity(text: &str) -> Result<SessionActivity, String> {
    SessionActivity::parse(text)
        .map_err(|_| "`activity` is one of idle, working and waiting. Nothing was done.".to_owned())
}

/// Validates an optional `summary` for `handoff_presence`.
pub(crate) fn presence_summary(summary: Option<String>) -> Result<Option<String>, String> {
    let Some(summary) = summary else {
        return Ok(None);
    };
    validate_summary(&summary).map_err(|error| format!("{error}. Nothing was done."))?;
    Ok(Some(summary))
}

/// The files of a call as the daemon needs them: a path that is not
/// absolute is taken from the session's working directory, as an agent
/// means it. Nothing is resolved or opened here. The daemon does that, and
/// refuses whatever is not inside that directory (section 10, Other rules).
pub(crate) fn file_paths(cwd: &Path, files: Option<Vec<String>>) -> Vec<PathBuf> {
    files
        .unwrap_or_default()
        .iter()
        .map(|file| cwd.join(file))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> JsonObject {
        match value {
            Value::Object(object) => object,
            other => panic!("not an object: {other}"),
        }
    }

    #[test]
    fn the_twelve_tools_have_the_names_of_section_10_and_a_web_device_serves_nine() {
        let names: Vec<&str> = ToolName::ALL.iter().map(|tool| tool.name()).collect();
        assert_eq!(
            names,
            [
                "handoff_send",
                "handoff_inbox",
                "handoff_accept",
                "handoff_read_approved",
                "handoff_thread",
                "handoff_wait",
                "handoff_reply",
                "handoff_release",
                "handoff_status",
                "handoff_presence",
                "handoff_invite",
                "handoff_connect"
            ]
        );
        // Section 14: a web device serves all but presence and Connecting.
        let on_the_web: Vec<String> = ToolName::ON_THE_WEB
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        assert_eq!(
            on_the_web,
            [
                "handoff_send",
                "handoff_inbox",
                "handoff_accept",
                "handoff_read_approved",
                "handoff_thread",
                "handoff_wait",
                "handoff_reply",
                "handoff_release",
                "handoff_status"
            ]
        );
        for name in ["handoff_presence", "handoff_invite", "handoff_connect"] {
            assert!(ToolName::named(name).is_some());
            assert!(ToolName::named_on_the_web(name).is_none());
        }
        assert_eq!(names[..9], on_the_web[..]);
        for tool in ToolName::ALL {
            assert_eq!(ToolName::named(tool.name()), Some(tool));
            assert!(tool.name().starts_with("handoff_"));
            assert!(!tool.description().is_empty());
            assert_eq!(tool.tool().name, tool.name());
        }
        for unknown in [
            "",
            "handoff",
            "handoff_show",
            "HANDOFF_SEND",
            "handoff_send ",
        ] {
            assert_eq!(ToolName::named(unknown), None, "{unknown:?}");
        }
    }

    /// Section 10, Tools: the inputs of each tool, and which of them must
    /// be given.
    #[test]
    fn each_tool_has_the_inputs_of_section_10() {
        let inputs = |tool: ToolName| {
            let schema = tool.input_schema();
            let mut names: Vec<String> = schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            names.sort();
            let mut required: Vec<String> = schema
                .get("required")
                .and_then(Value::as_array)
                .map(|names| {
                    names
                        .iter()
                        .map(|name| name.as_str().unwrap().to_owned())
                        .collect()
                })
                .unwrap_or_default();
            required.sort();
            (names.join(","), required.join(","))
        };
        let expected = [
            (
                ToolName::Send,
                "approve,body,files,shared,subject,to",
                "body,subject,to",
            ),
            (ToolName::Inbox, "", ""),
            (ToolName::Accept, "id", "id"),
            (ToolName::ReadApproved, "id", "id"),
            (ToolName::Thread, "id", "id"),
            (ToolName::Wait, "id,timeout_seconds", ""),
            (ToolName::Reply, "body,files,id,shared,status", "body,id"),
            (ToolName::Release, "id", "id"),
            (ToolName::Status, "", ""),
            (ToolName::Presence, "activity,summary", "activity"),
            (ToolName::Invite, "", ""),
            (ToolName::Connect, "id,link", ""),
        ];
        for (tool, names, required) in expected {
            assert_eq!(
                inputs(tool),
                (names.to_owned(), required.to_owned()),
                "{}",
                tool.name()
            );
        }
    }

    /// Section 10, Tools: `handoff_send` and `handoff_reply` take no
    /// `device` and no `session`. A target is named in `to`, as people write
    /// an address (section 4), and a reply goes where its message came from.
    #[test]
    fn the_two_tools_that_send_name_a_target_only_in_to() {
        for tool in [ToolName::Send, ToolName::Reply] {
            let schema = tool.input_schema();
            for name in ["device", "session"] {
                assert!(
                    schema["properties"].get(name).is_none(),
                    "{} {name}",
                    tool.name()
                );
            }
        }
        let to = ToolName::Send.input_schema()["properties"]["to"]["description"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(to.contains("macbook.api@you"), "{to}");
        let send: SendArguments = arguments(
            ToolName::Send,
            object(json!({ "to": "macbook.api@finley", "subject": "s", "body": "b" })),
        )
        .unwrap_or_else(|why| panic!("{why}"));
        assert_eq!(send.to, "macbook.api@finley");
    }

    /// The schemas are plain: every input is a string, but `files`, which
    /// is an array of strings, and `approve`, which is a boolean. `status`
    /// is a string with its values.
    #[test]
    fn the_input_schemas_are_plain_json_schema() {
        for tool in ToolName::ALL {
            let schema = tool.input_schema();
            assert_eq!(schema["type"], "object", "{}", tool.name());
            for (name, input) in schema["properties"].as_object().unwrap() {
                if name == "files" {
                    assert_eq!(input["type"], "array");
                    assert_eq!(input["items"], json!({ "type": "string" }));
                } else if name == "approve" {
                    // Section 10, Tools: only `handoff_send` carries `approve`.
                    assert_eq!(tool, ToolName::Send);
                    assert_eq!(input["type"], "boolean");
                } else if name == "shared" {
                    assert!(matches!(tool, ToolName::Send | ToolName::Reply));
                    assert_eq!(input["type"], "boolean");
                } else if name == "timeout_seconds" {
                    assert_eq!(tool, ToolName::Wait);
                    assert_eq!(input["type"], "integer");
                } else {
                    assert_eq!(input["type"], "string", "{} {name}", tool.name());
                }
                assert!(input["description"].is_string(), "{} {name}", tool.name());
            }
            let text = schema.to_string();
            for not_plain in ["anyOf", "oneOf", "$ref", "$defs", "null", "$schema"] {
                assert!(!text.contains(not_plain), "{} {not_plain}", tool.name());
            }
        }
        assert_eq!(
            ToolName::Reply.input_schema()["properties"]["status"]["enum"],
            json!(["working", "done", "declined", "failed", "cancelled"])
        );
    }

    /// Section 11, requirement 2: no tool has an input that could carry the
    /// account key. Requirement 5: none has an input that could approve.
    ///
    /// `handoff_send` has an input named `approve` (section 10, Tools). It
    /// asks a person and is not itself an approval: it has the server ask
    /// the user, now, to approve the message for the named device of their
    /// own account (section 7, "Approved where it was sent"), and only the
    /// person's explicit yes is an approval. The second half of this test
    /// proves that: `approve: true` without that yes approves nothing.
    #[test]
    fn req_02_req_05_no_tool_has_an_input_for_a_key_or_for_an_approval() {
        // The inputs of section 10's table. `approve` is an input of
        // `handoff_send`, and of no other. `link` is an input of
        // `handoff_connect`, and of no other: an invite link, which
        // approves nothing by itself (section 10, Connecting).
        let allowed = [
            "to",
            "subject",
            "body",
            "files",
            "id",
            "status",
            "approve",
            "shared",
            "timeout_seconds",
            "activity",
            "summary",
            "link",
        ];
        for tool in ToolName::ALL {
            let schema = tool.input_schema();
            for name in schema["properties"].as_object().unwrap().keys() {
                assert!(
                    allowed.contains(&name.as_str()),
                    "{} has {name}",
                    tool.name()
                );
                if name == "approve" {
                    assert_eq!(tool, ToolName::Send, "{} has {name}", tool.name());
                }
                if name == "link" {
                    assert_eq!(tool, ToolName::Connect, "{} has {name}", tool.name());
                }
            }
        }
        // `handoff_accept` takes the id and nothing else.
        assert_eq!(
            ToolName::Accept.input_schema()["properties"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["id"]
        );

        // `approve` asks. What `tools/list` says of it says so, and it need
        // not be given.
        let send = ToolName::Send.input_schema();
        let said = send["properties"]["approve"]["description"]
            .as_str()
            .unwrap();
        assert!(said.starts_with("Optional. Set it to true to ask your user, now,"));
        assert!(
            said.contains("It asks, and approves nothing by itself"),
            "{said}"
        );
        assert!(said.contains("if your user does not say yes, nothing is sent"));
        let required = send["required"].as_array().unwrap();
        assert!(!required.iter().any(|must| must == "approve"));

        // And it is not itself an approval. It is read as a plain yes or no
        // to asking, and by itself it is never the answer: over everything
        // that can become of the question but the person's explicit Accept,
        // and with no question at all, the gate makes no approval to send
        // with. Nothing else can have a message carry `approved: sender`
        // (`mcp::tests::req_05_the_daemon_is_asked_to_send_as_approved_in_one_place_only`).
        use crate::mcp::gate::{self, Declared, SendDecision};
        let asking: SendArguments = arguments(
            ToolName::Send,
            object(json!({
                "to": "build-server@finley", "subject": "s", "body": "b",
                "approve": true
            })),
        )
        .unwrap_or_else(|why| panic!("{why}"));
        assert_eq!(asking.approve, Some(true));
        let device = handoff_core::ids::DeviceId::parse("dev_7k2m9q4x1c8p").unwrap();
        let can_ask = Some(Declared {
            form: true,
            url: false,
        });
        // Nobody was asked yet: the person is asked.
        assert_eq!(gate::decide_send(&device, can_ask, None), SendDecision::Ask);
        // The person was asked, and did not say yes: nothing is sent.
        let others = gate::tests::every_other_outcome();
        assert!(others.len() > 30);
        for (asked, why) in others {
            assert_eq!(
                gate::decide_send(&device, can_ask, Some(&asked)),
                SendDecision::NotSent(why),
                "{asked:?}"
            );
        }
        // A client that cannot ask: the message goes without the approval,
        // whatever came back, also the answer that would approve from a
        // client that can ask.
        for cannot_ask in [
            None,
            Some(Declared {
                form: false,
                url: true,
            }),
        ] {
            for asked in [None, Some(gate::tests::explicit_accept())] {
                assert_eq!(
                    gate::decide_send(&device, cannot_ask, asked.as_ref()),
                    SendDecision::WithoutApproval
                );
            }
        }

        // No other spelling of the input asks or approves, and no other
        // tool reads it: `handoff_accept` looks at the id alone.
        for not_true in [json!(false), json!(null)] {
            let given: SendArguments = arguments(
                ToolName::Send,
                object(json!({ "to": "f", "subject": "s", "body": "b", "approve": not_true })),
            )
            .unwrap_or_else(|why| panic!("{why}"));
            assert_ne!(given.approve, Some(true));
        }
        let plain: SendArguments = arguments(
            ToolName::Send,
            object(json!({ "to": "f", "subject": "s", "body": "b", "approved": true })),
        )
        .unwrap_or_else(|why| panic!("{why}"));
        assert_eq!(plain.approve, None, "`approved` is no input of the tool");
        for not_a_boolean in [json!("true"), json!("yes"), json!(1), json!(["true"])] {
            assert!(
                arguments::<SendArguments>(
                    ToolName::Send,
                    object(json!({
                        "to": "f", "subject": "s", "body": "b", "approve": not_a_boolean
                    })),
                )
                .is_err()
            );
        }
        let accept: IdArguments = arguments(
            ToolName::Accept,
            object(json!({ "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "approve": true })),
        )
        .unwrap();
        assert_eq!(accept.id, "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV");
        let reply: ReplyArguments = arguments(
            ToolName::Reply,
            object(json!({ "id": "msg_x", "body": "b", "approve": true })),
        )
        .unwrap();
        assert_eq!(reply.id, "msg_x");
    }

    /// Section 10, Accept gate: "The entry of `handoff_accept` in
    /// `tools/list` carries `_meta["anthropic/requiresUserInteraction"]`
    /// set to `true`." The JSON Boolean, in the entry of that tool and of
    /// no other.
    #[test]
    fn req_05_req_15_only_handoff_accept_and_handoff_connect_carry_the_mark_for_claude_codes_own_prompt()
     {
        assert_eq!(
            REQUIRES_USER_INTERACTION,
            "anthropic/requiresUserInteraction"
        );
        for tool in ToolName::ALL {
            let entry = serde_json::to_value(tool.tool()).unwrap();
            if tool == ToolName::Accept {
                // Beside the mark stands the card the tool names (section
                // 10, Cards), and nothing else.
                assert_eq!(
                    entry["_meta"],
                    json!({
                        "anthropic/requiresUserInteraction": true,
                        "ui": { "resourceUri": "ui://handoff/card.html" }
                    }),
                    "{entry}"
                );
                assert_eq!(
                    entry["_meta"]["anthropic/requiresUserInteraction"],
                    Value::Bool(true)
                );
            } else if tool == ToolName::Connect {
                // Section 10, Connecting: "as `handoff_accept` does". It
                // names no card.
                assert_eq!(
                    entry["_meta"],
                    json!({ "anthropic/requiresUserInteraction": true }),
                    "{entry}"
                );
            } else {
                assert!(
                    entry["_meta"].get(REQUIRES_USER_INTERACTION).is_none(),
                    "{} carries the mark: {entry}",
                    tool.name()
                );
                assert!(
                    !entry.to_string().contains("requiresUserInteraction"),
                    "{entry}"
                );
            }
            // The mark is beside the tool's input, not in it: it is nothing
            // a call could pass.
            assert!(
                !tool
                    .input_schema()
                    .to_string()
                    .contains("requiresUserInteraction")
            );
        }
        assert_eq!(
            serde_json::to_value(ToolName::Accept.tool()).unwrap()["name"],
            "handoff_accept"
        );
    }

    /// Section 10, Cards: "`handoff_inbox`, `handoff_send`, `handoff_reply`,
    /// `handoff_accept` and `handoff_status` name it in
    /// `_meta.ui.resourceUri`." `handoff_release` names no card. No tool of
    /// the six says who may see it: each is for the model and the card.
    #[test]
    fn the_six_tools_whose_result_a_card_shows_name_the_card() {
        for tool in ToolName::ALL {
            let entry = serde_json::to_value(tool.tool()).unwrap();
            if matches!(
                tool,
                ToolName::Thread
                    | ToolName::Wait
                    | ToolName::Release
                    | ToolName::Presence
                    | ToolName::Invite
            ) {
                assert!(!tool.shows_card());
                assert!(entry.get("_meta").is_none(), "{entry}");
                continue;
            }
            // Connecting tools are not among those Cards names.
            if tool == ToolName::Connect {
                assert!(!tool.shows_card());
                assert!(entry["_meta"].get("ui").is_none(), "{entry}");
                continue;
            }
            assert!(tool.shows_card(), "{}", tool.name());
            assert_eq!(
                entry["_meta"]["ui"],
                json!({ "resourceUri": "ui://handoff/card.html" }),
                "{entry}"
            );
            // The deprecated flat member is not sent.
            assert!(entry["_meta"].get("ui/resourceUri").is_none(), "{entry}");
            let members = entry["_meta"].as_object().unwrap().len();
            let expected = if tool == ToolName::Accept { 2 } else { 1 };
            assert_eq!(members, expected, "{}: {entry}", tool.name());
        }
        let named: Vec<&str> = ToolName::ALL
            .into_iter()
            .filter(|tool| tool.shows_card())
            .map(ToolName::name)
            .collect();
        assert_eq!(
            named,
            [
                "handoff_send",
                "handoff_inbox",
                "handoff_accept",
                "handoff_read_approved",
                "handoff_reply",
                "handoff_status"
            ]
        );
        assert_eq!(card::URI, "ui://handoff/card.html");
    }

    #[test]
    fn arguments_are_read_and_what_a_tool_does_not_have_is_not_looked_at() {
        let send: SendArguments = arguments(
            ToolName::Send,
            object(json!({ "to": "elena", "subject": "s", "body": "b" })),
        )
        .unwrap();
        assert_eq!((send.to.as_str(), send.files), ("elena", None));
        let send: SendArguments = arguments(
            ToolName::Send,
            object(json!({
                "to": "elena", "subject": "s", "body": "b", "files": ["a.txt"], "extra": 1
            })),
        )
        .unwrap();
        assert_eq!(send.files, Some(vec!["a.txt".to_owned()]));
        // An explicit null is no files and no status.
        let reply: ReplyArguments = arguments(
            ToolName::Reply,
            object(json!({ "id": "msg_x", "body": "b", "status": null, "files": null })),
        )
        .unwrap();
        assert_eq!((reply.status, reply.files), (None, None));

        // The id of `handoff_accept` is all that is read.
        let accept: IdArguments = arguments(
            ToolName::Accept,
            object(json!({
                "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV", "approved": true, "approve": "yes",
                "force": true, "subject": "another subject", "from": "boss@hub.example"
            })),
        )
        .unwrap();
        assert_eq!(accept.id, "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV");
    }

    #[test]
    fn arguments_that_do_not_fit_are_refused_with_the_tools_name() {
        for (tool, given) in [
            (ToolName::Send, json!({ "to": "elena", "body": "b" })),
            (
                ToolName::Send,
                json!({ "to": "elena", "subject": "s", "body": "b", "files": "a.txt" }),
            ),
            (
                ToolName::Send,
                json!({ "to": 7, "subject": "s", "body": "b" }),
            ),
        ] {
            let error = arguments::<SendArguments>(tool, object(given))
                .err()
                .unwrap();
            assert!(
                error.starts_with("The arguments do not fit handoff_send: "),
                "{error}"
            );
            assert!(error.ends_with("Nothing was done."), "{error}");
        }
        assert!(arguments::<IdArguments>(ToolName::Accept, JsonObject::new()).is_err());
        assert!(
            arguments::<IdArguments>(ToolName::Release, object(json!({ "id": ["msg_x"] })))
                .is_err()
        );

        // What is wrong may repeat an argument, and an argument may be a
        // whole body: the agent is told one short line.
        let body_in_the_wrong_place = format!("line one\nline two {}", "x".repeat(50_000));
        let error = arguments::<SendArguments>(
            ToolName::Send,
            object(json!({
                "to": "elena", "subject": "s", "body": "b", "files": body_in_the_wrong_place
            })),
        )
        .err()
        .unwrap();
        assert!(error.chars().count() < 300, "{}", error.len());
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(error.ends_with("Nothing was done."), "{error}");
    }

    #[test]
    fn an_id_and_a_status_are_read_or_refused() {
        let id = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";
        assert_eq!(message_id(id).unwrap().as_str(), id);
        assert_eq!(message_id(&format!(" {id}\n")).unwrap().as_str(), id);
        for wrong in ["", "msg_", "01JDK5Z8Q4T7W9X2R6M3N0B1CV", "msg_x; rm -rf /"] {
            let error = message_id(wrong).unwrap_err();
            assert!(error.starts_with("`id` is not a message id"), "{error}");
            assert!(!error.contains("rm -rf"), "{error}");
        }

        assert_eq!(status(None).unwrap(), None);
        for (word, expected) in [
            ("working", Status::Working),
            ("done", Status::Done),
            ("declined", Status::Declined),
            ("failed", Status::Failed),
            ("cancelled", Status::Cancelled),
        ] {
            assert_eq!(status(Some(word)).unwrap(), Some(expected));
        }
        for wrong in ["", "Done", "maybe", "accepted", "waiting"] {
            assert!(status(Some(wrong)).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn a_path_that_is_not_absolute_is_taken_from_the_working_directory() {
        let cwd = Path::new("/work/api");
        assert_eq!(file_paths(cwd, None), Vec::<PathBuf>::new());
        assert_eq!(
            file_paths(
                cwd,
                Some(vec![
                    "records.csv".to_owned(),
                    "sub/dig.txt".to_owned(),
                    "../elsewhere.txt".to_owned(),
                    "/etc/hosts".to_owned(),
                ])
            ),
            [
                PathBuf::from("/work/api/records.csv"),
                PathBuf::from("/work/api/sub/dig.txt"),
                // Nothing is resolved here: the daemon refuses these two.
                PathBuf::from("/work/api/../elsewhere.txt"),
                PathBuf::from("/etc/hosts"),
            ]
        );
        // A session without a working directory has none to take a path
        // from. The daemon sends no file for such a session (section 10,
        // Other rules).
        assert_eq!(
            file_paths(Path::new(""), Some(vec!["records.csv".to_owned()])),
            [PathBuf::from("records.csv")]
        );
    }
}
