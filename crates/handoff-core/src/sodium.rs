//! The one module that wraps libsodium.
//!
//! Section 6 lists the libsodium functions handoff.md may use, and section 11
//! requirement 10 keeps every `unsafe` block in this file. Each function here
//! is a thin, safe wrapper around exactly one of those functions. Nothing in
//! this module implements a primitive itself.

use std::sync::Once;

use libsodium_sys as ffi;
use zeroize::Zeroize;

/// Length of an Ed25519 seed.
pub const SIGN_SEED_LEN: usize = ffi::crypto_sign_SEEDBYTES as usize;
/// Length of an Ed25519 public key.
pub const SIGN_PUBLIC_KEY_LEN: usize = ffi::crypto_sign_PUBLICKEYBYTES as usize;
/// Length of an Ed25519 secret key as libsodium stores it (seed, then public key).
pub const SIGN_SECRET_KEY_LEN: usize = ffi::crypto_sign_SECRETKEYBYTES as usize;
/// Length of an Ed25519 signature.
pub const SIGNATURE_LEN: usize = ffi::crypto_sign_BYTES as usize;
/// Length of a key for `crypto_kdf_derive_from_key`.
pub const KDF_KEY_LEN: usize = ffi::crypto_kdf_KEYBYTES as usize;
/// Length of a KDF context.
pub const KDF_CONTEXT_LEN: usize = ffi::crypto_kdf_CONTEXTBYTES as usize;
/// Length of an XChaCha20-Poly1305 key.
pub const AEAD_KEY_LEN: usize = ffi::crypto_aead_xchacha20poly1305_ietf_KEYBYTES as usize;
/// Length of an XChaCha20-Poly1305 nonce.
pub const AEAD_NONCE_LEN: usize = ffi::crypto_aead_xchacha20poly1305_ietf_NPUBBYTES as usize;
/// Length of the XChaCha20-Poly1305 authentication tag.
pub const AEAD_TAG_LEN: usize = ffi::crypto_aead_xchacha20poly1305_ietf_ABYTES as usize;
/// Length of a secretstream key.
pub const STREAM_KEY_LEN: usize = ffi::crypto_secretstream_xchacha20poly1305_KEYBYTES as usize;
/// Length of a secretstream header.
pub const STREAM_HEADER_LEN: usize =
    ffi::crypto_secretstream_xchacha20poly1305_HEADERBYTES as usize;
/// Bytes a secretstream adds to every chunk.
pub const STREAM_CHUNK_OVERHEAD: usize = ffi::crypto_secretstream_xchacha20poly1305_ABYTES as usize;
/// Length of a `crypto_auth` key.
pub const AUTH_KEY_LEN: usize = ffi::crypto_auth_KEYBYTES as usize;
/// Length of a `crypto_auth` tag.
pub const AUTH_TAG_LEN: usize = ffi::crypto_auth_BYTES as usize;
/// Length of a SHA-256 hash.
pub const SHA256_LEN: usize = ffi::crypto_hash_sha256_BYTES as usize;
/// Length of a default BLAKE2b hash from `crypto_generichash`.
pub const GENERICHASH_LEN: usize = ffi::crypto_generichash_BYTES as usize;

/// The tag libsodium attaches to a secretstream chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamTag {
    /// An ordinary chunk.
    Message,
    /// The last chunk of the stream.
    Final,
}

static INIT: Once = Once::new();

/// Initialises libsodium once. Every wrapper below calls it first.
fn init() {
    INIT.call_once(|| {
        // SAFETY: `sodium_init` takes no arguments and may be called from any thread.
        let rc = unsafe { ffi::sodium_init() };
        assert!(rc >= 0, "libsodium failed to initialise");
    });
}

/// Fills `buf` with random bytes from `randombytes_buf`.
pub fn random_bytes(buf: &mut [u8]) {
    init();
    // SAFETY: `buf` is a valid writable region of `buf.len()` bytes.
    unsafe { ffi::randombytes_buf(buf.as_mut_ptr().cast(), buf.len()) }
}

/// Returns `N` random bytes from `randombytes_buf`.
pub fn random_array<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    random_bytes(&mut out);
    out
}

