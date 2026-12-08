-- handoff.md client store, version 2: targets (section 7, Targets).
--
-- A message may name the one device of the recipient it is meant for, and
-- one session on that device by its label, and it may say which session
-- sent it (section 5: to_device, to_session, from_session). The three are
-- in the header of the Markdown file, which this device reads once, when
-- the message arrives or is composed. They are kept here so that the daemon
-- can keep to a target without the message key:
--
--   to_device     The device id the header names, or NULL. A device offers
--                 a message whose to_device is another device to none of
--                 its sessions, and writes no notice for it (section 9,
--                 Rules).
--   to_session    The label the header names, or NULL. On the named device
--                 the message is offered only to sessions with this label.
--                 It is the `only_for` of the message's notice (section 9,
--                 Rules).
--   from_session  The label of the session that sent the message, or NULL.
--                 A reply to a message that had a target goes back to the
--                 device that sent it and to this session (section 7,
--                 Targets).
--
-- A label is the device name plus the base name of a working directory
-- (section 8, Live events). Like the subject it is plain text here, and it
-- is never written to a log.
--
-- Every message stored before this version has no target: all three NULL.
ALTER TABLE messages ADD COLUMN to_device TEXT;
ALTER TABLE messages ADD COLUMN to_session TEXT;
ALTER TABLE messages ADD COLUMN from_session TEXT;
