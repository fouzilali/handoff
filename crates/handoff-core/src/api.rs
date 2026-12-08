//! The JSON bodies of the hub's API (section 8, Request and response bodies).
//!
//! The hub and the client both use these types, so the two cannot drift
//! apart. Byte strings are base64url, hashes are hex and times are
//! `YYYY-MM-DDTHH:MM:SSZ`, as section 6 sets out.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::devicelist::SignedDeviceList;
use crate::encoding::{B64, Sha256Hex};
use crate::envelope::KeyEntry;
use crate::error::{Error, Result};
use crate::header::Status;
use crate::ids::{Address, BlobId, DeviceId, Handle, MessageId, NamedSessionId, SessionId};
use crate::invite::{AcceptToken, InviteId, InviteProof};
use crate::keys::{Signature, VerifyingKey};
use crate::pin::{SignedPin, SignedRemoval};
use crate::prekeys::SignedPreKeyUpload;
use crate::time::Timestamp;

crate::json::strict_deserialize! {
    /// An error answer: `{ "error": "<code>", "message": "<text>" }`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct ErrorBody {
        /// The code a client acts on.
        pub error: String,
        /// Text for a person.
        pub message: String,
    }
}

/// The state of a message on the hub (section 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageState {
    /// Stored, and no session holds it.
    Waiting,
    /// One session holds it.
    Claimed,
    /// Closed by the holder: the work is finished.
    Done,
    /// Closed by the holder: it will not be done.
    Declined,
    /// Closed by the holder: it could not be done.
    Failed,
    /// Withdrawn by the sender.
    Cancelled,
    /// Nobody closed it before it expired.
    Expired,
}

impl MessageState {
    /// The state as written in JSON and stored by the hub.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Claimed => "claimed",
            Self::Done => "done",
            Self::Declined => "declined",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    /// Reads a state word.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "waiting" => Ok(Self::Waiting),
            "claimed" => Ok(Self::Claimed),
            "done" => Ok(Self::Done),
            "declined" => Ok(Self::Declined),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "expired" => Ok(Self::Expired),
            _ => Err(Error::invalid("message state", "unknown state")),
        }
    }

    /// True for the states a message never leaves.
    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Waiting | Self::Claimed)
    }

    /// The state a reply's status puts the answered message in, if any.
    /// `working` changes nothing.
    pub const fn closed_by(status: Status) -> Option<Self> {
        match status {
            Status::Working => None,
            Status::Done => Some(Self::Done),
            Status::Declined => Some(Self::Declined),
            Status::Failed => Some(Self::Failed),
            Status::Cancelled => Some(Self::Cancelled),
        }
    }
}

crate::json::strict_deserialize! {
    /// `POST /v1/accounts`.
    #[derive(Clone, Debug, Serialize)]
    pub struct SignupRequest {
        /// The handle to register.
        pub handle: Handle,
        /// The account public key.
        pub account_pk: VerifyingKey,
        /// The first device list, version 1, signed by that key.
        pub device_list: SignedDeviceList,
    }
}

crate::json::strict_deserialize! {
    /// The answer to a signup.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct SignupResponse {
        /// The new account's address.
        pub address: Address,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `PUT /v1/accounts/:handle/devices`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct DeviceListStored {
        /// The version now current.
        pub version: u64,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `PUT` and `GET /v1/devices/:id/keys`: how many one-time
    /// pre-keys the hub holds for the device.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
    pub struct PreKeyCount {
        /// One-time elliptic-curve pre-keys.
        pub prekeys: u64,
        /// One-time post-quantum pre-keys.
        pub pq_prekeys: u64,
    }
}

crate::json::strict_deserialize! {
    /// `POST /v1/keys/claim`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct KeyClaimRequest {
        /// The devices to claim one bundle each for.
        pub devices: Vec<DeviceId>,
    }
}

crate::json::strict_deserialize! {
    /// One device's bundle: its signed upload, and which keys were handed out.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct ClaimedBundle {
        /// The upload's exact bytes.
        pub keys: B64,
        /// The device's signature over them.
        pub sig: Signature,
        /// The one-time elliptic-curve pre-key handed out, if one was left.
        pub prekey: Option<u32>,
        /// The one-time post-quantum pre-key handed out, or the last-resort key's
        /// id when none was left.
        pub pq_prekey: u32,
    }
}

impl ClaimedBundle {
    /// The signed upload, ready to verify against the device's `sign_pk`.
    pub fn upload(&self) -> SignedPreKeyUpload {
        SignedPreKeyUpload {
            keys: self.keys.0.clone(),
            sig: self.sig,
        }
    }
}

crate::json::strict_deserialize! {
    /// The answer to a key claim. A device with no upload is left out.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct KeyClaimResponse {
        /// One bundle for each device that has keys.
        #[serde(deserialize_with = "crate::json::map_without_duplicates")]
        pub bundles: BTreeMap<DeviceId, ClaimedBundle>,
    }
}

/// The most Unicode scalar values a session summary may hold (section 8).
pub const MAX_SUMMARY_CHARS: usize = 120;

