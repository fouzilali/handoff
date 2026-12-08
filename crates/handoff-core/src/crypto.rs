//! Message keys, the encrypted body and encrypted attachments (section 6).
//!
//! Every message has a fresh 32-byte key `K`. The body and each attachment are
//! encrypted under sub-keys of `K`. `K` itself travels to each device through
//! a ratchet session, which lives in the `handoff-session` crate.

use std::fmt;

use zeroize::{Zeroize, Zeroizing};

use crate::error::{Error, Result};
use crate::ids::MessageId;
use crate::sodium::{self, StreamDecryptor, StreamEncryptor, StreamTag};

/// Length of the message key `K`.
pub const MESSAGE_KEY_LEN: usize = 32;
/// Attachments are encrypted in chunks of 64 KiB of plaintext.
pub const CHUNK_BYTES: usize = 64 * 1024;
/// Length of a full encrypted chunk.
pub const ENCRYPTED_CHUNK_BYTES: usize = CHUNK_BYTES + sodium::STREAM_CHUNK_OVERHEAD;
/// Length of the stream header that starts an encrypted file.
pub const FILE_HEADER_BYTES: usize = sodium::STREAM_HEADER_LEN;

const BODY_CONTEXT: &[u8; 8] = b"hndfbody";
const FILE_CONTEXT: &[u8; 8] = b"hndffile";
const BODY_SUBKEY_ID: u64 = 0;

/// The per-message key `K`. Wiped from memory when dropped.
pub struct MessageKey(Zeroizing<[u8; MESSAGE_KEY_LEN]>);

impl MessageKey {
    /// Makes a fresh key with `randombytes_buf(32)`.
    pub fn generate() -> Self {
        Self(Zeroizing::new(sodium::random_array()))
    }

    /// Wraps a key that arrived through a ratchet session or came from the store.
    pub fn from_bytes(bytes: [u8; MESSAGE_KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Wraps a key held in a slice, which must be exactly 32 bytes.
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        let array: [u8; MESSAGE_KEY_LEN] = bytes
            .try_into()
            .map_err(|_| Error::invalid("message key", "must be 32 bytes"))?;
        Ok(Self::from_bytes(array))
    }

    /// The raw key, to hand to a ratchet session or the store.
    pub fn as_bytes(&self) -> &[u8; MESSAGE_KEY_LEN] {
        &self.0
    }

    /// Body key: sub-key id 0, context `hndfbody`.
    fn body_key(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(sodium::kdf_derive_from_key(
            BODY_SUBKEY_ID,
            BODY_CONTEXT,
            &self.0,
        ))
    }

    /// Key for file `index`, counting from 1: sub-key id `index`, context `hndffile`.
    fn file_key(&self, index: usize) -> Result<Zeroizing<[u8; 32]>> {
        if index == 0 {
            return Err(Error::invalid(
                "attachment index",
                "files are counted from 1",
            ));
        }
        Ok(Zeroizing::new(sodium::kdf_derive_from_key(
            index as u64,
            FILE_CONTEXT,
            &self.0,
        )))
    }
}

impl fmt::Debug for MessageKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MessageKey(..)")
    }
}

/// Encrypts the Markdown file. The result is a random 24-byte nonce followed
/// by the ciphertext, with the message id as associated data.
pub fn encrypt_body(key: &MessageKey, id: &MessageId, markdown: &[u8]) -> Vec<u8> {
    encrypt_body_with_nonce(key, id, markdown, &sodium::random_array())
}

/// [`encrypt_body`] with a chosen nonce. Only the test vectors may choose one.
pub(crate) fn encrypt_body_with_nonce(
    key: &MessageKey,
    id: &MessageId,
    markdown: &[u8],
    nonce: &[u8; sodium::AEAD_NONCE_LEN],
) -> Vec<u8> {
    let ciphertext = sodium::aead_encrypt(markdown, id.as_str().as_bytes(), nonce, &key.body_key());
    let mut out = Vec::with_capacity(nonce.len() + ciphertext.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ciphertext);
    out
}

