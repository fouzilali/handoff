-- handoff.md client store, version 3: named sessions (section 4, Named
-- sessions).
--
-- A named session is one working folder of one device. Its sessions come and
-- go, and it stays. This device keeps the named sessions it made, and every
-- named session of the account's other devices that it has seen among the
-- account's live sessions (section 8, GET /v1/sessions).
--
--   id      `sid_` and 12 characters from a-z and 0-9.
--   device  The device the named session is on.
--   name    Its name in address form, as in `api`. Chosen once and kept. No
--           two named sessions of one device have one name.
--   place   For a named session this device made: the absolute path of its
--           folder, or `chat:` and the session id of a chat on the web
--           device (section 14, Sessions). NULL for one seen on another
--           device.
--
-- To and from_session of messages hold these ids from this version on
-- (section 5). Like a subject, a folder's path is plain text here, and it is
-- never written to a log.
CREATE TABLE named_sessions (
    id      TEXT PRIMARY KEY,
    device  TEXT NOT NULL,
    name    TEXT NOT NULL,
    place   TEXT UNIQUE,
    UNIQUE (device, name)
) STRICT;
