//! The hub's HTTP API (section 8), one method for each endpoint.
//!
//! [`HubClient`] sends one request for each call and reports what came back.
//! It never retries: the daemon owns the retry policy (section 8, Delivery
//! guarantees), and [`HubError`] tells it which failures are worth retrying.
//! The one thing the HTTP library still does by itself is to start a request
//! again on a new connection when the kept one had closed before the request
//! could start, so that nothing of it had reached the hub.
//!
//! Every signed request carries the proof of section 6: `Authorization:
//! Handoff ...`, made over the method, the path with its query exactly as
//! sent, the current time and the exact bytes of the body.
//!
//! A hub on `https` is reached through the proxy the environment names, if
//! it names one, as the HTTP library does by default. A hub on
//! `http://localhost` never is.
//!
//! What this module does not do:
//!
//! - It verifies nothing the hub returns. A device list, a pin, a pre-key
//!   upload and an envelope come back as the signed bytes the hub stored, and
//!   the caller verifies each one against a key it trusts before using any
//!   field (section 11, requirement 3).
//! - It never stores the account key. The two calls that need it borrow the
//!   key for that one request (section 11, requirement 2).
//! - It logs nothing. An error holds the method, the path without its query,
//!   and the hub's code and message, and never an `Authorization` header, a
//!   signature, a body or a key.
//! - It follows no redirect. The hub answers at the URL it was given, and a
//!   redirect could lead away from `https` (section 11, requirement 11).
//!
//! A success is any `2xx` answer whose body is what section 8 gives that
//! endpoint. The exact status is not checked: when the hub has done what was
//! asked, reporting a failure would make the caller repeat it.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use handoff_core::api::{
    AckRequest, BlobAnnounce, BlobAnnounced, BlobDownload, BlobStored, ClaimRequest, ContactList,
    DeviceListStored, ErrorBody, InviteAcceptRequest, InviteCreateRequest, InviteCreated,
    InviteInfo, KeyClaimRequest, KeyClaimResponse, MessageAccepted, MessageDetail, MessageList,
    PreKeyCount, RekeyRequest, SessionList, SignupRequest, SignupResponse,
};
use handoff_core::auth::{RequestAuth, Signer};
use handoff_core::crypto::encrypted_file_size;
use handoff_core::devicelist::SignedDeviceList;
use handoff_core::encoding::Sha256Hex;
use handoff_core::header::MAX_ATTACHMENT_BYTES;
use handoff_core::ids::{BlobId, DeviceId, Handle, MessageId, SessionId};
use handoff_core::invite::{AcceptToken, InviteId, InviteProof};
use handoff_core::keys::SigningKey;
use handoff_core::pin::{SignedPin, SignedRemoval};
use handoff_core::prekeys::SignedPreKeyUpload;
use handoff_core::time::Timestamp;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, DATE, HeaderValue};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::hub_url::HubUrl;

/// Section 8, Limits: a request body is at most 1 MiB, unless it is a blob.
const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
/// The largest JSON answer this client reads. Section 8 sets no limit on an
/// answer, so this one is generous: several times the largest listing or key
/// claim a hub with ordinary accounts can produce. It keeps a broken or
/// hostile hub from filling the memory of the daemon.
const MAX_JSON_ANSWER_BYTES: u64 = 64 * 1024 * 1024;
/// The largest error answer this client reads. An error of section 8 is a
/// code and one line of text.
const MAX_ERROR_ANSWER_BYTES: u64 = 64 * 1024;
/// How much of the hub's `message` an error keeps.
const MAX_MESSAGE_CHARS: usize = 300;
/// How much of the cause of a failed connection an error keeps.
const MAX_CAUSE_CHARS: usize = 200;

/// Section 9: an upload that fails, or that the hub reports not uploaded,
/// is tried again with a fresh address this many times.
const BLOB_UPLOAD_RETRIES: usize = 3;

/// What storage answers to an upload when a file is under that blob id
/// already: `412 Precondition Failed`. The upload address of a hub in shared
/// mode forbids writing over a file (section 8, Blobs).
const STORAGE_HOLDS_THE_FILE: u16 = 412;

/// Section 8: a blob is at most as large as an encrypted 100 MB file.
fn max_blob_bytes() -> u64 {
    encrypted_file_size(MAX_ATTACHMENT_BYTES)
}

/// The error codes of section 8, as the hub writes them in `error`.
///
/// Use them with [`HubError::is_code`]. A newer hub may send a code that is
/// not listed here, and [`HubError::code`] returns it unchanged.
pub mod codes {
    /// 400: the request is malformed or breaks a rule of the specification.
    pub const BAD_REQUEST: &str = "bad_request";
    /// 401: the proof is missing, wrong, too old, or from a device that is
    /// not on the current list.
    pub const UNAUTHORIZED: &str = "unauthorized";
    /// 403: the other account is not a mutual contact, or does not exist.
    pub const NOT_CONTACTS: &str = "not_contacts";
    /// 403: the caller may not do this to this object.
    pub const FORBIDDEN: &str = "forbidden";
    /// 404: no such object, or the caller may not see it.
    pub const NOT_FOUND: &str = "not_found";
    /// 409: signup with a handle that exists.
    pub const HANDLE_TAKEN: &str = "handle_taken";
    /// 409: a device list whose version is not the current one plus 1.
    pub const VERSION_CONFLICT: &str = "version_conflict";
    /// 409: an id that is already used with different content.
    pub const ID_CONFLICT: &str = "id_conflict";
    /// 409: the envelope's `keys` do not cover the recipient's current devices.
    pub const STALE_DEVICES: &str = "stale_devices";
    /// 409: another session holds the message.
    pub const ALREADY_CLAIMED: &str = "already_claimed";
    /// 409: the message is in a final state.
    pub const CLOSED: &str = "closed";
    /// 409: the invite was already accepted.
    pub const INVITE_USED: &str = "invite_used";
    /// 409: the blob's file is not in storage at its announced size.
    pub const NOT_UPLOADED: &str = "not_uploaded";
    /// 413: the body is over the limit.
    pub const TOO_LARGE: &str = "too_large";
    /// 429: a limit of section 8 was reached.
    pub const RATE_LIMITED: &str = "rate_limited";
    /// 429: the account's stored attachments would go over their limit.
    pub const QUOTA_EXCEEDED: &str = "quota_exceeded";
    /// 500: the hub failed.
    pub const INTERNAL: &str = "internal";
}