/// Decrypts an encrypted body. Fails if the key, the message id or any byte
/// of the input is not what the sender used.
pub fn decrypt_body(key: &MessageKey, id: &MessageId, encrypted: &[u8]) -> Result<Vec<u8>> {
    let (nonce, ciphertext) = encrypted
        .split_first_chunk::<{ sodium::AEAD_NONCE_LEN }>()
        .ok_or(Error::Decrypt)?;
    sodium::aead_decrypt(ciphertext, id.as_str().as_bytes(), nonce, &key.body_key())
        .ok_or(Error::Decrypt)
}

/// The size of an attachment once encrypted: the stream header, the
/// plaintext, and 17 bytes for every chunk including the last.
pub fn encrypted_file_size(plain_size: u64) -> u64 {
    let chunks = plain_size / CHUNK_BYTES as u64 + 1;
    // Saturating, so a nonsense size from an untrusted header cannot overflow.
    (FILE_HEADER_BYTES as u64)
        .saturating_add(plain_size)
        .saturating_add(chunks.saturating_mul(sodium::STREAM_CHUNK_OVERHEAD as u64))
}

/// Encrypts one attachment chunk by chunk.
///
/// Feed it the plaintext in pieces of exactly [`CHUNK_BYTES`]. The first
/// shorter piece, which may be empty, is the last one.
pub struct FileEncryptor {
    stream: StreamEncryptor,
    finished: bool,
}

impl FileEncryptor {
    /// Starts encrypting file `index`, counting from 1. Returns the encryptor
    /// and the stream header, which goes first in the encrypted file.
    pub fn new(key: &MessageKey, index: usize) -> Result<(Self, [u8; FILE_HEADER_BYTES])> {
        let file_key = key.file_key(index)?;
        let (stream, header) = StreamEncryptor::new(&file_key);
        Ok((
            Self {
                stream,
                finished: false,
            },
            header,
        ))
    }

    /// Encrypts the next piece. A piece shorter than [`CHUNK_BYTES`] ends the file.
    pub fn chunk(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        if self.finished {
            return Err(Error::invalid("attachment", "data after the last chunk"));
        }
        if plaintext.len() > CHUNK_BYTES {
            return Err(Error::invalid("attachment", "chunk is larger than 64 KiB"));
        }
        let tag = if plaintext.len() < CHUNK_BYTES {
            self.finished = true;
            StreamTag::Final
        } else {
            StreamTag::Message
        };
        Ok(self.stream.push(plaintext, tag))
    }

    /// True once the last chunk has been written.
    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

/// Decrypts one attachment chunk by chunk.
///
/// Feed it the bytes after the header in pieces of [`ENCRYPTED_CHUNK_BYTES`].
/// The last piece is the shorter one.
pub struct FileDecryptor {
    stream: StreamDecryptor,
    finished: bool,
    failed: bool,
}

impl FileDecryptor {
    /// Starts decrypting file `index`, counting from 1, from its stream header.
    pub fn new(key: &MessageKey, index: usize, header: &[u8; FILE_HEADER_BYTES]) -> Result<Self> {
        let file_key = key.file_key(index)?;
        let stream = StreamDecryptor::new(header, &file_key).ok_or(Error::Decrypt)?;
        Ok(Self {
            stream,
            finished: false,
            failed: false,
        })
    }

    fn fail(&mut self) -> Error {
        self.failed = true;
        self.stream.fail();
        Error::Decrypt
    }

    /// Decrypts the next piece.
    ///
    /// A full piece must be an ordinary chunk and a shorter piece must be the
    /// last, so a file cannot be cut short, extended or re-chunked. Once any
    /// error occurs, this decryptor latches into a failed state and refuses all
    /// further calls.
    pub fn chunk(&mut self, encrypted: &[u8]) -> Result<Vec<u8>> {
        if self.failed || self.finished {
            return Err(Error::Decrypt);
        }
        if encrypted.len() > ENCRYPTED_CHUNK_BYTES {
            return Err(self.fail());
        }
        let Some((mut plaintext, tag)) = self.stream.pull(encrypted) else {
            return Err(self.fail());
        };
        let expected = if plaintext.len() < CHUNK_BYTES {
            StreamTag::Final
        } else {
            StreamTag::Message
        };
        if tag != expected {
            plaintext.zeroize();
            return Err(self.fail());
        }
        self.finished = tag == StreamTag::Final;
        Ok(plaintext)
    }