/// Checks a session summary against section 8: at most 120 Unicode scalar
/// values, no control characters, no line separators (U+2028, U+2029) and
/// no direction controls (U+202A to U+202E, U+2066 to U+2069).
pub fn validate_summary(summary: &str) -> Result<()> {
    if summary.chars().count() > MAX_SUMMARY_CHARS {
        return Err(Error::invalid(
            "summary",
            "summary is longer than 120 characters",
        ));
    }
    if summary.chars().any(crate::header::breaks_a_line) {
        return Err(Error::invalid(
            "summary",
            "summary has a control character, a line separator or a direction control",
        ));
    }
    Ok(())
}

/// What a live session is currently doing (section 8, Live events).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionActivity {
    /// The session is idle.
    Idle,
    /// The session is working.
    Working,
    /// The session is waiting.
    Waiting,
}

impl SessionActivity {
    /// The activity as written in JSON and stored by the hub.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Waiting => "waiting",
        }
    }

    /// Reads an activity word.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "idle" => Ok(Self::Idle),
            "working" => Ok(Self::Working),
            "waiting" => Ok(Self::Waiting),
            _ => Err(Error::invalid(
                "session activity",
                "must be idle, working or waiting",
            )),
        }
    }
}

crate::json::strict_deserialize! {
    /// A live session, as `GET /v1/sessions` shows it to its own account.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct SessionInfo {
        /// The session id.
        pub id: SessionId,
        /// The device it runs on.
        pub device: DeviceId,
        /// The session's address form without the account, `<device>.<session>`
        /// (section 8, Live events).
        pub label: String,
        /// The agent tool's name.
        pub client: String,
        /// The id of its named session (section 4, Named sessions).
        pub named: NamedSessionId,
        /// When the session was announced.
        pub since: Timestamp,
        /// What the session is currently doing, if reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub activity: Option<SessionActivity>,
        /// Short summary of what the session is doing, if reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub summary: Option<String>,
    }
}

crate::json::strict_deserialize! {
    /// A named session known to the hub for this account (section 8).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct KnownSessionInfo {
        /// The device the named session belongs to.
        pub device: DeviceId,
        /// The id of the named session.
        pub named: NamedSessionId,
        /// The session's address form without the account, `<device>.<session>`.
        pub label: String,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `GET /v1/sessions`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct SessionList {
        /// The account's live sessions.
        pub sessions: Vec<SessionInfo>,
        /// The named sessions the hub keeps for the account's devices
        /// (section 8). The hub writes the member in every answer, also when
        /// there is none. An answer without it is read as one with none: a
        /// hub from before it kept them sends no such member.
        #[serde(default)]
        pub known_sessions: Vec<KnownSessionInfo>,
    }
}

/// Alias for [`SessionList`], the response body of `GET /v1/sessions`.
pub type SessionsResponse = SessionList;

crate::json::strict_deserialize! {
    /// `POST /v1/invites`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct InviteCreateRequest {
        /// The id derived from the invite secret.
        pub invite_id: InviteId,
        /// The inviter's proof, `mac_i`.
        pub mac: InviteProof,
        /// The SHA-256, in hex, of the invite's accept token (section 4).
        pub token_sha256: Sha256Hex,
    }
}

crate::json::strict_deserialize! {
    /// The answer to creating an invite.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct InviteCreated {
        /// The invite id.
        pub invite_id: InviteId,
        /// When the invite stops working.
        pub expires_at: Timestamp,
    }
}

crate::json::strict_deserialize! {
    /// One side of an invite: who they say they are, and the proof.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct InviteParty {
        /// The account's handle.
        pub handle: Handle,
        /// The account public key the proof covers.
        pub account_pk: VerifyingKey,
        /// The proof made with the invite secret.
        pub mac: InviteProof,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `GET /v1/invites/:id`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct InviteInfo {
        /// The inviter.
        #[serde(flatten)]
        pub inviter: InviteParty,
        /// When the invite stops working.
        pub expires_at: Timestamp,
        /// The acceptor, shown to the inviter's own devices once there is one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub accepted: Option<InviteParty>,
    }
}

crate::json::strict_deserialize! {
    /// `POST /v1/invites/:id/accept`.
    #[derive(Clone, Debug, Serialize)]
    pub struct InviteAcceptRequest {
        /// The invite's accept token, which only the holder of the link can
        /// make. Its SHA-256 must be the value the inviter uploaded.
        pub token: AcceptToken,
        /// The acceptor's proof, `mac_a`.
        pub mac: InviteProof,
    }
}

crate::json::strict_deserialize! {
    /// One entry of `GET /v1/contacts`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct ContactEntry {
        /// The contact's handle.
        pub handle: Handle,
        /// The signed pin.
        #[serde(flatten)]
        pub pin: SignedPin,
    }
}

crate::json::strict_deserialize! {
    /// One removed contact of `GET /v1/contacts`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct RemovedEntry {
        /// The handle that was removed.
        pub handle: Handle,
        /// The signed removal.
        #[serde(flatten)]
        pub removal: SignedRemoval,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `GET /v1/contacts`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct ContactList {
        /// The caller's pins.
        pub contacts: Vec<ContactEntry>,
        /// The caller's removals: the handles whose pin a removal has replaced.
        pub removed: Vec<RemovedEntry>,
    }
}

