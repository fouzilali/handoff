-- handoff.md client store, version 4: what this device knows of the copy of
-- an accepted message in inbox/ (section 9, `show` and `clean`).
--
--   message_id  The id of a row in messages that was accepted on this device.
--   sha256      The SHA-256 of the message.md that the accept wrote, taken
--               from the bytes in memory before the folder was put in its
--               place. `show` refuses a message whose message.md no longer
--               has it. NULL for a message accepted before this version.
--   cleaned     1 when `handoff clean` deleted the message's folder in
--               inbox/, so that `show` can say so. An accept writes 0.
--
-- Like a subject, the hash is plain text here. It is never written to a log.
CREATE TABLE inbox_copies (
    message_id  TEXT PRIMARY KEY REFERENCES messages (id) ON DELETE CASCADE,
    sha256      BLOB CHECK (sha256 IS NULL OR length(sha256) = 32),
    cleaned     INTEGER NOT NULL DEFAULT 0 CHECK (cleaned IN (0, 1))
) STRICT;
