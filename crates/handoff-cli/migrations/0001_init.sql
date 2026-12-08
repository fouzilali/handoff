-- handoff.md client store, version 1 (section 9: "All state lives in store.db").
--
-- Only the daemon opens this file, through a single connection, so ratchet
-- state has one writer (section 6, "One writer").
--
-- Conventions
--
--   * Times are Unix seconds. The one exception is outbox.next_attempt_at,
--     which is Unix milliseconds.
--   * Ids, handles, addresses and states are the text of sections 4 to 7.
--   * A signed object (device list, pin, envelope) is stored as the exact
--     bytes that were signed, with its signature beside it, so that it can be
--     verified again whenever it is read.
--   * A column named `sealed`, and the two key columns of device_account,
--     hold a value encrypted under the storage key (section 9, "Daemon"): a
--     random 24-byte nonce, then the output of
--     crypto_aead_xchacha20poly1305_ietf_encrypt, with the name of the value's
--     slot as associated data. Each table names the slot of its values. A
--     value copied into another row therefore does not open there.
--   * Nothing else is encrypted. A subject is plain text, because a notice
--     shows it before the message is accepted (section 10). It is never
--     written to a log.
--   * Of what a message says, only the subject is kept in the clear, and the
--     sizes of its files. The names of the files, their hashes and the body
--     are never in this file in the clear. Section 9, "Rules", has a device
--     keep only the id, sender, subject and sizes of a message in state/
--     before it is accepted, and this file keeps no more of a message it
--     received. A message this device is still sending is in outbox.body, as
--     encrypted as it goes to the hub.
--   * The connection runs with secure_delete on and a rollback journal. A
--     value that is deleted or replaced is overwritten with zeros in this
--     file, and no older copy of a page is kept in a file beside it. A
--     transaction that deleted a message key or removed a ratchet record
--     also writes the two tables of values that get deleted or replaced,
--     message_keys and ratchet_records, anew. The comment on message_keys
--     says why.

-- Proof that this file belongs to the storage key in use. `sealed` is the
-- text "handoff.md store", sealed for the slot "store/key-check". A storage
-- key that cannot open it is refused when the store is opened.
CREATE TABLE storage_key_check (
    id      INTEGER PRIMARY KEY CHECK (id = 1),
    sealed  BLOB NOT NULL
) STRICT;

-- The device's own private keys (section 4, "Device"). At most one row, which
-- is never replaced.
--
--   sign_seed  The 32-byte seed of the device's Ed25519 signing key, whose
--              public half is `sign_pk`. Sealed for "account/sign-seed".
--   identity   The device's libsignal identity key pair, whose public half is
--              `box_pk`, in libsignal's serialisation. Sealed for
--              "account/identity".
CREATE TABLE device_account (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    sign_seed  BLOB NOT NULL,
    identity   BLOB NOT NULL
) STRICT;

-- The account this device belongs to (section 4, "Device list"). At most one
-- row, which is never replaced.
--
--   account_pk  The account's public key, 32 bytes: the pin for the own
--               account. The device learns it once, at setup, as the public
--               half of the account key that signed the first device list
--               this device was on. Every device list of the own account is
--               verified against it.
CREATE TABLE own_account (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    account_pk  BLOB NOT NULL
) STRICT;

-- Small named values the daemon keeps: cursors, counters, marks.
CREATE TABLE meta (
    name   TEXT PRIMARY KEY,
    value  TEXT NOT NULL
) STRICT;

-- The last verified device list of the own account and of each contact
-- (section 4, "Device list").
--
--   list, sig        The exact JSON bytes and the account key's signature.
--   highest_version  The highest version ever stored for this handle. It
--                    never goes down. A client refuses a list with a lower
--                    version (section 11, requirement 4), and the store does
--                    not put one in the place of the list it holds.
CREATE TABLE device_lists (
    handle           TEXT PRIMARY KEY,
    list             BLOB NOT NULL,
    sig              BLOB NOT NULL,
    highest_version  INTEGER NOT NULL
) STRICT;

-- Contacts: the accounts whose account public key this account has verified
-- (section 4, "Contacts").
--
--   account_pk                The pinned account public key, 32 bytes.
--   pin, pin_sig, pin_signer  The signed pin: the exact JSON bytes, the
--                             signature, and the id of the device that made it.
--   pinned_at                 When the key was verified: the pin's created_at.
CREATE TABLE contacts (
    handle      TEXT PRIMARY KEY,
    account_pk  BLOB NOT NULL,
    pin         BLOB NOT NULL,
    pin_sig     BLOB NOT NULL,
    pin_signer  TEXT NOT NULL,
    pinned_at   INTEGER NOT NULL
) STRICT;