crate::json::strict_deserialize! {
    /// The body of `POST /v1/blobs`: an encrypted attachment about to be
    /// uploaded (section 8, Blobs).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct BlobAnnounce {
        /// The blob id.
        pub id: BlobId,
        /// Length of the encrypted file.
        pub size: u64,
        /// SHA-256 of the encrypted file.
        pub sha256: Sha256Hex,
    }
}

crate::json::strict_deserialize! {
    /// Where to send an encrypted file: a `PUT` to `url`, with exactly
    /// `headers`, before `expires_at`. Anyone who holds it can use it until then,
    /// so it is never logged or shown.
    #[derive(Clone, PartialEq, Eq, Serialize)]
    pub struct BlobUpload {
        /// The address. In local mode a path on the hub, which the client
        /// resolves against the hub's URL.
        pub url: String,
        /// The headers the request must carry, each with its value.
        #[serde(deserialize_with = "crate::json::map_without_duplicates")]
        pub headers: std::collections::BTreeMap<String, String>,
        /// When the address stops working.
        pub expires_at: Timestamp,
    }
}

impl std::fmt::Debug for BlobUpload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlobUpload")
            .field("url", &"<not shown>")
            .field("headers", &self.headers)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

crate::json::strict_deserialize! {
    /// The answer to `POST /v1/blobs`. `upload` is `None` once the blob is stored.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct BlobAnnounced {
        /// The blob id.
        pub id: BlobId,
        /// Where to upload it, while it is pending.
        pub upload: Option<BlobUpload>,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `GET /v1/blobs/:id`: a `GET` to `url` before `expires_at`
    /// fetches the encrypted file. Never logged or shown.
    #[derive(Clone, PartialEq, Eq, Serialize)]
    pub struct BlobDownload {
        /// The address. In local mode a path on the hub.
        pub url: String,
        /// When the address stops working.
        pub expires_at: Timestamp,
    }
}

impl std::fmt::Debug for BlobDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlobDownload")
            .field("url", &"<not shown>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

crate::json::strict_deserialize! {
    /// The answer to `POST /v1/blobs/:id/done`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct BlobStored {
        /// The blob id.
        pub id: BlobId,
        /// Length of the encrypted file.
        pub size: u64,
        /// SHA-256 of the encrypted file.
        pub sha256: Sha256Hex,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `POST /v1/messages`, and to claim and release.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct MessageAccepted {
        /// The message id.
        pub id: MessageId,
        /// Its state on the hub.
        pub state: MessageState,
    }
}

crate::json::strict_deserialize! {
    /// Which device and session hold a claimed message.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct ClaimedBy {
        /// The claiming device.
        pub device: DeviceId,
        /// The claiming session, or `null` for a claim made from the terminal.
        pub session: Option<SessionId>,
    }
}

crate::json::strict_deserialize! {
    /// One message in a listing.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct MessageSummary {
        /// The message id.
        pub id: MessageId,
        /// The envelope's exact bytes.
        pub envelope: B64,
        /// The sending device's signature over them.
        pub sig: Signature,
        /// The state on the hub.
        pub state: MessageState,
        /// Who holds it. Shown to the recipient's account only.
        pub claimed_by: Option<ClaimedBy>,
        /// Whether any of the recipient's devices has acknowledged it.
        pub delivered: bool,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `GET /v1/messages`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct MessageList {
        /// Messages, oldest change first.
        pub messages: Vec<MessageSummary>,
        /// Pass this as `after` to continue from here.
        pub cursor: String,
        /// True when there are further messages after `cursor`.
        pub more: bool,
    }
}

crate::json::strict_deserialize! {
    /// The answer to `GET /v1/messages/:id`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct MessageDetail {
        /// The message id.
        pub id: MessageId,
        /// The envelope's exact bytes.
        pub envelope: B64,
        /// The sending device's signature over them.
        pub sig: Signature,
        /// The encrypted body, or `null` once retention has deleted it.
        pub body: Option<B64>,
        /// The state on the hub.
        pub state: MessageState,
        /// Who holds it. Shown to the recipient's account only.
        pub claimed_by: Option<ClaimedBy>,
        /// Whether any of the recipient's devices has acknowledged it.
        pub delivered: bool,
        /// A fresh ratchet message for the calling device, after a broken session.
        pub rekey: Option<KeyEntry>,
        /// For the sender's devices: the outcome on each device the message was
        /// offered to, as `pending`, `delivered` or `rejected:<reason>`.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::json::option_map_without_duplicates"
        )]
        pub deliveries: Option<BTreeMap<DeviceId, String>>,
    }
}

crate::json::strict_deserialize! {
    /// The body of claim and release.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct ClaimRequest {
        /// The claiming session, or `null` for a claim made from the terminal.
        pub session: Option<SessionId>,
    }
}

/// Why a device rejected a message (section 6, Receiving step 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// The device could not decrypt its ratchet message. The sender re-keys.
    NoKey,
    /// The envelope's signature does not verify.
    BadSignature,
    /// The envelope breaks a rule of section 6.
    BadEnvelope,
    /// The body's hash or decryption failed.
    BadBody,
    /// The header is malformed or disagrees with the envelope.
    BadHeader,
    /// The device holds no pin for the sender.
    UnknownSender,
    /// The message is not addressed to this account.
    NotForMe,
    /// The message has expired.
    Expired,
    /// The device already has a message with this id.
    Duplicate,
}