/// Derives an Ed25519 key pair from a seed with `crypto_sign_seed_keypair`.
///
/// Returns the public key and libsodium's 64-byte secret key.
pub fn sign_seed_keypair(
    seed: &[u8; SIGN_SEED_LEN],
) -> ([u8; SIGN_PUBLIC_KEY_LEN], [u8; SIGN_SECRET_KEY_LEN]) {
    init();
    let mut pk = [0u8; SIGN_PUBLIC_KEY_LEN];
    let mut sk = [0u8; SIGN_SECRET_KEY_LEN];
    // SAFETY: all three pointers reference arrays of exactly the sizes libsodium expects.
    let rc =
        unsafe { ffi::crypto_sign_seed_keypair(pk.as_mut_ptr(), sk.as_mut_ptr(), seed.as_ptr()) };
    assert_eq!(rc, 0, "crypto_sign_seed_keypair failed");
    (pk, sk)
}

/// Signs `message` with `crypto_sign_detached`.
pub fn sign_detached(
    message: &[u8],
    secret_key: &[u8; SIGN_SECRET_KEY_LEN],
) -> [u8; SIGNATURE_LEN] {
    init();
    let mut sig = [0u8; SIGNATURE_LEN];
    // SAFETY: `sig` holds `crypto_sign_BYTES`, `message` is valid for its length, the
    // secret key has the expected size, and a null length pointer is allowed.
    let rc = unsafe {
        ffi::crypto_sign_detached(
            sig.as_mut_ptr(),
            std::ptr::null_mut(),
            message.as_ptr(),
            message.len() as u64,
            secret_key.as_ptr(),
        )
    };
    assert_eq!(rc, 0, "crypto_sign_detached failed");
    sig
}

/// Checks a signature with `crypto_sign_verify_detached`.
#[must_use]
pub fn sign_verify_detached(
    signature: &[u8; SIGNATURE_LEN],
    message: &[u8],
    public_key: &[u8; SIGN_PUBLIC_KEY_LEN],
) -> bool {
    init();
    // SAFETY: the signature and key arrays have the expected sizes and `message` is
    // valid for its length.
    let rc = unsafe {
        ffi::crypto_sign_verify_detached(
            signature.as_ptr(),
            message.as_ptr(),
            message.len() as u64,
            public_key.as_ptr(),
        )
    };
    rc == 0
}

/// Derives a 32-byte sub-key with `crypto_kdf_derive_from_key`.
pub fn kdf_derive_from_key(
    subkey_id: u64,
    context: &[u8; KDF_CONTEXT_LEN],
    key: &[u8; KDF_KEY_LEN],
) -> [u8; 32] {
    init();
    let mut subkey = [0u8; 32];
    // SAFETY: `subkey` is writable for its length, `context` holds exactly
    // `crypto_kdf_CONTEXTBYTES` and `key` holds `crypto_kdf_KEYBYTES`.
    let rc = unsafe {
        ffi::crypto_kdf_derive_from_key(
            subkey.as_mut_ptr(),
            subkey.len(),
            subkey_id,
            context.as_ptr().cast(),
            key.as_ptr(),
        )
    };
    assert_eq!(rc, 0, "crypto_kdf_derive_from_key failed");
    subkey
}

/// Encrypts with `crypto_aead_xchacha20poly1305_ietf_encrypt`.
///
/// Returns the ciphertext followed by the tag.
pub fn aead_encrypt(
    plaintext: &[u8],
    associated_data: &[u8],
    nonce: &[u8; AEAD_NONCE_LEN],
    key: &[u8; AEAD_KEY_LEN],
) -> Vec<u8> {
    init();
    let mut out = vec![0u8; plaintext.len() + AEAD_TAG_LEN];
    let mut out_len: u64 = 0;
    // SAFETY: `out` has room for the plaintext plus the tag, the inputs are valid for
    // their lengths, `nsec` is unused and must be null, and the nonce and key arrays
    // have the expected sizes.
    let rc = unsafe {
        ffi::crypto_aead_xchacha20poly1305_ietf_encrypt(
            out.as_mut_ptr(),
            &mut out_len,
            plaintext.as_ptr(),
            plaintext.len() as u64,
            associated_data.as_ptr(),
            associated_data.len() as u64,
            std::ptr::null(),
            nonce.as_ptr(),
            key.as_ptr(),
        )
    };
    assert_eq!(rc, 0, "crypto_aead_xchacha20poly1305_ietf_encrypt failed");
    out.truncate(out_len as usize);
    out
}

