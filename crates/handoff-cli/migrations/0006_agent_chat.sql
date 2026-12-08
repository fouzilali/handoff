-- handoff.md client store, version 6: agent-chat coordination (sections 4, 7,
-- 9, 10).
--
--   * messages.shared: whether an own-account message has `shared: true` in its
--     header (ignored on cross-account messages).
--   * messages.local_target_session: local-only named session return routing
--     for cross-account replies whose `re` was sent from a named session on
--     this device; never written to a wire header.
--   * approved_threads: bounded local continuation leases for own-account
--     threads initiated or continued with `approved: sender` (30 minutes, 20
--     reads).
--   * named_sessions: optional `custom_name` (`HANDOFF_SESSION_NAME`) so each
--     `(place, custom_name)` pair keeps a named session of its own on this
--     device.
ALTER TABLE messages ADD COLUMN shared INTEGER NOT NULL DEFAULT 0 CHECK (shared IN (0, 1));
ALTER TABLE messages ADD COLUMN local_target_session TEXT;

CREATE TABLE approved_threads (
    thread_id       TEXT PRIMARY KEY,
    expires_at      INTEGER NOT NULL,
    remaining_turns INTEGER NOT NULL CHECK (remaining_turns >= 0)
) STRICT;

CREATE TABLE named_sessions_v6 (
    id          TEXT PRIMARY KEY,
    device      TEXT NOT NULL,
    name        TEXT NOT NULL,
    place       TEXT,
    custom_name TEXT CHECK (custom_name IS NULL OR length(custom_name) > 0),
    UNIQUE (device, name)
) STRICT;

INSERT INTO named_sessions_v6 (id, device, name, place, custom_name)
SELECT id, device, name, place, NULL FROM named_sessions;

DROP TABLE named_sessions;
ALTER TABLE named_sessions_v6 RENAME TO named_sessions;

CREATE UNIQUE INDEX named_sessions_place_custom
    ON named_sessions (place, COALESCE(custom_name, ''))
    WHERE place IS NOT NULL;