impl RejectReason {
    /// The reason as written in JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoKey => "no_key",
            Self::BadSignature => "bad_signature",
            Self::BadEnvelope => "bad_envelope",
            Self::BadBody => "bad_body",
            Self::BadHeader => "bad_header",
            Self::UnknownSender => "unknown_sender",
            Self::NotForMe => "not_for_me",
            Self::Expired => "expired",
            Self::Duplicate => "duplicate",
        }
    }
}

crate::json::strict_deserialize! {
    /// `POST /v1/messages/:id/ack`: `{ "status": "delivered" }` or
    /// `{ "status": "rejected", "reason": "<code>" }`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
    #[serde(tag = "status", rename_all = "lowercase")]
    pub enum AckRequest {
        /// The device verified and decrypted the message.
        Delivered,
        /// The device rejected the message.
        Rejected {
            /// Why.
            reason: RejectReason,
        },
    }
}

crate::json::strict_deserialize! {
    /// `POST /v1/messages/:id/keys`: a fresh ratchet message for one device.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    pub struct RekeyRequest {
        /// The device that could not decrypt.
        pub device: DeviceId,
        /// The fresh ratchet message.
        #[serde(flatten)]
        pub key: KeyEntry,
    }
}

crate::json::strict_deserialize! {
    /// A frame the client sends on the stream.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(tag = "type", rename_all = "lowercase")]
    pub enum ClientFrame {
        /// The first frame: the proof of section 6, signed as a `GET` of
        /// `/v1/stream` with an empty body.
        Auth {
            /// The device.
            device: DeviceId,
            /// Unix seconds, in decimal.
            ts: String,
            /// The signature.
            sig: Signature,
        },
        /// Announces a session on this device.
        Hello {
            /// The session id.
            session: SessionId,
            /// The session's address form without the account,
            /// `<device>.<session>`.
            label: String,
            /// The agent tool's name.
            client: String,
            /// The id of its named session (section 4, Named sessions). A
            /// `hello` without it is no frame of the protocol (section 8).
            named: NamedSessionId,
            /// What the session is currently doing, if reported.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            activity: Option<SessionActivity>,
            /// Short summary of what the session is doing, if reported.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            summary: Option<String>,
        },
        /// Updates a live session's activity and summary.
        #[serde(rename = "presence")]
        Presence {
            /// The session id.
            session: SessionId,
            /// What the session is currently doing, if reported.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            activity: Option<SessionActivity>,
            /// Short summary of what the session is doing, if reported.
            #[serde(default, skip_serializing_if = "Option::is_none")]
            summary: Option<String>,
        },
        /// Ends a session.
        Bye {
            /// The session id.
            session: SessionId,
        },
        /// The heartbeat of every session announced on this stream.
        Ping,
    }
}

