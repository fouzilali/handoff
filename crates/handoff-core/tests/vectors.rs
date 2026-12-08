//! Checks `test-vectors.json`: fixed inputs and outputs for every signed and
//! encrypted object (section 12, stage 1).
//!
//! The vectors freeze the wire format. A vector that has to change means the
//! wire format changed, which needs a specification change first. Never
//! regenerate one to make a failing test pass.
//!
//! `generate_missing_vectors` only ever adds members that are absent from the
//! file. It cannot overwrite an existing vector.

use std::collections::BTreeMap;

use handoff_core::auth::{RequestAuth, Signer};
use handoff_core::crypto::{self, MessageKey};
use handoff_core::devicelist::{Chain, Device, DeviceList, SignedDeviceList};
use handoff_core::encoding::{
    B64, Sha256Hex, b64_decode, b64_encode, hex_decode_array, hex_encode,
};
use handoff_core::envelope::{BlobRef, Envelope, KeyEntry, SignedEnvelope};
use handoff_core::header::{self, Attachment, Header};
use handoff_core::ids::{Address, BlobId, DeviceId, Handle, MessageId};
use handoff_core::invite::{AcceptToken, InviteLink, InviteProof, InviteSecret, ProofRole};
use handoff_core::keys::{AccountKey, SignContext, Signature, SigningKey, VerifyingKey};
use handoff_core::pin::{Pin, Removal, SignedPin, SignedRemoval};
use handoff_core::prekeys::{OneTimePreKey, PreKeyUpload, SignedPreKey, SignedPreKeyUpload};
use handoff_core::sodium;
use handoff_core::time::Timestamp;
use serde_json::{Map, Value, json};

const VECTORS: &str = include_str!("../test-vectors.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("test-vectors.json is valid JSON")
}

/// The member `name`, which must exist.
fn member<'a>(value: &'a Value, name: &str) -> &'a Value {
    value
        .get(name)
        .unwrap_or_else(|| panic!("test-vectors.json has no member {name:?}"))
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    member(value, name)
        .as_str()
        .unwrap_or_else(|| panic!("{name:?} is not a string"))
}

fn seed(value: &Value, name: &str) -> [u8; 32] {
    hex_decode_array("seed", text(value, name)).unwrap()
}

fn b64(value: &Value, name: &str) -> Vec<u8> {
    b64_decode("vector", text(value, name)).unwrap()
}

fn signature(value: &Value, name: &str) -> Signature {
    Signature::from_b64(text(value, name)).unwrap()
}

fn range(from: u8) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = from + i as u8;
    }
    out
}