/// Why a call to the hub failed.
///
/// `method` is the HTTP method and `path` the path of the request, without
/// its query.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HubError {
    /// The hub could not be reached, or did not answer in time. Nothing is
    /// known about whether the hub acted on the request, so the caller tries
    /// again later. Section 8 lets a message, a blob and an invite be sent
    /// again exactly as they were. A signup, an acceptance, a device list and
    /// a fresh key that the hub did take in are refused the second time, and
    /// the caller has to look at what the hub now holds.
    ///
    /// A `502`, `503` or `504` that is not in the hub's own error form is
    /// reported here too: it comes from the proxy in front of the hub, and
    /// means the proxy could not reach it.
    #[error("{method} {path}: the hub could not be reached: {reason}")]
    Unreachable {
        /// The HTTP method.
        method: &'static str,
        /// The path of the request, without its query.
        path: String,
        /// What went wrong, for a person.
        reason: String,
    },
    /// The hub answered with an error of section 8.
    #[error("{method} {path}: {status} {code}: {message}")]
    Api {
        /// The HTTP method.
        method: &'static str,
        /// The path of the request, without its query.
        path: String,
        /// The HTTP status.
        status: u16,
        /// The hub's `error` code, one of [`codes`] unless the hub is newer.
        code: String,
        /// The hub's `message`, as one line of printable text.
        message: String,
    },
    /// Something answered, but not with what section 8 says the hub answers:
    /// a body that is not the expected JSON, a redirect, an error that is not
    /// in the hub's error form, or an answer that is too large.
    #[error(
        "{method} {path}: the answer (HTTP {status}) is not what section 8 describes: {reason}"
    )]
    Unexpected {
        /// The HTTP method.
        method: &'static str,
        /// The path of the request, without its query.
        path: String,
        /// The HTTP status of the answer.
        status: u16,
        /// What was wrong with it. Never a part of the body.
        reason: String,
    },
    /// Nothing was sent, because of something on this side: the client has no
    /// device to sign with, or an argument cannot be put in a request.
    /// Retrying the same call fails the same way.
    #[error("nothing was sent to the hub: {reason}")]
    NotSent {
        /// What was wrong.
        reason: String,
    },
}

impl HubError {
    /// True when the hub could not be reached or did not answer in time.
    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable { .. })
    }

    /// The hub's error code, when the hub answered with an error.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Api { code, .. } => Some(code),
            _ => None,
        }
    }

    /// True when the hub answered with this error code, for example
    /// `error.is_code(codes::STALE_DEVICES)`.
    pub fn is_code(&self, code: &str) -> bool {
        self.code() == Some(code)
    }

    /// The HTTP status of the answer, when there was one.
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } | Self::Unexpected { status, .. } => Some(*status),
            Self::Unreachable { .. } | Self::NotSent { .. } => None,
        }
    }

    fn not_sent(reason: impl Into<String>) -> Self {
        Self::NotSent {
            reason: reason.into(),
        }
    }
}

/// Result type of this module.
pub type HubResult<T> = Result<T, HubError>;

/// How long the client waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// For the connection to open, TLS included.
    pub connect: Duration,
    /// For one whole request, from connecting to the last byte of the answer.
    pub request: Duration,
    /// The same, for the upload or download of a blob.
    pub blob: Duration,
}

impl Default for Timeouts {
    /// 10 seconds to connect, 30 seconds for a request and 10 minutes for a
    /// blob, which is enough for the largest blob at about 340 kbit/s.
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            request: Duration::from_secs(30),
            blob: Duration::from_secs(10 * 60),
        }
    }
}

/// Which side of the caller's messages to list (section 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mailbox {
    /// Messages addressed to the caller's account: `box=inbox`.
    Inbox,
    /// Messages the caller's account sent: `box=sent`.
    Sent,
}

impl Mailbox {
    /// The word used in the query.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::Sent => "sent",
        }
    }
}

/// The device a client signs its requests as.
#[derive(Clone)]
struct DeviceIdentity {
    id: DeviceId,
    key: Arc<SigningKey>,
}

/// A client of one hub.
///
/// Cloning is cheap, and the clones share their connections.
#[derive(Clone)]
pub struct HubClient {
    hub: HubUrl,
    http: reqwest::Client,
    timeouts: Timeouts,
    device: Option<DeviceIdentity>,
}

impl fmt::Debug for HubClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubClient")
            .field("hub", &self.hub.as_str())
            .field(
                "device",
                &self.device.as_ref().map(|device| device.id.as_str()),
            )
            .finish_non_exhaustive()
    }
}

impl HubClient {
    /// A client that signs nothing yet, with the default [`Timeouts`].
    ///
    /// It can sign up, look an invite up, and make the two calls that are
    /// signed with the account key. Every other call needs
    /// [`HubClient::with_device`].
    pub fn new(hub: HubUrl) -> HubResult<Self> {
        Self::with_timeouts(hub, Timeouts::default())
    }

