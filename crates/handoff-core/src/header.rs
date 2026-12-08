//! The Markdown message file of section 5: a strict header between two `---`
//! lines, then the body.
//!
//! The header is read by a small parser written for exactly this shape. It is
//! not a YAML parser: anchors, aliases, tags, flow collections, comments,
//! multi-line values and duplicate keys are all rejected.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::encoding::{Sha256Hex, hex_decode_array, hex_encode};
use crate::error::{Error, Result};
use crate::ids::{Address, DeviceId, MessageId};
use crate::time::Timestamp;

/// The whole file is at most 256 KiB.
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;
/// A subject is at most 120 characters.
pub const MAX_SUBJECT_CHARS: usize = 120;
/// A file is at most 100 MB. A message may carry any number of them
/// (section 5); the 256 KiB of the whole file bounds how many.
pub const MAX_ATTACHMENT_BYTES: u64 = 100_000_000;
/// An attachment name is at most 255 bytes.
pub const MAX_ATTACHMENT_NAME_BYTES: usize = 255;
/// The label of a session is at most 128 characters (section 8, Live events).
pub const MAX_LABEL_CHARS: usize = 128;
/// Without `expires`, a message expires 7 days after `created`.
pub const DEFAULT_EXPIRY_SECONDS: i64 = 7 * 24 * 60 * 60;
/// A message expires at most 30 days after `created`.
pub const MAX_EXPIRY_SECONDS: i64 = 30 * 24 * 60 * 60;

const WHAT: &str = "message header";

/// The status a reply may carry (section 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Progress report. Changes nothing.
    Working,
    /// The work is finished.
    Done,
    /// The recipient will not do it.
    Declined,
    /// The recipient tried and could not do it.
    Failed,
    /// The sender withdrew the message.
    Cancelled,
}

impl Status {
    /// The status as written in a header and an envelope.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Done => "done",
            Self::Declined => "declined",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Reads a status word.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "working" => Ok(Self::Working),
            "done" => Ok(Self::Done),
            "declined" => Ok(Self::Declined),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(Error::invalid(
                "status",
                "must be working, done, declined, failed or cancelled",
            )),
        }
    }
}

/// Where a person approved a message, as the header's `approved` field says
/// it (section 5; section 7, "Approved where it was sent"). The field has
/// one value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Approved {
    /// `sender`: a person approved the message where it was sent.
    Sender,
}

impl Approved {
    /// The value as a header writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sender => "sender",
        }
    }

    /// Reads the value of an `approved` field. Its only value is `sender`.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "sender" => Ok(Self::Sender),
            _ => Err(Error::invalid("approved", "must be sender")),
        }
    }
}

/// One entry of the header's attachments list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    /// A plain file name.
    pub name: String,
    /// Size of the plaintext in bytes.
    pub size: u64,
    /// SHA-256 of the plaintext. Compared in constant time via [`Sha256Hex`].
    pub sha256: Sha256Hex,
}

/// The parsed header of a message file.
#[derive(Clone, PartialEq, Eq)]
pub struct Header {
    /// `msg_` plus a ULID.
    pub id: MessageId,
    /// The id of the first message in the conversation.
    pub thread: MessageId,
    /// The sender's address.
    pub from: Address,
    /// The one recipient's address.
    pub to: Address,
    /// One line, shown in the notice before acceptance.
    pub subject: String,
    /// When the message was written.
    pub created: Timestamp,
    /// When it expires, if the header says.
    pub expires: Option<Timestamp>,
    /// The id of the message being answered, on replies.
    pub re: Option<MessageId>,
    /// The reply status, on replies that carry one.
    pub status: Option<Status>,
    /// The one device of the recipient's account the message is meant for,
    /// when the sender named one (section 7, Targets).
    pub to_device: Option<DeviceId>,
    /// The label of the session on that device the message is meant for.
    /// Only with `to_device`.
    pub to_session: Option<String>,
    /// The label of the session that sent the message, when a session did.
    pub from_session: Option<String>,
    /// `sender`, when a person approved the message where it was sent
    /// (section 7, "Approved where it was sent"). Only with `to_device`.
    ///
    /// The field says what the sender wrote, and nothing more. A device
    /// honours it only in a message it verified as sent by a device of its
    /// own account and as meant for itself. In a message from another
    /// account it means nothing.
    pub approved: Option<Approved>,
    /// `true` when multiple sessions of the sender's own account may read and
    /// coordinate in the thread without exclusive claim lockout (section 5).
    /// Allowed only on messages to the sender's own account; ignored on
    /// cross-account messages.
    pub shared: bool,
    /// Files, in the order of the envelope's `blobs`.
    pub attachments: Vec<Attachment>,
    /// Keys this version does not know, in file order. Kept, never acted on.
    pub unknown: Vec<(String, String)>,
}

/// The subject line is never logged (section 11, requirement 1), so `Debug`
/// leaves it out, along with the values of keys this version does not know.
/// A label ends with the name of a working directory, and is not shown
/// either: `Debug` says only whether there is one.
impl fmt::Debug for Header {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let unknown_keys: Vec<&str> = self.unknown.iter().map(|(key, _)| key.as_str()).collect();
        f.debug_struct("Header")
            .field("id", &self.id)
            .field("thread", &self.thread)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("subject", &"<not shown>")
            .field("created", &self.created)
            .field("expires", &self.expires)
            .field("re", &self.re)
            .field("status", &self.status)
            .field("to_device", &self.to_device)
            .field("to_session", &self.to_session.is_some())
            .field("from_session", &self.from_session.is_some())
            .field("approved", &self.approved)
            .field("shared", &self.shared)
            .field("attachments", &self.attachments.len())
            .field("unknown_keys", &unknown_keys)
            .finish()
    }
}

/// True for a character no header line may hold (section 5): a control
/// character, one of the line separators U+2028 and U+2029, or a direction
/// control. A device name holds none of them either (section 4).
pub(crate) fn breaks_a_line(ch: char) -> bool {
    ch.is_control() || ch == '\u{2028}' || ch == '\u{2029}' || is_direction_control(ch)
}

/// True for the direction controls U+202A to U+202E and U+2066 to U+2069
/// (sections 4 and 5). They can make a subject, a file name or a device name
/// read differently from its characters.
pub fn is_direction_control(ch: char) -> bool {
    matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Checks the label of a session as a header carries it (section 5): the
/// text of section 8, Live events, which is at most 128 characters without a
/// control character. A label stands on a header line, so it holds no line
/// separator and no direction control either. `field` is the header key it
/// stands under, for the error.
pub fn validate_label(field: &'static str, label: &str) -> Result<()> {
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(Error::invalid(
            WHAT,
            format!("{field} is longer than 128 characters"),
        ));
    }
    if label.chars().any(breaks_a_line) {
        return Err(Error::invalid(
            WHAT,
            format!("{field} has a control character, a line separator or a direction control"),
        ));
    }
    Ok(())
}

impl Header {
    /// When the message expires: `expires`, or 7 days after `created`.
    pub fn expires_at(&self) -> Result<Timestamp> {
        match self.expires {
            Some(expires) => Ok(expires),
            None => self.created.plus_seconds(DEFAULT_EXPIRY_SECONDS),
        }
    }