/// Decrypts with `crypto_aead_xchacha20poly1305_ietf_decrypt`.
///
/// Returns `None` when the ciphertext, tag or associated data does not verify.
#[must_use]
pub fn aead_decrypt(
    ciphertext: &[u8],
    associated_data: &[u8],
    nonce: &[u8; AEAD_NONCE_LEN],
    key: &[u8; AEAD_KEY_LEN],
) -> Option<Vec<u8>> {
    init();
    if ciphertext.len() < AEAD_TAG_LEN {
        return None;
    }
    let mut out = vec![0u8; ciphertext.len() - AEAD_TAG_LEN];
    let mut out_len: u64 = 0;
    // SAFETY: `out` has room for the ciphertext minus the tag, the inputs are valid
    // for their lengths, `nsec` is unused and must be null, and the nonce and key
    // arrays have the expected sizes.
    let rc = unsafe {
        ffi::crypto_aead_xchacha20poly1305_ietf_decrypt(
            out.as_mut_ptr(),
            &mut out_len,
            std::ptr::null_mut(),
            ciphertext.as_ptr(),
            ciphertext.len() as u64,
            associated_data.as_ptr(),
            associated_data.len() as u64,
            nonce.as_ptr(),
            key.as_ptr(),
        )
    };
    if rc != 0 {
        out.zeroize();
        return None;
    }
    out.truncate(out_len as usize);
    Some(out)
}

/// The sending half of `crypto_secretstream_xchacha20poly1305`.
pub struct StreamEncryptor {
    state: ffi::crypto_secretstream_xchacha20poly1305_state,
}

impl StreamEncryptor {
    /// Starts a stream with `crypto_secretstream_xchacha20poly1305_init_push`.
    ///
    /// Returns the encryptor and the header that must be stored first.
    pub fn new(key: &[u8; STREAM_KEY_LEN]) -> (Self, [u8; STREAM_HEADER_LEN]) {
        init();
        let mut state = empty_stream_state();
        let mut header = [0u8; STREAM_HEADER_LEN];
        // SAFETY: `state` is a valid state struct, `header` holds
        // `crypto_secretstream_xchacha20poly1305_HEADERBYTES` and the key has the
        // expected size.
        let rc = unsafe {
            ffi::crypto_secretstream_xchacha20poly1305_init_push(
                &mut state,
                header.as_mut_ptr(),
                key.as_ptr(),
            )
        };
        assert_eq!(
            rc, 0,
            "crypto_secretstream_xchacha20poly1305_init_push failed"
        );
        (Self { state }, header)
    }

    /// Encrypts one chunk with `crypto_secretstream_xchacha20poly1305_push`.
    pub fn push(&mut self, chunk: &[u8], tag: StreamTag) -> Vec<u8> {
        let mut out = vec![0u8; chunk.len() + STREAM_CHUNK_OVERHEAD];
        let mut out_len: u64 = 0;
        // SAFETY: `out` has room for the chunk plus the per-chunk overhead, `chunk` is
        // valid for its length, and no associated data is passed.
        let rc = unsafe {
            ffi::crypto_secretstream_xchacha20poly1305_push(
                &mut self.state,
                out.as_mut_ptr(),
                &mut out_len,
                chunk.as_ptr(),
                chunk.len() as u64,
                std::ptr::null(),
                0,
                stream_tag_byte(tag),
            )
        };
        assert_eq!(rc, 0, "crypto_secretstream_xchacha20poly1305_push failed");
        out.truncate(out_len as usize);
        out
    }
}

impl Drop for StreamEncryptor {
    fn drop(&mut self) {
        wipe_stream_state(&mut self.state);
    }
}

/// The receiving half of `crypto_secretstream_xchacha20poly1305`.
pub struct StreamDecryptor {
    state: ffi::crypto_secretstream_xchacha20poly1305_state,
    failed: bool,
}