    /// True once the last chunk has been read. A file that ends before this
    /// is true was cut short and must be rejected.
    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

/// Encrypts a whole attachment held in memory.
pub fn encrypt_file(key: &MessageKey, index: usize, plaintext: &[u8]) -> Result<Vec<u8>> {
    let (mut encryptor, header) = FileEncryptor::new(key, index)?;
    let mut out = Vec::with_capacity(encrypted_file_size(plaintext.len() as u64) as usize);
    out.extend_from_slice(&header);
    let (full_chunks, last_chunk) = plaintext.as_chunks::<CHUNK_BYTES>();
    for piece in full_chunks {
        out.extend_from_slice(&encryptor.chunk(piece)?);
    }
    out.extend_from_slice(&encryptor.chunk(last_chunk)?);
    Ok(out)
}

/// Decrypts a whole attachment held in memory.
pub fn decrypt_file(key: &MessageKey, index: usize, encrypted: &[u8]) -> Result<Vec<u8>> {
    let (header, rest) = encrypted
        .split_first_chunk::<FILE_HEADER_BYTES>()
        .ok_or(Error::Decrypt)?;
    let mut decryptor = FileDecryptor::new(key, index, header)?;
    let mut out = Zeroizing::new(Vec::with_capacity(rest.len()));
    for piece in rest.chunks(ENCRYPTED_CHUNK_BYTES) {
        let piece_plain = Zeroizing::new(decryptor.chunk(piece)?);
        out.extend_from_slice(&piece_plain);
    }
    if !decryptor.is_finished() {
        return Err(Error::Decrypt);
    }
    Ok(std::mem::take(&mut *out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> MessageId {
        MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap()
    }

    fn other_id() -> MessageId {
        MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CW").unwrap()
    }

    fn key() -> MessageKey {
        MessageKey::from_bytes([7u8; 32])
    }

    #[test]
    fn generated_keys_differ() {
        assert_ne!(
            MessageKey::generate().as_bytes(),
            MessageKey::generate().as_bytes()
        );
    }

    #[test]
    fn from_slice_wants_32_bytes() {
        assert!(MessageKey::from_slice(&[1u8; 32]).is_ok());
        assert!(MessageKey::from_slice(&[1u8; 31]).is_err());
        assert!(MessageKey::from_slice(&[1u8; 33]).is_err());
    }

    #[test]
    fn debug_does_not_show_the_key() {
        assert_eq!(format!("{:?}", key()), "MessageKey(..)");
    }

    #[test]
    fn body_layout_is_nonce_then_aead_under_the_body_subkey() {
        let nonce = [9u8; 24];
        let encrypted = encrypt_body_with_nonce(&key(), &id(), b"# hello", &nonce);
        // Rebuild the same bytes from the primitives of section 6.
        let body_key = sodium::kdf_derive_from_key(0, b"hndfbody", &[7u8; 32]);
        let ciphertext = sodium::aead_encrypt(
            b"# hello",
            b"msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV",
            &nonce,
            &body_key,
        );
        assert_eq!(&encrypted[..24], &nonce);
        assert_eq!(&encrypted[24..], &ciphertext[..]);
        assert_eq!(encrypted.len(), 24 + 7 + 16);
    }

    #[test]
    fn body_round_trips_with_a_random_nonce() {
        let a = encrypt_body(&key(), &id(), b"body");
        let b = encrypt_body(&key(), &id(), b"body");
        assert_ne!(a, b, "the nonce is random");
        assert_eq!(decrypt_body(&key(), &id(), &a).unwrap(), b"body");
        assert_eq!(decrypt_body(&key(), &id(), &b).unwrap(), b"body");
        let empty = encrypt_body(&key(), &id(), b"");
        assert_eq!(decrypt_body(&key(), &id(), &empty).unwrap(), b"");
    }

    #[test]
    fn body_fails_with_wrong_key_wrong_id_or_changed_bytes() {
        let encrypted = encrypt_body(&key(), &id(), b"body");
        assert_eq!(
            decrypt_body(&MessageKey::from_bytes([8u8; 32]), &id(), &encrypted),
            Err(Error::Decrypt)
        );
        assert_eq!(
            decrypt_body(&key(), &other_id(), &encrypted),
            Err(Error::Decrypt),
            "the message id is authenticated"
        );
        for at in [0, 23, 24, encrypted.len() - 1] {
            let mut changed = encrypted.clone();
            changed[at] ^= 1;
            assert_eq!(
                decrypt_body(&key(), &id(), &changed),
                Err(Error::Decrypt),
                "byte {at}"
            );
        }
        assert_eq!(
            decrypt_body(&key(), &id(), &encrypted[..30]),
            Err(Error::Decrypt)
        );
        assert_eq!(decrypt_body(&key(), &id(), b""), Err(Error::Decrypt));
    }

    #[test]
    fn file_keys_differ_per_file_and_from_the_body_key() {
        let k = key();
        assert_ne!(*k.file_key(1).unwrap(), *k.file_key(2).unwrap());
        assert_ne!(*k.file_key(1).unwrap(), *k.body_key());
        assert_eq!(
            *k.file_key(3).unwrap(),
            sodium::kdf_derive_from_key(3, b"hndffile", &[7u8; 32])
        );
        assert!(k.file_key(0).is_err(), "files are counted from 1");
    }

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn files_of_every_interesting_size_round_trip() {
        for len in [
            0,
            1,
            2048,
            CHUNK_BYTES - 1,
            CHUNK_BYTES,
            CHUNK_BYTES + 1,
            2 * CHUNK_BYTES,
            2 * CHUNK_BYTES + 5,
        ] {
            let plaintext = sample(len);
            let encrypted = encrypt_file(&key(), 1, &plaintext).unwrap();
            assert_eq!(
                encrypted.len() as u64,
                encrypted_file_size(len as u64),
                "size for {len}"
            );
            assert_eq!(
                decrypt_file(&key(), 1, &encrypted).unwrap(),
                plaintext,
                "length {len}"
            );
        }
    }

    #[test]
    fn encrypted_size_counts_header_and_one_overhead_per_chunk() {
        assert_eq!(encrypted_file_size(0), 24 + 17);
        assert_eq!(encrypted_file_size(2048), 2089);
        assert_eq!(
            encrypted_file_size(CHUNK_BYTES as u64 - 1),
            24 + 65_535 + 17
        );
        // A size that is a multiple of 64 KiB ends with an empty last chunk.
        assert_eq!(
            encrypted_file_size(CHUNK_BYTES as u64),
            24 + 65_536 + 2 * 17
        );
        assert_eq!(encrypted_file_size(25_000_000), 24 + 25_000_000 + 382 * 17);
    }

    #[test]
    fn file_fails_with_wrong_key_or_wrong_index() {
        let encrypted = encrypt_file(&key(), 1, &sample(100)).unwrap();
        assert_eq!(decrypt_file(&key(), 2, &encrypted), Err(Error::Decrypt));
        assert_eq!(
            decrypt_file(&MessageKey::from_bytes([8u8; 32]), 1, &encrypted),
            Err(Error::Decrypt)
        );
    }

    #[test]
    fn file_cut_short_is_rejected() {
        let plaintext = sample(2 * CHUNK_BYTES + 5);
        let encrypted = encrypt_file(&key(), 1, &plaintext).unwrap();
        // Drop the last chunk entirely: every remaining chunk verifies, but no FINAL arrives.
        let without_last = &encrypted[..FILE_HEADER_BYTES + 2 * ENCRYPTED_CHUNK_BYTES];
        assert_eq!(decrypt_file(&key(), 1, without_last), Err(Error::Decrypt));
        // Cut inside a chunk.
        assert_eq!(
            decrypt_file(&key(), 1, &encrypted[..encrypted.len() - 1]),
            Err(Error::Decrypt)
        );
        // Only the header, or less.
        assert_eq!(
            decrypt_file(&key(), 1, &encrypted[..FILE_HEADER_BYTES]),
            Err(Error::Decrypt)
        );
        assert_eq!(
            decrypt_file(&key(), 1, &encrypted[..10]),
            Err(Error::Decrypt)
        );
    }

    #[test]
    fn file_with_extra_or_changed_bytes_is_rejected() {
        let encrypted = encrypt_file(&key(), 1, &sample(100)).unwrap();
        let mut extended = encrypted.clone();
        extended.extend_from_slice(&encrypted[FILE_HEADER_BYTES..]);
        assert_eq!(decrypt_file(&key(), 1, &extended), Err(Error::Decrypt));
        for at in [0, FILE_HEADER_BYTES, encrypted.len() - 1] {
            let mut changed = encrypted.clone();
            changed[at] ^= 1;
            assert_eq!(
                decrypt_file(&key(), 1, &changed),
                Err(Error::Decrypt),
                "byte {at}"
            );
        }
    }

    #[test]
    fn chunks_cannot_be_reordered_or_dropped() {
        let plaintext = sample(3 * CHUNK_BYTES);
        let encrypted = encrypt_file(&key(), 1, &plaintext).unwrap();
        let (header, rest) = encrypted.split_at(FILE_HEADER_BYTES);
        let chunks: Vec<&[u8]> = rest.chunks(ENCRYPTED_CHUNK_BYTES).collect();
        assert_eq!(chunks.len(), 4, "three full chunks and an empty last one");

        let mut swapped = header.to_vec();
        for i in [1, 0, 2, 3] {
            swapped.extend_from_slice(chunks[i]);
        }
        assert_eq!(decrypt_file(&key(), 1, &swapped), Err(Error::Decrypt));

        let mut dropped = header.to_vec();
        for i in [0, 2, 3] {
            dropped.extend_from_slice(chunks[i]);
        }
        assert_eq!(decrypt_file(&key(), 1, &dropped), Err(Error::Decrypt));
    }

    #[test]
    fn a_short_chunk_in_the_middle_is_rejected_even_if_it_authenticates() {
        // A writer that breaks the chunking rule: a short ordinary chunk, then a last one.
        let file_key = key().file_key(1).unwrap();
        let (mut stream, header) = StreamEncryptor::new(&file_key);
        let mut encrypted = header.to_vec();
        encrypted.extend_from_slice(&stream.push(b"short", StreamTag::Message));
        encrypted.extend_from_slice(&stream.push(b"", StreamTag::Final));

        let header: [u8; FILE_HEADER_BYTES] = encrypted[..FILE_HEADER_BYTES].try_into().unwrap();
        let mut decryptor = FileDecryptor::new(&key(), 1, &header).unwrap();
        let first = &encrypted[FILE_HEADER_BYTES..FILE_HEADER_BYTES + 5 + 17];
        assert_eq!(decryptor.chunk(first), Err(Error::Decrypt));
    }

    #[test]
    fn a_full_chunk_marked_final_is_rejected() {
        let file_key = key().file_key(1).unwrap();
        let (mut stream, header) = StreamEncryptor::new(&file_key);
        let chunk = stream.push(&sample(CHUNK_BYTES), StreamTag::Final);
        let mut decryptor = FileDecryptor::new(&key(), 1, &header).unwrap();
        assert_eq!(decryptor.chunk(&chunk), Err(Error::Decrypt));
    }

    #[test]
    fn an_authentic_chunk_after_the_last_one_is_rejected() {
        // A writer that keeps going after FINAL. libsodium would decrypt the
        // extra chunk, so the reader itself has to stop.
        let file_key = key().file_key(1).unwrap();
        let (mut stream, header) = StreamEncryptor::new(&file_key);
        let last = stream.push(b"the end", StreamTag::Final);
        let extra = stream.push(b"more", StreamTag::Final);

        let mut decryptor = FileDecryptor::new(&key(), 1, &header).unwrap();
        assert_eq!(decryptor.chunk(&last).unwrap(), b"the end");
        assert_eq!(decryptor.chunk(&extra), Err(Error::Decrypt));

        let mut whole = header.to_vec();
        whole.extend_from_slice(&last);
        whole.extend_from_slice(&extra);
        assert_eq!(decrypt_file(&key(), 1, &whole), Err(Error::Decrypt));
    }

    #[test]
    fn an_authentic_chunk_larger_than_64_kib_is_rejected() {
        let file_key = key().file_key(1).unwrap();
        let (mut stream, header) = StreamEncryptor::new(&file_key);
        let oversized = stream.push(&sample(CHUNK_BYTES + 1), StreamTag::Final);
        let mut decryptor = FileDecryptor::new(&key(), 1, &header).unwrap();
        assert_eq!(decryptor.chunk(&oversized), Err(Error::Decrypt));
    }

    #[test]
    fn encrypted_size_of_an_absurd_length_does_not_overflow() {
        assert_eq!(encrypted_file_size(u64::MAX), u64::MAX);
        assert_eq!(encrypted_file_size(u64::MAX - 100), u64::MAX);
    }

    #[test]
    fn encryptor_refuses_data_after_the_last_chunk_and_oversized_chunks() {
        let (mut encryptor, _) = FileEncryptor::new(&key(), 1).unwrap();
        assert!(encryptor.chunk(&sample(CHUNK_BYTES + 1)).is_err());
        assert!(!encryptor.is_finished());
        encryptor.chunk(b"last").unwrap();
        assert!(encryptor.is_finished());
        assert!(encryptor.chunk(b"more").is_err());
    }

    #[test]
    fn decryptor_refuses_data_after_the_last_chunk() {
        let encrypted = encrypt_file(&key(), 1, b"x").unwrap();
        let header: [u8; FILE_HEADER_BYTES] = encrypted[..FILE_HEADER_BYTES].try_into().unwrap();
        let mut decryptor = FileDecryptor::new(&key(), 1, &header).unwrap();
        assert_eq!(
            decryptor.chunk(&encrypted[FILE_HEADER_BYTES..]).unwrap(),
            b"x"
        );
        assert!(decryptor.is_finished());
        assert_eq!(
            decryptor.chunk(&encrypted[FILE_HEADER_BYTES..]),
            Err(Error::Decrypt)
        );
    }

    #[test]
    fn decryptor_latches_failed_state_after_any_error() {
        // 1. Tag mismatch (short chunk marked Message instead of Final) latches,
        //    so feeding the following valid Final chunk is still rejected.
        let file_key = key().file_key(1).unwrap();
        let (mut stream, header) = StreamEncryptor::new(&file_key);
        let short_message = stream.push(b"short", StreamTag::Message);
        let valid_final = stream.push(b"end", StreamTag::Final);

        let mut decryptor = FileDecryptor::new(&key(), 1, &header).unwrap();
        assert_eq!(decryptor.chunk(&short_message), Err(Error::Decrypt));
        assert!(!decryptor.is_finished());
        assert_eq!(decryptor.chunk(&valid_final), Err(Error::Decrypt));
        assert!(!decryptor.is_finished());

        // 2. Authentication error latches even before consuming a valid first chunk.
        let plaintext = sample(CHUNK_BYTES + 10);
        let encrypted = encrypt_file(&key(), 1, &plaintext).unwrap();
        let hdr: [u8; FILE_HEADER_BYTES] = encrypted[..FILE_HEADER_BYTES].try_into().unwrap();
        let first = &encrypted[FILE_HEADER_BYTES..FILE_HEADER_BYTES + ENCRYPTED_CHUNK_BYTES];
        let second = &encrypted[FILE_HEADER_BYTES + ENCRYPTED_CHUNK_BYTES..];
        let mut tampered_first = first.to_vec();
        tampered_first[0] ^= 1;

        let mut decryptor = FileDecryptor::new(&key(), 1, &hdr).unwrap();
        assert_eq!(decryptor.chunk(&tampered_first), Err(Error::Decrypt));
        assert!(!decryptor.is_finished());
        assert_eq!(decryptor.chunk(first), Err(Error::Decrypt));
        assert_eq!(decryptor.chunk(second), Err(Error::Decrypt));
        assert!(!decryptor.is_finished());

        // 3. Oversized encrypted chunk latches.
        let mut decryptor = FileDecryptor::new(&key(), 1, &hdr).unwrap();
        assert_eq!(
            decryptor.chunk(&vec![0u8; ENCRYPTED_CHUNK_BYTES + 1]),
            Err(Error::Decrypt)
        );
        assert_eq!(decryptor.chunk(first), Err(Error::Decrypt));
        assert!(!decryptor.is_finished());
    }
}
