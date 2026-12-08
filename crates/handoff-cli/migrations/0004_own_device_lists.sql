-- handoff.md client store, version 4: every version of the own account's
-- device list (section 4, Device list).
--
-- A device keeps every version of its own account's list that it has
-- accepted. When the hub serves an older version than the device holds, as
-- after the hub was restored from an older copy of its database, the device
-- publishes again, in order, every version after the one the hub serves.
-- `device_lists` holds only the current list of each account, so the own
-- account's versions are kept here as well.
--
--   version  The list's version. Each is kept once, as first accepted.
--   list     The exact JSON bytes the account key signed.
--   sig      The account key's signature over them, as received.
CREATE TABLE own_device_lists (
    version  INTEGER PRIMARY KEY,
    list     BLOB NOT NULL,
    sig      BLOB NOT NULL
) STRICT;