    /// [`HubClient::new`] with other timeouts.
    pub fn with_timeouts(hub: HubUrl, timeouts: Timeouts) -> HubResult<Self> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(timeouts.connect)
            // The hub answers where it was asked. See the module comment.
            .redirect(reqwest::redirect::Policy::none())
            // The daemon owns the retry policy.
            .retry(reqwest::retry::never())
            // Requirement 11, a second time: a client of an https hub cannot
            // make a request without TLS.
            .https_only(hub.is_https());
        if !hub.is_https() {
            // Plain http is only ever localhost, and stays on this machine:
            // it is never handed to a proxy from the environment.
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|_| HubError::not_sent("the HTTP client could not be set up"))?;
        Ok(Self {
            hub,
            http,
            timeouts,
            device: None,
        })
    }

    /// The same client, signing its requests as `device` with that device's
    /// signing key (section 6, Authenticating requests).
    pub fn with_device(&self, device: DeviceId, key: impl Into<Arc<SigningKey>>) -> Self {
        Self {
            device: Some(DeviceIdentity {
                id: device,
                key: key.into(),
            }),
            ..self.clone()
        }
    }

    /// The hub this client talks to.
    pub fn hub(&self) -> &HubUrl {
        &self.hub
    }

    /// The device this client signs as, if it has one.
    pub fn device(&self) -> Option<&DeviceId> {
        self.device.as_ref().map(|device| &device.id)
    }

    /// The timeouts this client uses.
    pub fn timeouts(&self) -> Timeouts {
        self.timeouts
    }

    // ----- Without a proof -----

    /// `POST /v1/accounts`: creates an account from a handle, an account
    /// public key and the first device list. Not signed: the signed list is
    /// the proof.
    ///
    /// Fails with `handle_taken` when the handle exists, which is also what a
    /// repeat of a signup the hub already took in gets, and `rate_limited`
    /// after 20 signups from one address in a day.
    pub async fn signup(&self, request: &SignupRequest) -> HubResult<SignupResponse> {
        let call = Call::new(Verb::Post, "/v1/accounts")
            .unsigned()
            .json(request)?;
        self.json(call).await
    }

    /// `GET /v1/invites/:id` without a proof: the inviter's handle, account
    /// public key and proof, while the invite is open.
    ///
    /// The caller checks the proof with the invite secret before pinning the
    /// key (section 4). A used, expired or unknown invite is `not_found`.
    pub async fn invite(&self, id: &InviteId) -> HubResult<InviteInfo> {
        let call = Call::new(Verb::Get, format!("/v1/invites/{id}")).unsigned();
        self.json(call).await
    }

    // ----- Signed with the account key -----

    /// `GET /v1/accounts/:handle/devices`, signed with the account key: how a
    /// new device, which is on no list yet, fetches its account's list.
    ///
    /// `account_key` signs this one request and is not kept.
    pub async fn device_list_as_account(
        &self,
        handle: &Handle,
        account_key: &SigningKey,
    ) -> HubResult<SignedDeviceList> {
        let call = Call::new(Verb::Get, format!("/v1/accounts/{handle}/devices"))
            .signed_by_account(handle, account_key);
        self.json(call).await
    }

    /// `GET /v1/accounts/:handle/devices?version=<n>`, signed with the
    /// account key: one version of the account's list, the current one or
    /// an earlier one, as it was signed. A version the account never had is
    /// `not_found`.
    ///
    /// A client asks for the versions between the list it holds and the
    /// current one, to walk the chain from the one to the other (section 4).
    /// `account_key` signs this one request and is not kept.
    pub async fn device_list_version_as_account(
        &self,
        handle: &Handle,
        account_key: &SigningKey,
        version: u64,
    ) -> HubResult<SignedDeviceList> {
        let call = Call::new(
            Verb::Get,
            format!("/v1/accounts/{handle}/devices?version={version}"),
        )
        .signed_by_account(handle, account_key);
        self.json(call).await
    }

    /// `PUT /v1/accounts/:handle/devices`, signed with the account key:
    /// publishes the next version of the device list, to add or revoke a
    /// device. Answers the version now current.
    ///
    /// `account_key` signs this one request and is not kept. `list` was
    /// signed by the same key beforehand. Fails with `version_conflict` when
    /// the version is not the current one plus 1, or when the list does not
    /// name in `prev` the hash of the current one. That includes a list the
    /// hub has already stored.
    pub async fn publish_device_list(
        &self,
        handle: &Handle,
        account_key: &SigningKey,
        list: &SignedDeviceList,
    ) -> HubResult<DeviceListStored> {
        let call = Call::new(Verb::Put, format!("/v1/accounts/{handle}/devices"))
            .signed_by_account(handle, account_key)
            .json(list)?;
        self.json(call).await
    }

    // ----- Signed by the device -----

    /// `GET /v1/accounts/:handle/devices`: the signed device list of the
    /// caller's own account, of a mutual contact, or of the other party of an
    /// accepted invite.
    ///
    /// Everyone else, and every handle that does not exist, gets
    /// `not_contacts`. The caller verifies the list against the pinned
    /// account key and the highest version it has seen (section 4).
    pub async fn device_list(&self, handle: &Handle) -> HubResult<SignedDeviceList> {
        let call = Call::new(Verb::Get, format!("/v1/accounts/{handle}/devices"));
        self.json(call).await
    }

    /// `PUT /v1/accounts/:handle/devices`, signed by the device: publishes
    /// again a version of the own account's list that the account key signed
    /// and the hub no longer holds, as after the hub was restored from an
    /// older copy of its database (section 4). Answers the version now
    /// current.
    ///
    /// The hub takes it as it takes any new list, and answers
    /// `version_conflict` when it is not the next version, for example
    /// because another device of the account has just published it.
    pub async fn republish_device_list(
        &self,
        handle: &Handle,
        list: &SignedDeviceList,
    ) -> HubResult<DeviceListStored> {
        let call = Call::new(Verb::Put, format!("/v1/accounts/{handle}/devices")).json(list)?;
        self.json(call).await
    }

    /// `GET /v1/accounts/:handle/devices?version=<n>`: one version of a
    /// device list, the current one or an earlier one, as it was signed. It
    /// is answered to the callers the current list is answered to. A version
    /// the account never had is `not_found`.
    ///
    /// A device asks for the versions between the list it holds and the
    /// current one, to walk the chain from the one to the other (section 4).
    /// What comes back is verified like every list.
    pub async fn device_list_version(
        &self,
        handle: &Handle,
        version: u64,
    ) -> HubResult<SignedDeviceList> {
        let call = Call::new(
            Verb::Get,
            format!("/v1/accounts/{handle}/devices?version={version}"),
        );
        self.json(call).await
    }

    /// `PUT /v1/devices/:id/keys`: uploads this device's signed pre-keys,
    /// replacing its earlier upload. Answers how many one-time keys of each
    /// kind the hub now holds.
    pub async fn upload_prekeys(&self, upload: &SignedPreKeyUpload) -> HubResult<PreKeyCount> {
        let path = format!("/v1/devices/{}/keys", self.own_device()?);
        self.json(Call::new(Verb::Put, path).json(upload)?).await
    }

    /// `GET /v1/devices/:id/keys`: how many one-time pre-keys the hub still
    /// holds for this device. Below 10 of either kind, the device uploads a
    /// fresh set (section 6).
    pub async fn prekey_count(&self) -> HubResult<PreKeyCount> {
        let path = format!("/v1/devices/{}/keys", self.own_device()?);
        self.json(Call::new(Verb::Get, path)).await
    }

    /// `POST /v1/keys/claim`: takes one pre-key bundle for each named device.
    ///
    /// Names 1 to 40 devices (section 8), each a device of the caller's own
    /// account other than the caller, or of a mutual contact. Anything else is
    /// `not_contacts`. A device with no upload is left out of the answer.
    /// More than 10 claims an hour for one device are `rate_limited`. The
    /// caller verifies each bundle against the device's `sign_pk`.
    pub async fn claim_keys(&self, devices: &[DeviceId]) -> HubResult<KeyClaimResponse> {
        let request = KeyClaimRequest {
            devices: devices.to_vec(),
        };
        self.json(Call::new(Verb::Post, "/v1/keys/claim").json(&request)?)
            .await
    }

    /// `POST /v1/invites`: registers an invite id, the inviter's proof and
    /// the SHA-256 of the invite's accept token (section 4, Contacts).
    /// Registering the same id with the same proof and the same hash again
    /// succeeds with the same answer.
    pub async fn create_invite(
        &self,
        invite_id: &InviteId,
        mac: &InviteProof,
        token_sha256: &Sha256Hex,
    ) -> HubResult<InviteCreated> {
        let request = InviteCreateRequest {
            invite_id: invite_id.clone(),
            mac: *mac,
            token_sha256: *token_sha256,
        };
        self.json(Call::new(Verb::Post, "/v1/invites").json(&request)?)
            .await
    }

    /// `GET /v1/invites/:id`, signed: for the inviter's devices the answer
    /// also holds the acceptance once there is one, which is how the inviter
    /// fetches the acceptor's proof.
    pub async fn invite_as_inviter(&self, id: &InviteId) -> HubResult<InviteInfo> {
        self.json(Call::new(Verb::Get, format!("/v1/invites/{id}")))
            .await
    }

    /// `POST /v1/invites/:id/accept`: uploads the invite's accept token and
    /// the acceptor's proof. Succeeds once: after that the answer is
    /// `invite_used`, also to the account that accepted. A token that is not
    /// the invite's is `forbidden`, and leaves the invite open.
    pub async fn accept_invite(
        &self,
        id: &InviteId,
        token: &AcceptToken,
        mac: &InviteProof,
    ) -> HubResult<()> {
        let request = InviteAcceptRequest {
            token: token.clone(),
            mac: *mac,
        };
        let call = Call::new(Verb::Post, format!("/v1/invites/{id}/accept")).json(&request)?;
        self.done(call).await
    }

    /// `GET /v1/contacts`: the signed pins and the signed removals of the
    /// caller's account. The caller accepts a pin or a removal only if its
    /// signer is on its own current device list (section 4).
    pub async fn contacts(&self) -> HubResult<ContactList> {
        self.json(Call::new(Verb::Get, "/v1/contacts")).await
    }

    /// `PUT /v1/contacts/:handle`: stores a signed pin for `contact`.
    pub async fn put_contact(&self, contact: &Handle, pin: &SignedPin) -> HubResult<()> {
        let call = Call::new(Verb::Put, format!("/v1/contacts/{contact}")).json(pin)?;
        self.done(call).await
    }

    /// `PUT /v1/contacts/:handle`: stores a signed removal for `contact`,
    /// in the place of the pin. This is how a contact is removed: the hub
    /// has no `DELETE` (section 8).
    pub async fn put_removal(&self, contact: &Handle, removal: &SignedRemoval) -> HubResult<()> {
        let call = Call::new(Verb::Put, format!("/v1/contacts/{contact}")).json(removal)?;
        self.done(call).await
    }

    /// Uploads one encrypted attachment (section 8, Blobs; section 9,
    /// Rules): announces it, sends it to the address the hub gives, and
    /// reports it done. An upload that fails, or that the hub reports not
    /// uploaded, is tried again with a fresh address, 3 times.
    ///
    /// Storage that answers an upload with `412` holds a file under this
    /// blob id already, as after an upload whose answer was lost: the
    /// address forbids writing over it. That is not a failed upload. The
    /// file is not sent again, and the blob is reported done. Nothing is
    /// taken on storage's word: the hub's answer to the report decides, and
    /// `not_uploaded` there counts as one of the 3 tries.
    ///
    /// Announcing the same blob again is allowed, so the whole of this can
    /// be repeated. Other bytes under a used id are `id_conflict`. A blob
    /// larger than an encrypted 100 MB file is not sent.
    pub async fn put_blob(&self, id: &BlobId, encrypted: &[u8]) -> HubResult<BlobStored> {
        if encrypted.len() as u64 > max_blob_bytes() {
            return Err(HubError::not_sent(
                "the blob is larger than an encrypted 100 MB file",
            ));
        }
        let announce = BlobAnnounce {
            id: id.clone(),
            size: encrypted.len() as u64,
            sha256: Sha256Hex::of(encrypted),
        };
        let mut tries = 0;
        loop {
            let announced: BlobAnnounced = self
                .json(Call::new(Verb::Post, "/v1/blobs").json(&announce)?)
                .await?;
            if let Some(upload) = announced.upload {
                let sent = self
                    .upload_to(&upload.url, &upload.headers, encrypted)
                    .await;
                if let Err(error) = sent {
                    if tries < BLOB_UPLOAD_RETRIES {
                        tries += 1;
                        continue;
                    }
                    return Err(error);
                }
            }
            let done = self
                .json(Call::new(Verb::Post, format!("/v1/blobs/{id}/done")))
                .await;
            match done {
                Err(error) if error.is_code(codes::NOT_UPLOADED) && tries < BLOB_UPLOAD_RETRIES => {
                    tries += 1;
                }
                other => return other,
            }
        }
    }

    /// Downloads one encrypted attachment: asks `GET /v1/blobs/:id` for its
    /// address, then fetches it. If storage rejects the signed URL as expired
    /// or missing (`400`, `403`, `404`), asks `GET /v1/blobs/:id` once for a
    /// fresh address and retries. Allowed for the sender and the recipient of
    /// the message that names it. Everyone else gets `not_found`. The caller
    /// checks the bytes against the hash in the envelope.
    pub async fn get_blob(&self, id: &BlobId) -> HubResult<Vec<u8>> {
        for attempt in 0..2 {
            let download: BlobDownload = self
                .json(Call::new(Verb::Get, format!("/v1/blobs/{id}")))
                .await?;
            let head = self
                .to_storage(Verb::Get, &download.url, &Default::default(), None)
                .await?;
            if attempt == 0 && matches!(head.status, 400 | 403 | 404) {
                let _ = head.failure().await;
                continue;
            }
            return head.success().await;
        }
        unreachable!("loop returns on attempt 1")
    }

    /// One request to a storage address the hub gave (section 9, Rules).
    ///
    /// The address is a bearer credential, so neither it nor its query is
    /// ever put in an error. No proof of the device goes with it. An address
    /// that is a path is on the hub itself, as in local mode. Storage follows
    /// the hub's TLS rule: an `https` hub's addresses are `https`, and only a
    /// hub on `localhost` may give `http` addresses, on `localhost`.
    async fn to_storage(
        &self,
        verb: Verb,
        address: &str,
        headers: &std::collections::BTreeMap<String, String>,
        body: Option<&[u8]>,
    ) -> HubResult<Head> {
        let origin = Origin {
            method: verb.as_str(),
            path: "<storage address>".to_owned(),
        };
        let url = if address.starts_with('/') {
            reqwest::Url::parse(&self.hub.url_for(address))
        } else {
            reqwest::Url::parse(address)
        }
        .map_err(|_| HubError::not_sent("the hub gave a storage address that is not a URL"))?;
        let acceptable = match url.scheme() {
            "https" => true,
            "http" => {
                !self.hub.is_https()
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            }
            _ => false,
        };
        if !acceptable {
            return Err(HubError::not_sent(
                "the hub gave a storage address this client does not use",
            ));
        }
        let mut request = self
            .http
            .request(verb.method(), url)
            .timeout(self.timeouts.blob);
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if let Some(bytes) = body {
            request = request.body(bytes.to_vec());
        }
        let response = request.send().await.map_err(|error| {
            if error.is_builder() {
                HubError::not_sent("the storage request could not be put together")
            } else {
                origin.unreachable(transport_reason(error))
            }
        })?;
        Ok(Head {
            origin,
            status: response.status().as_u16(),
            date: None,
            blob: true,
            response,
        })
    }

    /// Sends an encrypted file to an upload address and reads the answer.
    ///
    /// `Ok` when storage took the file, and also when it answered `412`:
    /// it then holds a file under that blob id already and takes no other
    /// (section 8, Blobs). Either way the caller reports the blob done, and
    /// the hub says whether the file is there at the announced size.
    async fn upload_to(
        &self,
        address: &str,
        headers: &std::collections::BTreeMap<String, String>,
        encrypted: &[u8],
    ) -> HubResult<()> {
        let head = self
            .to_storage(Verb::Put, address, headers, Some(encrypted))
            .await?;
        if !head.is_success() && head.status != STORAGE_HOLDS_THE_FILE {
            return Err(head.failure().await);
        }
        // Read only so the connection can be used again.
        let _ = read_body(head.response, MAX_ERROR_ANSWER_BYTES).await;
        Ok(())
    }

    /// `POST /v1/messages`: submits a message.
    ///
    /// `wire` is the JSON of section 6, `{ "envelope", "sig", "body" }`,
    /// exactly as the caller built and signed it. Those bytes are the body of
    /// the request, so a retry that passes the same bytes posts the same
    /// bytes, and the hub answers with the message it already stored.
    pub async fn submit_message(&self, wire: &[u8]) -> HubResult<MessageAccepted> {
        self.json(Call::new(Verb::Post, "/v1/messages").raw_json(wire))
            .await
    }

    /// `GET /v1/messages?box=inbox` or `sent`: envelopes with their states,
    /// oldest change first, at most 500 at a time.
    ///
    /// Without `after` the listing starts from the oldest message the hub
    /// still holds. With `after`, the `cursor` of an earlier answer, it holds
    /// the messages that changed since. When the answer says `more`, call
    /// again with its `cursor`.
    pub async fn list_messages(
        &self,
        mailbox: Mailbox,
        after: Option<&str>,
    ) -> HubResult<MessageList> {
        let mut path = format!("/v1/messages?box={}", mailbox.as_str());
        if let Some(cursor) = after {
            if !is_cursor(cursor) {
                return Err(HubError::not_sent(
                    "the cursor is not one a listing of the hub gave",
                ));
            }
            path.push_str("&after=");
            path.push_str(cursor);
        }
        let call = Call::new(Verb::Get, path);
        let origin = call.origin();
        let (status, list): (u16, MessageList) = self.json_with_status(call).await?;
        if !is_cursor(&list.cursor) {
            return Err(origin.unexpected(status, "the cursor cannot be sent back in a query"));
        }
        Ok(list)
    }

    /// `GET /v1/messages/:id`: one envelope, its signature and its encrypted
    /// body, for a device of the sender's or the recipient's account.
    pub async fn message(&self, id: &MessageId) -> HubResult<MessageDetail> {
        self.json(Call::new(Verb::Get, format!("/v1/messages/{id}")))
            .await
    }

    /// `POST /v1/messages/:id/claim`: claims a message for `session`, or for
    /// the device itself when `session` is `None`, as a claim from the
    /// terminal is. Exactly one caller wins: the others get
    /// `already_claimed` (section 7).
    pub async fn claim(
        &self,
        id: &MessageId,
        session: Option<&SessionId>,
    ) -> HubResult<MessageAccepted> {
        let request = ClaimRequest {
            session: session.cloned(),
        };
        let call = Call::new(Verb::Post, format!("/v1/messages/{id}/claim")).json(&request)?;
        self.json(call).await
    }

    /// `POST /v1/messages/:id/release`: gives a claimed message back.
    pub async fn release(
        &self,
        id: &MessageId,
        session: Option<&SessionId>,
    ) -> HubResult<MessageAccepted> {
        let request = ClaimRequest {
            session: session.cloned(),
        };
        let call = Call::new(Verb::Post, format!("/v1/messages/{id}/release")).json(&request)?;
        self.json(call).await
    }

    /// `POST /v1/messages/:id/ack`: reports that this device has the message,
    /// or why it rejected it. Either report stops the hub offering the
    /// message to this device.
    pub async fn ack(&self, id: &MessageId, report: AckRequest) -> HubResult<()> {
        let call = Call::new(Verb::Post, format!("/v1/messages/{id}/ack")).json(&report)?;
        self.done(call).await
    }

    /// `POST /v1/messages/:id/keys`: the sending device adds a fresh ratchet
    /// message for one device that answered `no_key`, at most 3 times for
    /// each device. Once the hub has the key, that device no longer asks for
    /// one, and a repeat is refused.
    pub async fn add_message_key(&self, id: &MessageId, key: &RekeyRequest) -> HubResult<()> {
        let call = Call::new(Verb::Post, format!("/v1/messages/{id}/keys")).json(key)?;
        self.done(call).await
    }

    /// `GET /v1/sessions`: the live sessions of the caller's own account.
    pub async fn sessions(&self) -> HubResult<SessionList> {
        self.json(Call::new(Verb::Get, "/v1/sessions")).await
    }

    /// The hub's clock minus this machine's, in seconds: positive when the
    /// hub is ahead.
    ///
    /// Measured with one signed `GET /v1/sessions`, from the `Date` header of
    /// the answer, to about a second. The answer may be an error of the hub:
    /// a clock that is more than 120 seconds off makes the hub refuse the
    /// request as `unauthorized` (section 6), and that answer still tells the
    /// time. An answer that did not come from the hub fails as it would for
    /// any call, and so does one without a `Date` header that can be read.
    pub async fn clock_skew(&self) -> HubResult<i64> {
        let call = Call::new(Verb::Get, "/v1/sessions");
        let origin = call.origin();
        let before = SystemTime::now();
        let head = self.send(call).await?;
        let after = SystemTime::now();
        let (status, date) = (head.status, head.date);
        if !head.is_success() {
            let error = head.failure().await;
            if !matches!(error, HubError::Api { .. }) {
                return Err(error);
            }
        }
        let hub = date.ok_or_else(|| {
            origin.unexpected(status, "it has no Date header in the form HTTP uses now")
        })?;
        // The header is in whole seconds, rounded down, so the hub's clock
        // was half a second later on average. The local time to compare with
        // is the middle of the round trip.
        let local = (unix_seconds(before) + unix_seconds(after)) / 2.0;
        Ok((hub as f64 + 0.5 - local).round() as i64)
    }

    // ----- How a request is made -----

    /// The id of the device this client signs as.
    fn own_device(&self) -> HubResult<&DeviceId> {
        self.device().ok_or_else(no_device)
    }

    /// Sends one request and reads its answer as the JSON section 8 gives it.
    async fn json<T: DeserializeOwned>(&self, call: Call<'_>) -> HubResult<T> {
        self.json_with_status(call).await.map(|(_, value)| value)
    }

    /// [`HubClient::json`], with the status of the answer.
    async fn json_with_status<T: DeserializeOwned>(&self, call: Call<'_>) -> HubResult<(u16, T)> {
        let origin = call.origin();
        let head = self.send(call).await?;
        let status = head.status;
        let body = head.success().await?;
        match serde_json::from_slice(&body) {
            Ok(value) => Ok((status, value)),
            // The position says where, and nothing of the body is repeated.
            Err(error) => Err(origin.unexpected(
                status,
                format!(
                    "the body is not the expected JSON ({:?} at line {} column {})",
                    error.classify(),
                    error.line(),
                    error.column()
                ),
            )),
        }
    }

    /// Sends one request whose answer has no body to read.
    async fn done(&self, call: Call<'_>) -> HubResult<()> {
        let head = self.send(call).await?;
        if !head.is_success() {
            return Err(head.failure().await);
        }
        // The hub has done what was asked. What is left of the answer is read
        // only so the connection can be used again.
        let _ = read_body(head.response, MAX_ERROR_ANSWER_BYTES).await;
        Ok(())
    }

    /// Sends one request and returns the answer with its body still unread.
    async fn send(&self, call: Call<'_>) -> HubResult<Head> {
        let origin = call.origin();
        let body = call.body;

        // Attachments go to storage, so every request to the hub itself is
        // at most 1 MiB (section 8, Limits).
        if let Some(bytes) = &body
            && bytes.len() as u64 > MAX_REQUEST_BYTES
        {
            return Err(HubError::not_sent("the request body is larger than 1 MiB"));
        }

        // The proof covers the path and query exactly as sent (section 6), so
        // they must reach the wire as they are written here. A path the HTTP
        // library would rewrite is refused instead of signed.
        let url = reqwest::Url::parse(&self.hub.url_for(&call.path))
            .map_err(|_| HubError::not_sent("the path cannot be put in a URL"))?;
        let as_sent = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_owned(),
        };
        if as_sent != call.path || url.fragment().is_some() {
            return Err(HubError::not_sent(
                "the path would not be sent as it is signed",
            ));
        }

        // The bytes that are signed are the bytes that are sent: the same
        // buffer goes into the proof and then into the request.
        let signed_bytes: &[u8] = body.as_deref().unwrap_or_default();
        let proof = match call.proof {
            Proof::Nobody => None,
            Proof::Device => {
                let device = self.device.as_ref().ok_or_else(no_device)?;
                Some((device.key.as_ref(), Signer::Device(device.id.clone())))
            }
            Proof::Account { handle, key } => Some((key, Signer::Account(handle.clone()))),
        };
        let authorization = match proof {
            None => None,
            Some((key, signer)) => {
                let auth = RequestAuth::sign(
                    key,
                    signer,
                    call.verb.as_str(),
                    &call.path,
                    unix_now(),
                    signed_bytes,
                )
                .map_err(|error| HubError::not_sent(error.to_string()))?;
                let mut value = HeaderValue::from_str(&auth.to_header_value())
                    .map_err(|_| HubError::not_sent("the proof cannot be put in a header"))?;
                // Kept out of the HTTP library's own debug output.
                value.set_sensitive(true);
                Some(value)
            }
        };

        let mut request = self
            .http
            .request(call.verb.method(), url)
            .timeout(self.timeouts.request);
        if let Some(value) = authorization {
            request = request.header(AUTHORIZATION, value);
        }
        if let Some(bytes) = body {
            request = request.header(CONTENT_TYPE, "application/json").body(bytes);
        }

        let response = request.send().await.map_err(|error| {
            if error.is_builder() {
                // The HTTP library refused the request before sending it.
                HubError::not_sent("the request could not be put together")
            } else {
                origin.unreachable(transport_reason(error))
            }
        })?;
        let date = response
            .headers()
            .get(DATE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_http_date);
        Ok(Head {
            origin,
            status: response.status().as_u16(),
            date,
            blob: false,
            response,
        })
    }
}

