"""Independent cross-check of crates/handoff-core/test-vectors.json.

Uses Python's hashlib/hmac and, when installed, the `cryptography` package
(OpenSSL-backed Ed25519 and ChaCha20-Poly1305), none of which share code with
the Rust wrapper under test.
"""
import base64, hashlib, hmac, json, struct, sys

v = json.load(open(sys.argv[1]))
ok = True

def b64d(s):
    return base64.urlsafe_b64decode(s + "=" * (-len(s) % 4))

def b64e(b):
    return base64.urlsafe_b64encode(b).decode().rstrip("=")

def check(name, cond):
    global ok
    print(("ok   " if cond else "FAIL ") + name)
    ok = ok and cond

# Account key text.
seed = bytes.fromhex(v["account_key"]["seed"])
text = "hkey_" + base64.b32encode(seed + hashlib.sha256(seed).digest()[:4]).decode().lower().rstrip("=")
check("account key text", text == v["account_key"]["text"])

# Sub-keys: BLAKE2b keyed, salt = id (LE u64, padded to 16), personal = context padded to 16.
def kdf(key, subkey_id, ctx):
    return hashlib.blake2b(digest_size=32, key=key, salt=struct.pack("<Q", subkey_id) + bytes(8), person=ctx + bytes(8)).digest()

k = bytes.fromhex(v["sub_keys"]["key"])
check("body sub-key", kdf(k, 0, b"hndfbody").hex() == v["sub_keys"]["body_key"])
check("file sub-key 1", kdf(k, 1, b"hndffile").hex() == v["sub_keys"]["file_key_1"])
check("file sub-key 2", kdf(k, 2, b"hndffile").hex() == v["sub_keys"]["file_key_2"])

# Invite id and proofs.
inv = v["invite"]
s = b64d(inv["secret"])
check("invite id", hashlib.blake2b(s, digest_size=32).hexdigest()[:32] == inv["invite_id"])
check("invite link", inv["link"] == f'handoff:invite/{inv["invite_id"]}#{inv["secret"]}')
def mac(ctx, handle, pk):
    return hmac.new(s, f"{ctx}\n{handle}\n{pk}".encode(), hashlib.sha512).digest()[:32]
check("mac_i", b64e(mac("handoff-invite-v1", inv["inviter_handle"], inv["inviter_account_pk"])) == inv["inviter_mac"])
check("mac_a", b64e(mac("handoff-accept-v1", inv["acceptor_handle"], inv["acceptor_account_pk"])) == inv["acceptor_mac"])

# The accept token of an invite, and the hash the inviter uploads.
tok = v["invite_token"]
ts = b64d(tok["secret"])
t = hmac.new(ts, tok["message"].encode(), hashlib.sha512).digest()[:32]
check("accept token message", tok["message"] == "handoff-invite-token-v1" and tok["secret"] == inv["secret"])
check("accept token", b64e(t) == tok["token"])
check("accept token sha256", hashlib.sha256(t).hexdigest() == tok["token_sha256"])

# Hashes named by the envelope.
env = json.loads(v["envelope"]["bytes"])
check("envelope body_sha256", hashlib.sha256(b64d(v["body"]["encrypted"])).hexdigest() == env["body_sha256"])
small = b64d(v["attachments"]["small"]["encrypted"])
check("envelope blob sha256", hashlib.sha256(small).hexdigest() == env["blobs"][0]["sha256"])
check("envelope blob size", len(small) == env["blobs"][0]["size"])
check("attachment plaintext sha256", hashlib.sha256(v["attachments"]["small"]["plaintext"].encode()).hexdigest() == v["attachments"]["small"]["plaintext_sha256"])

# Device lists: each names in prev the SHA-256 of the exact bytes of the list
# with the version before, and version 1 names none (section 4).
dl = v["device_list"]
first_list = json.loads(dl["first_bytes"])
prev_list = json.loads(dl["prev_bytes"])
last_list = json.loads(dl["bytes"])
check("device list versions are 1, 2 and 3", [first_list["version"], prev_list["version"], last_list["version"]] == [1, 2, 3] and dl["version"] == 3)
check("device list version 1 has prev null", "prev" in first_list and first_list["prev"] is None)
check("device list version 2 names version 1", prev_list["prev"] == hashlib.sha256(dl["first_bytes"].encode()).hexdigest())
check("device list version 3 names version 2", last_list["prev"] == hashlib.sha256(dl["prev_bytes"].encode()).hexdigest())
check("device list prev_sha256", dl["prev_sha256"] == hashlib.sha256(dl["prev_bytes"].encode()).hexdigest())
check("device list member order", list(last_list.keys()) == ["v", "handle", "account_pk", "version", "prev", "devices", "issued_at"])

# Request signed bytes.
for name, r in v["requests"].items():
    expect = "\n".join(["handoff-req-v1", r["method"], r["path"], str(r["ts"]), hashlib.sha256(r["body"].encode()).hexdigest()])
    check(f"request {name} signed bytes", expect == r["signed_bytes"])