impl StreamDecryptor {
    /// Starts reading a stream with `crypto_secretstream_xchacha20poly1305_init_pull`.
    ///
    /// Returns `None` when the header is not valid.
    #[must_use]
    pub fn new(header: &[u8; STREAM_HEADER_LEN], key: &[u8; STREAM_KEY_LEN]) -> Option<Self> {
        init();
        let mut state = empty_stream_state();
        // SAFETY: `state` is a valid state struct and the header and key arrays have
        // the expected sizes.
        let rc = unsafe {
            ffi::crypto_secretstream_xchacha20poly1305_init_pull(
                &mut state,
                header.as_ptr(),
                key.as_ptr(),
            )
        };
        if rc == 0 {
            Some(Self {
                state,
                failed: false,
            })
        } else {
            wipe_stream_state(&mut state);
            None
        }
    }

    /// Latches the stream into a failed state and wipes its key state.
    pub(crate) fn fail(&mut self) {
        self.failed = true;
        wipe_stream_state(&mut self.state);
    }

    /// Decrypts one chunk with `crypto_secretstream_xchacha20poly1305_pull`.
    ///
    /// Returns `None` when the chunk does not verify, carries a tag this
    /// protocol does not use, or after the stream has already failed.
    #[must_use]
    pub fn pull(&mut self, chunk: &[u8]) -> Option<(Vec<u8>, StreamTag)> {
        if self.failed || chunk.len() < STREAM_CHUNK_OVERHEAD {
            self.fail();
            return None;
        }
        let mut out = vec![0u8; chunk.len() - STREAM_CHUNK_OVERHEAD];
        let mut out_len: u64 = 0;
        let mut tag: u8 = 0;
        // SAFETY: `out` has room for the chunk minus the per-chunk overhead, `chunk` is
        // valid for its length, and no associated data is passed.
        let rc = unsafe {
            ffi::crypto_secretstream_xchacha20poly1305_pull(
                &mut self.state,
                out.as_mut_ptr(),
                &mut out_len,
                &mut tag,
                chunk.as_ptr(),
                chunk.len() as u64,
                std::ptr::null(),
                0,
            )
        };
        if rc != 0 {
            out.zeroize();
            self.fail();
            return None;
        }
        let tag = if tag == stream_tag_byte(StreamTag::Message) {
            StreamTag::Message
        } else if tag == stream_tag_byte(StreamTag::Final) {
            StreamTag::Final
        } else {
            out.zeroize();
            self.fail();
            return None;
        };
        out.truncate(out_len as usize);
        Some((out, tag))
    }
}

impl Drop for StreamDecryptor {
    fn drop(&mut self) {
        wipe_stream_state(&mut self.state);
    }
}

fn empty_stream_state() -> ffi::crypto_secretstream_xchacha20poly1305_state {
    ffi::crypto_secretstream_xchacha20poly1305_state {
        k: [0; 32],
        nonce: [0; 12],
        _pad: [0; 8],
    }
}

fn wipe_stream_state(state: &mut ffi::crypto_secretstream_xchacha20poly1305_state) {
    state.k.zeroize();
    state.nonce.zeroize();
}

fn stream_tag_byte(tag: StreamTag) -> u8 {
    match tag {
        StreamTag::Message => ffi::crypto_secretstream_xchacha20poly1305_TAG_MESSAGE as u8,
        StreamTag::Final => ffi::crypto_secretstream_xchacha20poly1305_TAG_FINAL as u8,
    }
}

/// Computes a `crypto_auth` tag.
pub fn auth(message: &[u8], key: &[u8; AUTH_KEY_LEN]) -> [u8; AUTH_TAG_LEN] {
    init();
    let mut out = [0u8; AUTH_TAG_LEN];
    // SAFETY: `out` holds `crypto_auth_BYTES`, `message` is valid for its length and
    // the key has the expected size.
    let rc = unsafe {
        ffi::crypto_auth(
            out.as_mut_ptr(),
            message.as_ptr(),
            message.len() as u64,
            key.as_ptr(),
        )
    };
    assert_eq!(rc, 0, "crypto_auth failed");
    out
}

/// Checks a `crypto_auth` tag with `crypto_auth_verify`, in constant time.
#[must_use]
pub fn auth_verify(tag: &[u8; AUTH_TAG_LEN], message: &[u8], key: &[u8; AUTH_KEY_LEN]) -> bool {
    init();
    // SAFETY: the tag and key arrays have the expected sizes and `message` is valid
    // for its length.
    let rc = unsafe {
        ffi::crypto_auth_verify(
            tag.as_ptr(),
            message.as_ptr(),
            message.len() as u64,
            key.as_ptr(),
        )
    };
    rc == 0
}

