//! What this device knows of the copy of an accepted message in `inbox/`
//! (section 9, `show` and `clean`): the SHA-256 of the `message.md` that the
//! accept wrote, and whether `handoff clean` deleted the folder.

use handoff_core::encoding::Sha256Hex;
use handoff_core::ids::MessageId;

use super::{StoreError, Tx, column, corrupt};

/// The record of one message's copy in `inbox/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxCopy {
    /// The SHA-256 of the `message.md` the accept wrote. `None` for a
    /// message accepted before this device recorded one.
    pub sha256: Option<Sha256Hex>,
    /// True when `handoff clean` deleted the message's folder.
    pub cleaned: bool,
}

impl Tx {
    /// Records the SHA-256 of the `message.md` an accept is about to put in
    /// its place, for a message the store has. It replaces what was
    /// recorded before, and the message counts as not cleaned.
    pub async fn record_inbox_copy(
        &mut self,
        id: &MessageId,
        sha256: &Sha256Hex,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO inbox_copies (message_id, sha256, cleaned) VALUES ($1, $2, 0) \
             ON CONFLICT (message_id) DO UPDATE SET sha256 = excluded.sha256, cleaned = 0",
        )
        .bind(id.as_str())
        .bind(sha256.0.as_slice())
        .execute(self.conn.get()?)
        .await?;
        Ok(())
    }

    /// Records that `handoff clean` is deleting the folder of a message
    /// the store has. The hash stays, so that a folder that could not be
    /// deleted is still checked against it.
    pub async fn mark_inbox_copy_cleaned(&mut self, id: &MessageId) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO inbox_copies (message_id, sha256, cleaned) VALUES ($1, NULL, 1) \
             ON CONFLICT (message_id) DO UPDATE SET cleaned = 1",
        )
        .bind(id.as_str())
        .execute(self.conn.get()?)
        .await?;
        Ok(())
    }

    /// What is recorded of a message's copy, if anything is.
    pub async fn inbox_copy(&mut self, id: &MessageId) -> Result<Option<InboxCopy>, StoreError> {
        let what = "the record of a copy in the inbox";
        let row = sqlx::query("SELECT sha256, cleaned FROM inbox_copies WHERE message_id = $1")
            .bind(id.as_str())
            .fetch_optional(self.conn.get()?)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let sha256: Option<Vec<u8>> = column(&row, "sha256", what)?;
        let cleaned: i64 = column(&row, "cleaned", what)?;
        let sha256 = sha256
            .map(|bytes| <[u8; 32]>::try_from(bytes.as_slice()).map(Sha256Hex))
            .transpose()
            .map_err(|_| corrupt(what))?;
        Ok(Some(InboxCopy {
            sha256,
            cleaned: cleaned != 0,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Direction;
    use super::super::testing::*;
    use super::*;

    #[tokio::test]
    async fn a_hash_is_recorded_and_replaced_and_a_cleaned_folder_is_noted() {
        let test = TestStore::new().await;
        let (alice, bob) = (Party::new("alice"), Party::new("bobby"));
        let mut tx = test.store.begin().await.unwrap();
        let first = message(&alice, &bob, Direction::Incoming, 1, "2026-11-23T10:15:00Z");
        let second = message(&alice, &bob, Direction::Incoming, 2, "2026-11-23T10:16:00Z");
        tx.insert_message(&first).await.unwrap();
        tx.insert_message(&second).await.unwrap();

        assert_eq!(tx.inbox_copy(&first.id).await.unwrap(), None);
        let hash = Sha256Hex::of(b"---\nid: one\n---\n\nThe body.\n");
        tx.record_inbox_copy(&first.id, &hash).await.unwrap();
        assert_eq!(
            tx.inbox_copy(&first.id).await.unwrap(),
            Some(InboxCopy {
                sha256: Some(hash),
                cleaned: false
            })
        );
        let other = Sha256Hex::of(b"another file");
        tx.record_inbox_copy(&first.id, &other).await.unwrap();
        assert_eq!(
            tx.inbox_copy(&first.id).await.unwrap().unwrap().sha256,
            Some(other)
        );
        assert_eq!(tx.inbox_copy(&second.id).await.unwrap(), None);

        // Cleaned: noted, also for a message that had no hash, and the hash
        // stays.
        tx.mark_inbox_copy_cleaned(&first.id).await.unwrap();
        tx.mark_inbox_copy_cleaned(&second.id).await.unwrap();
        tx.commit().await.unwrap();
        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        for (id, sha256) in [(&first.id, Some(other)), (&second.id, None)] {
            assert_eq!(
                tx.inbox_copy(id).await.unwrap(),
                Some(InboxCopy {
                    sha256,
                    cleaned: true
                })
            );
        }
        // An accept afterwards counts again.
        tx.record_inbox_copy(&first.id, &hash).await.unwrap();
        assert_eq!(
            tx.inbox_copy(&first.id).await.unwrap(),
            Some(InboxCopy {
                sha256: Some(hash),
                cleaned: false
            })
        );
    }

    #[tokio::test]
    async fn nothing_is_recorded_for_a_message_the_store_does_not_have() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        let hash = Sha256Hex::of(b"x");
        assert!(
            tx.record_inbox_copy(&message_id(9), &hash).await.is_err(),
            "the message must be in the store"
        );
    }
}