    /// Checks the header against the schema of section 5.
    pub fn validate(&self) -> Result<()> {
        if self.subject.chars().count() > MAX_SUBJECT_CHARS {
            return Err(Error::invalid(
                WHAT,
                "subject is longer than 120 characters",
            ));
        }
        // Said apart from the rest, so that a person who pasted a subject
        // with a direction control in it is told what to take out.
        if self.subject.chars().any(is_direction_control) {
            return Err(Error::invalid(
                WHAT,
                "subject holds a direction control (U+202A to U+202E, U+2066 to U+2069)",
            ));
        }
        if self.subject.chars().any(breaks_a_line) {
            return Err(Error::invalid(WHAT, "subject is not one line of text"));
        }
        match self.expires {
            Some(expires) => {
                let lifetime = expires.unix() - self.created.unix();
                if lifetime <= 0 {
                    return Err(Error::invalid(WHAT, "expires is not after created"));
                }
                if lifetime > MAX_EXPIRY_SECONDS {
                    return Err(Error::invalid(
                        WHAT,
                        "expires is more than 30 days after created",
                    ));
                }
            }
            None => {
                self.expires_at()?;
            }
        }
        match &self.re {
            None => {
                if self.thread != self.id {
                    return Err(Error::invalid(
                        WHAT,
                        "thread must equal id when there is no re",
                    ));
                }
                if self.status.is_some() {
                    return Err(Error::invalid(WHAT, "status is only allowed with re"));
                }
            }
            Some(re) => {
                if *re == self.id || self.thread == self.id {
                    return Err(Error::invalid(
                        WHAT,
                        "a reply cannot answer or start itself",
                    ));
                }
            }
        }
        // Section 5: `to_session` only with `to_device`.
        if self.to_session.is_some() && self.to_device.is_none() {
            return Err(Error::invalid(
                WHAT,
                "to_session is only allowed with to_device",
            ));
        }
        if let Some(label) = &self.to_session {
            validate_label("to_session", label)?;
        }
        if let Some(label) = &self.from_session {
            validate_label("from_session", label)?;
        }
        // Section 5: `approved` only with `to_device`. That the message is
        // one to the sender's own account is for the sender to keep to and
        // for the receiving device to check (section 7, "Approved where it
        // was sent"): in a message from another account the field means
        // nothing, and the message is read like any other.
        if self.approved.is_some() && self.to_device.is_none() {
            return Err(Error::invalid(
                WHAT,
                "approved is only allowed with to_device",
            ));
        }
        let mut names = BTreeSet::new();
        for attachment in &self.attachments {
            validate_attachment_name(&attachment.name)?;
            if attachment.size > MAX_ATTACHMENT_BYTES {
                return Err(Error::TooLarge {
                    what: "attachment",
                    limit: MAX_ATTACHMENT_BYTES,
                });
            }
            // Names that differ only in letter case are the same file on
            // macOS and Windows, so they count as duplicates.
            if !names.insert(attachment.name.to_lowercase()) {
                return Err(Error::invalid(WHAT, "two attachments have the same name"));
            }
        }
        let mut keys = BTreeSet::new();
        for (key, value) in &self.unknown {
            if !is_key(key) || KNOWN_KEYS.contains(&key.as_str()) {
                return Err(Error::invalid(WHAT, "bad unknown key"));
            }
            if !keys.insert(key.as_str()) {
                return Err(Error::invalid(WHAT, "duplicate key"));
            }
            if value.chars().any(breaks_a_line) {
                return Err(Error::invalid(WHAT, "value is not one line of text"));
            }
        }
        Ok(())
    }
}

const KNOWN_KEYS: [&str; 15] = [
    "id",
    "thread",
    "from",
    "to",
    "subject",
    "created",
    "expires",
    "re",
    "status",
    "to_device",
    "to_session",
    "from_session",
    "approved",
    "shared",
    "attachments",
];

/// Checks an attachment name against section 5: a plain file name.
pub fn validate_attachment_name(name: &str) -> Result<()> {
    let bad = |reason: &str| Err(Error::invalid("attachment name", reason.to_owned()));
    if name.is_empty() {
        return bad("is empty");
    }
    if name.len() > MAX_ATTACHMENT_NAME_BYTES {
        return bad("is longer than 255 bytes");
    }
    if name.chars().any(breaks_a_line) {
        return bad("has a control character, a line separator or a direction control");
    }
    if name.contains(['/', '\\', ':']) {
        return bad("has a path separator");
    }
    // Section 5: Windows does not allow these in a file name.
    if name.contains(['?', '*', '<', '>', '|', '"']) {
        return bad("has one of ? * < > | \" which Windows does not allow in a file name");
    }
    if name.contains("..") {
        return bad("contains ..");
    }
    if name.starts_with('.') {
        return bad("starts with a dot");
    }
    // Windows drops a trailing dot or space, and opens a device for these
    // names whatever follows the first dot.
    if name.ends_with(['.', ' ']) {
        return bad("ends with a dot or a space");
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let numbered_device = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|rest| matches!(rest.as_bytes(), [b'1'..=b'9']))
    };
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || numbered_device("COM")
        || numbered_device("LPT")
    {
        return bad("is a Windows device name");
    }
    Ok(())
}

/// A key is a lower-case letter followed by lower-case letters, digits or `_`.
fn is_key(key: &str) -> bool {
    let mut bytes = key.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// A plain value starts with one of `a-z`, `A-Z` and `0-9`, holds nothing that
/// breaks a line, does not end with a space or a colon, and contains neither
/// `: ` nor ` #`.
fn is_plain_value(value: &str) -> bool {
    value
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric())
        && !value.chars().any(breaks_a_line)
        && !value.ends_with([' ', ':'])
        && !value.contains(": ")
        && !value.contains(" #")
}

fn push_value(out: &mut String, value: &str, always_quote: bool) {
    if !always_quote && is_plain_value(value) {
        out.push_str(value);
        return;
    }
    out.push('"');
    for ch in value.chars() {
        if ch == '"' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
}

fn push_field(out: &mut String, indent: &str, key: &str, value: &str, always_quote: bool) {
    out.push_str(indent);
    out.push_str(key);
    out.push_str(": ");
    push_value(out, value, always_quote);
    out.push('\n');
}

/// Writes a message file: the header, a `---` line, one empty line, the body.
///
/// The header is validated first, and the result must fit in 256 KiB.
pub fn write_message(header: &Header, body: &str) -> Result<String> {
    header.validate()?;
    let mut out = String::from("---\n");
    push_field(&mut out, "", "id", header.id.as_str(), false);
    push_field(&mut out, "", "thread", header.thread.as_str(), false);
    push_field(&mut out, "", "from", &header.from.to_string(), false);
    push_field(&mut out, "", "to", &header.to.to_string(), false);
    push_field(&mut out, "", "subject", &header.subject, true);
    push_field(&mut out, "", "created", &header.created.to_string(), false);
    if let Some(expires) = header.expires {
        push_field(&mut out, "", "expires", &expires.to_string(), false);
    }
    if let Some(re) = &header.re {
        push_field(&mut out, "", "re", re.as_str(), false);
    }
    if let Some(status) = header.status {
        push_field(&mut out, "", "status", status.as_str(), false);
    }
    if let Some(device) = &header.to_device {
        push_field(&mut out, "", "to_device", device.as_str(), false);
    }
    // A label is text a person's folder gave: it is quoted like a subject.
    if let Some(label) = &header.to_session {
        push_field(&mut out, "", "to_session", label, true);
    }
    if let Some(label) = &header.from_session {
        push_field(&mut out, "", "from_session", label, true);
    }
    if let Some(approved) = header.approved {
        push_field(&mut out, "", "approved", approved.as_str(), false);
    }
    if header.shared {
        push_field(&mut out, "", "shared", "true", false);
    }
    if !header.attachments.is_empty() {
        out.push_str("attachments:\n");
        for attachment in &header.attachments {
            push_field(&mut out, "  - ", "name", &attachment.name, true);
            push_field(
                &mut out,
                "    ",
                "size",
                &attachment.size.to_string(),
                false,
            );
            push_field(
                &mut out,
                "    ",
                "sha256",
                &hex_encode(&attachment.sha256.0),
                false,
            );
        }
    }
    for (key, value) in &header.unknown {
        push_field(&mut out, "", key, value, false);
    }
    out.push_str("---\n\n");
    out.push_str(body);
    if out.len() > MAX_MESSAGE_BYTES {
        return Err(Error::TooLarge {
            what: "message file",
            limit: MAX_MESSAGE_BYTES as u64,
        });
    }
    Ok(out)
}

/// Reads the text after `key: `.
fn parse_value(text: &str) -> Result<String> {
    let Some(quoted) = text.strip_prefix('"') else {
        return if is_plain_value(text) {
            Ok(text.to_owned())
        } else {
            Err(Error::invalid(
                WHAT,
                "value is neither plain nor double-quoted",
            ))
        };
    };
    let mut value = String::with_capacity(quoted.len());
    let mut chars = quoted.chars();
    loop {
        match chars.next() {
            None => return Err(Error::invalid(WHAT, "quoted value is not closed")),
            Some('"') => break,
            Some('\\') => match chars.next() {
                Some(escaped @ ('"' | '\\')) => value.push(escaped),
                _ => return Err(Error::invalid(WHAT, "unknown escape in quoted value")),
            },
            Some(ch) => value.push(ch),
        }
    }
    if chars.next().is_some() {
        return Err(Error::invalid(WHAT, "text after the closing quote"));
    }
    Ok(value)
}

/// Reads one `key: value` pair.
fn parse_field(text: &str) -> Result<(&str, String)> {
    let (key, value) = text
        .split_once(": ")
        .ok_or_else(|| Error::invalid(WHAT, "line is not `key: value`"))?;
    if !is_key(key) {
        return Err(Error::invalid(WHAT, "bad key"));
    }
    Ok((key, parse_value(value)?))
}

/// The three fields of one attachments entry while it is being read.
#[derive(Default)]
struct RawAttachment {
    name: Option<String>,
    size: Option<String>,
    sha256: Option<String>,
}

impl RawAttachment {
    fn set(&mut self, key: &str, value: String) -> Result<()> {
        let slot = match key {
            "name" => &mut self.name,
            "size" => &mut self.size,
            "sha256" => &mut self.sha256,
            _ => return Err(Error::invalid(WHAT, "unknown key in an attachment")),
        };
        if slot.replace(value).is_some() {
            return Err(Error::invalid(WHAT, "duplicate key in an attachment"));
        }
        Ok(())
    }

    fn finish(self) -> Result<Attachment> {
        let (Some(name), Some(size), Some(sha256)) = (self.name, self.size, self.sha256) else {
            return Err(Error::invalid(
                WHAT,
                "an attachment needs name, size and sha256",
            ));
        };
        Ok(Attachment {
            name,
            size: parse_size(&size)?,
            sha256: Sha256Hex(hex_decode_array("attachment sha256", &sha256)?),
        })
    }
}

/// A decimal number without a sign or leading zeros.
fn parse_size(text: &str) -> Result<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    if !canonical {
        return Err(Error::invalid(WHAT, "size is not a plain decimal number"));
    }
    text.parse()
        .map_err(|_| Error::invalid(WHAT, "size is out of range"))
}