fn no_device() -> HubError {
    HubError::not_sent("this client has no device to sign the request with")
}

/// The four methods section 8 uses.
#[derive(Clone, Copy)]
enum Verb {
    Get,
    Post,
    Put,
}

impl Verb {
    /// The method as it is signed and sent.
    const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }

    fn method(self) -> reqwest::Method {
        match self {
            Self::Get => reqwest::Method::GET,
            Self::Post => reqwest::Method::POST,
            Self::Put => reqwest::Method::PUT,
        }
    }
}

/// Who proves a request (section 6, Authenticating requests).
#[derive(Clone, Copy)]
enum Proof<'a> {
    /// Nobody: signup and invite lookup.
    Nobody,
    /// The client's device, with its signing key.
    Device,
    /// The account key, borrowed for this one request.
    Account {
        handle: &'a Handle,
        key: &'a SigningKey,
    },
}

/// One request, before it is signed.
struct Call<'a> {
    verb: Verb,
    /// The path with its query, exactly as it is signed and sent.
    path: String,
    proof: Proof<'a>,
    /// The exact bytes of the body, when there is one.
    body: Option<Vec<u8>>,
}

impl<'a> Call<'a> {
    /// A request signed by the client's device, without a body.
    fn new(verb: Verb, path: impl Into<String>) -> Self {
        Self {
            verb,
            path: path.into(),
            proof: Proof::Device,
            body: None,
        }
    }

