//! What the daemon still owes the hub: messages not yet accepted (section 8,
//! "Sender retries") and the count of fresh keys sent after a broken session
//! (section 6, "Broken sessions").
//!
//! Times here are Unix milliseconds, because a retry is scheduled with
//! jitter in fractions of a second.

use std::fmt;

use handoff_core::ids::{DeviceId, MessageId};
use sqlx::sqlite::SqliteRow;

use super::{StoreError, Tx, column, corrupt};

/// How many fresh keys a sender gives one device for one message at most
/// (section 6, "Broken sessions": "up to 3 times").
pub const MAX_REKEYS: u32 = 3;

/// A message the hub has not accepted yet.
///
/// `Debug` shows the size of the body, not the body.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    /// The message.
    pub id: MessageId,
    /// The exact request body to post to `/v1/messages`.
    pub body: Vec<u8>,
    /// How often posting it has failed.
    pub attempts: u32,
    /// When to try next, in Unix milliseconds.
    pub next_attempt_at: u64,
    /// The reason code of the last failure, if there was one.
    pub last_error: Option<String>,
}

impl fmt::Debug for OutboxEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboxEntry")
            .field("id", &self.id)
            .field("body_bytes", &self.body.len())
            .field("attempts", &self.attempts)
            .field("next_attempt_at", &self.next_attempt_at)
            .field("last_error", &self.last_error)
            .finish()
    }
}

/// A time in Unix milliseconds, as SQLite stores it.
fn millis(time: u64) -> Result<i64, StoreError> {
    i64::try_from(time).map_err(|_| StoreError::OutOfRange {
        what: "the time of the next attempt",
    })
}

impl Tx {
    /// Queues a message for posting, to be tried first at `next_attempt_at`
    /// (Unix milliseconds). `body` is the exact request body.
    ///
    /// The message must be in the store ([`StoreError::NoSuchMessage`]), and
    /// is queued once: a second entry is refused with
    /// [`StoreError::AlreadyExists`]. Use [`Tx::replace_outbox_body`] for an
    /// envelope that was signed again.
    pub async fn queue_outbox(
        &mut self,
        id: &MessageId,
        body: &[u8],
        next_attempt_at: u64,
    ) -> Result<(), StoreError> {
        let next_attempt_at = millis(next_attempt_at)?;
        self.require_message(id).await?;
        let added = sqlx::query(
            "INSERT INTO outbox (message_id, body, attempts, next_attempt_at, last_error) \
             VALUES ($1, $2, 0, $3, NULL) \
             ON CONFLICT (message_id) DO NOTHING",
        )
        .bind(id.as_str())
        .bind(body)
        .bind(next_attempt_at)
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        if added == 0 {
            return Err(StoreError::AlreadyExists {
                what: "an outbox entry for this message",
            });
        }
        Ok(())
    }

    /// The outbox entry of a message, if it is still queued.
    pub async fn outbox_entry(
        &mut self,
        id: &MessageId,
    ) -> Result<Option<OutboxEntry>, StoreError> {
        let row = sqlx::query(
            "SELECT message_id, body, attempts, next_attempt_at, last_error \
             FROM outbox WHERE message_id = $1",
        )
        .bind(id.as_str())
        .fetch_optional(self.conn.get()?)
        .await?;
        row.as_ref().map(entry_from_row).transpose()
    }

    /// The entries to try now: those whose next attempt is at `now` (Unix
    /// milliseconds) or earlier, the longest overdue first.
    pub async fn outbox_due(&mut self, now: u64) -> Result<Vec<OutboxEntry>, StoreError> {
        let rows = sqlx::query(
            "SELECT message_id, body, attempts, next_attempt_at, last_error \
             FROM outbox WHERE next_attempt_at <= $1 \
             ORDER BY next_attempt_at, message_id",
        )
        .bind(millis(now)?)
        .fetch_all(self.conn.get()?)
        .await?;
        rows.iter().map(entry_from_row).collect()
    }

    /// When the earliest queued entry is to be tried, in Unix milliseconds,
    /// or `None` when the outbox is empty. The daemon sleeps until then.
    pub async fn outbox_next_attempt(&mut self) -> Result<Option<u64>, StoreError> {
        let earliest: Option<i64> = sqlx::query_scalar("SELECT MIN(next_attempt_at) FROM outbox")
            .fetch_one(self.conn.get()?)
            .await?;
        earliest
            .map(|time| u64::try_from(time).map_err(|_| corrupt("outbox entry")))
            .transpose()
    }