try:
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
except Exception as e:  # pragma: no cover
    print("skip (no cryptography package):", e)
    sys.exit(0 if ok else 1)

def pk_of(seed_hex):
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(seed_hex))
    return key, key.public_key().public_bytes(serialization.Encoding.Raw, serialization.PublicFormat.Raw)

def sig_ok(seed_hex, context, data, sig_b64):
    key, _ = pk_of(seed_hex)
    return b64e(key.sign(context.encode() + b"\n" + data)) == sig_b64

_, account_pk = pk_of(v["account_key"]["seed"])
check("account_pk", b64e(account_pk) == v["account_key"]["account_pk"])
check("device list signature", sig_ok(v["device_list"]["account_seed"], "handoff-devlist-v1", v["device_list"]["bytes"].encode(), v["device_list"]["sig"]))
check("device list signature, version 2", sig_ok(v["device_list"]["account_seed"], "handoff-devlist-v1", v["device_list"]["prev_bytes"].encode(), v["device_list"]["prev_sig"]))
check("device list signature, version 1", sig_ok(v["device_list"]["account_seed"], "handoff-devlist-v1", v["device_list"]["first_bytes"].encode(), v["device_list"]["first_sig"]))
check("envelope signature", sig_ok(v["envelope"]["device_seed"], "handoff-msg-v1", v["envelope"]["bytes"].encode(), v["envelope"]["sig"]))
check("pin signature", sig_ok(v["pin"]["device_seed"], "handoff-pin-v1", v["pin"]["bytes"].encode(), v["pin"]["sig"]))
rem = v["removal"]
check("removal signature", sig_ok(rem["device_seed"], "handoff-unpin-v1", rem["bytes"].encode(), rem["sig"]))
check("removal record", json.loads(rem["bytes"]) == {"owner": "finley", "contact": rem["contact"], "removed_at": rem["removed_at"]})
check("removal as it travels", json.loads(rem["travels_as"]) == {"removal": b64e(rem["bytes"].encode()), "sig": rem["sig"], "signer": rem["signer"]})
check("prekey upload signature", sig_ok(v["prekey_upload"]["device_seed"], "handoff-otk-v1", v["prekey_upload"]["bytes"].encode(), v["prekey_upload"]["sig"]))
for name, r in v["requests"].items():
    key, _ = pk_of(r["seed"])
    sig = b64e(key.sign(r["signed_bytes"].encode()))
    check(f"request {name} signature", f'sig="{sig}"' in r["header"])

# XChaCha20-Poly1305 from ChaCha20-Poly1305 (IETF) plus HChaCha20, as in draft-irtf-cfrg-xchacha.
def rotl(x, n):
    return ((x << n) & 0xffffffff) | (x >> (32 - n))

def hchacha20(key, nonce16):
    st = list(struct.unpack("<4I", b"expand 32-byte k")) + list(struct.unpack("<8I", key)) + list(struct.unpack("<4I", nonce16))
    def qr(a, b, c, d):
        st[a] = (st[a] + st[b]) & 0xffffffff; st[d] = rotl(st[d] ^ st[a], 16)
        st[c] = (st[c] + st[d]) & 0xffffffff; st[b] = rotl(st[b] ^ st[c], 12)
        st[a] = (st[a] + st[b]) & 0xffffffff; st[d] = rotl(st[d] ^ st[a], 8)
        st[c] = (st[c] + st[d]) & 0xffffffff; st[b] = rotl(st[b] ^ st[c], 7)
    for _ in range(10):
        qr(0, 4, 8, 12); qr(1, 5, 9, 13); qr(2, 6, 10, 14); qr(3, 7, 11, 15)
        qr(0, 5, 10, 15); qr(1, 6, 11, 12); qr(2, 7, 8, 13); qr(3, 4, 9, 14)
    return struct.pack("<8I", *(st[0:4] + st[12:16]))

def xchacha_encrypt(key, nonce24, plaintext, ad):
    subkey = hchacha20(key, nonce24[:16])
    return ChaCha20Poly1305(subkey).encrypt(bytes(4) + nonce24[16:], plaintext, ad)

body = v["body"]
nonce = bytes.fromhex(body["nonce"])
body_key = kdf(bytes.fromhex(body["key"]), 0, b"hndfbody")
ct = xchacha_encrypt(body_key, nonce, v["message"]["markdown"].encode(), body["id"].encode())
check("encrypted body (nonce || XChaCha20-Poly1305)", b64e(nonce + ct) == body["encrypted"])