    /// Sent without a proof.
    fn unsigned(mut self) -> Self {
        self.proof = Proof::Nobody;
        self
    }

    /// Signed with the account key, which is borrowed until the request is made.
    fn signed_by_account(mut self, handle: &'a Handle, key: &'a SigningKey) -> Self {
        self.proof = Proof::Account { handle, key };
        self
    }

    /// With `value` as its JSON body.
    fn json<T: Serialize>(mut self, value: &T) -> HubResult<Self> {
        let bytes = serde_json::to_vec(value)
            .map_err(|_| HubError::not_sent("the request body could not be written as JSON"))?;
        self.body = Some(bytes);
        Ok(self)
    }

    /// With JSON the caller already serialised as its body, byte for byte.
    fn raw_json(mut self, bytes: &[u8]) -> Self {
        self.body = Some(bytes.to_vec());
        self
    }

    /// What an error about this request may name.
    fn origin(&self) -> Origin {
        let path = self.path.split('?').next().unwrap_or_default();
        Origin {
            method: self.verb.as_str(),
            path: path.to_owned(),
        }
    }
}

/// The method and the path of a request, without its query: what an error
/// may name.
#[derive(Clone)]
struct Origin {
    method: &'static str,
    path: String,
}

impl Origin {
    fn unreachable(&self, reason: impl Into<String>) -> HubError {
        HubError::Unreachable {
            method: self.method,
            path: self.path.clone(),
            reason: reason.into(),
        }
    }