-- One row for each message this device knows, received or sent. The row
-- stays when the message closes. Only its key, in message_keys, is deleted.
--
--   id, thread, re, status  As in the envelope (section 6).
--   direction        'incoming': from another account to this one.
--                    'sent': from this account to another one.
--                    'own': from this account to itself, which is both a sent
--                    message and one its other sessions may accept
--                    (section 7, "Own sessions").
--   peer             The other party's address: the sender of an incoming
--                    message, the recipient of a sent one, the own address
--                    for 'own'.
--   from_device      The device that signed the envelope.
--   subject          The subject line, as in the header.
--   created_at, expires_at  As in the envelope.
--   attachment_sizes  A JSON array of numbers: the size in bytes of each
--                    file's plaintext, in the order of the header. A notice
--                    and the inbox show how many files there are and their
--                    total size (section 10). Names and hashes are not kept.
--   envelope, sig    The exact envelope bytes and the sending device's
--                    signature.
--   hub_state        The message's state on the hub (section 7): 'waiting',
--                    'claimed', 'done', 'declined', 'failed', 'cancelled' or
--                    'expired'.
--   delivered        1 once a device of the recipient has acknowledged it.
--   phase            Where the message stands on this device.
--                    'pending': known, and not accepted here.
--                    'accepted': a person approved it here and its content was
--                    written to inbox/.
--                    'closed': it reached a final state.
--                    'rejected': it failed a check of section 6 on receipt and
--                    is never shown.
--   held_by          Who holds the message on this device: NULL for nobody,
--                    'device' for a claim made from the terminal, or the id
--                    of the session that holds it ('ses_...').
--   sent_by_session  For a message of direction 'own' sent from this device:
--                    the session that sent it, which is not offered its own
--                    message.
CREATE TABLE messages (
    id               TEXT PRIMARY KEY,
    thread           TEXT NOT NULL,
    re               TEXT,
    status           TEXT,
    direction        TEXT NOT NULL CHECK (direction IN ('incoming', 'sent', 'own')),
    peer             TEXT NOT NULL,
    from_device      TEXT NOT NULL,
    subject          TEXT NOT NULL,
    created_at       INTEGER NOT NULL,
    expires_at       INTEGER NOT NULL,
    attachment_sizes TEXT NOT NULL,
    envelope         BLOB NOT NULL,
    sig              BLOB NOT NULL,
    hub_state        TEXT NOT NULL,
    delivered        INTEGER NOT NULL CHECK (delivered IN (0, 1)),
    phase            TEXT NOT NULL CHECK (phase IN ('pending', 'accepted', 'closed', 'rejected')),
    held_by          TEXT,
    sent_by_session  TEXT
) STRICT;
-- Section 8, "No ordering promise": messages are listed by created_at, then id.
CREATE INDEX messages_by_time ON messages (created_at, id);
CREATE INDEX messages_by_thread ON messages (thread, created_at, id);

-- The message key K of each message that is not closed yet (section 6,
-- "Decrypt once" and "Sending"). The row is deleted when the message is
-- closed, declined, cancelled or expired, while the row in messages stays.
--
--   message_id  The id of a row in messages. The store checks that when it
--               adds a key. It is deliberately not a foreign key: see below.
--   sealed      The 32 bytes of K, sealed for "message-key/<message id>".
--
-- This table and ratchet_records have no foreign key and no trigger, and
-- must not get one. A transaction that deleted a message key or removed a
-- ratchet record writes both tables anew before it commits: it empties each
-- with a DELETE that has no WHERE and puts the current rows back. SQLite
-- clears such a table in one
-- step, zeroing every page of it, only when the table has no foreign key and
-- no trigger. Rows deleted one by one would leave the unused gaps of the
-- pages as they were, and secure_delete does not clear those gaps either: a
-- copy of a value can stay in one when SQLite rebuilds a page. Emptying the
-- whole table is what makes sure that no deleted key and no earlier ratchet
-- record is left anywhere in the file.
CREATE TABLE message_keys (
    message_id  TEXT PRIMARY KEY,
    sealed      BLOB NOT NULL
) STRICT;

-- Messages the hub has not accepted yet (section 8, "Sender retries").
--
--   body             The exact request body to post to /v1/messages.
--   attempts         How often posting it has failed.
--   next_attempt_at  When to try again, in Unix milliseconds.
--   last_error       The reason code of the last failure. Never content.
CREATE TABLE outbox (
    message_id       TEXT PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
    body             BLOB NOT NULL,
    attempts         INTEGER NOT NULL,
    next_attempt_at  INTEGER NOT NULL,
    last_error       TEXT
) STRICT;

-- How many fresh keys this device has sent to one device for one message
-- after a broken session: at most 3 (section 6, "Broken sessions").
CREATE TABLE rekeys (
    message_id  TEXT NOT NULL REFERENCES messages (id) ON DELETE CASCADE,
    device_id   TEXT NOT NULL,
    sent        INTEGER NOT NULL CHECK (sent BETWEEN 1 AND 3),
    PRIMARY KEY (message_id, device_id)
) STRICT;

-- Ratchet state, as handoff-session's RatchetStore keeps it (section 6,
-- "Ratchet sessions").
--
--   kind    The record kind's stable name: 'session', 'prekey',
--           'signed_prekey', 'kyber_prekey', 'last_resort_kyber_prekey',
--           'used_last_resort' or 'counter'.
--   key     The record's key within its kind. For a session it is
--           "<handle>/<device id>" of the other device.
--   sealed  The record, sealed for "ratchet/<kind>/<key>".
--
-- No foreign key and no trigger: see message_keys.
CREATE TABLE ratchet_records (
    kind    TEXT NOT NULL,
    key     TEXT NOT NULL,
    sealed  BLOB NOT NULL,
    PRIMARY KEY (kind, key)
) STRICT;