/// Hashes `data` with `crypto_hash_sha256`.
pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    init();
    let mut out = [0u8; SHA256_LEN];
    // SAFETY: `out` holds `crypto_hash_sha256_BYTES` and `data` is valid for its length.
    let rc = unsafe { ffi::crypto_hash_sha256(out.as_mut_ptr(), data.as_ptr(), data.len() as u64) };
    assert_eq!(rc, 0, "crypto_hash_sha256 failed");
    out
}

/// Hashes `data` with `crypto_generichash` (BLAKE2b), with no key and the default
/// 32-byte output.
pub fn generichash(data: &[u8]) -> [u8; GENERICHASH_LEN] {
    init();
    let mut out = [0u8; GENERICHASH_LEN];
    // SAFETY: `out` is writable for its length, `data` is valid for its length, and a
    // null key of length zero selects the unkeyed hash.
    let rc = unsafe {
        ffi::crypto_generichash(
            out.as_mut_ptr(),
            out.len(),
            data.as_ptr(),
            data.len() as u64,
            std::ptr::null(),
            0,
        )
    };
    assert_eq!(rc, 0, "crypto_generichash failed");
    out
}

/// Compares two byte strings in constant time with `sodium_memcmp`.
///
/// Slices of different lengths are never equal. Only the lengths, which are
/// public, are compared in variable time.
#[must_use]
pub fn memcmp(a: &[u8], b: &[u8]) -> bool {
    init();
    if a.len() != b.len() {
        return false;
    }
    // SAFETY: both slices are valid for `a.len()` bytes, which was just checked to be
    // their common length.
    let rc = unsafe { ffi::sodium_memcmp(a.as_ptr().cast(), b.as_ptr().cast(), a.len()) };
    rc == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        data_encoding::HEXLOWER.decode(s.as_bytes()).unwrap()
    }

    fn hex_array<const N: usize>(s: &str) -> [u8; N] {
        hex(s).try_into().unwrap()
    }

    #[test]
    fn random_bytes_are_not_all_zero_and_differ() {
        let a: [u8; 32] = random_array();
        let b: [u8; 32] = random_array();
        assert_ne!(a, [0u8; 32]);
        assert_ne!(a, b);
    }

    // RFC 8032 section 7.1, test 2.
    const RFC8032_SEED: &str = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";
    const RFC8032_PK: &str = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c";
    const RFC8032_MSG: &str = "72";
    const RFC8032_SIG: &str = "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
                               085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00";

    #[test]
    fn sign_seed_keypair_matches_rfc8032() {
        let (pk, sk) = sign_seed_keypair(&hex_array(RFC8032_SEED));
        assert_eq!(pk.to_vec(), hex(RFC8032_PK));
        assert_eq!(sk[..32].to_vec(), hex(RFC8032_SEED));
        assert_eq!(sk[32..].to_vec(), hex(RFC8032_PK));
    }

    #[test]
    fn sign_detached_matches_rfc8032() {
        let (_, sk) = sign_seed_keypair(&hex_array(RFC8032_SEED));
        let sig = sign_detached(&hex(RFC8032_MSG), &sk);
        assert_eq!(sig.to_vec(), hex(RFC8032_SIG));
    }

    #[test]
    fn sign_verify_accepts_good_and_rejects_changed_input() {
        let pk: [u8; 32] = hex_array(RFC8032_PK);
        let sig: [u8; 64] = hex_array(RFC8032_SIG);
        assert!(sign_verify_detached(&sig, &hex(RFC8032_MSG), &pk));
        assert!(!sign_verify_detached(&sig, &hex("73"), &pk));
        let mut bad_sig = sig;
        bad_sig[0] ^= 1;
        assert!(!sign_verify_detached(&bad_sig, &hex(RFC8032_MSG), &pk));
        let mut bad_pk = pk;
        bad_pk[0] ^= 1;
        assert!(!sign_verify_detached(&sig, &hex(RFC8032_MSG), &bad_pk));
    }

    #[test]
    fn kdf_is_deterministic_and_separates_ids_and_contexts() {
        let key = [7u8; 32];
        let a = kdf_derive_from_key(0, b"hndfbody", &key);
        assert_eq!(a, kdf_derive_from_key(0, b"hndfbody", &key));
        assert_ne!(a, kdf_derive_from_key(1, b"hndfbody", &key));
        assert_ne!(a, kdf_derive_from_key(0, b"hndffile", &key));
        assert_ne!(a, kdf_derive_from_key(0, b"hndfbody", &[8u8; 32]));
    }

    // crypto_kdf is BLAKE2b keyed with the key, with the id as salt and the context
    // as personalisation. The expected value was computed independently with
    // Python: hashlib.blake2b(digest_size=32, key=bytes(range(32)),
    // salt=(0).to_bytes(8, "little") + bytes(8), person=b"KDF test" + bytes(8)).
    #[test]
    fn kdf_matches_known_answer() {
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let out = kdf_derive_from_key(0, b"KDF test", &key);
        assert_eq!(
            out.to_vec(),
            hex("c13fcc2e6cd0cd0f82d93b163a5696c5105378f8c629d36baf3ae0239de9c280")
        );
    }

    // draft-irtf-cfrg-xchacha-03, appendix A.3.1.
    #[test]
    fn aead_matches_xchacha_draft_vector() {
        let plaintext = b"Ladies and Gentlemen of the class of '99: If I could offer you \
only one tip for the future, sunscreen would be it.";
        let ad = hex("50515253c0c1c2c3c4c5c6c7");
        let key: [u8; 32] =
            hex_array("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
        let nonce: [u8; 24] = hex_array("404142434445464748494a4b4c4d4e4f5051525354555657");
        let expected = hex(
            "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb\
             731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452\
             2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9\
             21f9664c97637da9768812f615c68b13b52e\
             c0875924c1c7987947deafd8780acf49",
        );
        let ciphertext = aead_encrypt(plaintext, &ad, &nonce, &key);
        assert_eq!(ciphertext, expected);
        assert_eq!(
            aead_decrypt(&ciphertext, &ad, &nonce, &key).unwrap(),
            plaintext.to_vec()
        );
    }

    #[test]
    fn aead_rejects_changed_ciphertext_ad_nonce_and_key() {
        let key = [1u8; 32];
        let nonce = [2u8; 24];
        let ciphertext = aead_encrypt(b"body", b"msg_id", &nonce, &key);
        assert_eq!(ciphertext.len(), 4 + AEAD_TAG_LEN);

        let mut changed = ciphertext.clone();
        changed[0] ^= 1;
        assert!(aead_decrypt(&changed, b"msg_id", &nonce, &key).is_none());
        assert!(aead_decrypt(&ciphertext, b"msg_other", &nonce, &key).is_none());
        assert!(aead_decrypt(&ciphertext, b"msg_id", &[3u8; 24], &key).is_none());
        assert!(aead_decrypt(&ciphertext, b"msg_id", &nonce, &[9u8; 32]).is_none());
        assert!(aead_decrypt(&ciphertext[..AEAD_TAG_LEN - 1], b"msg_id", &nonce, &key).is_none());
    }

    #[test]
    fn stream_round_trips_chunks_and_tags() {
        let key = [5u8; 32];
        let (mut enc, header) = StreamEncryptor::new(&key);
        let c1 = enc.push(b"first", StreamTag::Message);
        let c2 = enc.push(b"", StreamTag::Message);
        let c3 = enc.push(b"last", StreamTag::Final);
        assert_eq!(c1.len(), 5 + STREAM_CHUNK_OVERHEAD);

        let mut dec = StreamDecryptor::new(&header, &key).unwrap();
        assert_eq!(
            dec.pull(&c1).unwrap(),
            (b"first".to_vec(), StreamTag::Message)
        );
        assert_eq!(dec.pull(&c2).unwrap(), (Vec::new(), StreamTag::Message));
        assert_eq!(dec.pull(&c3).unwrap(), (b"last".to_vec(), StreamTag::Final));
    }

    #[test]
    fn stream_rejects_reordered_changed_and_wrong_key_chunks() {
        let key = [5u8; 32];
        let (mut enc, header) = StreamEncryptor::new(&key);
        let c1 = enc.push(b"first", StreamTag::Message);
        let c2 = enc.push(b"second", StreamTag::Final);

        let mut dec = StreamDecryptor::new(&header, &key).unwrap();
        assert!(dec.pull(&c2).is_none(), "chunks cannot be reordered");

        let mut dec = StreamDecryptor::new(&header, &key).unwrap();
        let mut changed = c1.clone();
        changed[3] ^= 1;
        assert!(dec.pull(&changed).is_none());

        let mut dec = StreamDecryptor::new(&header, &[6u8; 32]).unwrap();
        assert!(dec.pull(&c1).is_none());

        let mut dec = StreamDecryptor::new(&header, &key).unwrap();
        assert!(dec.pull(&c1[..STREAM_CHUNK_OVERHEAD - 1]).is_none());
    }

    #[test]
    fn stream_decryptor_latches_failed_state_after_error() {
        let key = [5u8; 32];
        let (mut enc, header) = StreamEncryptor::new(&key);
        let c1 = enc.push(b"first", StreamTag::Message);
        let c2 = enc.push(b"second", StreamTag::Final);

        // Authentication failure latches so a later valid chunk is still rejected.
        let mut dec = StreamDecryptor::new(&header, &key).unwrap();
        assert!(dec.pull(&c2).is_none());
        assert!(dec.pull(&c1).is_none());
        assert!(dec.pull(&c2).is_none());

        // Short chunk failure latches.
        let mut dec = StreamDecryptor::new(&header, &key).unwrap();
        assert!(dec.pull(&[0u8; STREAM_CHUNK_OVERHEAD - 1]).is_none());
        assert!(dec.pull(&c1).is_none());

        // Unexpected secretstream tag (REKEY) latches and wipes state.
        let (mut enc_rekey, hdr_rekey) = StreamEncryptor::new(&key);
        let mut rekey_chunk = vec![0u8; 5 + STREAM_CHUNK_OVERHEAD];
        let mut out_len = 0u64;
        let rc = unsafe {
            ffi::crypto_secretstream_xchacha20poly1305_push(
                &mut enc_rekey.state,
                rekey_chunk.as_mut_ptr(),
                &mut out_len,
                b"hello".as_ptr(),
                5,
                std::ptr::null(),
                0,
                ffi::crypto_secretstream_xchacha20poly1305_TAG_REKEY as u8,
            )
        };
        assert_eq!(rc, 0);
        rekey_chunk.truncate(out_len as usize);
        let valid_after = enc_rekey.push(b"world", StreamTag::Final);

        let mut dec = StreamDecryptor::new(&hdr_rekey, &key).unwrap();
        assert!(dec.pull(&rekey_chunk).is_none());
        assert!(dec.pull(&valid_after).is_none());
    }

    // RFC 4231 test case 2 uses HMAC-SHA-512; crypto_auth is HMAC-SHA-512-256,
    // which is that MAC cut to 32 bytes, with libsodium's fixed 32-byte key.
    #[test]
    fn auth_is_hmac_sha512_256() {
        let mut key = [0u8; 32];
        key[..4].copy_from_slice(b"Jefe");
        let tag = auth(b"what do ya want for nothing?", &key);
        assert_eq!(
            tag.to_vec(),
            hex("164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea250554")
        );
        assert!(auth_verify(&tag, b"what do ya want for nothing?", &key));
        assert!(!auth_verify(&tag, b"what do ya want for nothing!", &key));
        let mut bad = tag;
        bad[31] ^= 1;
        assert!(!auth_verify(&bad, b"what do ya want for nothing?", &key));
    }

    #[test]
    fn sha256_matches_fips_180_vector() {
        assert_eq!(
            sha256(b"abc").to_vec(),
            hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(
            sha256(b"").to_vec(),
            hex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
    }

    // RFC 7693 appendix A covers BLAKE2b-512; this is the BLAKE2b-256 of "abc".
    #[test]
    fn generichash_is_blake2b_256() {
        assert_eq!(
            generichash(b"abc").to_vec(),
            hex("bddd813c634239723171ef3fee98579b94964e3bb1cb3e427262c8c068d52319")
        );
    }

    #[test]
    fn memcmp_compares_content_and_length() {
        assert!(memcmp(b"same", b"same"));
        assert!(!memcmp(b"same", b"sane"));
        assert!(!memcmp(b"same", b"same!"));
        assert!(memcmp(b"", b""));
    }
}