    /// Records that posting a message failed: one more attempt, the reason,
    /// and when to try again (Unix milliseconds). Returns whether the message
    /// is queued.
    ///
    /// `error` is a reason code such as the hub's error code. It is stored as
    /// plain text and must hold nothing of the message.
    pub async fn outbox_failed(
        &mut self,
        id: &MessageId,
        error: &str,
        next_attempt_at: u64,
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query(
            "UPDATE outbox SET attempts = attempts + 1, last_error = $2, next_attempt_at = $3 \
             WHERE message_id = $1",
        )
        .bind(id.as_str())
        .bind(error)
        .bind(millis(next_attempt_at)?)
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        Ok(changed > 0)
    }

    /// Replaces the request body of a queued message, for an envelope that
    /// was signed again (section 6, "Sending"). Attempts, the next attempt
    /// and the last error stay. Returns whether the message is queued.
    pub async fn replace_outbox_body(
        &mut self,
        id: &MessageId,
        body: &[u8],
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query("UPDATE outbox SET body = $2 WHERE message_id = $1")
            .bind(id.as_str())
            .bind(body)
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(changed > 0)
    }

    /// Takes a message out of the outbox: the hub accepted it, or it is
    /// given up. Returns whether it was queued. The message itself stays.
    pub async fn remove_outbox(&mut self, id: &MessageId) -> Result<bool, StoreError> {
        let removed = sqlx::query("DELETE FROM outbox WHERE message_id = $1")
            .bind(id.as_str())
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(removed > 0)
    }

    /// How many fresh keys this device has sent to `device` for `message`
    /// after a broken session: 0 to [`MAX_REKEYS`].
    pub async fn rekey_count(
        &mut self,
        message: &MessageId,
        device: &DeviceId,
    ) -> Result<u32, StoreError> {
        let sent: Option<i64> =
            sqlx::query_scalar("SELECT sent FROM rekeys WHERE message_id = $1 AND device_id = $2")
                .bind(message.as_str())
                .bind(device.as_str())
                .fetch_optional(self.conn.get()?)
                .await?;
        u32::try_from(sent.unwrap_or(0)).map_err(|_| corrupt("re-key count"))
    }

    /// Counts one more fresh key sent to `device` for `message`, and returns
    /// the new count. Returns `None`, and counts nothing, when
    /// [`MAX_REKEYS`] were sent already: the sender then gives up on that
    /// device.
    ///
    /// Call it in the transaction that makes the fresh ratchet message, so
    /// that a key is never sent uncounted.
    pub async fn record_rekey(
        &mut self,
        message: &MessageId,
        device: &DeviceId,
    ) -> Result<Option<u32>, StoreError> {
        self.require_message(message).await?;
        // The first key makes the row. A later one raises the count, unless
        // it stands at 3, the limit of section 6, which is MAX_REKEYS: then
        // nothing changes and no row comes back.
        let sent: Option<i64> = sqlx::query_scalar(
            "INSERT INTO rekeys (message_id, device_id, sent) VALUES ($1, $2, 1) \
             ON CONFLICT (message_id, device_id) DO UPDATE SET sent = sent + 1 WHERE sent < 3 \
             RETURNING sent",
        )
        .bind(message.as_str())
        .bind(device.as_str())
        .fetch_optional(self.conn.get()?)
        .await?;
        sent.map(|sent| u32::try_from(sent).map_err(|_| corrupt("re-key count")))
            .transpose()
    }
}

fn entry_from_row(row: &SqliteRow) -> Result<OutboxEntry, StoreError> {
    let what = "outbox entry";
    let id: String = column(row, "message_id", what)?;
    let attempts: i64 = column(row, "attempts", what)?;
    let next_attempt_at: i64 = column(row, "next_attempt_at", what)?;
    Ok(OutboxEntry {
        id: MessageId::parse(&id).map_err(|_| corrupt(what))?,
        body: column(row, "body", what)?,
        attempts: u32::try_from(attempts).map_err(|_| corrupt(what))?,
        next_attempt_at: u64::try_from(next_attempt_at).map_err(|_| corrupt(what))?,
        last_error: column(row, "last_error", what)?,
    })
}

#[cfg(test)]
mod tests {
    use handoff_core::envelope::WireMessage;

    use super::super::testing::*;
    use super::super::{Direction, Message};
    use super::*;

    /// 2026-11-23T10:15:00Z in milliseconds.
    const NOW: u64 = 1_795_428_900_000;