    fn unexpected(&self, status: u16, reason: impl Into<String>) -> HubError {
        HubError::Unexpected {
            method: self.method,
            path: self.path.clone(),
            status,
            reason: reason.into(),
        }
    }
}

/// An answer whose body has not been read yet.
struct Head {
    origin: Origin,
    status: u16,
    /// The time in the `Date` header, in Unix seconds.
    date: Option<i64>,
    blob: bool,
    response: reqwest::Response,
}

impl Head {
    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body of a `2xx` answer, or the error the answer stands for.
    async fn success(self) -> HubResult<Vec<u8>> {
        if !self.is_success() {
            return Err(self.failure().await);
        }
        let limit = if self.blob {
            max_blob_bytes()
        } else {
            MAX_JSON_ANSWER_BYTES
        };
        match read_body(self.response, limit).await {
            Ok(body) => Ok(body),
            Err(ReadError::TooLarge) => Err(self
                .origin
                .unexpected(self.status, "it is larger than this client reads")),
            Err(ReadError::Transport(error)) => {
                Err(self.origin.unreachable(transport_reason(error)))
            }
        }
    }

    /// The error an answer that is not `2xx` stands for.
    async fn failure(self) -> HubError {
        let status = self.status;
        let body = read_body(self.response, MAX_ERROR_ANSWER_BYTES).await;

        // The hub's own form, whatever the status.
        if let Ok(bytes) = &body
            && let Ok(answer) = serde_json::from_slice::<ErrorBody>(bytes)
            && is_code_word(&answer.error)
        {
            return HubError::Api {
                method: self.origin.method,
                path: self.origin.path,
                status,
                code: answer.error,
                message: printable(&answer.message, MAX_MESSAGE_CHARS),
            };
        }
        match (status, body) {
            // Not from the hub: the load balancer in front of it limits each
            // client address, and answers for itself. Taken as the hub's own
            // limit, so the request is tried again later (section 9, Rules).
            (429, _) => HubError::Api {
                method: self.origin.method,
                path: self.origin.path,
                status,
                code: codes::RATE_LIMITED.to_owned(),
                message:
                    "the load balancer in front of the hub limited the requests from this address"
                        .to_owned(),
            },
            // Not from the hub: the proxy in front of it could not reach it.
            (502..=504, _) => self
                .origin
                .unreachable(format!("a gateway answered HTTP {status} in its place")),
            (_, Err(ReadError::Transport(error))) => {
                self.origin.unreachable(transport_reason(error))
            }
            (300..=399, _) => self
                .origin
                .unexpected(status, "it is a redirect, and redirects are not followed"),
            _ => self
                .origin
                .unexpected(status, "it is an error that is not in the hub's form"),
        }
    }
}

