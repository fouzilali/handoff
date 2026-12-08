//! The names of the slots that values in `store.db` are sealed for.
//!
//! Section 9: each value is encrypted "with the name of its slot as associated
//! data, so a value cannot be moved to another slot". A slot's name therefore
//! says exactly which value of which row it is. The names start with four
//! different words, and within each the rest of the name identifies one row,
//! so no two values ever share a slot.

use handoff_core::ids::MessageId;
use handoff_session::RecordKind;

/// The value that proves the file belongs to the storage key in use.
pub(super) const KEY_CHECK: &str = "store/key-check";

/// The seed of the device's signing key.
pub(super) const SIGN_SEED: &str = "account/sign-seed";

/// The device's libsignal identity key pair.
pub(super) const IDENTITY: &str = "account/identity";

/// The message key of one message.
pub(super) fn message_key(id: &MessageId) -> String {
    format!("message-key/{id}")
}

/// One ratchet record. The name holds the record's kind and its key, so a
/// record cannot stand in for one of another kind or for another device.
///
/// No kind's name contains a slash, so the kind ends at the second slash and
/// everything after it is the key: two different records never get one name.
pub(super) fn ratchet(kind: RecordKind, key: &str) -> String {
    format!("ratchet/{}/{key}", kind.as_str())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn slot_names_say_what_they_hold() {
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        assert_eq!(KEY_CHECK, "store/key-check");
        assert_eq!(SIGN_SEED, "account/sign-seed");
        assert_eq!(IDENTITY, "account/identity");
        assert_eq!(
            message_key(&id),
            "message-key/msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV"
        );
        assert_eq!(
            ratchet(RecordKind::Session, "finley/dev_7k2m9q4x1c8p"),
            "ratchet/session/finley/dev_7k2m9q4x1c8p"
        );
        assert_eq!(ratchet(RecordKind::PreKey, "17"), "ratchet/prekey/17");
    }

    #[test]
    fn a_ratchet_slot_binds_the_kind_and_the_key_and_no_two_records_share_one() {
        for kind in RecordKind::ALL {
            assert!(
                !kind.as_str().contains('/'),
                "{kind:?}: the kind must end at the second slash"
            );
        }

        // Keys that could be confused if the name were built carelessly: the
        // same id under every kind, keys with slashes, and the empty key.
        let keys = ["17", "1", "7", "", "/", "a/b", "session/17", "prekey/17"];
        let mut names = BTreeSet::new();
        for kind in RecordKind::ALL {
            for key in keys {
                assert!(
                    names.insert(ratchet(kind, key)),
                    "{kind:?} {key:?} shares a slot with another record"
                );
            }
        }
        assert_eq!(names.len(), RecordKind::ALL.len() * keys.len());
    }

    #[test]
    fn slots_of_different_tables_never_collide() {
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        let fixed = [KEY_CHECK, SIGN_SEED, IDENTITY];
        let message = message_key(&id);
        for name in fixed {
            assert!(!name.starts_with("ratchet/"));
            assert!(!name.starts_with("message-key/"));
        }
        assert!(!message.starts_with("ratchet/"));
        // Whatever a ratchet key holds, its slot stays among the ratchet slots.
        for key in ["../account/sign-seed", "message-key/x", "store/key-check"] {
            for kind in RecordKind::ALL {
                let name = ratchet(kind, key);
                assert!(name.starts_with("ratchet/"));
                assert!(!fixed.contains(&name.as_str()));
                assert_ne!(name, message);
            }
        }
    }
}