/// The patterned plaintext of the multi-chunk attachment vector.
fn patterned(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

#[test]
fn account_key_text_form() {
    let v = vectors();
    let v = member(&v, "account_key");
    let account = AccountKey::from_seed(seed(v, "seed"));
    assert_eq!(account.to_display_string().as_str(), text(v, "text"));
    assert_eq!(account.verifying_key().to_b64(), text(v, "account_pk"));
    let parsed = AccountKey::parse(text(v, "text")).unwrap();
    assert_eq!(parsed.verifying_key().to_b64(), text(v, "account_pk"));
}

#[test]
fn device_list_signature() {
    let v = vectors();
    let v = member(&v, "device_list");
    let account = SigningKey::from_seed(&seed(v, "account_seed"));
    let signed = SignedDeviceList {
        list: text(v, "bytes").as_bytes().to_vec(),
        sig: signature(v, "sig"),
    };
    let handle = Handle::parse(text(v, "handle")).unwrap();
    let account_pk = account.verifying_key();
    let list = signed.verify(&handle, &account_pk).unwrap();
    assert_eq!(list.version, member(v, "version").as_u64().unwrap());
    // Signing the same list again gives the same bytes and the same signature.
    assert_eq!(list.sign(&account).unwrap(), signed);

    // Section 4: the list names in `prev` the SHA-256 of the exact bytes of
    // the list with the version before, and version 1 names none. The vector
    // holds the three lists of one account: `first_bytes` is version 1,
    // `prev_bytes` version 2 and `bytes` version 3.
    let first = SignedDeviceList {
        list: text(v, "first_bytes").as_bytes().to_vec(),
        sig: signature(v, "first_sig"),
    };
    let prev = SignedDeviceList {
        list: text(v, "prev_bytes").as_bytes().to_vec(),
        sig: signature(v, "prev_sig"),
    };
    let first_list = first.verify(&handle, &account_pk).unwrap();
    let prev_list = prev.verify(&handle, &account_pk).unwrap();
    assert_eq!((first_list.version, first_list.prev), (1, None));
    assert!(text(v, "first_bytes").contains("\"version\":1,\"prev\":null,"));
    assert_eq!(prev_list.version, 2);
    assert_eq!(
        prev_list.prev,
        Some(Sha256Hex(sodium::sha256(text(v, "first_bytes").as_bytes())))
    );
    assert_eq!(
        list.prev,
        Some(Sha256Hex(sodium::sha256(text(v, "prev_bytes").as_bytes())))
    );
    assert_eq!(text(v, "prev_sha256"), hex_encode(&prev.hash().0));
    assert!(text(v, "bytes").contains(&format!(
        "\"version\":3,\"prev\":\"{}\",",
        text(v, "prev_sha256")
    )));
    assert_eq!(first_list.sign(&account).unwrap(), first);
    assert_eq!(prev_list.sign(&account).unwrap(), prev);

    // The hub's rule and the client's rule both take the three in order.
    assert!(first_list.check_first().is_ok());
    assert!(prev_list.check_follows(1, &first).is_ok());
    assert!(list.check_follows(2, &prev).is_ok());
    assert!(list.check_follows(1, &first).is_err());
    let mut chain = Chain::from_held(&handle, &account_pk, 1, &first);
    assert_eq!(chain.step(&prev).unwrap(), prev_list);
    assert_eq!(chain.step(&signed).unwrap(), list);
    assert!(
        signed
            .verify_against_held(&handle, &account_pk, 2, &prev)
            .is_ok()
    );
    assert!(
        signed
            .verify_against_held(&handle, &account_pk, 1, &first)
            .is_err()
    );
}

#[test]
fn message_file_format() {
    let v = vectors();
    let v = member(&v, "message");
    let markdown = text(v, "markdown");
    let (parsed, body) = header::parse_message(markdown.as_bytes()).unwrap();
    assert_eq!(body, text(v, "body"));
    assert_eq!(parsed.subject, text(v, "subject"));
    assert_eq!(parsed.id.as_str(), text(v, "id"));
    assert_eq!(parsed.attachments.len(), 1);
    assert_eq!(header::write_message(&parsed, &body).unwrap(), markdown);
}

/// Sections 5 and 7: a message file whose header names a target and a
/// return address, and its encryption. The three fields are in the body the
/// hub cannot read.
#[test]
fn targeted_message_file_format_and_encryption() {
    let all = vectors();
    let v = member(&all, "targeted_message");
    let markdown = text(v, "markdown");
    let (parsed, body) = header::parse_message(markdown.as_bytes()).unwrap();
    assert_eq!(body, text(v, "body"));
    assert_eq!(parsed.id.as_str(), text(v, "id"));
    assert_eq!(
        parsed.to_device.as_ref().map(DeviceId::as_str),
        Some(text(v, "to_device"))
    );
    assert_eq!(parsed.to_session.as_deref(), Some(text(v, "to_session")));
    assert_eq!(
        parsed.from_session.as_deref(),
        Some(text(v, "from_session"))
    );
    assert!(parsed.unknown.is_empty());
    // The writer gives the same bytes back: the labels in quotes, after
    // `status` and before the closing line.
    assert_eq!(header::write_message(&parsed, &body).unwrap(), markdown);
    assert!(markdown.contains(
        "status: done\nto_device: dev_7k2m9q4x1c8p\nto_session: \"macbook/api\"\n\
         from_session: \"build server/my project\"\n---\n"
    ));

    // The file is the plaintext of the body (section 6).
    let key_bytes = seed(v, "key");
    let key = MessageKey::from_bytes(key_bytes);
    let id = MessageId::parse(text(v, "id")).unwrap();
    let encrypted = b64(v, "encrypted");
    assert_eq!(
        crypto::decrypt_body(&key, &id, &encrypted).unwrap(),
        markdown.as_bytes()
    );
    let nonce: [u8; 24] = hex_decode_array("nonce", text(v, "nonce")).unwrap();
    let mut rebuilt = nonce.to_vec();
    rebuilt.extend_from_slice(&sodium::aead_encrypt(
        markdown.as_bytes(),
        id.as_str().as_bytes(),
        &nonce,
        &sodium::kdf_derive_from_key(0, b"hndfbody", &key_bytes),
    ));
    assert_eq!(rebuilt, encrypted);

    // The envelope of such a message names none of the three (section 5:
    // "They are in the header only, which the hub cannot read").
    let envelope = Envelope::for_message(
        &parsed,
        DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
        &encrypted,
        Vec::new(),
        BTreeMap::new(),
    )
    .unwrap();
    let signed = envelope.sign(&SigningKey::from_seed(&range(0x20))).unwrap();
    let bytes = String::from_utf8(signed.envelope).unwrap();
    for hidden in [
        "to_device",
        "to_session",
        "from_session",
        "macbook/api",
        "my project",
    ] {
        assert!(!bytes.contains(hidden), "{bytes}");
    }
}

/// Sections 5 and 7: a message file whose header says that a person
/// approved it where it was sent, and its encryption. Like the target, the
/// field is in the body the hub cannot read.
#[test]
fn approved_message_file_format_and_encryption() {
    let all = vectors();
    let v = member(&all, "approved_message");
    let markdown = text(v, "markdown");
    let (parsed, body) = header::parse_message(markdown.as_bytes()).unwrap();
    assert_eq!(body, text(v, "body"));
    assert_eq!(parsed.id.as_str(), text(v, "id"));
    assert_eq!(parsed.approved, Some(header::Approved::Sender));
    assert_eq!(parsed.approved.unwrap().as_str(), text(v, "approved"));
    // Section 5: only with `to_device`, and in a message to the sender's
    // own account.
    assert_eq!(
        parsed.to_device.as_ref().map(DeviceId::as_str),
        Some(text(v, "to_device"))
    );
    assert_eq!(parsed.from, parsed.to);
    assert!(parsed.unknown.is_empty());
    // The writer gives the same bytes back: the field after the return
    // address, as a plain value, before the closing line.
    assert_eq!(header::write_message(&parsed, &body).unwrap(), markdown);
    assert!(markdown.contains(
        "to_device: dev_7k2m9q4x1c8p\nfrom_session: \"macbook/my project\"\n\
         approved: sender\n---\n"
    ));

    // The file is the plaintext of the body (section 6).
    let key_bytes = seed(v, "key");
    let key = MessageKey::from_bytes(key_bytes);
    let id = MessageId::parse(text(v, "id")).unwrap();
    let encrypted = b64(v, "encrypted");
    assert_eq!(
        crypto::decrypt_body(&key, &id, &encrypted).unwrap(),
        markdown.as_bytes()
    );
    let nonce: [u8; 24] = hex_decode_array("nonce", text(v, "nonce")).unwrap();
    let mut rebuilt = nonce.to_vec();
    rebuilt.extend_from_slice(&sodium::aead_encrypt(
        markdown.as_bytes(),
        id.as_str().as_bytes(),
        &nonce,
        &sodium::kdf_derive_from_key(0, b"hndfbody", &key_bytes),
    ));
    assert_eq!(rebuilt, encrypted);

    // The envelope of such a message does not name the field: nothing the
    // hub can read says that the message was approved.
    let envelope = Envelope::for_message(
        &parsed,
        DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
        &encrypted,
        Vec::new(),
        BTreeMap::new(),
    )
    .unwrap();
    let signed = envelope.sign(&SigningKey::from_seed(&range(0x20))).unwrap();
    let bytes = String::from_utf8(signed.envelope).unwrap();
    for hidden in ["approved", "sender", "to_device", "my project"] {
        assert!(!bytes.contains(hidden), "{bytes}");
    }
}

#[test]
fn sub_keys() {
    let v = vectors();
    let v = member(&v, "sub_keys");
    let key = seed(v, "key");
    assert_eq!(
        hex_encode(&sodium::kdf_derive_from_key(0, b"hndfbody", &key)),
        text(v, "body_key")
    );
    assert_eq!(
        hex_encode(&sodium::kdf_derive_from_key(1, b"hndffile", &key)),
        text(v, "file_key_1")
    );
    assert_eq!(
        hex_encode(&sodium::kdf_derive_from_key(2, b"hndffile", &key)),
        text(v, "file_key_2")
    );
}

#[test]
fn encrypted_body() {
    let all = vectors();
    let v = member(&all, "body");
    let key_bytes = seed(v, "key");
    let key = MessageKey::from_bytes(key_bytes);
    let id = MessageId::parse(text(v, "id")).unwrap();
    let markdown = text(member(&all, "message"), "markdown");
    let encrypted = b64(v, "encrypted");

    assert_eq!(
        crypto::decrypt_body(&key, &id, &encrypted).unwrap(),
        markdown.as_bytes()
    );

    // The same bytes rebuilt from the primitives of section 6 with the vector's nonce.
    let nonce: [u8; 24] =
        handoff_core::encoding::hex_decode_array("nonce", text(v, "nonce")).unwrap();
    let body_key = sodium::kdf_derive_from_key(0, b"hndfbody", &key_bytes);
    let mut rebuilt = nonce.to_vec();
    rebuilt.extend_from_slice(&sodium::aead_encrypt(
        markdown.as_bytes(),
        id.as_str().as_bytes(),
        &nonce,
        &body_key,
    ));
    assert_eq!(rebuilt, encrypted);
}

#[test]
fn encrypted_attachments() {
    let v = vectors();
    let v = member(&v, "attachments");
    let key = MessageKey::from_bytes(seed(v, "key"));

    let small = member(v, "small");
    let plaintext = text(small, "plaintext").as_bytes();
    let encrypted = b64(small, "encrypted");
    let index = member(small, "index").as_u64().unwrap() as usize;
    assert_eq!(
        crypto::decrypt_file(&key, index, &encrypted).unwrap(),
        plaintext
    );
    assert_eq!(
        encrypted.len() as u64,
        crypto::encrypted_file_size(plaintext.len() as u64)
    );
    assert_eq!(
        hex_encode(&sodium::sha256(plaintext)),
        text(small, "plaintext_sha256")
    );

    let large = member(v, "two_chunks");
    let plaintext = patterned(member(large, "plaintext_length").as_u64().unwrap() as usize);
    let encrypted = b64(large, "encrypted");
    let index = member(large, "index").as_u64().unwrap() as usize;
    assert!(plaintext.len() > crypto::CHUNK_BYTES);
    assert_eq!(
        crypto::decrypt_file(&key, index, &encrypted).unwrap(),
        plaintext
    );
    assert_eq!(
        encrypted.len() as u64,
        crypto::encrypted_file_size(plaintext.len() as u64)
    );
    assert_eq!(
        hex_encode(&sodium::sha256(&plaintext)),
        text(large, "plaintext_sha256")
    );
}

#[test]
fn envelope_signature() {
    let all = vectors();
    let v = member(&all, "envelope");
    let device_key = SigningKey::from_seed(&seed(v, "device_seed"));
    let signed = SignedEnvelope {
        envelope: text(v, "bytes").as_bytes().to_vec(),
        sig: signature(v, "sig"),
    };

    // Verify against the device list vector, as a recipient would.
    let list_vector = member(&all, "device_list");
    let list = SignedDeviceList {
        list: text(list_vector, "bytes").as_bytes().to_vec(),
        sig: signature(list_vector, "sig"),
    }
    .verify(
        &Handle::parse(text(list_vector, "handle")).unwrap(),
        &SigningKey::from_seed(&seed(list_vector, "account_seed")).verifying_key(),
    )
    .unwrap();
    let sender = Address::parse("finley@hub.example").unwrap();
    let envelope = signed.verify(&sender, &list).unwrap();
    assert_eq!(envelope.sign(&device_key).unwrap(), signed);

    // The envelope names the encrypted body and attachment of the other vectors.
    let encrypted_body = b64(member(&all, "body"), "encrypted");
    assert!(envelope.body_sha256.matches(&encrypted_body));
    let encrypted_file = b64(member(member(&all, "attachments"), "small"), "encrypted");
    assert!(envelope.blobs[0].sha256.matches(&encrypted_file));
    assert_eq!(envelope.blobs[0].size, encrypted_file.len() as u64);

    // And it agrees with the header inside the encrypted body.
    let markdown = text(member(&all, "message"), "markdown");
    let (parsed, _) = header::parse_message(markdown.as_bytes()).unwrap();
    envelope.check_header(&parsed).unwrap();
}

#[test]
fn reply_envelope_signature() {
    let all = vectors();
    let v = member(&all, "reply_envelope");
    let device_key = SigningKey::from_seed(&seed(v, "device_seed"));
    let signed = SignedEnvelope {
        envelope: text(v, "bytes").as_bytes().to_vec(),
        sig: signature(v, "sig"),
    };
    let envelope = signed.verify_with_key(&device_key.verifying_key()).unwrap();
    assert_eq!(envelope.re.as_ref().unwrap().as_str(), text(v, "re"));
    assert_eq!(envelope.thread.as_str(), text(v, "re"));
    assert_eq!(envelope.status.unwrap().as_str(), text(v, "status"));
    assert_eq!(envelope.sign(&device_key).unwrap(), signed);

    // The reply's own Markdown file carries the same re and status.
    let (parsed, body) = header::parse_message(text(v, "markdown").as_bytes()).unwrap();
    envelope.check_header(&parsed).unwrap();
    assert_eq!(
        header::write_message(&parsed, &body).unwrap(),
        text(v, "markdown")
    );
}

#[test]
fn attachment_of_exactly_one_chunk() {
    let v = vectors();
    let v = member(&v, "attachment_exact_chunk");
    let key = MessageKey::from_bytes(seed(v, "key"));
    let plaintext = patterned(member(v, "plaintext_length").as_u64().unwrap() as usize);
    assert_eq!(plaintext.len(), crypto::CHUNK_BYTES);
    let encrypted = b64(v, "encrypted");
    let index = member(v, "index").as_u64().unwrap() as usize;
    assert_eq!(
        crypto::decrypt_file(&key, index, &encrypted).unwrap(),
        plaintext
    );
    // A full chunk, then an empty last chunk that carries FINAL.
    assert_eq!(
        encrypted.len(),
        crypto::FILE_HEADER_BYTES + crypto::ENCRYPTED_CHUNK_BYTES + 17
    );
    assert_eq!(
        encrypted.len() as u64,
        crypto::encrypted_file_size(plaintext.len() as u64)
    );
    assert_eq!(
        hex_encode(&sodium::sha256(&plaintext)),
        text(v, "plaintext_sha256")
    );
}

#[test]
fn pin_signature() {
    let all = vectors();
    let v = member(&all, "pin");
    let device_key = SigningKey::from_seed(&seed(v, "device_seed"));
    let signer = DeviceId::parse(text(v, "signer")).unwrap();
    let signed = SignedPin {
        pin: text(v, "bytes").as_bytes().to_vec(),
        sig: signature(v, "sig"),
        signer: signer.clone(),
    };
    let list_vector = member(&all, "device_list");
    let list = SignedDeviceList {
        list: text(list_vector, "bytes").as_bytes().to_vec(),
        sig: signature(list_vector, "sig"),
    }
    .verify(
        &Handle::parse(text(list_vector, "handle")).unwrap(),
        &SigningKey::from_seed(&seed(list_vector, "account_seed")).verifying_key(),
    )
    .unwrap();
    let pin = signed.verify(&list).unwrap();
    assert_eq!(pin.contact.as_str(), text(v, "contact"));
    assert_eq!(pin.sign(&signer, &device_key).unwrap(), signed);
}

#[test]
fn removal_signature() {
    let all = vectors();
    let v = member(&all, "removal");
    assert_eq!(text(v, "context"), SignContext::Unpin.as_str());
    let device_key = SigningKey::from_seed(&seed(v, "device_seed"));
    let signer = DeviceId::parse(text(v, "signer")).unwrap();
    let signed = SignedRemoval {
        removal: text(v, "bytes").as_bytes().to_vec(),
        sig: signature(v, "sig"),
        signer: signer.clone(),
    };
    let list_vector = member(&all, "device_list");
    let list = SignedDeviceList {
        list: text(list_vector, "bytes").as_bytes().to_vec(),
        sig: signature(list_vector, "sig"),
    }
    .verify(
        &Handle::parse(text(list_vector, "handle")).unwrap(),
        &SigningKey::from_seed(&seed(list_vector, "account_seed")).verifying_key(),
    )
    .unwrap();
    let removal = signed.verify(&list).unwrap();
    assert_eq!(removal.contact.as_str(), text(v, "contact"));
    assert_eq!(removal.removed_at.to_string(), text(v, "removed_at"));
    // Signing the same record again gives the same bytes and signature.
    assert_eq!(removal.sign(&signer, &device_key).unwrap(), signed);
    // As it travels: `{ "removal", "sig", "signer" }`.
    assert_eq!(
        serde_json::to_string(&signed).unwrap(),
        text(v, "travels_as")
    );
    // The removal is made after the pin of the pin vector, which it replaces.
    let pin: Pin = serde_json::from_str(text(member(&all, "pin"), "bytes")).unwrap();
    assert!(pin.created_at <= removal.removed_at);
}

#[test]
fn prekey_upload_signature() {
    let v = vectors();
    let v = member(&v, "prekey_upload");
    let device_key = SigningKey::from_seed(&seed(v, "device_seed"));
    let signed = SignedPreKeyUpload {
        keys: text(v, "bytes").as_bytes().to_vec(),
        sig: signature(v, "sig"),
    };
    let upload = signed.verify(&device_key.verifying_key()).unwrap();
    assert_eq!(upload.sign(&device_key).unwrap(), signed);
}

#[test]
fn request_signatures() {
    let v = vectors();
    let v = member(&v, "requests");
    for name in ["device", "account", "stream"] {
        let v = member(v, name);
        let key = SigningKey::from_seed(&seed(v, "seed"));
        let body = text(v, "body").as_bytes();
        let ts = member(v, "ts").as_i64().unwrap();
        let auth = RequestAuth::parse_header_value(text(v, "header")).unwrap();
        assert_eq!(auth.ts, ts);
        auth.verify(
            &key.verifying_key(),
            text(v, "method"),
            text(v, "path"),
            &sodium::sha256(body),
        )
        .unwrap();

        // The signed bytes are exactly the five lines the vector spells out.
        key.verifying_key()
            .verify(
                SignContext::Request,
                text(v, "signed_bytes")
                    .strip_prefix("handoff-req-v1\n")
                    .expect("signed bytes start with the context line")
                    .as_bytes(),
                &auth.sig,
            )
            .unwrap();

        let again = RequestAuth::sign(
            &key,
            auth.signer.clone(),
            text(v, "method"),
            text(v, "path"),
            ts,
            body,
        )
        .unwrap();
        assert_eq!(again.to_header_value(), text(v, "header"), "{name}");
    }
}

#[test]
fn stream_auth_frame() {
    use handoff_core::api::ClientFrame;

    let all = vectors();
    let v = member(&all, "stream_auth_frame");
    let frame: ClientFrame = serde_json::from_str(text(v, "frame")).unwrap();
    let ClientFrame::Auth { device, ts, sig } = &frame else {
        panic!("the vector is not an auth frame");
    };
    // The frame carries the same proof as the request vector for GET /v1/stream.
    let request = member(member(&all, "requests"), "stream");
    let auth = RequestAuth::parse_header_value(text(request, "header")).unwrap();
    assert_eq!(Signer::Device(device.clone()), auth.signer);
    assert_eq!(ts, &auth.ts.to_string());
    assert_eq!(*sig, auth.sig);
    let key = SigningKey::from_seed(&seed(request, "seed")).verifying_key();
    auth.verify(&key, "GET", "/v1/stream", &sodium::sha256(b""))
        .unwrap();
    // Writing the frame again gives the same text.
    assert_eq!(serde_json::to_string(&frame).unwrap(), text(v, "frame"));
}

#[test]
fn invite_id_link_and_proofs() {
    let v = vectors();
    let v = member(&v, "invite");
    let secret = InviteSecret::from_b64(text(v, "secret")).unwrap();
    assert_eq!(secret.invite_id().as_str(), text(v, "invite_id"));

    // Section 4: the link is `handoff:invite/<invite_id>#<s>` and names no
    // hub.
    let link = InviteLink {
        secret: InviteSecret::from_b64(text(v, "secret")).unwrap(),
    };
    assert_eq!(link.format().as_str(), text(v, "link"));
    assert_eq!(
        text(v, "link"),
        format!(
            "handoff:invite/{}#{}",
            text(v, "invite_id"),
            text(v, "secret")
        )
    );
    let parsed = InviteLink::parse(text(v, "link")).unwrap();
    assert_eq!(parsed.secret.to_b64().as_str(), text(v, "secret"));

    for (role, prefix) in [
        (ProofRole::Inviter, "inviter"),
        (ProofRole::Acceptor, "acceptor"),
    ] {
        let handle = Handle::parse(text(v, &format!("{prefix}_handle"))).unwrap();
        let account_pk = VerifyingKey::from_b64(text(v, &format!("{prefix}_account_pk"))).unwrap();
        let proof = InviteProof::from_b64(text(v, &format!("{prefix}_mac"))).unwrap();
        secret.check(role, &handle, &account_pk, &proof).unwrap();
        assert_eq!(secret.prove(role, &handle, &account_pk), proof);
    }
}

#[test]
fn invite_accept_token_and_its_hash() {
    let all = vectors();
    let v = member(&all, "invite_token");
    assert_eq!(text(v, "message"), "handoff-invite-token-v1");
    // The secret is the one of the invite vector.
    assert_eq!(text(v, "secret"), text(member(&all, "invite"), "secret"));
    let secret = InviteSecret::from_b64(text(v, "secret")).unwrap();
    let token = secret.accept_token();
    assert_eq!(token.to_b64().as_str(), text(v, "token"));
    assert_eq!(token.sha256().to_string(), text(v, "token_sha256"));
    // Read from its text, a token hashes to the same value.
    let read = AcceptToken::from_b64(text(v, "token")).unwrap();
    assert_eq!(
        read.sha256(),
        Sha256Hex(hex_decode_array("sha256", text(v, "token_sha256")).unwrap())
    );
    // The hash is of the 32 token bytes, not of their text.
    assert_eq!(
        hex_encode(&sodium::sha256(&b64(v, "token"))),
        text(v, "token_sha256")
    );
}

#[test]
fn every_core_vector_is_present() {
    let v = vectors();
    let kept = v.as_object().expect("test-vectors.json is an object");
    for name in generated(kept).keys() {
        assert!(
            v.get(name).is_some(),
            "test-vectors.json is missing {name:?}"
        );
    }
}

/// Builds every core vector from fixed inputs.
///
/// Signatures, proofs, sub-keys and the body are deterministic. The encrypted
/// attachments are not, because libsodium picks the stream header at random,
/// so they are fixed by whatever the first run produced.
///
/// `kept` is what `test-vectors.json` holds already. The envelope names the
/// small attachment by the size and the SHA-256 of its encrypted bytes, and
/// no second run encrypts it to the same bytes. So when the file holds
/// `attachments`, the envelope is built for the bytes that are there. A
/// member that is added later then fits the ones the file has, and
/// `envelope_signature` holds the two to each other.
fn generated(kept: &Map<String, Value>) -> Map<String, Value> {
    let account_seed = range(0x00);
    let device_seed = range(0x20);
    let contact_seed = range(0x40);
    let message_key = range(0x60);
    let invite_secret = range(0xa0);
    let mut nonce = [0u8; 24];
    for (i, byte) in nonce.iter_mut().enumerate() {
        *byte = 0x80 + i as u8;
    }

    let account = SigningKey::from_seed(&account_seed);
    let device_key = SigningKey::from_seed(&device_seed);
    let contact = SigningKey::from_seed(&contact_seed);
    let device_id = DeviceId::parse("dev_7k2m9q4x1c8p").unwrap();
    let handle = Handle::parse("finley").unwrap();
    let contact_handle = Handle::parse("elena").unwrap();
    let time = |text: &str| Timestamp::parse(text).unwrap();

    let mut out = Map::new();

    out.insert(
        "account_key".to_owned(),
        json!({
            "seed": hex_encode(&account_seed),
            "text": AccountKey::from_seed(account_seed).to_display_string().as_str(),
            "account_pk": account.verifying_key().to_b64(),
        }),
    );

    let mut box_pk = vec![0x05];
    box_pk.extend_from_slice(&range(0xc0));
    // The three lists of one account (section 4). Version 1 names no list
    // before it. Version 2 adds a second device and version 3 takes it off
    // again, each naming in `prev` the SHA-256 of the bytes of the one before.
    let macbook = Device {
        id: device_id.clone(),
        name: "macbook".to_owned(),
        sign_pk: device_key.verifying_key(),
        box_pk: B64(box_pk),
        added_at: time("2026-11-23T10:00:00Z"),
    };
    let mut second_box_pk = vec![0x05];
    second_box_pk.extend_from_slice(&range(0xe0));
    let second_device = Device {
        id: DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
        name: "workstation".to_owned(),
        sign_pk: contact.verifying_key(),
        box_pk: B64(second_box_pk),
        added_at: time("2026-11-23T09:00:00Z"),
    };
    let first_list = DeviceList::first(
        handle.clone(),
        account.verifying_key(),
        vec![second_device.clone()],
        time("2026-11-23T09:00:00Z"),
    );
    let signed_first = first_list.sign(&account).unwrap();
    let prev_list = first_list
        .next(
            &signed_first,
            vec![second_device, macbook.clone()],
            time("2026-11-23T10:00:00Z"),
        )
        .unwrap();
    let signed_prev = prev_list.sign(&account).unwrap();
    let list = prev_list
        .next(&signed_prev, vec![macbook], time("2026-11-23T10:00:00Z"))
        .unwrap();
    let signed_list = list.sign(&account).unwrap();
    out.insert(
        "device_list".to_owned(),
        json!({
            "context": "handoff-devlist-v1",
            "account_seed": hex_encode(&account_seed),
            "handle": "finley",
            "version": 3,
            "bytes": String::from_utf8(signed_list.list.clone()).unwrap(),
            "sig": signed_list.sig.to_b64(),
            "note": "bytes is version 3 of the account's list. prev_bytes is version 2, which its prev names, and first_bytes is version 1, which names none.",
            "prev_sha256": hex_encode(&signed_prev.hash().0),
            "prev_bytes": String::from_utf8(signed_prev.list.clone()).unwrap(),
            "prev_sig": signed_prev.sig.to_b64(),
            "first_bytes": String::from_utf8(signed_first.list.clone()).unwrap(),
            "first_sig": signed_first.sig.to_b64(),
        }),
    );

    let file_plaintext = "name,type,value\napi,A,203.0.113.10\n";
    let message_id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
    let message_header = Header {
        id: message_id.clone(),
        thread: message_id.clone(),
        from: Address::parse("finley@hub.example").unwrap(),
        to: Address::parse("elena@hub.example").unwrap(),
        subject: "Point api at the new load balancer".to_owned(),
        created: time("2026-11-23T10:15:00Z"),
        expires: Some(time("2026-11-30T10:15:00Z")),
        re: None,
        status: None,
        to_device: None,
        to_session: None,
        from_session: None,
        approved: None,
        shared: false,
        attachments: vec![Attachment {
            name: "records.csv".to_owned(),
            size: file_plaintext.len() as u64,
            sha256: Sha256Hex::of(file_plaintext.as_bytes()),
        }],
        unknown: Vec::new(),
    };
    let body = "Point api.example.com at the new load balancer, TTL 300.\n\
                The records are in records.csv. Reply when it has propagated.\n";
    let markdown = header::write_message(&message_header, body).unwrap();
    out.insert(
        "message".to_owned(),
        json!({
            "id": message_id.as_str(),
            "subject": message_header.subject,
            "body": body,
            "markdown": markdown,
        }),
    );

    out.insert(
        "sub_keys".to_owned(),
        json!({
            "key": hex_encode(&message_key),
            "body_key": hex_encode(&sodium::kdf_derive_from_key(0, b"hndfbody", &message_key)),
            "file_key_1": hex_encode(&sodium::kdf_derive_from_key(1, b"hndffile", &message_key)),
            "file_key_2": hex_encode(&sodium::kdf_derive_from_key(2, b"hndffile", &message_key)),
        }),
    );

    let body_key = sodium::kdf_derive_from_key(0, b"hndfbody", &message_key);
    let mut encrypted_body = nonce.to_vec();
    encrypted_body.extend_from_slice(&sodium::aead_encrypt(
        markdown.as_bytes(),
        message_id.as_str().as_bytes(),
        &nonce,
        &body_key,
    ));
    out.insert(
        "body".to_owned(),
        json!({
            "key": hex_encode(&message_key),
            "id": message_id.as_str(),
            "associated_data": message_id.as_str(),
            "nonce": hex_encode(&nonce),
            "encrypted": b64_encode(&encrypted_body),
        }),
    );

    let key = MessageKey::from_bytes(message_key);
    let encrypted_small = crypto::encrypt_file(&key, 1, file_plaintext.as_bytes()).unwrap();
    let large_plaintext = patterned(crypto::CHUNK_BYTES + 10);
    let encrypted_large = crypto::encrypt_file(&key, 2, &large_plaintext).unwrap();
    out.insert(
        "attachments".to_owned(),
        json!({
            "key": hex_encode(&message_key),
            "small": {
                "index": 1,
                "plaintext": file_plaintext,
                "plaintext_sha256": hex_encode(&sodium::sha256(file_plaintext.as_bytes())),
                "encrypted": b64_encode(&encrypted_small),
            },
            "two_chunks": {
                "index": 2,
                "plaintext_note": "byte i is i % 251",
                "plaintext_length": large_plaintext.len(),
                "plaintext_sha256": hex_encode(&sodium::sha256(&large_plaintext)),
                "encrypted": b64_encode(&encrypted_large),
            },
        }),
    );

    let mut keys = BTreeMap::new();
    keys.insert(
        DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
        KeyEntry {
            message_type: 3,
            body: B64(b"ratchet message bytes".to_vec()),
        },
    );
    // The attachment the envelope names: the one the file holds, when it
    // holds one, and else the one this run encrypted.
    let named_small = match kept.get("attachments") {
        Some(attachments) => b64(member(attachments, "small"), "encrypted"),
        None => encrypted_small,
    };
    let envelope = Envelope::for_message(
        &message_header,
        device_id.clone(),
        &encrypted_body,
        vec![BlobRef {
            id: BlobId::parse("blb_4f8a0c2e9b7d4a61835f0e2c7b9a1d46").unwrap(),
            size: named_small.len() as u64,
            sha256: Sha256Hex::of(&named_small),
        }],
        keys,
    )
    .unwrap();
    let signed_envelope = envelope.sign(&device_key).unwrap();
    out.insert(
        "envelope".to_owned(),
        json!({
            "context": "handoff-msg-v1",
            "device_seed": hex_encode(&device_seed),
            "bytes": String::from_utf8(signed_envelope.envelope.clone()).unwrap(),
            "sig": signed_envelope.sig.to_b64(),
        }),
    );

    // A reply with a status: the sender withdraws the message above.
    let reply_id = MessageId::parse("msg_01JDK60R2A8YV5N3D7QK4W9XZB").unwrap();
    let reply_header = Header {
        id: reply_id.clone(),
        thread: message_id.clone(),
        from: Address::parse("finley@hub.example").unwrap(),
        to: Address::parse("elena@hub.example").unwrap(),
        subject: "Done it myself".to_owned(),
        created: time("2026-11-23T10:45:00Z"),
        expires: None,
        re: Some(message_id.clone()),
        status: Some(handoff_core::header::Status::Cancelled),
        to_device: None,
        to_session: None,
        from_session: None,
        approved: None,
        shared: false,
        attachments: Vec::new(),
        unknown: Vec::new(),
    };
    let reply_markdown =
        header::write_message(&reply_header, "No need, I pointed it myself.\n").unwrap();
    let mut reply_keys = BTreeMap::new();
    reply_keys.insert(
        DeviceId::parse("dev_a1b2c3d4e5f6").unwrap(),
        KeyEntry {
            message_type: 2,
            body: B64(b"ratchet message bytes".to_vec()),
        },
    );
    let reply_envelope = Envelope::for_message(
        &reply_header,
        device_id.clone(),
        b"the encrypted reply",
        Vec::new(),
        reply_keys,
    )
    .unwrap();
    let signed_reply = reply_envelope.sign(&device_key).unwrap();
    out.insert(
        "reply_envelope".to_owned(),
        json!({
            "context": "handoff-msg-v1",
            "device_seed": hex_encode(&device_seed),
            "re": message_id.as_str(),
            "status": "cancelled",
            "markdown": reply_markdown,
            "bytes": String::from_utf8(signed_reply.envelope.clone()).unwrap(),
            "sig": signed_reply.sig.to_b64(),
        }),
    );

    // A message with a target and a return address (sections 5 and 7): an
    // answer to the first message, sent by a session to one device of the
    // recipient and to the session that asked. The envelope does not name
    // the three fields, so they are frozen here in the file and in its
    // encryption.
    let targeted_id = MessageId::parse("msg_01JDK61T5C9ZW6P4E8RM5X0YAC").unwrap();
    let targeted_header = Header {
        id: targeted_id.clone(),
        thread: message_id.clone(),
        from: Address::parse("elena@hub.example").unwrap(),
        to: Address::parse("finley@hub.example").unwrap(),
        subject: "Point api at the new load balancer".to_owned(),
        created: time("2026-11-23T11:00:00Z"),
        expires: None,
        re: Some(message_id.clone()),
        status: Some(handoff_core::header::Status::Done),
        to_device: Some(device_id.clone()),
        to_session: Some("macbook/api".to_owned()),
        from_session: Some("build server/my project".to_owned()),
        approved: None,
        shared: false,
        attachments: Vec::new(),
        unknown: Vec::new(),
    };
    let targeted_body = "It has propagated.\n";
    let targeted_markdown = header::write_message(&targeted_header, targeted_body).unwrap();
    let mut targeted_encrypted = nonce.to_vec();
    targeted_encrypted.extend_from_slice(&sodium::aead_encrypt(
        targeted_markdown.as_bytes(),
        targeted_id.as_str().as_bytes(),
        &nonce,
        &sodium::kdf_derive_from_key(0, b"hndfbody", &message_key),
    ));
    out.insert(
        "targeted_message".to_owned(),
        json!({
            "note": "A message file whose header names a target and a return address: to_device, to_session and from_session. They are in the encrypted body only, and the envelope does not change.",
            "id": targeted_id.as_str(),
            "to_device": device_id.as_str(),
            "to_session": "macbook/api",
            "from_session": "build server/my project",
            "body": targeted_body,
            "markdown": targeted_markdown,
            "key": hex_encode(&message_key),
            "nonce": hex_encode(&nonce),
            "encrypted": b64_encode(&targeted_encrypted),
        }),
    );

    // A message a person approved where it was sent (sections 5 and 7): to
    // the sender's own account, for one device of it. The envelope does not
    // name the field, so it is frozen here in the file and in its
    // encryption.
    let approved_id = MessageId::parse("msg_01JDK62V7D0AX7Q5F9SN6Y1ZBD").unwrap();
    let approved_header = Header {
        id: approved_id.clone(),
        thread: approved_id.clone(),
        from: Address::parse("finley@hub.example").unwrap(),
        to: Address::parse("finley@hub.example").unwrap(),
        subject: "Run the nightly import".to_owned(),
        created: time("2026-11-23T12:00:00Z"),
        expires: None,
        re: None,
        status: None,
        to_device: Some(device_id.clone()),
        to_session: None,
        from_session: Some("macbook/my project".to_owned()),
        approved: Some(header::Approved::Sender),
        shared: false,
        attachments: Vec::new(),
        unknown: Vec::new(),
    };
    let approved_body = "Run the nightly import and reply when it is done.\n";
    let approved_markdown = header::write_message(&approved_header, approved_body).unwrap();
    let mut approved_encrypted = nonce.to_vec();
    approved_encrypted.extend_from_slice(&sodium::aead_encrypt(
        approved_markdown.as_bytes(),
        approved_id.as_str().as_bytes(),
        &nonce,
        &sodium::kdf_derive_from_key(0, b"hndfbody", &message_key),
    ));
    out.insert(
        "approved_message".to_owned(),
        json!({
            "note": "A message file whose header says that a person approved it where it was sent: approved, with to_device, in a message to the sender's own account. The field is in the encrypted body only, and the envelope does not change.",
            "id": approved_id.as_str(),
            "to_device": device_id.as_str(),
            "approved": "sender",
            "body": approved_body,
            "markdown": approved_markdown,
            "key": hex_encode(&message_key),
            "nonce": hex_encode(&nonce),
            "encrypted": b64_encode(&approved_encrypted),
        }),
    );

    let exact_plaintext = patterned(crypto::CHUNK_BYTES);
    let encrypted_exact = crypto::encrypt_file(&key, 3, &exact_plaintext).unwrap();
    out.insert(
        "attachment_exact_chunk".to_owned(),
        json!({
            "key": hex_encode(&message_key),
            "index": 3,
            "plaintext_note": "byte i is i % 251",
            "plaintext_length": exact_plaintext.len(),
            "plaintext_sha256": hex_encode(&sodium::sha256(&exact_plaintext)),
            "encrypted": b64_encode(&encrypted_exact),
        }),
    );

    let pin = Pin {
        owner: handle.clone(),
        contact: contact_handle.clone(),
        contact_account_pk: contact.verifying_key(),
        created_at: time("2026-11-23T10:05:00Z"),
    };
    let signed_pin = pin.sign(&device_id, &device_key).unwrap();
    out.insert(
        "pin".to_owned(),
        json!({
            "context": "handoff-pin-v1",
            "device_seed": hex_encode(&device_seed),
            "signer": device_id.as_str(),
            "contact": "elena",
            "bytes": String::from_utf8(signed_pin.pin.clone()).unwrap(),
            "sig": signed_pin.sig.to_b64(),
        }),
    );

    let removal = Removal {
        owner: handle.clone(),
        contact: contact_handle.clone(),
        removed_at: time("2026-11-24T09:30:00Z"),
    };
    let signed_removal = removal.sign(&device_id, &device_key).unwrap();
    out.insert(
        "removal".to_owned(),
        json!({
            "context": "handoff-unpin-v1",
            "device_seed": hex_encode(&device_seed),
            "signer": device_id.as_str(),
            "contact": "elena",
            "removed_at": "2026-11-24T09:30:00Z",
            "bytes": String::from_utf8(signed_removal.removal.clone()).unwrap(),
            "sig": signed_removal.sig.to_b64(),
            "travels_as": serde_json::to_string(&signed_removal).unwrap(),
        }),
    );

    let fake = |fill: u8, len: usize| B64(vec![fill; len]);
    let upload = PreKeyUpload {
        v: 1,
        signed_prekey: SignedPreKey {
            id: 1,
            key: fake(0x51, 33),
            sig: fake(0x52, 64),
        },
        pq_last_resort: SignedPreKey {
            id: 1,
            key: fake(0x53, 48),
            sig: fake(0x54, 64),
        },
        prekeys: vec![
            OneTimePreKey {
                id: 2,
                key: fake(0x55, 33),
            },
            OneTimePreKey {
                id: 3,
                key: fake(0x56, 33),
            },
        ],
        pq_prekeys: vec![
            SignedPreKey {
                id: 2,
                key: fake(0x57, 48),
                sig: fake(0x58, 64),
            },
            SignedPreKey {
                id: 3,
                key: fake(0x59, 48),
                sig: fake(0x5a, 64),
            },
        ],
    };
    let signed_upload = upload.sign(&device_key).unwrap();
    out.insert(
        "prekey_upload".to_owned(),
        json!({
            "context": "handoff-otk-v1",
            "note": "The keys here are filler bytes. Real ones are libsignal's serialisations.",
            "device_seed": hex_encode(&device_seed),
            "bytes": String::from_utf8(signed_upload.keys.clone()).unwrap(),
            "sig": signed_upload.sig.to_b64(),
        }),
    );

    let ts = 1_795_428_900i64;
    let request = |key: &SigningKey,
                   seed: &[u8; 32],
                   signer: Signer,
                   method: &str,
                   path: &str,
                   body: &str| {
        let auth = RequestAuth::sign(key, signer, method, path, ts, body.as_bytes()).unwrap();
        json!({
            "context": "handoff-req-v1",
            "seed": hex_encode(seed),
            "method": method,
            "path": path,
            "ts": ts,
            "body": body,
            "signed_bytes": format!(
                "handoff-req-v1\n{method}\n{path}\n{ts}\n{}",
                hex_encode(&sodium::sha256(body.as_bytes()))
            ),
            "header": auth.to_header_value(),
        })
    };
    out.insert(
        "requests".to_owned(),
        json!({
            "device": request(
                &device_key,
                &device_seed,
                Signer::Device(device_id.clone()),
                "POST",
                "/v1/messages",
                "{\"envelope\":\"e30\",\"sig\":\"AA\",\"body\":\"AA\"}",
            ),
            "account": request(
                &account,
                &account_seed,
                Signer::Account(handle.clone()),
                "PUT",
                "/v1/accounts/finley/devices",
                "{\"list\":\"e30\",\"sig\":\"AA\"}",
            ),
            "stream": request(
                &device_key,
                &device_seed,
                Signer::Device(device_id.clone()),
                "GET",
                "/v1/stream",
                "",
            ),
        }),
    );

    let stream_auth = RequestAuth::sign(
        &device_key,
        Signer::Device(device_id.clone()),
        "GET",
        "/v1/stream",
        ts,
        b"",
    )
    .unwrap();
    let frame = handoff_core::api::ClientFrame::Auth {
        device: device_id.clone(),
        ts: ts.to_string(),
        sig: stream_auth.sig,
    };
    out.insert(
        "stream_auth_frame".to_owned(),
        json!({
            "note": "The first frame on the WebSocket, signed as a GET of /v1/stream with an empty body.",
            "frame": serde_json::to_string(&frame).unwrap(),
        }),
    );

    let secret = InviteSecret::from_bytes(invite_secret);
    let link = InviteLink {
        secret: InviteSecret::from_bytes(invite_secret),
    };
    out.insert(
        "invite".to_owned(),
        json!({
            "secret": secret.to_b64().as_str(),
            "invite_id": secret.invite_id().as_str(),
            "hub_url": "https://hub.example",
            "link": link.format().as_str(),
            "inviter_handle": "finley",
            "inviter_account_pk": account.verifying_key().to_b64(),
            "inviter_mac": secret
                .prove(ProofRole::Inviter, &handle, &account.verifying_key())
                .to_b64(),
            "acceptor_handle": "elena",
            "acceptor_account_pk": contact.verifying_key().to_b64(),
            "acceptor_mac": secret
                .prove(ProofRole::Acceptor, &contact_handle, &contact.verifying_key())
                .to_b64(),
        }),
    );

    let token = secret.accept_token();
    out.insert(
        "invite_token".to_owned(),
        json!({
            "note": "The accept token is crypto_auth of the message, keyed with the invite secret. The inviter uploads its SHA-256 in hex, the acceptor the token.",
            "secret": secret.to_b64().as_str(),
            "message": "handoff-invite-token-v1",
            "token": token.to_b64().as_str(),
            "token_sha256": token.sha256().to_string(),
        }),
    );

    out
}

/// Adds the vectors that `test-vectors.json` does not have yet, and leaves
/// every existing member exactly as it is.
///
/// Run with:
/// `cargo test -p handoff-core --test vectors generate_missing_vectors -- --ignored`
#[test]
#[ignore = "writes test-vectors.json; run by hand when a new kind of vector is added"]
fn generate_missing_vectors() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/test-vectors.json");
    let current = std::fs::read_to_string(path).unwrap_or_else(|_| "{}".to_owned());
    let mut file: Map<String, Value> = serde_json::from_str(&current).expect("valid JSON object");
    let mut added = Vec::new();
    for (name, value) in generated(&file) {
        if !file.contains_key(&name) {
            file.insert(name.clone(), value);
            added.push(name);
        }
    }
    let mut text = serde_json::to_string_pretty(&file).unwrap();
    text.push('\n');
    std::fs::write(path, text).unwrap();
    println!("added: {added:?}");
}