/// Why the body of an answer could not be read.
enum ReadError {
    /// It is larger than the limit.
    TooLarge,
    /// The connection failed or the time ran out.
    Transport(reqwest::Error),
}

/// Reads a body of at most `limit` bytes, and stops reading a longer one.
async fn read_body(mut response: reqwest::Response, limit: u64) -> Result<Vec<u8>, ReadError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit)
    {
        return Err(ReadError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(ReadError::Transport)? {
        if body.len() as u64 + chunk.len() as u64 > limit {
            return Err(ReadError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Says why no answer arrived, without the URL: its query is not for errors.
fn transport_reason(error: reqwest::Error) -> String {
    if error.is_timeout() {
        return "it did not answer in time".to_owned();
    }
    let opening = error.is_connect();
    let error = error.without_url();
    // The innermost cause says the most: "connection refused", a failed name
    // lookup, a certificate that does not verify.
    let mut cause: &dyn std::error::Error = &error;
    while let Some(deeper) = cause.source() {
        cause = deeper;
    }
    let cause = printable(&cause.to_string(), MAX_CAUSE_CHARS);
    if opening {
        format!("the connection could not be opened ({cause})")
    } else {
        format!("the connection failed ({cause})")
    }
}

/// Text from outside, made fit for one line of a log or a terminal: bounded,
/// and without control characters or line separators.
pub(crate) fn printable(text: &str, max_chars: usize) -> String {
    text.chars()
        .take(max_chars)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// True for text shaped like an error code of section 8: a short word of
/// `a-z`, `0-9` and `_`.
fn is_code_word(code: &str) -> bool {
    (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// True for a cursor that can stand in a query as it is: a short token of
/// letters, digits, `-`, `.`, `_` and `~`. The hub's cursor is its change
/// counter (section 8), a decimal number.
fn is_cursor(text: &str) -> bool {
    (1..=128).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// The current time in Unix seconds, which is what `ts` holds (section 6).
pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn unix_seconds(time: SystemTime) -> f64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64())
}

/// Reads an HTTP `Date` header in the one form HTTP uses now,
/// `Sun, 06 Nov 1994 08:49:37 GMT`, and returns Unix seconds.
fn parse_http_date(text: &str) -> Option<i64> {
    // Sun, 06 Nov 1994 08:49:37 GMT
    // 0    5  8   12   17       26
    let bytes = text.as_bytes();
    if bytes.len() != 29 || !text.is_ascii() {
        return None;
    }
    let fixed = &text[3..5] == ", "
        && bytes[7] == b' '
        && bytes[11] == b' '
        && bytes[16] == b' '
        && &text[25..] == " GMT";
    if !fixed {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS.iter().position(|name| *name == &text[8..11])? + 1;
    // The date and the time of day are checked by the time type of section 6.
    let written = format!(
        "{}-{month:02}-{}T{}Z",
        &text[12..16],
        &text[5..7],
        &text[17..25]
    );
    Timestamp::parse(&written).ok().map(Timestamp::unix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_http_date_is_read_in_its_current_form_only() {
        // The example of RFC 9110.
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_http_date("Mon, 23 Nov 2026 10:15:00 GMT"),
            Some(1_795_428_900)
        );
        assert_eq!(
            parse_http_date("Thu, 29 Feb 2024 23:59:59 GMT"),
            Some(1_709_251_199)
        );
        for unread in [
            "",
            "Sun, 06 Nov 1994 08:49:37",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 06 Nov 1994 08:49:37 gmt",
            "Sun, 6 Nov 1994 08:49:37 GMT",
            "Sun, 06 nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 8:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:60 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 31 Nov 1994 08:49:37 GMT",
            "Sun, 29 Feb 2026 08:49:37 GMT",
            "Sun, 06 Nov 1969 08:49:37 GMT",
            "Sun  06 Nov 1994 08:49:37 GMT",
            "Sun, 06-Nov-1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "1994-11-06T08:49:37Z",
            "Sun, 06 Nov 1994 08:49:37 GMT ",
            "Sun, 06 Nov 1994 08\u{2236}49:37 GMT",
        ] {
            assert_eq!(parse_http_date(unread), None, "{unread:?}");
        }
    }

    #[test]
    fn text_from_the_hub_is_cut_to_one_printable_line() {
        assert_eq!(printable("plain text", 300), "plain text");
        assert_eq!(
            printable("a\nb\rc\td\u{1b}[31m\u{2028}e\u{2029}f\u{7f}\u{85}g", 300),
            "a b c d [31m e f  g"
        );
        assert_eq!(printable("0123456789", 4), "0123");
        // Characters are counted, not bytes.
        assert_eq!(printable("\u{e9}\u{e9}\u{e9}", 2), "\u{e9}\u{e9}");
        assert_eq!(printable("", 10), "");
    }

    #[test]
    fn an_error_code_is_a_short_lower_case_word() {
        for code in [
            codes::BAD_REQUEST,
            codes::UNAUTHORIZED,
            codes::NOT_CONTACTS,
            codes::FORBIDDEN,
            codes::NOT_FOUND,
            codes::HANDLE_TAKEN,
            codes::VERSION_CONFLICT,
            codes::ID_CONFLICT,
            codes::STALE_DEVICES,
            codes::ALREADY_CLAIMED,
            codes::CLOSED,
            codes::INVITE_USED,
            codes::TOO_LARGE,
            codes::RATE_LIMITED,
            codes::INTERNAL,
            "a_code_of_a_newer_hub_2",
        ] {
            assert!(is_code_word(code), "{code}");
        }
        let long = "a".repeat(65);
        for not_a_code in [
            "",
            "Stale_Devices",
            "stale devices",
            "stale-devices",
            "stale_devices\n",
            "\u{e9}",
            long.as_str(),
        ] {
            assert!(!is_code_word(not_a_code), "{not_a_code:?}");
        }
    }

    #[test]
    fn the_codes_are_the_seventeen_of_section_8() {
        // The table of section 8, in its order.
        let table = [
            ("bad_request", codes::BAD_REQUEST),
            ("unauthorized", codes::UNAUTHORIZED),
            ("not_contacts", codes::NOT_CONTACTS),
            ("forbidden", codes::FORBIDDEN),
            ("not_found", codes::NOT_FOUND),
            ("handle_taken", codes::HANDLE_TAKEN),
            ("version_conflict", codes::VERSION_CONFLICT),
            ("id_conflict", codes::ID_CONFLICT),
            ("stale_devices", codes::STALE_DEVICES),
            ("already_claimed", codes::ALREADY_CLAIMED),
            ("closed", codes::CLOSED),
            ("invite_used", codes::INVITE_USED),
            ("not_uploaded", codes::NOT_UPLOADED),
            ("too_large", codes::TOO_LARGE),
            ("rate_limited", codes::RATE_LIMITED),
            ("quota_exceeded", codes::QUOTA_EXCEEDED),
            ("internal", codes::INTERNAL),
        ];
        for (written, constant) in table {
            assert_eq!(written, constant);
        }
    }

    #[test]
    fn an_error_names_the_path_without_its_query() {
        let call = Call::new(Verb::Get, "/v1/messages?box=inbox&after=42");
        let origin = call.origin();
        assert_eq!(origin.method, "GET");
        assert_eq!(origin.path, "/v1/messages");
        assert_eq!(
            origin.unreachable("it did not answer in time").to_string(),
            "GET /v1/messages: the hub could not be reached: it did not answer in time"
        );
        assert_eq!(
            Call::new(Verb::Put, "/v1/contacts/bob").origin().path,
            "/v1/contacts/bob"
        );
    }

    #[test]
    fn a_client_and_its_calls_can_be_handed_to_other_tasks() {
        // The daemon shares one client between tasks and spawns its calls.
        fn shared<T: Send + Sync + Clone + 'static>() {}
        fn spawnable<T: Send>(_call: &T) {}
        shared::<HubClient>();
        shared::<HubUrl>();
        shared::<HubError>();

        let hub = HubUrl::parse("http://localhost:8787").unwrap();
        let client = HubClient::new(hub)
            .unwrap()
            .with_device(DeviceId::generate(), SigningKey::generate());
        let account_key = SigningKey::generate();
        let handle = Handle::parse("alice").unwrap();
        let id = MessageId::generate(0);
        // Nothing is sent: a call does nothing until it is awaited.
        spawnable(&client.sessions());
        spawnable(&client.submit_message(b"{}"));
        spawnable(&client.list_messages(Mailbox::Inbox, Some("42")));
        spawnable(&client.claim(&id, None));
        spawnable(&client.ack(&id, AckRequest::Delivered));
        spawnable(&client.get_blob(&BlobId::generate()));
        spawnable(&client.put_blob(&BlobId::generate(), b"encrypted"));
        spawnable(&client.device_list_as_account(&handle, &account_key));
        spawnable(&client.clock_skew());
    }

    #[test]
    fn the_helpers_of_an_error_tell_the_classes_apart() {
        let unreachable = HubError::Unreachable {
            method: "GET",
            path: "/v1/sessions".to_owned(),
            reason: "it did not answer in time".to_owned(),
        };
        let api = HubError::Api {
            method: "POST",
            path: "/v1/messages".to_owned(),
            status: 409,
            code: "stale_devices".to_owned(),
            message: "the keys do not cover the recipient's current devices".to_owned(),
        };
        let unexpected = HubError::Unexpected {
            method: "GET",
            path: "/v1/sessions".to_owned(),
            status: 200,
            reason: "the body is not the expected JSON".to_owned(),
        };
        let not_sent = no_device();

        assert!(unreachable.is_unreachable());
        assert!(
            !api.is_unreachable() && !unexpected.is_unreachable() && !not_sent.is_unreachable()
        );

        assert!(api.is_code(codes::STALE_DEVICES));
        assert!(!api.is_code(codes::ALREADY_CLAIMED));
        assert_eq!(api.code(), Some("stale_devices"));
        assert_eq!(api.status(), Some(409));
        for other in [&unreachable, &unexpected, &not_sent] {
            assert_eq!(other.code(), None);
            assert!(!other.is_code(codes::STALE_DEVICES));
        }
        assert_eq!(unexpected.status(), Some(200));
        assert_eq!(unreachable.status(), None);
        assert_eq!(not_sent.status(), None);

        assert_eq!(
            api.to_string(),
            "POST /v1/messages: 409 stale_devices: the keys do not cover the recipient's current devices"
        );
        assert_eq!(
            unexpected.to_string(),
            "GET /v1/sessions: the answer (HTTP 200) is not what section 8 describes: the body is not the expected JSON"
        );
        assert_eq!(
            not_sent.to_string(),
            "nothing was sent to the hub: this client has no device to sign the request with"
        );
    }

    #[tokio::test]
    async fn to_storage_sends_exact_headers_only_and_get_blob_retries_expired_url() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hub_url = HubUrl::parse(&format!("http://localhost:{port}")).unwrap();
        let blob_id = BlobId::generate();
        let blob_id_srv = blob_id.clone();
        let put_headers = Arc::new(Mutex::new(Vec::<String>::new()));
        let put_headers_srv = put_headers.clone();

        let server = tokio::spawn(async move {
            let mut meta_calls = 0usize;
            let mut blob_get_calls = 0usize;
            for _ in 0..7 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let resp = if method == "POST" && path == "/v1/blobs" {
                    let body = serde_json::json!({
                        "id": blob_id_srv,
                        "upload": {
                            "url": format!("http://localhost:{port}/storage/put"),
                            "headers": { "x-custom-upload": "only-this" },
                            "expires_at": "2027-01-01T00:00:00Z"
                        }
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .into_bytes()
                } else if method == "PUT" && path == "/storage/put" {
                    let head = req.split("\r\n\r\n").next().unwrap_or("").to_owned();
                    put_headers_srv.lock().unwrap().push(head);
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                } else if method == "POST" && path.ends_with("/done") {
                    let id = path
                        .trim_start_matches("/v1/blobs/")
                        .trim_end_matches("/done");
                    let body = serde_json::json!({
                        "id": id,
                        "size": 41,
                        "sha256": Sha256Hex::of(&[7u8; 41]),
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .into_bytes()
                } else if method == "GET"
                    && path.starts_with("/v1/blobs/")
                    && !path.contains("/storage/")
                {
                    meta_calls += 1;
                    let body = serde_json::json!({
                        "url": format!("http://localhost:{port}/storage/get/{meta_calls}"),
                        "expires_at": "2027-01-01T00:00:00Z"
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .into_bytes()
                } else if method == "GET" && path.starts_with("/storage/get/") {
                    blob_get_calls += 1;
                    if blob_get_calls == 1 {
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 7\r\nConnection: close\r\n\r\nexpired"
                            .to_vec()
                    } else {
                        let mut out =
                            b"HTTP/1.1 200 OK\r\nContent-Length: 41\r\nConnection: close\r\n\r\n"
                                .to_vec();
                        out.extend_from_slice(&[7u8; 41]);
                        out
                    }
                } else {
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec()
                };
                let _ = stream.write_all(&resp).await;
            }
        });

        let client = HubClient::new(hub_url)
            .unwrap()
            .with_device(DeviceId::generate(), SigningKey::generate());
        let stored = client.put_blob(&blob_id, &[7u8; 41]).await.unwrap();
        assert_eq!(stored.size, 41);

        let captured = put_headers.lock().unwrap()[0].to_ascii_lowercase();
        assert!(
            captured.contains("x-custom-upload: only-this"),
            "{captured}"
        );
        assert!(
            !captured.contains("content-type:"),
            "unexpected content-type injected into storage upload: {captured}"
        );

        let got = client.get_blob(&blob_id).await.unwrap();
        assert_eq!(got, vec![7u8; 41]);
        server.abort();
    }
}