crate::json::strict_deserialize! {
    /// A frame the hub sends on the stream. Events carry ids only.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize)]
    #[serde(tag = "type")]
    pub enum Event {
        /// A message was stored for this device, or is offered to it again.
        #[serde(rename = "message.new")]
        MessageNew {
            /// The message id.
            id: MessageId,
        },
        /// A message's state, delivery or keys changed.
        #[serde(rename = "message.state")]
        MessageState {
            /// The message id.
            id: MessageId,
        },
        /// One of the account's invites was accepted.
        #[serde(rename = "invite.accepted")]
        InviteAccepted {
            /// The invite id.
            id: InviteId,
        },
        /// An account's device list changed.
        #[serde(rename = "devices.changed")]
        DevicesChanged {
            /// The account whose list changed.
            handle: Handle,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn states_round_trip_and_know_which_are_final() {
        let all = [
            MessageState::Waiting,
            MessageState::Claimed,
            MessageState::Done,
            MessageState::Declined,
            MessageState::Failed,
            MessageState::Cancelled,
            MessageState::Expired,
        ];
        for state in all {
            assert_eq!(MessageState::parse(state.as_str()).unwrap(), state);
            assert_eq!(serde_json::to_value(state).unwrap(), json!(state.as_str()));
        }
        assert!(!MessageState::Waiting.is_final());
        assert!(!MessageState::Claimed.is_final());
        for state in &all[2..] {
            assert!(state.is_final(), "{state:?}");
        }
        assert!(MessageState::parse("open").is_err());
    }

    #[test]
    fn a_reply_status_maps_to_the_state_it_sets() {
        assert_eq!(MessageState::closed_by(Status::Working), None);
        assert_eq!(
            MessageState::closed_by(Status::Done),
            Some(MessageState::Done)
        );
        assert_eq!(
            MessageState::closed_by(Status::Declined),
            Some(MessageState::Declined)
        );
        assert_eq!(
            MessageState::closed_by(Status::Failed),
            Some(MessageState::Failed)
        );
        assert_eq!(
            MessageState::closed_by(Status::Cancelled),
            Some(MessageState::Cancelled)
        );
    }

    #[test]
    fn ack_bodies_have_the_shape_of_section_8() {
        assert_eq!(
            serde_json::to_value(AckRequest::Delivered).unwrap(),
            json!({ "status": "delivered" })
        );
        assert_eq!(
            serde_json::to_value(AckRequest::Rejected {
                reason: RejectReason::NoKey
            })
            .unwrap(),
            json!({ "status": "rejected", "reason": "no_key" })
        );
        let parsed: AckRequest =
            serde_json::from_value(json!({ "status": "rejected", "reason": "bad_header" }))
                .unwrap();
        assert_eq!(
            parsed,
            AckRequest::Rejected {
                reason: RejectReason::BadHeader
            }
        );
        assert!(serde_json::from_value::<AckRequest>(json!({ "status": "rejected" })).is_err());
        assert!(
            serde_json::from_value::<AckRequest>(json!({ "status": "rejected", "reason": "x" }))
                .is_err()
        );
        assert!(serde_json::from_value::<AckRequest>(json!({ "status": "read" })).is_err());
    }

    #[test]
    fn reject_reasons_serialise_as_their_codes() {
        for reason in [
            RejectReason::NoKey,
            RejectReason::BadSignature,
            RejectReason::BadEnvelope,
            RejectReason::BadBody,
            RejectReason::BadHeader,
            RejectReason::UnknownSender,
            RejectReason::NotForMe,
            RejectReason::Expired,
            RejectReason::Duplicate,
        ] {
            assert_eq!(
                serde_json::to_value(reason).unwrap(),
                json!(reason.as_str())
            );
        }
    }

    #[test]
    fn client_frames_have_the_shape_of_section_8() {
        let session = SessionId::parse("ses_7k2m9q4x1c8p").unwrap();
        assert_eq!(
            serde_json::to_value(ClientFrame::Ping).unwrap(),
            json!({ "type": "ping" })
        );
        assert_eq!(
            serde_json::to_value(ClientFrame::Bye {
                session: session.clone()
            })
            .unwrap(),
            json!({ "type": "bye", "session": "ses_7k2m9q4x1c8p" })
        );
        assert_eq!(
            serde_json::to_value(ClientFrame::Hello {
                session,
                label: "macbook.api".to_owned(),
                client: "claude-code".to_owned(),
                named: NamedSessionId::parse("sid_7k2m9q4x1c8p").unwrap(),
                activity: None,
                summary: None,
            })
            .unwrap(),
            json!({ "type": "hello", "session": "ses_7k2m9q4x1c8p", "label": "macbook.api", "client": "claude-code", "named": "sid_7k2m9q4x1c8p" })
        );
        // Section 8: a `hello` without `named`, or with another form of it,
        // is refused.
        for hello in [
            json!({ "type": "hello", "session": "ses_7k2m9q4x1c8p", "label": "macbook.api", "client": "claude-code" }),
            json!({ "type": "hello", "session": "ses_7k2m9q4x1c8p", "label": "macbook.api", "client": "claude-code", "named": "macbook/api" }),
            json!({ "type": "hello", "session": "ses_7k2m9q4x1c8p", "label": "macbook.api", "client": "claude-code", "named": null }),
        ] {
            assert!(
                serde_json::from_value::<ClientFrame>(hello.clone()).is_err(),
                "{hello}"
            );
        }
        let auth: ClientFrame = serde_json::from_value(json!({
            "type": "auth",
            "device": "dev_7k2m9q4x1c8p",
            "ts": "1795428900",
            "sig": crate::encoding::b64_encode(&[0u8; 64]),
        }))
        .unwrap();
        assert!(matches!(auth, ClientFrame::Auth { .. }));
        assert!(serde_json::from_value::<ClientFrame>(json!({ "type": "nope" })).is_err());
    }

    #[test]
    fn events_have_the_shape_of_section_8() {
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        assert_eq!(
            serde_json::to_value(Event::MessageNew { id: id.clone() }).unwrap(),
            json!({ "type": "message.new", "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV" })
        );
        assert_eq!(
            serde_json::to_value(Event::MessageState { id }).unwrap(),
            json!({ "type": "message.state", "id": "msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV" })
        );
        assert_eq!(
            serde_json::to_value(Event::InviteAccepted {
                id: InviteId::parse("d4ffaeeac45aa41825e0bc3f875570af").unwrap()
            })
            .unwrap(),
            json!({ "type": "invite.accepted", "id": "d4ffaeeac45aa41825e0bc3f875570af" })
        );
        assert_eq!(
            serde_json::to_value(Event::DevicesChanged {
                handle: Handle::parse("finley").unwrap()
            })
            .unwrap(),
            json!({ "type": "devices.changed", "handle": "finley" })
        );
    }

    #[test]
    fn invite_info_flattens_the_inviter_and_hides_an_absent_acceptance() {
        let key = crate::keys::SigningKey::from_seed(&[1u8; 32]).verifying_key();
        let secret = crate::invite::InviteSecret::from_bytes([2u8; 32]);
        let handle = Handle::parse("finley").unwrap();
        let mac = secret.prove(crate::invite::ProofRole::Inviter, &handle, &key);
        let info = InviteInfo {
            inviter: InviteParty {
                handle,
                account_pk: key,
                mac,
            },
            expires_at: Timestamp::parse("2026-11-30T10:00:00Z").unwrap(),
            accepted: None,
        };
        let value = serde_json::to_value(&info).unwrap();
        assert_eq!(value["handle"], "finley");
        assert_eq!(value["expires_at"], "2026-11-30T10:00:00Z");
        assert!(value.get("accepted").is_none());
        assert_eq!(serde_json::from_value::<InviteInfo>(value).unwrap(), info);
    }

    #[test]
    fn invite_bodies_carry_the_token_and_its_hash_as_section_8_writes_them() {
        let key = crate::keys::SigningKey::from_seed(&[1u8; 32]).verifying_key();
        let secret = crate::invite::InviteSecret::from_bytes([2u8; 32]);
        let handle = Handle::parse("finley").unwrap();
        let mac = secret.prove(crate::invite::ProofRole::Inviter, &handle, &key);
        let token = secret.accept_token();

        let create = InviteCreateRequest {
            invite_id: secret.invite_id(),
            mac,
            token_sha256: token.sha256(),
        };
        assert_eq!(
            serde_json::to_value(&create).unwrap(),
            json!({
                "invite_id": secret.invite_id().as_str(),
                "mac": mac.to_b64(),
                "token_sha256": token.sha256().to_string(),
            })
        );
        // The hash is 64 hex characters, and it is required.
        assert_eq!(token.sha256().to_string().len(), 64);
        assert!(
            serde_json::from_value::<InviteCreateRequest>(json!({
                "invite_id": secret.invite_id().as_str(),
                "mac": mac.to_b64(),
            }))
            .is_err()
        );

        let token_b64 = token.to_b64();
        let accept = InviteAcceptRequest { token, mac };
        assert_eq!(
            serde_json::to_value(&accept).unwrap(),
            json!({ "token": token_b64.as_str(), "mac": mac.to_b64() })
        );
        assert!(
            serde_json::from_value::<InviteAcceptRequest>(json!({ "mac": mac.to_b64() })).is_err()
        );
    }

    #[test]
    fn the_contact_list_holds_pins_and_removals_as_section_8_writes_them() {
        let device = DeviceId::parse("dev_7k2m9q4x1c8p").unwrap();
        let key = crate::keys::SigningKey::from_seed(&[2u8; 32]);
        let owner = Handle::parse("finley").unwrap();
        let at = Timestamp::parse("2026-11-24T09:00:00Z").unwrap();
        let pin = crate::pin::Pin {
            owner: owner.clone(),
            contact: Handle::parse("elena").unwrap(),
            contact_account_pk: key.verifying_key(),
            created_at: at,
        }
        .sign(&device, &key)
        .unwrap();
        let removal = crate::pin::Removal {
            owner,
            contact: Handle::parse("mallory").unwrap(),
            removed_at: at,
        }
        .sign(&device, &key)
        .unwrap();
        let list = ContactList {
            contacts: vec![ContactEntry {
                handle: Handle::parse("elena").unwrap(),
                pin: pin.clone(),
            }],
            removed: vec![RemovedEntry {
                handle: Handle::parse("mallory").unwrap(),
                removal: removal.clone(),
            }],
        };
        let value = serde_json::to_value(&list).unwrap();
        assert_eq!(
            value,
            json!({
                "contacts": [{
                    "handle": "elena",
                    "pin": crate::encoding::b64_encode(&pin.pin),
                    "sig": pin.sig.to_b64(),
                    "signer": "dev_7k2m9q4x1c8p",
                }],
                "removed": [{
                    "handle": "mallory",
                    "removal": crate::encoding::b64_encode(&removal.removal),
                    "sig": removal.sig.to_b64(),
                    "signer": "dev_7k2m9q4x1c8p",
                }],
            })
        );
        assert_eq!(serde_json::from_value::<ContactList>(value).unwrap(), list);
        // An answer without the removals is not the answer of section 8.
        assert!(serde_json::from_value::<ContactList>(json!({ "contacts": [] })).is_err());
    }

    #[test]
    fn rekey_request_flattens_the_key_entry() {
        let request = RekeyRequest {
            device: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            key: KeyEntry {
                message_type: 3,
                body: B64(vec![1, 2, 3]),
            },
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "device": "dev_7k2m9q4x1c8p", "type": 3, "body": "AQID" })
        );
    }

    #[test]
    fn session_activity_and_presence_round_trip() {
        for (activity, wire) in [
            (SessionActivity::Idle, "idle"),
            (SessionActivity::Working, "working"),
            (SessionActivity::Waiting, "waiting"),
        ] {
            assert_eq!(activity.as_str(), wire);
            assert_eq!(SessionActivity::parse(wire).unwrap(), activity);
            assert_eq!(serde_json::to_value(activity).unwrap(), json!(wire));
            assert_eq!(
                serde_json::from_value::<SessionActivity>(json!(wire)).unwrap(),
                activity
            );
        }
        assert!(SessionActivity::parse("busy").is_err());
        assert!(SessionActivity::parse("Idle").is_err());
        assert!(serde_json::from_str::<SessionActivity>("\"Idle\"").is_err());

        let session = SessionId::parse("ses_7k2m9q4x1c8p").unwrap();
        let named = NamedSessionId::parse("sid_7k2m9q4x1c8p").unwrap();
        let device = DeviceId::parse("dev_7k2m9q4x1c8p").unwrap();
        let since = Timestamp::parse("2026-11-23T10:15:00Z").unwrap();

        // Backward-compatible `Hello` without `activity` / `summary`.
        let old_hello = r#"{"type":"hello","session":"ses_7k2m9q4x1c8p","label":"macbook.api","client":"claude-code","named":"sid_7k2m9q4x1c8p"}"#;
        let parsed_hello: ClientFrame = serde_json::from_str(old_hello).unwrap();
        assert_eq!(
            parsed_hello,
            ClientFrame::Hello {
                session: session.clone(),
                label: "macbook.api".to_owned(),
                client: "claude-code".to_owned(),
                named: named.clone(),
                activity: None,
                summary: None,
            }
        );
        assert_eq!(serde_json::to_string(&parsed_hello).unwrap(), old_hello);

        // `Hello` with `activity` and `summary`.
        let rich_hello = ClientFrame::Hello {
            session: session.clone(),
            label: "macbook.api".to_owned(),
            client: "claude-code".to_owned(),
            named: named.clone(),
            activity: Some(SessionActivity::Working),
            summary: Some("running checks".to_owned()),
        };
        let rich_json = serde_json::to_string(&rich_hello).unwrap();
        assert_eq!(
            serde_json::from_str::<ClientFrame>(&rich_json).unwrap(),
            rich_hello
        );

        // `Presence` frame.
        let presence = ClientFrame::Presence {
            session: session.clone(),
            activity: Some(SessionActivity::Waiting),
            summary: Some("awaiting review".to_owned()),
        };
        let presence_val = serde_json::to_value(&presence).unwrap();
        assert_eq!(
            presence_val,
            json!({
                "type": "presence",
                "session": "ses_7k2m9q4x1c8p",
                "activity": "waiting",
                "summary": "awaiting review",
            })
        );
        assert_eq!(
            serde_json::from_value::<ClientFrame>(presence_val).unwrap(),
            presence
        );

        let clear_presence = ClientFrame::Presence {
            session: session.clone(),
            activity: None,
            summary: None,
        };
        assert_eq!(
            serde_json::to_value(&clear_presence).unwrap(),
            json!({ "type": "presence", "session": "ses_7k2m9q4x1c8p" })
        );
        assert_eq!(
            serde_json::from_str::<ClientFrame>(
                r#"{"type":"presence","session":"ses_7k2m9q4x1c8p"}"#
            )
            .unwrap(),
            clear_presence
        );

        // An answer of a hub from before it kept known sessions and
        // presence: it has neither, and is read as a list that has none.
        let old_sessions = r#"{"sessions":[{"id":"ses_7k2m9q4x1c8p","device":"dev_7k2m9q4x1c8p","label":"macbook.api","client":"claude-code","named":"sid_7k2m9q4x1c8p","since":"2026-11-23T10:15:00Z"}]}"#;
        let list: SessionsResponse = serde_json::from_str(old_sessions).unwrap();
        assert_eq!(list.sessions[0].activity, None);
        assert_eq!(list.sessions[0].summary, None);
        assert!(list.known_sessions.is_empty());
        // Written again, the sessions are as they were read, and the list
        // names its known sessions, of which there are none (section 8).
        let written = serde_json::to_value(&list).unwrap();
        let read: serde_json::Value = serde_json::from_str(old_sessions).unwrap();
        assert_eq!(written["sessions"], read["sessions"]);
        assert_eq!(written["known_sessions"], json!([]));

        let full_list = SessionList {
            sessions: vec![SessionInfo {
                id: session,
                device: device.clone(),
                label: "macbook.api".to_owned(),
                client: "claude-code".to_owned(),
                named: named.clone(),
                since,
                activity: Some(SessionActivity::Idle),
                summary: Some("ready".to_owned()),
            }],
            known_sessions: vec![KnownSessionInfo {
                device,
                named,
                label: "macbook.api".to_owned(),
            }],
        };
        let full_json = serde_json::to_string(&full_list).unwrap();
        assert_eq!(
            serde_json::from_str::<SessionList>(&full_json).unwrap(),
            full_list
        );
    }

    #[test]
    fn a_session_list_always_names_its_known_sessions_and_is_read_without_them() {
        // Section 8: `GET /v1/sessions` answers `{ "sessions": [...],
        // "known_sessions": [...] }`. The hub writes both members in every
        // answer, also when a list is empty.
        let empty = SessionList {
            sessions: Vec::new(),
            known_sessions: Vec::new(),
        };
        assert_eq!(
            serde_json::to_string(&empty).unwrap(),
            r#"{"sessions":[],"known_sessions":[]}"#
        );
        // A client reads that answer, and also one without `known_sessions`,
        // which is what a hub from before it kept them sends.
        for answer in [
            r#"{"sessions":[],"known_sessions":[]}"#,
            r#"{"sessions":[]}"#,
        ] {
            assert_eq!(
                serde_json::from_str::<SessionList>(answer).unwrap(),
                empty,
                "{answer}"
            );
        }
        // `sessions` is not optional: an answer without it is refused.
        assert!(serde_json::from_str::<SessionList>(r#"{"known_sessions":[]}"#).is_err());
    }

    #[test]
    fn validate_summary_checks_length_controls_and_bidi() {
        assert!(validate_summary("").is_ok());
        assert!(validate_summary(&"x".repeat(120)).is_ok());
        assert!(validate_summary(&"ü".repeat(120)).is_ok());
        assert!(validate_summary(&"🦀".repeat(120)).is_ok());
        assert!(validate_summary("\u{645}\u{631}\u{62d}\u{628}\u{627}").is_ok());

        assert!(validate_summary(&"x".repeat(121)).is_err());
        assert!(validate_summary(&"ü".repeat(121)).is_err());

        for bad in [
            '\0', '\n', '\r', '\t', '\u{001b}', '\u{007f}', '\u{0085}', '\u{2028}', '\u{2029}',
        ] {
            assert!(validate_summary(&format!("a{bad}b")).is_err(), "{bad:?}");
        }
        for bidi in ('\u{202A}'..='\u{202E}').chain('\u{2066}'..='\u{2069}') {
            assert!(validate_summary(&format!("a{bidi}b")).is_err(), "{bidi:?}");
        }
    }

    #[test]
    fn duplicate_json_keys_in_api_structs_maps_flattened_and_tagged_frames_are_rejected() {
        // KeyClaimResponse.bundles
        let bundle_json = r#"{"keys":"AQID","sig":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","prekey":null,"pq_prekey":1}"#;
        let dup_bundles = format!(
            r#"{{"bundles":{{"dev_7k2m9q4x1c8p":{bundle_json},"dev_7k2m9q4x1c8p":{bundle_json}}}}}"#
        );
        assert!(serde_json::from_str::<KeyClaimResponse>(&dup_bundles).is_err());
        let dup_inside_bundle = r#"{"bundles":{"dev_7k2m9q4x1c8p":{"keys":"AQID","keys":"AQID","sig":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","prekey":null,"pq_prekey":1}}}"#;
        assert!(serde_json::from_str::<KeyClaimResponse>(dup_inside_bundle).is_err());

        // BlobUpload.headers
        let dup_headers = r#"{"url":"/v1/blobs/blb_000102030405060708090a0b0c0d0e0f/data","headers":{"x-a":"1","x-a":"2"},"expires_at":"2026-11-30T10:15:00Z"}"#;
        assert!(serde_json::from_str::<BlobUpload>(dup_headers).is_err());

        // MessageDetail.deliveries
        let sig = Signature::from_bytes([0u8; 64]).to_b64();
        let dup_deliveries = format!(
            r#"{{"id":"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV","envelope":"e30","sig":"{sig}","body":null,"state":"waiting","claimed_by":null,"delivered":false,"rekey":null,"deliveries":{{"dev_7k2m9q4x1c8p":"pending","dev_7k2m9q4x1c8p":"delivered"}}}}"#
        );
        assert!(serde_json::from_str::<MessageDetail>(&dup_deliveries).is_err());

        // Duplicate unknown key on plain struct
        assert!(
            serde_json::from_str::<ErrorBody>(
                r#"{"error":"bad_request","message":"no","extra":1,"extra":2}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<ErrorBody>(
                r#"{"error":"bad_request","message":"no","extra":{"a":1,"a":2}}"#
            )
            .is_err()
        );

        // Flattened struct (`RekeyRequest` and `InviteInfo`)
        assert!(
            serde_json::from_str::<RekeyRequest>(
                r#"{"device":"dev_7k2m9q4x1c8p","type":3,"body":"AQID","body":"BAUG"}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<RekeyRequest>(
                r#"{"device":"dev_7k2m9q4x1c8p","type":3,"body":"AQID","extra":1,"extra":2}"#
            )
            .is_err()
        );

        let pk = crate::keys::SigningKey::from_seed(&[1u8; 32])
            .verifying_key()
            .to_b64();
        let mac = crate::invite::InviteSecret::from_bytes([2u8; 32])
            .prove(
                crate::invite::ProofRole::Inviter,
                &Handle::parse("finley").unwrap(),
                &crate::keys::SigningKey::from_seed(&[1u8; 32]).verifying_key(),
            )
            .to_b64();
        let dup_invite = format!(
            r#"{{"handle":"finley","account_pk":"{pk}","mac":"{mac}","expires_at":"2026-11-30T10:00:00Z","accepted":{{"handle":"elena","account_pk":"{pk}","mac":"{mac}","mac":"{mac}"}}}}"#
        );
        assert!(serde_json::from_str::<InviteInfo>(&dup_invite).is_err());

        // Tagged enums (`ClientFrame`, `Event`, `AckRequest`)
        assert!(
            serde_json::from_str::<ClientFrame>(
                r#"{"type":"presence","session":"ses_7k2m9q4x1c8p","activity":"idle","activity":"working"}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<ClientFrame>(r#"{"type":"ping","type":"ping"}"#).is_err());
        assert!(
            serde_json::from_str::<ClientFrame>(r#"{"type":"ping","extra":1,"extra":2}"#).is_err()
        );
        assert!(
            serde_json::from_str::<Event>(
                r#"{"type":"message.new","id":"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV","extra":1,"extra":2}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<AckRequest>(r#"{"status":"delivered","extra":1,"extra":2}"#)
                .is_err()
        );
    }
}