    /// The request body of a message, as the daemon posts it.
    fn body_of(message: &Message) -> Vec<u8> {
        serde_json::to_vec(&WireMessage {
            signed: message.envelope.clone(),
            body: b"the encrypted body".to_vec(),
        })
        .unwrap()
    }

    /// A store with sent messages 1 to `count`, none of them queued.
    async fn store_with_sent(count: u64) -> (TestStore, Vec<Message>) {
        let test = TestStore::new().await;
        let (me, elena) = (Party::new("finley"), Party::new("elena"));
        let mut tx = test.store.begin().await.unwrap();
        let mut messages = Vec::new();
        for n in 1..=count {
            let message = message(&me, &elena, Direction::Sent, n, "2026-11-23T10:15:00Z");
            tx.insert_message(&message).await.unwrap();
            messages.push(message);
        }
        tx.commit().await.unwrap();
        (test, messages)
    }

    fn ids(entries: &[OutboxEntry]) -> Vec<u64> {
        entries.iter().map(|entry| number_of(&entry.id)).collect()
    }

    #[tokio::test]
    async fn the_outbox_is_empty_at_first() {
        let (test, messages) = store_with_sent(1).await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.outbox_entry(&messages[0].id).await.unwrap(), None);
        assert!(tx.outbox_due(u64::MAX / 4).await.unwrap().is_empty());
        assert_eq!(tx.outbox_next_attempt().await.unwrap(), None);
        assert!(!tx.remove_outbox(&messages[0].id).await.unwrap());
    }

    #[tokio::test]
    async fn a_queued_message_keeps_the_exact_request_body_across_a_restart() {
        let (test, messages) = store_with_sent(2).await;
        let body = body_of(&messages[0]);
        // A body near the largest the hub accepts.
        let large: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
        let mut tx = test.store.begin().await.unwrap();
        tx.queue_outbox(&messages[0].id, &body, NOW).await.unwrap();
        tx.queue_outbox(&messages[1].id, &large, NOW + 1_000)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(
            tx.outbox_entry(&messages[0].id).await.unwrap().unwrap(),
            OutboxEntry {
                id: messages[0].id.clone(),
                body: body.clone(),
                attempts: 0,
                next_attempt_at: NOW,
                last_error: None,
            }
        );
        let wire: WireMessage = serde_json::from_slice(&body).unwrap();
        assert_eq!(wire.signed, messages[0].envelope);
        assert_eq!(
            tx.outbox_entry(&messages[1].id)
                .await
                .unwrap()
                .unwrap()
                .body,
            large
        );
    }

    #[tokio::test]
    async fn only_a_known_message_is_queued_and_only_once() {
        let (test, messages) = store_with_sent(1).await;
        let mut tx = test.store.begin().await.unwrap();

        let error = tx
            .queue_outbox(&message_id(99), b"body", NOW)
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::NoSuchMessage), "{error:?}");

        tx.queue_outbox(&messages[0].id, b"the first body", NOW)
            .await
            .unwrap();
        let error = tx
            .queue_outbox(&messages[0].id, b"another body", NOW + 5)
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::AlreadyExists { .. }),
            "{error:?}"
        );
        let entry = tx.outbox_entry(&messages[0].id).await.unwrap().unwrap();
        assert_eq!(entry.body, b"the first body");
        assert_eq!(entry.next_attempt_at, NOW);
    }

    #[tokio::test]
    async fn due_lists_what_is_to_be_tried_now_the_longest_overdue_first() {
        let (test, messages) = store_with_sent(5).await;
        let mut tx = test.store.begin().await.unwrap();
        for (message, at) in messages
            .iter()
            .zip([NOW + 500, NOW, NOW - 2_000, NOW + 1, NOW])
        {
            tx.queue_outbox(&message.id, b"body", at).await.unwrap();
        }

        assert_eq!(ids(&tx.outbox_due(NOW).await.unwrap()), [3, 2, 5]);
        assert!(tx.outbox_due(NOW - 2_001).await.unwrap().is_empty());
        assert_eq!(ids(&tx.outbox_due(NOW - 2_000).await.unwrap()), [3]);
        assert_eq!(ids(&tx.outbox_due(NOW + 1).await.unwrap()), [3, 2, 5, 4]);
        assert_eq!(
            ids(&tx.outbox_due(NOW + 500).await.unwrap()),
            [3, 2, 5, 4, 1]
        );
        assert_eq!(tx.outbox_next_attempt().await.unwrap(), Some(NOW - 2_000));

        assert!(tx.remove_outbox(&messages[2].id).await.unwrap());
        assert_eq!(tx.outbox_next_attempt().await.unwrap(), Some(NOW));
    }

    #[tokio::test]
    async fn a_failed_attempt_is_counted_with_its_reason_and_the_next_time() {
        let (test, messages) = store_with_sent(2).await;
        let id = &messages[0].id;
        let mut tx = test.store.begin().await.unwrap();
        tx.queue_outbox(id, b"body", NOW).await.unwrap();
        tx.queue_outbox(&messages[1].id, b"other", NOW)
            .await
            .unwrap();

        assert!(
            tx.outbox_failed(id, "unreachable", NOW + 1_000)
                .await
                .unwrap()
        );
        let entry = tx.outbox_entry(id).await.unwrap().unwrap();
        assert_eq!(entry.attempts, 1);
        assert_eq!(entry.last_error.as_deref(), Some("unreachable"));
        assert_eq!(entry.next_attempt_at, NOW + 1_000);
        assert_eq!(entry.body, b"body");
        assert_eq!(ids(&tx.outbox_due(NOW).await.unwrap()), [2]);

        assert!(
            tx.outbox_failed(id, "rate_limited", NOW + 3_000)
                .await
                .unwrap()
        );
        let entry = tx.outbox_entry(id).await.unwrap().unwrap();
        assert_eq!(entry.attempts, 2);
        assert_eq!(entry.last_error.as_deref(), Some("rate_limited"));
        assert_eq!(entry.next_attempt_at, NOW + 3_000);

        let other = tx.outbox_entry(&messages[1].id).await.unwrap().unwrap();
        assert_eq!((other.attempts, other.last_error), (0, None));
        assert!(
            !tx.outbox_failed(&message_id(99), "x", NOW).await.unwrap(),
            "a message that is not queued"
        );
    }

    #[tokio::test]
    async fn a_body_signed_again_replaces_the_old_one_and_keeps_the_count() {
        let (test, messages) = store_with_sent(1).await;
        let id = &messages[0].id;
        let mut tx = test.store.begin().await.unwrap();
        tx.queue_outbox(id, b"signed at 10:15", NOW).await.unwrap();
        tx.outbox_failed(id, "unreachable", NOW + 60_000)
            .await
            .unwrap();

        assert!(
            tx.replace_outbox_body(id, b"signed at 10:26")
                .await
                .unwrap()
        );

        assert_eq!(
            tx.outbox_entry(id).await.unwrap().unwrap(),
            OutboxEntry {
                id: id.clone(),
                body: b"signed at 10:26".to_vec(),
                attempts: 1,
                next_attempt_at: NOW + 60_000,
                last_error: Some("unreachable".to_owned()),
            }
        );
        assert!(!tx.replace_outbox_body(&message_id(99), b"x").await.unwrap());
    }

    #[tokio::test]
    async fn removing_an_entry_keeps_the_message() {
        let (test, messages) = store_with_sent(2).await;
        let mut tx = test.store.begin().await.unwrap();
        tx.queue_outbox(&messages[0].id, b"one", NOW).await.unwrap();
        tx.queue_outbox(&messages[1].id, b"two", NOW).await.unwrap();

        assert!(tx.remove_outbox(&messages[0].id).await.unwrap());
        assert!(!tx.remove_outbox(&messages[0].id).await.unwrap());

        assert_eq!(tx.outbox_entry(&messages[0].id).await.unwrap(), None);
        assert_eq!(ids(&tx.outbox_due(NOW).await.unwrap()), [2]);
        assert_eq!(
            tx.message(&messages[0].id).await.unwrap().as_ref(),
            Some(&messages[0])
        );
    }

    #[tokio::test]
    async fn a_time_too_large_for_the_database_is_refused() {
        let (test, messages) = store_with_sent(1).await;
        let id = &messages[0].id;
        let mut tx = test.store.begin().await.unwrap();
        let error = tx.queue_outbox(id, b"body", u64::MAX).await.unwrap_err();
        assert!(matches!(error, StoreError::OutOfRange { .. }), "{error:?}");
        assert_eq!(tx.outbox_entry(id).await.unwrap(), None);

        tx.queue_outbox(id, b"body", NOW).await.unwrap();
        assert!(tx.outbox_failed(id, "x", u64::MAX).await.is_err());
        assert!(tx.outbox_due(u64::MAX).await.is_err());
        assert_eq!(tx.outbox_entry(id).await.unwrap().unwrap().attempts, 0);
    }

    #[tokio::test]
    async fn a_stored_entry_that_cannot_be_read_is_an_error() {
        let (test, messages) = store_with_sent(1).await;
        let id = &messages[0].id;
        for damage in [
            "UPDATE outbox SET attempts = -1",
            "UPDATE outbox SET next_attempt_at = -1",
            // Text that is not UTF-8, which SQLite stores as it is given.
            "UPDATE outbox SET last_error = CAST(x'ff' AS TEXT)",
        ] {
            let mut tx = test.store.begin().await.unwrap();
            tx.queue_outbox(id, b"body", NOW).await.unwrap();
            sqlx::query(damage).execute(tx.conn.raw()).await.unwrap();

            let error = tx.outbox_entry(id).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    StoreError::Corrupt {
                        what: "outbox entry"
                    }
                ),
                "{damage}: {error:?}"
            );
            let error = tx.outbox_due(NOW).await.unwrap_err();
            assert!(
                matches!(
                    error,
                    StoreError::Corrupt {
                        what: "outbox entry"
                    }
                ),
                "{damage}: {error:?}"
            );
            // Dropped: the damage is not committed.
        }
    }

    #[test]
    fn debug_output_of_an_entry_shows_the_size_of_the_body_only() {
        let entry = OutboxEntry {
            id: message_id(1),
            body: b"{\"envelope\":\"c2VjcmV0LWxvb2tpbmc\"}".to_vec(),
            attempts: 2,
            next_attempt_at: NOW,
            last_error: Some("unreachable".to_owned()),
        };
        let shown = format!("{entry:?}");
        assert!(!shown.contains("c2VjcmV0"), "{shown}");
        assert!(!shown.contains("123, 34"), "{shown}");
        assert!(shown.contains("body_bytes: 34"), "{shown}");
        assert!(shown.contains("unreachable"), "{shown}");
    }

    #[tokio::test]
    async fn at_most_three_fresh_keys_are_counted_for_one_device_of_one_message() {
        let (test, messages) = store_with_sent(2).await;
        let message = &messages[0].id;
        let device = DeviceId::parse("dev_a1b2c3d4e5f6").unwrap();
        let other_device = DeviceId::parse("dev_7k2m9q4x1c8p").unwrap();
        assert_eq!(MAX_REKEYS, 3, "section 6: up to 3 times");

        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.rekey_count(message, &device).await.unwrap(), 0);
        assert_eq!(tx.record_rekey(message, &device).await.unwrap(), Some(1));
        assert_eq!(tx.rekey_count(message, &device).await.unwrap(), 1);
        assert_eq!(tx.record_rekey(message, &device).await.unwrap(), Some(2));
        assert_eq!(tx.record_rekey(message, &device).await.unwrap(), Some(3));
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.rekey_count(message, &device).await.unwrap(), 3);
        for _ in 0..3 {
            assert_eq!(
                tx.record_rekey(message, &device).await.unwrap(),
                None,
                "a fourth key is refused"
            );
            assert_eq!(tx.rekey_count(message, &device).await.unwrap(), 3);
        }

        // Another device of the same message, and the same device for
        // another message, are counted on their own.
        assert_eq!(tx.rekey_count(message, &other_device).await.unwrap(), 0);
        assert_eq!(
            tx.record_rekey(message, &other_device).await.unwrap(),
            Some(1)
        );
        assert_eq!(tx.rekey_count(&messages[1].id, &device).await.unwrap(), 0);
        assert_eq!(
            tx.record_rekey(&messages[1].id, &device).await.unwrap(),
            Some(1)
        );
        assert_eq!(tx.rekey_count(message, &device).await.unwrap(), 3);
    }

    #[tokio::test]
    async fn a_fresh_key_is_only_counted_for_a_known_message() {
        let (test, _) = store_with_sent(1).await;
        let device = DeviceId::parse("dev_a1b2c3d4e5f6").unwrap();
        let mut tx = test.store.begin().await.unwrap();
        let error = tx.record_rekey(&message_id(99), &device).await.unwrap_err();
        assert!(matches!(error, StoreError::NoSuchMessage), "{error:?}");
        assert_eq!(tx.rekey_count(&message_id(99), &device).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn a_count_that_was_not_committed_is_not_kept() {
        let (test, messages) = store_with_sent(1).await;
        let device = DeviceId::parse("dev_a1b2c3d4e5f6").unwrap();
        {
            let mut tx = test.store.begin().await.unwrap();
            tx.record_rekey(&messages[0].id, &device).await.unwrap();
        }
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.rekey_count(&messages[0].id, &device).await.unwrap(), 0);
    }
}