fn parse_shared(text: &str) -> Result<bool> {
    match text {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(Error::invalid("shared", "must be true or false")),
    }
}

/// Reads a message file strictly and validates its header.
///
/// Returns the header and the body. The body is untrusted text.
pub fn parse_message(file: &[u8]) -> Result<(Header, String)> {
    if file.len() > MAX_MESSAGE_BYTES {
        return Err(Error::TooLarge {
            what: "message file",
            limit: MAX_MESSAGE_BYTES as u64,
        });
    }
    let text = std::str::from_utf8(file).map_err(|_| Error::invalid(WHAT, "file is not UTF-8"))?;
    let mut rest = text
        .strip_prefix("---\n")
        .ok_or_else(|| Error::invalid(WHAT, "file does not start with a --- line"))?;

    let mut fields: Vec<(&str, String)> = Vec::new();
    let mut seen_keys: BTreeSet<&str> = BTreeSet::new();
    let mut attachments: Option<Vec<Attachment>> = None;
    // The entry being read, while inside the attachments list.
    let mut open_item: Option<RawAttachment> = None;
    let mut in_attachments = false;

    loop {
        let (line, after) = rest
            .split_once('\n')
            .ok_or_else(|| Error::invalid(WHAT, "header is not closed by a --- line"))?;
        rest = after;
        if line.chars().any(breaks_a_line) {
            return Err(Error::invalid(
                WHAT,
                "control character, line separator or direction control in the header",
            ));
        }

        if let Some(first_field) = line.strip_prefix("  - ") {
            if !in_attachments {
                return Err(Error::invalid(WHAT, "list entry outside attachments"));
            }
            let list = attachments.get_or_insert_with(Vec::new);
            if let Some(done) = open_item.take() {
                list.push(done.finish()?);
            }
            let (key, value) = parse_field(first_field)?;
            let mut item = RawAttachment::default();
            item.set(key, value)?;
            open_item = Some(item);
            continue;
        }
        if let Some(next_field) = line.strip_prefix("    ") {
            let item = open_item
                .as_mut()
                .ok_or_else(|| Error::invalid(WHAT, "indented line outside an attachment"))?;
            let (key, value) = parse_field(next_field)?;
            item.set(key, value)?;
            continue;
        }

        // Anything else ends the attachments list.
        if in_attachments {
            in_attachments = false;
            let list = attachments.get_or_insert_with(Vec::new);
            if let Some(done) = open_item.take() {
                list.push(done.finish()?);
            }
            if list.is_empty() {
                return Err(Error::invalid(WHAT, "attachments list has no entries"));
            }
        }
        if line == "---" {
            break;
        }
        if line == "attachments:" {
            if attachments.is_some() {
                return Err(Error::invalid(WHAT, "duplicate key"));
            }
            in_attachments = true;
            continue;
        }
        let (key, value) = parse_field(line)?;
        if key == "attachments" || !seen_keys.insert(key) {
            return Err(Error::invalid(
                WHAT,
                "duplicate key or bad attachments list",
            ));
        }
        fields.push((key, value));
    }

    // One empty line follows the header and is not part of the body.
    let body = rest
        .strip_prefix('\n')
        .ok_or_else(|| Error::invalid(WHAT, "no empty line after the header"))?;

    let mut take = |key: &str| -> Option<String> {
        let index = fields.iter().position(|(seen, _)| *seen == key)?;
        Some(fields.remove(index).1)
    };
    let mut required = |key: &'static str| -> Result<String> {
        take(key).ok_or_else(|| Error::invalid(WHAT, format!("{key} is missing")))
    };
    let id = MessageId::parse(&required("id")?)?;
    let thread = MessageId::parse(&required("thread")?)?;
    let from = Address::parse(&required("from")?)?;
    let to = Address::parse(&required("to")?)?;
    let subject = required("subject")?;
    let created = Timestamp::parse(&required("created")?)?;
    let expires = take("expires").map(|v| Timestamp::parse(&v)).transpose()?;
    let re = take("re").map(|v| MessageId::parse(&v)).transpose()?;
    let status = take("status").map(|v| Status::parse(&v)).transpose()?;
    let to_device = take("to_device").map(|v| DeviceId::parse(&v)).transpose()?;
    let to_session = take("to_session");
    let from_session = take("from_session");
    let approved = take("approved").map(|v| Approved::parse(&v)).transpose()?;
    let shared = take("shared")
        .map(|v| parse_shared(&v))
        .transpose()?
        .unwrap_or(false);

    let header = Header {
        id,
        thread,
        from,
        to,
        subject,
        created,
        expires,
        re,
        status,
        to_device,
        to_session,
        from_session,
        approved,
        shared,
        attachments: attachments.unwrap_or_default(),
        unknown: fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    };
    header.validate()?;
    Ok((header, body.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV";
    const OTHER_ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CW";
    const THIRD_ID: &str = "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CX";
    const HASH: &str = "9f2c0d6e9f2c0d6e9f2c0d6e9f2c0d6e9f2c0d6e9f2c0d6e9f2c0d6e9f2c0d6e";

    fn example_file() -> String {
        format!(
            "---\n\
             id: {ID}\n\
             thread: {ID}\n\
             from: finley@hub.example\n\
             to: elena@hub.example\n\
             subject: Point api at the new load balancer\n\
             created: 2026-11-23T10:15:00Z\n\
             expires: 2026-11-30T10:15:00Z\n\
             attachments:\n\
             \x20 - name: records.csv\n\
             \x20   size: 2048\n\
             \x20   sha256: {HASH}\n\
             ---\n\
             \n\
             Point api.example.com at the new load balancer, TTL 300.\n\
             The records are in records.csv. Reply when it has propagated.\n"
        )
    }

    fn example_header() -> Header {
        Header {
            id: MessageId::parse(ID).unwrap(),
            thread: MessageId::parse(ID).unwrap(),
            from: Address::parse("finley@hub.example").unwrap(),
            to: Address::parse("elena@hub.example").unwrap(),
            subject: "Point api at the new load balancer".to_owned(),
            created: Timestamp::parse("2026-11-23T10:15:00Z").unwrap(),
            expires: Some(Timestamp::parse("2026-11-30T10:15:00Z").unwrap()),
            re: None,
            status: None,
            to_device: None,
            to_session: None,
            from_session: None,
            approved: None,
            shared: false,
            attachments: vec![Attachment {
                name: "records.csv".to_owned(),
                size: 2048,
                sha256: Sha256Hex(hex_decode_array("x", HASH).unwrap()),
            }],
            unknown: Vec::new(),
        }
    }

    /// The example file with one header line replaced.
    fn with_line(old: &str, new: &str) -> String {
        let file = example_file();
        assert!(
            file.contains(old),
            "test bug: {old:?} is not in the example"
        );
        file.replacen(old, new, 1)
    }

    fn rejects(file: &str) {
        assert!(
            parse_message(file.as_bytes()).is_err(),
            "must reject:\n{file}"
        );
    }

    #[test]
    fn parses_the_specification_example() {
        let (header, body) = parse_message(example_file().as_bytes()).unwrap();
        assert_eq!(header, example_header());
        assert_eq!(
            body,
            "Point api.example.com at the new load balancer, TTL 300.\n\
             The records are in records.csv. Reply when it has propagated.\n"
        );
    }

    #[test]
    fn writer_output_is_exactly_this() {
        let written = write_message(&example_header(), "Body.\n").unwrap();
        let expected = format!(
            "---\n\
             id: {ID}\n\
             thread: {ID}\n\
             from: finley@hub.example\n\
             to: elena@hub.example\n\
             subject: \"Point api at the new load balancer\"\n\
             created: 2026-11-23T10:15:00Z\n\
             expires: 2026-11-30T10:15:00Z\n\
             attachments:\n\
             \x20 - name: \"records.csv\"\n\
             \x20   size: 2048\n\
             \x20   sha256: {HASH}\n\
             ---\n\
             \n\
             Body.\n"
        );
        assert_eq!(written, expected);
    }

    #[test]
    fn write_then_parse_returns_the_same_header_and_body_bytes() {
        let bodies = [
            "",
            "one line",
            "ends with newline\n",
            "\nstarts with an empty line",
            "\n\n",
            "---\nlooks like a delimiter\n---\n",
            "tabs\tand\r\ncarriage returns are body text",
            "unicode: héllo ✓ 日本語",
        ];
        for body in bodies {
            let written = write_message(&example_header(), body).unwrap();
            let (header, parsed_body) = parse_message(written.as_bytes()).unwrap();
            assert_eq!(header, example_header());
            assert_eq!(parsed_body, body, "{body:?}");
        }
    }

    #[test]
    fn reply_fields_round_trip() {
        let mut header = example_header();
        header.id = MessageId::parse(OTHER_ID).unwrap();
        header.re = Some(MessageId::parse(ID).unwrap());
        header.status = Some(Status::Done);
        header.expires = None;
        header.attachments.clear();
        let written = write_message(&header, "done").unwrap();
        assert!(written.contains(&format!("re: {ID}\nstatus: done\n")));
        assert!(!written.contains("attachments"));
        assert!(!written.contains("expires"));
        let (parsed, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(parsed, header);
    }

    const DEVICE: &str = "dev_a1b2c3d4e5f6";

    /// The example file with these lines after `created`.
    fn with_target_lines(lines: &str) -> String {
        with_line(
            "created: 2026-11-23T10:15:00Z\n",
            &format!("created: 2026-11-23T10:15:00Z\n{lines}"),
        )
    }

    /// Section 5: `to_device`, `to_session` and `from_session` are optional,
    /// and a header without them is what it was.
    #[test]
    fn a_header_without_a_target_has_none() {
        let (header, _) = parse_message(example_file().as_bytes()).unwrap();
        assert_eq!(header.to_device, None);
        assert_eq!(header.to_session, None);
        assert_eq!(header.from_session, None);
        let written = write_message(&header, "x").unwrap();
        for key in ["to_device", "to_session", "from_session"] {
            assert!(!written.contains(key), "{written}");
        }
    }

    /// Section 5: a target and a return address are read, and written back
    /// after `status` and before the attachments, the labels in quotes.
    #[test]
    fn a_target_and_a_return_address_round_trip() {
        let mut header = example_header();
        header.to_device = Some(DeviceId::parse(DEVICE).unwrap());
        header.to_session = Some("macbook/api".to_owned());
        header.from_session = Some("server/my project".to_owned());
        let written = write_message(&header, "x").unwrap();
        assert!(
            written.contains(&format!(
                "expires: 2026-11-30T10:15:00Z\n\
                 to_device: {DEVICE}\n\
                 to_session: \"macbook/api\"\n\
                 from_session: \"server/my project\"\n\
                 attachments:\n"
            )),
            "{written}"
        );
        let (parsed, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(parsed, header);
        assert!(parsed.unknown.is_empty(), "the three are known keys");

        // Each may stand alone, but `to_session`.
        let mut only_device = example_header();
        only_device.to_device = Some(DeviceId::parse(DEVICE).unwrap());
        let written = write_message(&only_device, "x").unwrap();
        assert_eq!(parse_message(written.as_bytes()).unwrap().0, only_device);

        let mut only_sender = example_header();
        only_sender.from_session = Some("macbook".to_owned());
        let written = write_message(&only_sender, "x").unwrap();
        assert_eq!(parse_message(written.as_bytes()).unwrap().0, only_sender);
    }

    /// The parser takes the three keys in any place among the top-level
    /// lines, plain or quoted, as it does every other key.
    #[test]
    fn a_target_is_read_wherever_its_lines_stand() {
        let file = with_line(
            &format!("id: {ID}\n"),
            &format!("from_session: macbook/api\nto_session: \"server/api\"\nid: {ID}\n"),
        );
        let file = file.replacen(
            "---\n\nPoint",
            &format!("to_device: {DEVICE}\n---\n\nPoint"),
            1,
        );
        let (header, _) = parse_message(file.as_bytes()).unwrap();
        assert_eq!(header.to_device.unwrap().as_str(), DEVICE);
        assert_eq!(header.to_session.as_deref(), Some("server/api"));
        assert_eq!(header.from_session.as_deref(), Some("macbook/api"));
    }

    /// Section 5: `to_session` only with `to_device`.
    #[test]
    fn to_session_without_to_device_is_rejected() {
        rejects(&with_target_lines("to_session: macbook/api\n"));
        let mut header = example_header();
        header.to_session = Some("macbook/api".to_owned());
        assert!(write_message(&header, "x").is_err());
        // `from_session` needs no target.
        let file = with_target_lines("from_session: macbook/api\n");
        assert!(parse_message(file.as_bytes()).is_ok());
    }

    /// Section 5: `to_device` is a device id.
    #[test]
    fn to_device_must_be_a_device_id() {
        for bad in [
            "macbook",
            "dev_123",
            "dev_A1B2C3D4E5F6",
            "\"\"",
            "ses_a1b2c3d4e5f6",
        ] {
            rejects(&with_target_lines(&format!("to_device: {bad}\n")));
        }
        let file = with_target_lines(&format!("to_device: {DEVICE}\n"));
        assert!(parse_message(file.as_bytes()).is_ok());
    }

    /// Section 5: a label is at most 128 characters and holds no control
    /// character. On a header line it holds no line separator and no
    /// direction control either.
    #[test]
    fn a_label_is_at_most_128_characters_without_control_characters() {
        let device = format!("to_device: {DEVICE}\n");
        for key in ["to_session", "from_session"] {
            let line = |label: &str| format!("{device}{key}: \"{label}\"\n");
            let longest = "é".repeat(128);
            let file = with_target_lines(&line(&longest));
            let (header, _) = parse_message(file.as_bytes()).unwrap();
            let read = if key == "to_session" {
                header.to_session
            } else {
                header.from_session
            };
            assert_eq!(
                read.as_deref(),
                Some(longest.as_str()),
                "characters, not bytes"
            );
            rejects(&with_target_lines(&line(&"x".repeat(129))));
            for bad in [
                '\t', '\u{1b}', '\u{7f}', '\u{85}', '\u{2028}', '\u{202E}', '\u{2066}',
            ] {
                rejects(&with_target_lines(&line(&format!("mac{bad}book"))));
            }
        }

        // The writer refuses the same labels.
        let labelled = |to: Option<&str>, from: Option<&str>| {
            let mut header = example_header();
            header.to_device = Some(DeviceId::parse(DEVICE).unwrap());
            header.to_session = to.map(str::to_owned);
            header.from_session = from.map(str::to_owned);
            write_message(&header, "x")
        };
        assert!(labelled(Some(&"x".repeat(128)), Some(&"y".repeat(128))).is_ok());
        assert!(labelled(Some(&"x".repeat(129)), None).is_err());
        assert!(labelled(None, Some(&"x".repeat(129))).is_err());
        assert!(labelled(Some("two\nlines"), None).is_err());
        assert!(labelled(None, Some("two\nlines")).is_err());
        assert!(labelled(None, Some("left\u{202E}right")).is_err());
        assert!(validate_label("to_session", "macbook/my project").is_ok());
        assert!(validate_label("to_session", "bell\u{7}").is_err());
    }

    /// A label with a quotation mark, a backslash, a colon or a `#` is
    /// written quoted and read back as it was.
    #[test]
    fn a_label_with_quotes_and_colons_round_trips() {
        let mut header = example_header();
        header.to_device = Some(DeviceId::parse(DEVICE).unwrap());
        header.to_session = Some(r#"mac "book": a\b #1"#.to_owned());
        header.from_session = Some("- not: plain #".to_owned());
        let written = write_message(&header, "x").unwrap();
        assert!(
            written.contains(r#"to_session: "mac \"book\": a\\b #1""#),
            "{written}"
        );
        let (parsed, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(parsed, header);
    }

    /// A key that is named twice is rejected, also one of the three.
    #[test]
    fn a_target_named_twice_is_rejected() {
        rejects(&with_target_lines(&format!(
            "to_device: {DEVICE}\nto_device: {DEVICE}\n"
        )));
        rejects(&with_target_lines(
            "from_session: macbook\nfrom_session: macbook\n",
        ));
        // And none of them can be carried as a key this version does not know.
        let mut header = example_header();
        header
            .unknown
            .push(("to_device".to_owned(), DEVICE.to_owned()));
        assert!(write_message(&header, "x").is_err());
    }

    /// Section 5: `approved` is optional, and a header without it is what
    /// it was.
    #[test]
    fn a_header_without_an_approval_has_none() {
        let (header, _) = parse_message(example_file().as_bytes()).unwrap();
        assert_eq!(header.approved, None);
        let written = write_message(&header, "x").unwrap();
        assert!(!written.contains("approved"), "{written}");
        let targeted = with_target_lines(&format!("to_device: {DEVICE}\n"));
        assert_eq!(parse_message(targeted.as_bytes()).unwrap().0.approved, None);
    }

    /// Section 5: `approved` is `sender`, "when a person approved the
    /// message where it was sent". It is read, and written back after the
    /// return address and before the attachments, as a plain value.
    #[test]
    fn an_approval_round_trips() {
        let mut header = example_header();
        header.to = header.from.clone();
        header.to_device = Some(DeviceId::parse(DEVICE).unwrap());
        header.to_session = Some("build server/api".to_owned());
        header.from_session = Some("macbook/my project".to_owned());
        header.approved = Some(Approved::Sender);
        let written = write_message(&header, "x").unwrap();
        assert!(
            written.contains(&format!(
                "to_device: {DEVICE}\n\
                 to_session: \"build server/api\"\n\
                 from_session: \"macbook/my project\"\n\
                 approved: sender\n\
                 attachments:\n"
            )),
            "{written}"
        );
        let (parsed, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(parsed, header);
        assert_eq!(parsed.approved, Some(Approved::Sender));
        assert!(parsed.unknown.is_empty(), "approved is a known key");

        // With a device alone, and wherever its line stands, quoted or not.
        let file = with_target_lines(&format!("approved: \"sender\"\nto_device: {DEVICE}\n"));
        let (parsed, _) = parse_message(file.as_bytes()).unwrap();
        assert_eq!(parsed.approved, Some(Approved::Sender));
        assert_eq!(Approved::Sender.as_str(), "sender");
        assert_eq!(Approved::parse("sender").unwrap(), Approved::Sender);
    }

    /// Section 5: `approved` only with `to_device`.
    #[test]
    fn approved_without_to_device_is_rejected() {
        rejects(&with_target_lines("approved: sender\n"));
        rejects(&with_target_lines(
            "from_session: macbook/api\napproved: sender\n",
        ));
        let mut header = example_header();
        header.approved = Some(Approved::Sender);
        assert_eq!(
            header.validate(),
            Err(Error::invalid(
                WHAT,
                "approved is only allowed with to_device"
            ))
        );
        assert!(write_message(&header, "x").is_err());
        header.to_device = Some(DeviceId::parse(DEVICE).unwrap());
        assert!(write_message(&header, "x").is_ok());
    }

    /// Section 5: the field's one value is `sender`. Nothing else is read
    /// as an approval, or as anything.
    #[test]
    fn approved_takes_only_the_value_sender() {
        let device = format!("to_device: {DEVICE}\n");
        for bad in [
            "Sender",
            "SENDER",
            "\"sender \"",
            "\" sender\"",
            "\"\"",
            "true",
            "yes",
            "1",
            "recipient",
            "terminal",
            "sender2",
            "finley@hub.example",
            DEVICE,
        ] {
            rejects(&with_target_lines(&format!("{device}approved: {bad}\n")));
        }
        for bad in ["", "Sender", "sender ", "true", "yes"] {
            assert!(Approved::parse(bad).is_err(), "{bad:?}");
        }
    }

    /// The key is named once, and cannot be carried as a key this version
    /// does not know.
    #[test]
    fn approved_named_twice_is_rejected() {
        rejects(&with_target_lines(&format!(
            "to_device: {DEVICE}\napproved: sender\napproved: sender\n"
        )));
        let mut header = example_header();
        header.to_device = Some(DeviceId::parse(DEVICE).unwrap());
        header
            .unknown
            .push(("approved".to_owned(), "sender".to_owned()));
        assert!(write_message(&header, "x").is_err());
    }

    /// Section 7, "Approved where it was sent": "In a message from another
    /// account the field means nothing". Such a file is still a message:
    /// the format does not refuse it, so that it is read, and approved where
    /// it arrives, like any other. What the field counts for is the
    /// receiving device's to decide.
    #[test]
    fn an_approval_in_a_message_between_two_accounts_is_read_and_refuses_nothing() {
        let file = with_target_lines(&format!("to_device: {DEVICE}\napproved: sender\n"));
        let (header, body) = parse_message(file.as_bytes()).unwrap();
        assert_ne!(header.from, header.to);
        assert_eq!(header.approved, Some(Approved::Sender));
        let written = write_message(&header, &body).unwrap();
        assert_eq!(parse_message(written.as_bytes()).unwrap().0, header);
    }

    /// Section 9: a label ends with the name of a working directory, which
    /// is not written to a log.
    #[test]
    fn debug_output_does_not_show_a_label() {
        let mut header = example_header();
        header.to_device = Some(DeviceId::parse(DEVICE).unwrap());
        header.to_session = Some("macbook/secret-project".to_owned());
        header.from_session = Some("server/other-project".to_owned());
        let shown = format!("{header:?}");
        assert!(!shown.contains("secret-project"), "{shown}");
        assert!(!shown.contains("other-project"), "{shown}");
        assert!(shown.contains(DEVICE), "{shown}");
    }

    #[test]
    fn subject_and_names_with_quotes_backslashes_and_unicode_round_trip() {
        let mut header = example_header();
        header.subject = r#"say "hi" \ back: #1 & *x !y [z] {w} 'q' — ünïcode"#.to_owned();
        header.attachments[0].name = r#"my 'file' (1) #2 ünïcode.csv"#.to_owned();
        let written = write_message(&header, "x").unwrap();
        assert!(
            written.contains(r#"subject: "say \"hi\" \\ back: #1 & *x !y [z] {w} 'q' — ünïcode""#)
        );
        assert!(written.contains(r#"  - name: "my 'file' (1) #2 ünïcode.csv""#));
        let (parsed, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(parsed, header);

        // Section 5 refuses `"` in a name, so a name never needs it escaped,
        // and the writer and the reader refuse one that holds it.
        let mut header = example_header();
        header.attachments[0].name = r#"my "file".csv"#.to_owned();
        assert!(write_message(&header, "x").is_err());
        rejects(&with_line(
            "  - name: records.csv\n",
            "  - name: \"my \\\"file\\\".csv\"\n",
        ));
    }

    #[test]
    fn a_value_that_is_not_plain_is_written_quoted() {
        // A value that starts with `-` is not a plain one. An address was
        // one such value until section 4 gave a handle a letter or a digit
        // to start with, so the value of a key this version does not know
        // stands in for it.
        let mut header = example_header();
        header.unknown.push(("note".to_owned(), "-fz".to_owned()));
        let written = write_message(&header, "x").unwrap();
        assert!(written.contains("note: \"-fz\"\n"));
        let (parsed, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(parsed.unknown, header.unknown);
    }

    #[test]
    fn unknown_keys_are_kept_in_order_and_written_back() {
        let file = with_line(
            "created: 2026-11-23T10:15:00Z\n",
            "created: 2026-11-23T10:15:00Z\npriority: high\nx_note: \"a: b\"\n",
        );
        let (header, body) = parse_message(file.as_bytes()).unwrap();
        assert_eq!(
            header.unknown,
            vec![
                ("priority".to_owned(), "high".to_owned()),
                ("x_note".to_owned(), "a: b".to_owned())
            ]
        );
        let written = write_message(&header, &body).unwrap();
        assert!(written.contains("priority: high\nx_note: \"a: b\"\n"));
        let (again, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(again, header);
    }

    #[test]
    fn quoted_values_are_accepted_for_any_field() {
        let file = with_line(&format!("id: {ID}\n"), &format!("id: \"{ID}\"\n"));
        let file = file.replacen("size: 2048", "size: \"2048\"", 1);
        let (header, _) = parse_message(file.as_bytes()).unwrap();
        assert_eq!(header, example_header());
    }

    #[test]
    fn the_empty_line_after_the_header_is_required() {
        let file = example_file().replacen("---\n\nPoint", "---\nPoint", 1);
        rejects(&file);
        // A header with nothing after it still needs the line.
        let empty_body = write_message(&example_header(), "").unwrap();
        assert!(empty_body.ends_with("---\n\n"));
        assert!(parse_message(empty_body.as_bytes()).is_ok());
        rejects(empty_body.strip_suffix('\n').unwrap());
    }

    #[test]
    fn line_separators_are_rejected_like_control_characters() {
        for separator in ['\u{2028}', '\u{2029}'] {
            rejects(&with_line(
                "subject: Point api at the new load balancer\n",
                &format!("subject: \"one{separator}two\"\n"),
            ));
            rejects(&with_line(
                "created: 2026-11-23T10:15:00Z\n",
                &format!("created: 2026-11-23T10:15:00Z\nnote: \"a{separator}b\"\n"),
            ));
            let mut header = example_header();
            header.subject = format!("one{separator}two");
            assert!(write_message(&header, "x").is_err());
            assert!(validate_attachment_name(&format!("a{separator}b.txt")).is_err());
        }
    }

    /// The direction controls of section 5: U+202A to U+202E and U+2066 to
    /// U+2069.
    fn direction_controls() -> Vec<char> {
        ('\u{202A}'..='\u{202E}')
            .chain('\u{2066}'..='\u{2069}')
            .collect()
    }

    /// The file is refused because a line of its header holds a character
    /// no header line may hold, and for nothing else.
    fn rejects_for_the_character(file: &str) {
        assert_eq!(
            parse_message(file.as_bytes()),
            Err(Error::invalid(
                WHAT,
                "control character, line separator or direction control in the header"
            )),
            "must reject:\n{file}"
        );
    }

    #[test]
    fn direction_controls_are_rejected_in_every_header_line() {
        let controls = direction_controls();
        assert_eq!(controls.len(), 9);
        // The lines these cases change are read when nothing is put in them.
        assert!(
            parse_message(
                with_line("  - name: records.csv\n", "  - name: \"recordsvsc.exe\"\n").as_bytes()
            )
            .is_ok()
        );
        let rejects = rejects_for_the_character;
        for control in controls {
            // In the subject, quoted as the writer writes it.
            rejects(&with_line(
                "subject: Point api at the new load balancer\n",
                &format!("subject: \"invoice{control}fdp.exe\"\n"),
            ));
            // In a plain value and in a key this version does not know.
            rejects(&with_line(
                "subject: Point api at the new load balancer\n",
                &format!("subject: one{control}two\n"),
            ));
            rejects(&with_line(
                "created: 2026-11-23T10:15:00Z\n",
                &format!("created: 2026-11-23T10:15:00Z\nnote: \"a{control}b\"\n"),
            ));
            // In an attachment name.
            rejects(&with_line(
                "  - name: records.csv\n",
                &format!("  - name: \"records{control}vsc.exe\"\n"),
            ));
            // Anywhere else in a line of the header, also where nothing reads it.
            rejects(&with_line(
                &format!("id: {ID}\n"),
                &format!("id: {ID}{control}\n"),
            ));
        }
    }

    #[test]
    fn the_writer_and_the_validators_refuse_direction_controls() {
        for control in direction_controls() {
            let mut header = example_header();
            header.subject = format!("invoice{control}fdp.exe");
            assert_eq!(
                header.validate(),
                Err(Error::invalid(
                    WHAT,
                    "subject holds a direction control (U+202A to U+202E, U+2066 to U+2069)"
                )),
                "{control:?}"
            );
            assert!(write_message(&header, "x").is_err(), "{control:?}");

            let mut header = example_header();
            header.attachments[0].name = format!("records{control}vsc.exe");
            assert!(header.validate().is_err(), "{control:?}");
            assert!(write_message(&header, "x").is_err(), "{control:?}");
            assert!(
                validate_attachment_name(&format!("a{control}b.txt")).is_err(),
                "{control:?}"
            );

            let mut header = example_header();
            header
                .unknown
                .push(("note".to_owned(), format!("a{control}b")));
            assert!(write_message(&header, "x").is_err(), "{control:?}");
        }
    }

    #[test]
    fn only_the_direction_controls_of_section_5_are_refused_for_direction() {
        // The characters on either side of the two ranges are not direction
        // controls. U+2028 and U+2029 are refused as line separators.
        for neighbour in ['\u{2027}', '\u{202F}', '\u{2065}', '\u{206A}'] {
            assert!(!is_direction_control(neighbour), "{neighbour:?}");
        }
        // The marks U+200E, U+200F and U+061C are not among them.
        for mark in ['\u{200E}', '\u{200F}', '\u{061C}'] {
            assert!(!is_direction_control(mark), "{mark:?}");
        }
        // Text in a right-to-left script needs none of them, and is accepted.
        let mut header = example_header();
        header.subject =
            "\u{645}\u{631}\u{62d}\u{628}\u{627} \u{5e9}\u{5dc}\u{5d5}\u{5dd}".to_owned();
        header.attachments[0].name = "\u{645}\u{644}\u{641}.csv".to_owned();
        let written = write_message(&header, "x").unwrap();
        let (again, _) = parse_message(written.as_bytes()).unwrap();
        assert_eq!(again, header);
    }

    #[test]
    fn req_01_debug_output_does_not_show_the_subject() {
        let mut header = example_header();
        header
            .unknown
            .push(("note".to_owned(), "private remark".to_owned()));
        let shown = format!("{header:?}");
        assert!(!shown.contains("load balancer"), "{shown}");
        assert!(!shown.contains("private remark"), "{shown}");
        assert!(
            shown.contains(ID),
            "ids are not secret and help when debugging"
        );
    }

    #[test]
    fn a_header_with_tens_of_thousands_of_keys_is_read_quickly() {
        // Close to the most keys that fit in 256 KiB.
        let mut file = String::from(&example_file()[..example_file().find("---\n\n").unwrap()]);
        let mut n = 0;
        while file.len() < MAX_MESSAGE_BYTES - 64 {
            file.push_str(&format!("k{n}: v\n"));
            n += 1;
        }
        file.push_str("---\n\n");
        assert!(n > 20_000);
        let started = std::time::Instant::now();
        let (header, _) = parse_message(file.as_bytes()).unwrap();
        assert_eq!(header.unknown.len(), n);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn rejects_files_that_do_not_frame_the_header() {
        let file = example_file();
        rejects("");
        rejects("no header at all\n");
        rejects(&file.replacen("---\n", "", 1));
        rejects(&file.replacen("---\n", "--- \n", 1));
        rejects(&file.replacen("---\n", "\n---\n", 1));
        rejects(&format!("\u{feff}{file}"));
        // No closing delimiter.
        rejects(&file.replacen("---\n\nPoint", "\nPoint", 1));
        // Closing delimiter without its line feed.
        rejects(&format!("---\nid: {ID}\n---"));
    }

    #[test]
    fn rejects_carriage_returns_tabs_and_other_control_characters_in_the_header() {
        rejects(&example_file().replace('\n', "\r\n"));
        rejects(&with_line(
            "to: elena@hub.example\n",
            "to: elena@hub.example\r\n",
        ));
        rejects(&with_line(
            "to: elena@hub.example\n",
            "to:\telena@hub.example\n",
        ));
        rejects(&with_line("balancer\n", "balancer\u{0}\n"));
        rejects(&with_line("balancer\n", "bal\u{1b}ancer\n"));
        rejects(&with_line("balancer\n", "bal\u{85}ancer\n"));
        rejects(&with_line(
            "subject: Point api at the new load balancer\n",
            "subject: \"tab\there\"\n",
        ));
    }

    #[test]
    fn rejects_invalid_utf8() {
        let mut bytes = example_file().into_bytes();
        let at = bytes.len() - 3;
        bytes[at] = 0xff;
        assert!(parse_message(&bytes).is_err());
    }

    #[test]
    fn rejects_yaml_features() {
        let subject = "subject: Point api at the new load balancer\n";
        for replacement in [
            "subject: &anchor Point\n",
            "subject: *alias\n",
            "subject: !!str Point\n",
            "subject: !tag Point\n",
            "subject: [Point, api]\n",
            "subject: {a: b}\n",
            "subject: |\n  Point\n",
            "subject: >\n  Point\n",
            "subject: Point\n  continued\n",
            "subject: 'single quoted'\n",
            "subject: Point # comment\n",
            "subject: Point: api\n",
            "# a comment line\nsubject: Point\n",
            "subject: Point\n\n",
            "subject:\n",
            "subject: \n",
            "subject:Point\n",
            "subject:  Point\n",
            "subject : Point\n",
            " subject: Point\n",
            "subject: Point \n",
            "Subject: Point\n",
            "sub-ject: Point\n",
            "? subject\n: Point\n",
            "<<: *x\n",
            "- subject\n",
            "subject: -Point\n",
            "subject: @Point\n",
            "subject: `Point`\n",
            "subject: %Point\n",
        ] {
            rejects(&with_line(subject, replacement));
        }
    }

    #[test]
    fn rejects_bad_quoting() {
        let subject = "subject: Point api at the new load balancer\n";
        for replacement in [
            "subject: \"unterminated\n",
            "subject: \"closed\" trailing\n",
            "subject: \"inner \" quote\"\n",
            "subject: \"bad \\n escape\"\n",
            "subject: \"bad \\x41 escape\"\n",
            "subject: \"bad \\u0041 escape\"\n",
            "subject: \"ends with backslash\\\"\n",
            "subject: \"\n",
        ] {
            rejects(&with_line(subject, replacement));
        }
    }

    #[test]
    fn rejects_duplicate_keys() {
        rejects(&with_line(
            "to: elena@hub.example\n",
            "to: elena@hub.example\nto: elena@hub.example\n",
        ));
        rejects(&with_line(
            "created: 2026-11-23T10:15:00Z\n",
            "created: 2026-11-23T10:15:00Z\npriority: a\npriority: b\n",
        ));
        // A second attachments list.
        rejects(&with_line(
            "---\n\nPoint",
            &format!(
                "attachments:\n  - name: b.csv\n    size: 1\n    sha256: {HASH}\n---\n\nPoint"
            ),
        ));
    }

    #[test]
    fn rejects_missing_required_fields() {
        rejects(&with_line(&format!("id: {ID}\n"), ""));
        rejects(&with_line(&format!("thread: {ID}\n"), ""));
        rejects(&with_line("from: finley@hub.example\n", ""));
        rejects(&with_line("to: elena@hub.example\n", ""));
        rejects(&with_line(
            "subject: Point api at the new load balancer\n",
            "",
        ));
        rejects(&with_line("created: 2026-11-23T10:15:00Z\n", ""));
        // expires and attachments are optional.
        let file = with_line("expires: 2026-11-30T10:15:00Z\n", "");
        let (header, _) = parse_message(file.as_bytes()).unwrap();
        assert_eq!(header.expires, None);
        assert_eq!(
            header.expires_at().unwrap(),
            Timestamp::parse("2026-11-30T10:15:00Z").unwrap(),
            "the default is 7 days after created"
        );
    }

    #[test]
    fn rejects_fields_that_break_the_schema() {
        rejects(&with_line(&format!("id: {ID}\n"), "id: msg_123\n"));
        rejects(&with_line("from: finley@hub.example\n", "from: finley\n"));
        rejects(&with_line(
            "to: elena@hub.example\n",
            "to: \"elena@hub.example, x@hub.example\"\n",
        ));
        rejects(&with_line(
            "created: 2026-11-23T10:15:00Z\n",
            "created: 2026-11-23\n",
        ));
        rejects(&with_line(
            "subject: Point api at the new load balancer\n",
            &format!("subject: \"{}\"\n", "s".repeat(121)),
        ));
        let file = with_line(
            "subject: Point api at the new load balancer\n",
            &format!("subject: \"{}\"\n", "ü".repeat(120)),
        );
        assert!(
            parse_message(file.as_bytes()).is_ok(),
            "120 characters, not bytes"
        );
    }

    #[test]
    fn expiry_must_be_after_created_and_within_30_days() {
        let expires = "expires: 2026-11-30T10:15:00Z\n";
        rejects(&with_line(expires, "expires: 2026-11-23T10:15:00Z\n"));
        rejects(&with_line(expires, "expires: 2026-11-22T10:15:00Z\n"));
        rejects(&with_line(expires, "expires: 2026-12-23T10:15:01Z\n"));
        let file = with_line(expires, "expires: 2026-12-23T10:15:00Z\n");
        assert!(
            parse_message(file.as_bytes()).is_ok(),
            "exactly 30 days is allowed"
        );
    }

    #[test]
    fn thread_re_and_status_must_agree() {
        // A message without `re` starts a conversation, so thread must equal id.
        rejects(&with_line(
            &format!("thread: {ID}\n"),
            &format!("thread: {OTHER_ID}\n"),
        ));
        // status needs re.
        rejects(&with_line(
            "created: 2026-11-23T10:15:00Z\n",
            "created: 2026-11-23T10:15:00Z\nstatus: done\n",
        ));
        // A reply cannot answer itself or be the first message of its thread.
        rejects(&with_line(
            "created: 2026-11-23T10:15:00Z\n",
            &format!("created: 2026-11-23T10:15:00Z\nre: {ID}\n"),
        ));
        let reply = with_line(&format!("thread: {ID}\n"), &format!("thread: {OTHER_ID}\n"));
        let reply = reply.replacen(
            "created: 2026-11-23T10:15:00Z\n",
            &format!("created: 2026-11-23T10:15:00Z\nre: {THIRD_ID}\nstatus: working\n"),
            1,
        );
        let (header, _) = parse_message(reply.as_bytes()).unwrap();
        assert_eq!(header.status, Some(Status::Working));
        assert_eq!(header.re.unwrap().as_str(), THIRD_ID);
        // Unknown status word.
        rejects(&reply.replacen("status: working", "status: finished", 1));
    }

    #[test]
    fn attachments_list_must_have_exactly_this_shape() {
        let item = format!("  - name: records.csv\n    size: 2048\n    sha256: {HASH}\n");
        let replace_item = |new: &str| with_line(&item, new);

        // Any order of the three fields is accepted.
        let reordered = replace_item(&format!(
            "  - sha256: {HASH}\n    name: records.csv\n    size: 2048\n"
        ));
        assert_eq!(
            parse_message(reordered.as_bytes()).unwrap().0,
            example_header()
        );

        for bad in [
            // No files after the key.
            String::new(),
            // Missing field.
            "  - name: records.csv\n    size: 2048\n".to_owned(),
            // Extra field.
            format!("{item}    mode: 0644\n"),
            // Duplicate field.
            format!("  - name: records.csv\n    name: other.csv\n    sha256: {HASH}\n"),
            // Wrong indentation.
            format!("- name: records.csv\n  size: 2048\n  sha256: {HASH}\n"),
            format!("   - name: records.csv\n     size: 2048\n     sha256: {HASH}\n"),
            format!("  - name: records.csv\n      size: 2048\n    sha256: {HASH}\n"),
            format!("  -  name: records.csv\n    size: 2048\n    sha256: {HASH}\n"),
            // Flow style.
            format!("  - {{name: records.csv, size: 2048, sha256: {HASH}}}\n"),
            // A bare scalar item.
            "  - records.csv\n".to_owned(),
        ] {
            rejects(&replace_item(&bad));
        }
        rejects(&with_line("attachments:\n", "attachments: []\n"));
        rejects(&with_line("attachments:\n", "attachments: \n"));
    }

    #[test]
    fn attachment_size_and_hash_are_checked() {
        let size = "    size: 2048\n";
        for bad in [
            "    size: 02048\n",
            "    size: +2048\n",
            "    size: -1\n",
            "    size: 2048.0\n",
            "    size: 2e3\n",
            "    size: 0x10\n",
            "    size: 100000001\n",
            "    size: 99999999999999999999999\n",
            "    size: big\n",
        ] {
            rejects(&with_line(size, bad));
        }
        for ok in ["    size: 0\n", "    size: 25000000\n"] {
            assert!(
                parse_message(with_line(size, ok).as_bytes()).is_ok(),
                "{ok}"
            );
        }
        let hash_line = format!("    sha256: {HASH}\n");
        rejects(&with_line(
            &hash_line,
            &format!("    sha256: {}\n", &HASH[..62]),
        ));
        rejects(&with_line(
            &hash_line,
            &format!("    sha256: {}\n", HASH.to_uppercase()),
        ));
        rejects(&with_line(&hash_line, "    sha256: 9f2c0d6e...\n"));
    }

    #[test]
    fn req_07_attachment_names_must_be_plain_file_names() {
        for bad in [
            "",
            "../x",
            "..",
            "a/../b",
            "a..b",
            ".env",
            ".",
            "dir/file.txt",
            "dir\\file.txt",
            "/etc/passwd",
            "C:evil.txt",
            "file.txt:stream",
            "nul\u{0}byte",
            "new\nline",
            "tab\tname",
            &"a".repeat(256),
            "trailing.dot.",
            "trailing space ",
            "NUL",
            "nul",
            "nul.txt",
            "CON",
            "con.tar.gz",
            "PRN.doc",
            "aux",
            "COM1",
            "com9.log",
            "LPT1",
            "lpt9.txt",
            // Section 5: characters Windows does not allow in a file name.
            "what?.txt",
            "?",
            "all*.csv",
            "*",
            "a<b.txt",
            "a>b.txt",
            "<",
            ">",
            "a|b.txt",
            "|",
            "\"quoted\".txt",
            "\"",
        ] {
            assert!(validate_attachment_name(bad).is_err(), "{bad:?}");
        }
        for ok in [
            "records.csv",
            "x",
            "file with spaces.txt",
            "archive.tar.gz",
            "ünïcode-名前.md",
            "console.txt",
            "nullable.rs",
            "com10.txt",
            "lpt0",
            "aux_data.csv",
            "-dash",
            "~tilde",
            &"a".repeat(255),
            // Characters Windows allows, next to the ones it does not.
            "it's.txt",
            "a+b=c.txt",
            "[draft] (2) {x} #1 @home & 50%.md",
        ] {
            assert!(validate_attachment_name(ok).is_ok(), "{ok:?}");
        }
    }

    #[test]
    fn rejects_bad_names_and_duplicates_in_a_file() {
        let name = "  - name: records.csv\n";
        rejects(&with_line(name, "  - name: \"../x\"\n"));
        rejects(&with_line(name, "  - name: \".env\"\n"));
        rejects(&with_line(name, "  - name: \"a/b\"\n"));
        let two_same = with_line(
            "---\n\nPoint",
            &format!("  - name: records.csv\n    size: 1\n    sha256: {HASH}\n---\n\nPoint"),
        );
        rejects(&two_same);
        let two_different = two_same.replacen(
            "  - name: records.csv\n    size: 1\n",
            "  - name: other.csv\n    size: 1\n",
            1,
        );
        let (header, _) = parse_message(two_different.as_bytes()).unwrap();
        assert_eq!(header.attachments.len(), 2);
        assert_eq!(header.attachments[1].name, "other.csv");
    }

    #[test]
    fn attachment_names_that_differ_only_in_letter_case_are_duplicates() {
        let mut header = example_header();
        header.attachments.push(Attachment {
            name: "Records.CSV".to_owned(),
            size: 1,
            sha256: Sha256Hex([1; 32]),
        });
        assert!(write_message(&header, "x").is_err());
        let file = with_line(
            "---\n\nPoint",
            &format!("  - name: RECORDS.csv\n    size: 1\n    sha256: {HASH}\n---\n\nPoint"),
        );
        rejects(&file);
    }

    /// Section 5: a message carries any number of files. Eleven, more than
    /// the ten of before, are written and read back.
    #[test]
    fn any_number_of_attachments() {
        let mut header = example_header();
        header.attachments = (0..11)
            .map(|i| Attachment {
                name: format!("file{i}.bin"),
                size: i,
                sha256: Sha256Hex([i as u8; 32]),
            })
            .collect();
        let written = write_message(&header, "x").unwrap();
        assert_eq!(parse_message(written.as_bytes()).unwrap().0, header);
    }

    #[test]
    fn writer_refuses_headers_that_break_the_schema() {
        let mut header = example_header();
        header.subject = "two\nlines".to_owned();
        assert!(write_message(&header, "x").is_err());

        let mut header = example_header();
        header.subject = "x".repeat(121);
        assert!(write_message(&header, "x").is_err());

        let mut header = example_header();
        header.attachments[0].name = "../x".to_owned();
        assert!(write_message(&header, "x").is_err());

        let mut header = example_header();
        header.status = Some(Status::Done);
        assert!(write_message(&header, "x").is_err(), "status needs re");

        let mut header = example_header();
        header.unknown.push(("Bad Key".to_owned(), "v".to_owned()));
        assert!(write_message(&header, "x").is_err());

        let mut header = example_header();
        header
            .unknown
            .push(("subject".to_owned(), "again".to_owned()));
        assert!(
            write_message(&header, "x").is_err(),
            "an unknown key may not shadow a known one"
        );

        let mut header = example_header();
        header
            .unknown
            .push(("note".to_owned(), "line\nbreak".to_owned()));
        assert!(write_message(&header, "x").is_err());
    }

    #[test]
    fn the_whole_file_is_at_most_256_kib() {
        let header = example_header();
        let overhead = write_message(&header, "").unwrap().len();
        let fits = "b".repeat(MAX_MESSAGE_BYTES - overhead);
        let written = write_message(&header, &fits).unwrap();
        assert_eq!(written.len(), MAX_MESSAGE_BYTES);
        assert!(parse_message(written.as_bytes()).is_ok());

        let too_big = "b".repeat(MAX_MESSAGE_BYTES - overhead + 1);
        assert_eq!(
            write_message(&header, &too_big),
            Err(Error::TooLarge {
                what: "message file",
                limit: MAX_MESSAGE_BYTES as u64
            })
        );
        let mut file = written.into_bytes();
        file.push(b'b');
        assert!(parse_message(&file).is_err());
    }

    #[test]
    fn status_words_round_trip() {
        for status in [
            Status::Working,
            Status::Done,
            Status::Declined,
            Status::Failed,
            Status::Cancelled,
        ] {
            assert_eq!(Status::parse(status.as_str()).unwrap(), status);
            assert_eq!(
                serde_json::to_string(&status).unwrap(),
                format!("\"{}\"", status.as_str())
            );
        }
        assert!(Status::parse("Done").is_err());
        assert!(Status::parse("").is_err());
    }

    #[test]
    fn hex_helper_is_used_for_hashes() {
        // Guards the writer's hash encoding against a silent change of case.
        assert_eq!(hex_encode(&example_header().attachments[0].sha256.0), HASH);
    }

    #[test]
    fn default_expiry_overflowing_timestamp_max_is_rejected() {
        // 9999-12-30 + 7 days overflows 9999-12-31T23:59:59Z.
        let mut header = example_header();
        header.created = Timestamp::parse("9999-12-30T00:00:00Z").unwrap();
        header.expires = None;
        assert!(header.validate().is_err());
        assert!(write_message(&header, "x").is_err());

        let file = with_line("expires: 2026-11-30T10:15:00Z\n", "").replacen(
            "created: 2026-11-23T10:15:00Z\n",
            "created: 9999-12-30T00:00:00Z\n",
            1,
        );
        rejects(&file);

        // Exact boundary 9999-12-25T00:00:00Z + 7 days overflows; 9999-12-24T23:59:59Z fits.
        header.created = Timestamp::parse("9999-12-25T00:00:00Z").unwrap();
        assert!(header.validate().is_err());
        header.created = Timestamp::parse("9999-12-24T23:59:59Z").unwrap();
        assert!(header.validate().is_ok());

        // Explicit expires within 9999 still works.
        header.created = Timestamp::parse("9999-12-30T00:00:00Z").unwrap();
        header.expires = Some(Timestamp::parse("9999-12-31T23:59:59Z").unwrap());
        assert!(header.validate().is_ok());
    }

    #[test]
    fn attachment_sha256_uses_sha256_hex_equality() {
        let a = Attachment {
            name: "a.bin".to_owned(),
            size: 3,
            sha256: Sha256Hex::of(b"abc"),
        };
        let b = Attachment {
            name: "a.bin".to_owned(),
            size: 3,
            sha256: Sha256Hex::of(b"abc"),
        };
        let c = Attachment {
            name: "a.bin".to_owned(),
            size: 3,
            sha256: Sha256Hex::of(b"abd"),
        };
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn shared_field_defaults_false_writes_when_true_and_parses_strictly() {
        let (parsed, _) = parse_message(example_file().as_bytes()).unwrap();
        assert!(!parsed.shared);
        let written_false = write_message(&parsed, "Body.\n").unwrap();
        assert!(!written_false.contains("shared"), "{written_false}");

        let mut shared_header = example_header();
        shared_header.shared = true;
        let written_true = write_message(&shared_header, "Body.\n").unwrap();
        assert!(written_true.contains("\nshared: true\n"), "{written_true}");
        let (round_trip, _) = parse_message(written_true.as_bytes()).unwrap();
        assert!(round_trip.shared);
        assert_eq!(round_trip, shared_header);

        // Explicit `shared: false` (plain or quoted) parses as false and omits on write.
        for line in ["shared: false\n", "shared: \"false\"\n"] {
            let file = with_target_lines(line);
            let (h, _) = parse_message(file.as_bytes()).unwrap();
            assert!(!h.shared, "{line}");
        }
        // Quoted `shared: "true"` parses as true.
        let file = with_target_lines("shared: \"true\"\n");
        let (h, _) = parse_message(file.as_bytes()).unwrap();
        assert!(h.shared);

        // Non-boolean values are rejected.
        for bad in [
            "True",
            "FALSE",
            "yes",
            "no",
            "1",
            "0",
            "\"\"",
            "\"true \"",
            "\" false\"",
        ] {
            rejects(&with_target_lines(&format!("shared: {bad}\n")));
        }

        // Duplicate `shared` or `shared` in `unknown` is rejected.
        rejects(&with_target_lines("shared: true\nshared: false\n"));
        let mut h = example_header();
        h.unknown.push(("shared".to_owned(), "true".to_owned()));
        assert!(write_message(&h, "x").is_err());
    }
}