# A message file whose header names a target and a return address (sections 5 and 7).
# The three fields are in the encrypted body only.
t = v["targeted_message"]
t_nonce = bytes.fromhex(t["nonce"])
t_key = kdf(bytes.fromhex(t["key"]), 0, b"hndfbody")
t_ct = xchacha_encrypt(t_key, t_nonce, t["markdown"].encode(), t["id"].encode())
check("targeted message body (nonce || XChaCha20-Poly1305)", b64e(t_nonce + t_ct) == t["encrypted"])
t_header = t["markdown"].split("---\n")[1]
check("targeted message header names its target and its return address",
      "to_device: %s\n" % t["to_device"] in t_header
      and 'to_session: "%s"\n' % t["to_session"] in t_header
      and 'from_session: "%s"\n' % t["from_session"] in t_header
      and t["markdown"].endswith("---\n\n" + t["body"]))

# A message file whose header says that a person approved it where it was sent
# (sections 5 and 7). The field is in the encrypted body only.
a = v["approved_message"]
a_nonce = bytes.fromhex(a["nonce"])
a_key = kdf(bytes.fromhex(a["key"]), 0, b"hndfbody")
a_ct = xchacha_encrypt(a_key, a_nonce, a["markdown"].encode(), a["id"].encode())
check("approved message body (nonce || XChaCha20-Poly1305)", b64e(a_nonce + a_ct) == a["encrypted"])
a_header = a["markdown"].split("---\n")[1]
check("approved message header names its device and its approval, to the sender's own account",
      "to_device: %s\n" % a["to_device"] in a_header
      and "approved: %s\n" % a["approved"] in a_header
      and "from: finley@hub.example\nto: finley@hub.example\n" in a_header
      and a["markdown"].endswith("---\n\n" + a["body"]))

# secretstream decrypt of the small attachment, re-implemented from the libsodium construction.
def secretstream_decrypt(key, data):
    header, rest = data[:24], data[24:]
    k = hchacha20(key, header[:16])
    counter = 1
    inonce = header[16:24]
    out = b""
    pos = 0
    final = False
    while pos < len(rest):
        chunk = rest[pos:pos + 65536 + 17]
        pos += len(chunk)
        nonce12 = struct.pack("<I", counter) + inonce
        from cryptography.hazmat.primitives.ciphers import Cipher, algorithms
        from cryptography.hazmat.primitives import poly1305
        def stream(block_counter, length):
            c = Cipher(algorithms.ChaCha20(k, struct.pack("<I", block_counter) + nonce12), mode=None).encryptor()
            return c.update(bytes(length))
        poly_key = stream(0, 32)
        mlen = len(chunk) - 17
        enc_tag_block = chunk[:1]
        c = chunk[1:1 + mlen]
        macv = chunk[1 + mlen:]
        block = bytes([enc_tag_block[0]]) + bytes(63)
        block0 = bytes(a ^ b for a, b in zip(block, stream(1, 64)))
        tag = block0[0]
        # MAC input: pad16(ad) || encrypted tag block (64) || c || pad16(64 + mlen) || adlen || 64 + mlen
        enc_block = bytes([enc_tag_block[0]]) + stream(1, 64)[1:]
        p = poly1305.Poly1305(poly_key)
        p.update(enc_block)
        p.update(c)
        p.update(bytes((0x10 - 64 + mlen) & 0xf))
        p.update(struct.pack("<Q", 0))
        p.update(struct.pack("<Q", 64 + mlen))
        mac_calc = p.finalize()
        if mac_calc != macv:
            return None
        m = bytes(a ^ b for a, b in zip(c, stream(2, mlen))) if mlen else b""
        out += m
        # nonce update: inonce ^= mac[:8]; counter += 1
        inonce = bytes(a ^ b for a, b in zip(inonce, macv[:8]))
        counter += 1
        final = tag == 3
        if (mlen < 65536) != final:
            return None
    return out if final else None

for name in ["small", "two_chunks"]:
    a = v["attachments"][name]
    file_key = kdf(bytes.fromhex(v["attachments"]["key"]), a["index"], b"hndffile")
    plain = secretstream_decrypt(file_key, b64d(a["encrypted"]))
    check(f"attachment {name} decrypts with an independent secretstream", plain is not None and hashlib.sha256(plain).hexdigest() == a["plaintext_sha256"])

a = v["attachment_exact_chunk"]
file_key = kdf(bytes.fromhex(a["key"]), a["index"], b"hndffile")
encrypted = b64d(a["encrypted"])
plain = secretstream_decrypt(file_key, encrypted)
check("attachment of exactly 64 KiB decrypts and ends with an empty FINAL chunk",
      plain is not None and len(plain) == 65536 and hashlib.sha256(plain).hexdigest() == a["plaintext_sha256"]
      and len(encrypted) == 24 + 65536 + 17 + 17)

r = v["reply_envelope"]
check("reply envelope signature", sig_ok(r["device_seed"], "handoff-msg-v1", r["bytes"].encode(), r["sig"]))
reply = json.loads(r["bytes"])
check("reply envelope carries re and status", reply["re"] == r["re"] and reply["status"] == r["status"] and reply["thread"] == r["re"])

sys.exit(0 if ok else 1)
