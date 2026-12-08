//! Bounded local continuation leases for own-account threads initiated or
//! continued with `approved: sender` (section 7, Own-account thread
//! continuation).

use handoff_core::ids::MessageId;
use sqlx::sqlite::SqliteRow;

use super::{StoreError, Tx, column, corrupt};

/// How long an own-account thread continuation lease stays valid from when an
/// approved message is sent in the thread: 30 minutes.
pub const CONTINUATION_TTL_SECS: i64 = 30 * 60;

/// Maximum reply reads covered by a single opening or refresh of a lease.
pub const CONTINUATION_MAX_TURNS: i64 = 20;

/// One active or exhausted continuation lease for an own-account thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedThread {
    /// The thread id.
    pub thread_id: MessageId,
    /// Unix seconds when the lease expires.
    pub expires_at: i64,
    /// Remaining reply reads allowed under the lease.
    pub remaining_turns: i64,
}

impl ApprovedThread {
    /// True when the lease has not expired at `now` and still has turns left.
    pub fn is_active(&self, now: i64) -> bool {
        self.expires_at > now && self.remaining_turns > 0
    }
}

fn from_row(row: &SqliteRow) -> Result<ApprovedThread, StoreError> {
    let thread: String = column(row, "thread_id", "an approved thread's id")?;
    let expires_at: i64 = column(row, "expires_at", "an approved thread's expiry")?;
    let remaining_turns: i64 = column(row, "remaining_turns", "an approved thread's turns")?;
    if remaining_turns < 0 {
        return Err(corrupt("an approved thread's turns"));
    }
    Ok(ApprovedThread {
        thread_id: MessageId::parse(&thread).map_err(|_| corrupt("an approved thread's id"))?,
        expires_at,
        remaining_turns,
    })
}

impl Tx {
    /// Opens or refreshes a continuation lease for `thread` from `now`
    /// (`now + 30 minutes`, `20` reply reads).
    pub async fn open_approved_thread(
        &mut self,
        thread: &MessageId,
        now: i64,
    ) -> Result<(), StoreError> {
        let expires_at = now.saturating_add(CONTINUATION_TTL_SECS);
        sqlx::query(
            "INSERT INTO approved_threads (thread_id, expires_at, remaining_turns) \
             VALUES ($1, $2, $3) \
             ON CONFLICT (thread_id) DO UPDATE SET \
                expires_at = excluded.expires_at, \
                remaining_turns = excluded.remaining_turns",
        )
        .bind(thread.as_str())
        .bind(expires_at)
        .bind(CONTINUATION_MAX_TURNS)
        .execute(self.conn.get()?)
        .await?;
        Ok(())
    }

    /// Reads the lease record of `thread`, if any exists.
    pub async fn approved_thread(
        &mut self,
        thread: &MessageId,
    ) -> Result<Option<ApprovedThread>, StoreError> {
        let row = sqlx::query(
            "SELECT thread_id, expires_at, remaining_turns FROM approved_threads \
             WHERE thread_id = $1",
        )
        .bind(thread.as_str())
        .fetch_optional(self.conn.get()?)
        .await?;
        row.as_ref().map(from_row).transpose()
    }

    /// Checks whether `thread` has an active lease at `now` with remaining turns,
    /// consuming one turn if so. Expired or exhausted rows are cleared.
    pub async fn consume_approved_thread_turn(
        &mut self,
        thread: &MessageId,
        now: i64,
    ) -> Result<bool, StoreError> {
        sqlx::query(
            "DELETE FROM approved_threads \
             WHERE thread_id = $1 AND (expires_at <= $2 OR remaining_turns <= 0)",
        )
        .bind(thread.as_str())
        .bind(now)
        .execute(self.conn.get()?)
        .await?;
        let updated = sqlx::query(
            "UPDATE approved_threads \
             SET remaining_turns = remaining_turns - 1 \
             WHERE thread_id = $1 AND expires_at > $2 AND remaining_turns > 0",
        )
        .bind(thread.as_str())
        .bind(now)
        .execute(self.conn.get()?)
        .await?
        .rows_affected();
        Ok(updated > 0)
    }

    /// Immediately revokes any continuation lease for `thread`. Returns whether
    /// a lease existed.
    pub async fn revoke_approved_thread(&mut self, thread: &MessageId) -> Result<bool, StoreError> {
        let deleted = sqlx::query("DELETE FROM approved_threads WHERE thread_id = $1")
            .bind(thread.as_str())
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(deleted > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::{TestStore, message_id};

    #[tokio::test]
    async fn lease_opens_consumes_twenty_turns_expires_and_revokes() {
        let test = TestStore::new().await;
        let thread = message_id(1);
        let mut tx = test.store.begin().await.unwrap();

        assert!(
            !tx.consume_approved_thread_turn(&thread, 1000)
                .await
                .unwrap()
        );

        tx.open_approved_thread(&thread, 1000).await.unwrap();
        let entry = tx.approved_thread(&thread).await.unwrap().unwrap();
        assert_eq!(entry.expires_at, 1000 + CONTINUATION_TTL_SECS);
        assert_eq!(entry.remaining_turns, CONTINUATION_MAX_TURNS);

        for turn in 0..CONTINUATION_MAX_TURNS {
            assert!(
                tx.consume_approved_thread_turn(&thread, 1000 + turn)
                    .await
                    .unwrap(),
                "turn {turn} should succeed"
            );
        }
        assert!(
            !tx.consume_approved_thread_turn(&thread, 1050)
                .await
                .unwrap()
        );

        // Refreshing resets TTL and turns.
        tx.open_approved_thread(&thread, 2000).await.unwrap();
        // Expiry check (strictly past expires_at clears it).
        assert!(
            !tx.consume_approved_thread_turn(&thread, 2000 + CONTINUATION_TTL_SECS)
                .await
                .unwrap()
        );
        assert!(tx.approved_thread(&thread).await.unwrap().is_none());

        // Revocation removes an active lease.
        tx.open_approved_thread(&thread, 3000).await.unwrap();
        assert!(tx.revoke_approved_thread(&thread).await.unwrap());
        assert!(!tx.revoke_approved_thread(&thread).await.unwrap());
        assert!(
            !tx.consume_approved_thread_turn(&thread, 3001)
                .await
                .unwrap()
        );
    }
}
