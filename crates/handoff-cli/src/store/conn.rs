//! The store's connection while one transaction holds it, and the guard that
//! keeps everything written through it inside that transaction (section 6,
//! "One writer").
//!
//! # What can go wrong
//!
//! SQLite ends a transaction by itself after some errors: when the disk is
//! full, when a read or a write fails, when it runs out of memory. It then
//! rolls back everything the transaction did and goes on with no transaction
//! at all, in which every later statement is kept at once and on its own.
//! The library that runs the statements, sqlx, does not tell. It would run
//! the rest of the transaction that way, and it reports a commit as done
//! without carrying it out once it has noticed that no transaction is left.
//!
//! sqlx can lose a transaction by itself too. When a call that was beginning
//! a transaction within this one is dropped half way, as a timeout around it
//! does, sqlx rolls back the whole transaction a moment later.
//!
//! In both cases the statements run on a thread of their own, after the call
//! that sent them. So what the caller's side knows when it sends the next
//! statement can be out of date.
//!
//! # The guard
//!
//! Two hooks of SQLite run on that thread, at the moment it matters:
//!
//! - The rollback hook counts rollbacks. A transaction whose count has moved
//!   since it began is gone.
//! - The commit hook lets one commit through: the one [`Conn::commit`] has
//!   just asked for, and only while the transaction it asked it for is
//!   still there. Every other commit is refused, and SQLite rolls it back
//!   instead. A statement that runs outside a transaction is such a commit,
//!   so nothing is ever kept on its own.
//!
//! On the caller's side, [`Conn::get`] hands out the connection for one
//! statement and refuses once the transaction is known to be lost, and
//! [`Conn::commit`] reports a commit as done only if SQLite carried it out.
//! Writes that belong together go through [`Conn::step`]. A step whose call
//! is dropped half way leaves the transaction lost for good, because nobody
//! can say any more whether its writes were made.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sqlx::sqlite::{SqliteConnection, SqlitePoolOptions};
use sqlx::{Sqlite, SqlitePool, Transaction};

use super::StoreError;

/// SQLite's extended result code `SQLITE_CONSTRAINT_COMMITHOOK`, as sqlx
/// gives it: the commit hook refused a commit.
pub(super) const REFUSED_BY_THE_COMMIT_HOOK: &str = "531";

/// What [`Shared::commit_leave`] holds while no commit has been asked for.
const NO_LEAVE: u64 = u64::MAX;

/// What the hooks of the store's connection share with its transactions.
#[derive(Clone)]
pub(super) struct Guard(Arc<Shared>);

struct Shared {
    /// How many transactions SQLite has rolled back, asked for or not.
    rollbacks: AtomicU64,
    /// Leave for one commit, given by [`Conn::commit`] just before it asks
    /// for it: the number of rollbacks at which the transaction to commit
    /// began. The commit hook takes the leave away again. It refuses a
    /// commit it finds no leave for, and one whose transaction is gone
    /// because a rollback has been counted since.
    commit_leave: AtomicU64,
}

impl Default for Guard {
    fn default() -> Self {
        Self(Arc::new(Shared {
            rollbacks: AtomicU64::new(0),
            commit_leave: AtomicU64::new(NO_LEAVE),
        }))
    }
}

impl Guard {
    /// Puts the two hooks on every connection the pool opens.
    pub(super) fn watching(&self, pool: SqlitePoolOptions) -> SqlitePoolOptions {
        let guard = self.clone();
        pool.after_connect(move |conn, _| {
            let (commits, rollbacks) = (guard.clone(), guard.clone());
            Box::pin(async move {
                let mut handle = conn.lock_handle().await?;
                // True lets the commit happen. False makes SQLite roll back.
                handle.set_commit_hook(move || {
                    let leave = commits.0.commit_leave.swap(NO_LEAVE, Ordering::SeqCst);
                    leave != NO_LEAVE && leave == commits.rollbacks()
                });
                handle.set_rollback_hook(move || {
                    rollbacks.0.rollbacks.fetch_add(1, Ordering::SeqCst);
                });
                Ok(())
            })
        })
    }

    fn rollbacks(&self) -> u64 {
        self.0.rollbacks.load(Ordering::SeqCst)
    }
}

/// Leave for one commit. Dropping it takes the leave back, so a commit whose
/// call was dropped before SQLite got to it is refused when SQLite does.
struct Leave(Guard);

impl Leave {
    /// Gives leave to commit the transaction that began at `began_at`
    /// rollbacks.
    fn give(guard: &Guard, began_at: u64) -> Self {
        guard.0.commit_leave.store(began_at, Ordering::SeqCst);
        Self(guard.clone())
    }

    /// Takes the leave back. True means that it was still there: the commit
    /// hook never saw a commit.
    fn take_back(&self) -> bool {
        self.0.0.commit_leave.swap(NO_LEAVE, Ordering::SeqCst) != NO_LEAVE
    }
}

impl Drop for Leave {
    fn drop(&mut self) {
        self.take_back();
    }
}

/// The store's connection, inside one transaction.
///
/// Dropping it rolls the transaction back.
pub(super) struct Conn {
    transaction: Transaction<'static, Sqlite>,
    guard: Guard,
    /// The number of rollbacks when this transaction began. The transaction
    /// holds the store's only connection, so a rollback counted since then is
    /// its own.
    began_at: u64,
    /// Set while a step is under way. A step whose call was dropped half way
    /// leaves it set.
    in_a_step: bool,
}

impl Conn {
    /// Begins a transaction on the pool's connection, waiting for it first.
    pub(super) async fn begin(pool: &SqlitePool, guard: &Guard) -> Result<Self, StoreError> {
        // IMMEDIATE takes the write lock at once, so a transaction can never
        // fail halfway because another process got in between.
        let transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
        // No commit of this transaction has been asked for.
        guard.0.commit_leave.store(NO_LEAVE, Ordering::SeqCst);
        Ok(Self {
            transaction,
            // Read after BEGIN has run: the rollback of an earlier
            // transaction that was dropped has been counted by then.
            began_at: guard.rollbacks(),
            guard: guard.clone(),
            in_a_step: false,
        })
    }

    /// The connection, for the next statement of the transaction.
    ///
    /// Refuses with [`StoreError::TransactionLost`] once the transaction is
    /// known to be lost. Should it be lost without that being known here
    /// yet, a statement that writes is refused by the commit hook when it
    /// runs, with the same error.
    pub(super) fn get(&mut self) -> Result<&mut SqliteConnection, StoreError> {
        self.check()?;
        Ok(&mut self.transaction)
    }

    /// Runs writes that belong together: all of them become part of the
    /// transaction, or none of them does.
    ///
    /// `writes` gets the connection inside a transaction within this one (a
    /// savepoint). When it returns an error, what it wrote is undone and the
    /// transaction goes on as it was before.
    ///
    /// If this call is dropped half way, nobody knows whether the writes
    /// were made, so the transaction is lost from then on.
    pub(super) async fn step<T>(
        &mut self,
        writes: impl AsyncFnOnce(&mut SqliteConnection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        self.check()?;
        self.in_a_step = true;
        let transaction = &mut self.transaction;
        let done = async {
            let mut step = sqlx::Connection::begin(&mut **transaction).await?;
            // Dropping `step` on an error undoes what was written.
            let value = writes(&mut step).await?;
            step.commit().await?;
            Ok(value)
        }
        .await;
        self.in_a_step = false;
        done
    }

    /// Commits the transaction, and reports that only if SQLite did it.
    pub(super) async fn commit(self) -> Result<(), StoreError> {
        self.check()?;
        let leave = Leave::give(&self.guard, self.began_at);
        let committed = self.transaction.commit().await;
        let unused = leave.take_back();
        committed?;
        if unused {
            // sqlx took the commit for done without asking SQLite, because
            // it had found the transaction gone.
            return Err(StoreError::TransactionLost);
        }
        Ok(())
    }

    /// Rolls the transaction back. One that is lost already needs nothing
    /// more.
    pub(super) async fn rollback(self) -> Result<(), StoreError> {
        self.transaction.rollback().await?;
        Ok(())
    }

    fn check(&self) -> Result<(), StoreError> {
        if self.in_a_step || self.guard.rollbacks() != self.began_at {
            Err(StoreError::TransactionLost)
        } else {
            Ok(())
        }
    }

    /// The connection without the check, for a test that looks at the file
    /// or changes a setting whatever became of the transaction.
    #[cfg(test)]
    pub(super) fn raw(&mut self) -> &mut SqliteConnection {
        &mut self.transaction
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
    use std::future::Future;
    use std::pin::{Pin, pin};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::mpsc::{Sender, channel};
    use std::task::{Context, Waker};

    use sqlx::sqlite::SqliteConnection;

    use super::super::testing::*;
    use super::super::{StoreError, Tx};

    /// Drives a future once, which sends what it has to send, and expects it
    /// to be waiting for the answer then.
    fn start<F: Future>(future: Pin<&mut F>) {
        let mut context = Context::from_waker(Waker::noop());
        assert!(future.poll(&mut context).is_pending(), "it ended at once");
    }

    /// Holds up the thread that runs the statements of the transaction's
    /// connection, inside a statement, until what is returned is dropped.
    /// Whatever is sent to the connection meanwhile waits in line behind it,
    /// so a test decides what the caller knows when.
    async fn hold_up(tx: &mut Tx) -> Sender<()> {
        let (release, wait) = channel::<()>();
        let wait = Mutex::new(wait);
        tx.conn
            .raw()
            .lock_handle()
            .await
            .unwrap()
            .create_collation("held_up", move |_, _| {
                let _ = wait.lock().unwrap().recv();
                Ordering::Equal
            })
            .unwrap();
        // The statement is sent and then left behind. The connection runs it
        // all the same, and waits in the comparison.
        start(pin!(
            sqlx::query("SELECT 'a' = 'b' COLLATE held_up").fetch_one(tx.conn.raw())
        ));
        release
    }

    #[tokio::test]
    async fn a_write_that_runs_after_sqlite_rolled_back_is_not_kept() {
        // A statement that is still on its way can make SQLite roll the
        // transaction back, and nothing on the caller's side knows of it
        // when the next statement is sent. That one then runs outside any
        // transaction, where SQLite would keep it at once and on its own.
        let test = TestStore::new().await;
        let before = dump(&test.store).await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("before", "written").await.unwrap();
        forbid_growth(&mut tx).await;
        let release = hold_up(&mut tx).await;

        // A write the file has no room for is sent and given up on.
        let too_large = "x".repeat(1 << 20);
        start(pin!(tx.set_meta("too large", &too_large)));
        // The next write is let through, and sent as well.
        let after = {
            let mut after = pin!(tx.set_meta("after", "written"));
            start(after.as_mut());
            drop(release);
            after.await
        };
        // The commit hook refused it where it ran.
        assert!(
            matches!(after, Err(StoreError::TransactionLost)),
            "{after:?}"
        );
        let committed = tx.commit().await;
        assert!(
            matches!(committed, Err(StoreError::TransactionLost)),
            "{committed:?}"
        );
        assert_eq!(dump(&test.store).await, before);
    }

    #[tokio::test]
    async fn a_commit_that_was_never_carried_out_is_not_reported_as_done() {
        let test = TestStore::new().await;
        let before = dump(&test.store).await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("before", "written").await.unwrap();
        let release = hold_up(&mut tx).await;

        // A transaction within this one is begun on the connection and given
        // up at once. When sqlx gets there, it rolls back not that one alone
        // but the whole transaction, and then takes a commit for done
        // without carrying it out.
        start(pin!(sqlx::Connection::begin(tx.conn.raw())));
        // The commit is asked for before any of that has happened.
        let mut commit = pin!(tx.commit());
        start(commit.as_mut());
        drop(release);

        let committed = commit.await;
        assert!(
            matches!(committed, Err(StoreError::TransactionLost)),
            "{committed:?}"
        );
        assert_eq!(dump(&test.store).await, before);
    }

    #[tokio::test]
    async fn the_leave_for_a_commit_is_no_leave_for_a_write_that_strayed() {
        // The leave is given before the commit is sent, so a statement that
        // waits in line ahead of the commit meets it first. If the
        // transaction is gone by then, that statement runs on its own, and
        // the leave must not let it through.
        let test = TestStore::new().await;
        let before = dump(&test.store).await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("before", "written").await.unwrap();
        forbid_growth(&mut tx).await;
        let release = hold_up(&mut tx).await;

        // A write the file has no room for, which will make SQLite roll the
        // transaction back, and another write behind it. Both are sent and
        // given up on.
        let too_large = "x".repeat(1 << 20);
        start(pin!(tx.set_meta("too large", &too_large)));
        start(pin!(tx.set_meta("stray", "written")));
        // Then the commit is asked for.
        let mut commit = pin!(tx.commit());
        start(commit.as_mut());
        drop(release);

        let committed = commit.await;
        assert!(committed.is_err(), "{committed:?}");
        assert_eq!(dump(&test.store).await, before);
    }

    #[tokio::test]
    async fn a_commit_whose_call_was_dropped_before_sqlite_got_to_it_does_not_happen() {
        let test = TestStore::new().await;
        let before = dump(&test.store).await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("before", "written").await.unwrap();
        let release = hold_up(&mut tx).await;

        // The commit is asked for and given up on while it waits in line.
        // Nobody would learn whether it happened, so it must not.
        start(pin!(tx.commit()));
        drop(release);

        assert_eq!(dump(&test.store).await, before);
        // The store goes on.
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("41"));
    }

    #[tokio::test]
    async fn a_step_that_is_dropped_half_way_leaves_the_transaction_lost() {
        let test = TestStore::new().await;
        let before = dump(&test.store).await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("before", "written").await.unwrap();

        let inside = AtomicBool::new(false);
        {
            let mut step = pin!(tx.conn.step(async |conn: &mut SqliteConnection| {
                sqlx::query("INSERT INTO meta (name, value) VALUES ('in the step', 'written')")
                    .execute(&mut *conn)
                    .await?;
                inside.store(true, AtomicOrdering::Release);
                // It never ends: the caller gives up first.
                std::future::pending::<Result<(), StoreError>>().await
            }));
            let mut context = Context::from_waker(Waker::noop());
            while !inside.load(AtomicOrdering::Acquire) {
                assert!(step.as_mut().poll(&mut context).is_pending());
                std::thread::yield_now();
            }
        }

        // SQLite still has the transaction, with the step's write in it or
        // undone. Nothing more is done with it all the same.
        let read = tx.meta("before").await;
        assert!(matches!(read, Err(StoreError::TransactionLost)), "{read:?}");
        let after = tx.set_meta("after", "written").await;
        assert!(
            matches!(after, Err(StoreError::TransactionLost)),
            "{after:?}"
        );
        let committed = tx.commit().await;
        assert!(
            matches!(committed, Err(StoreError::TransactionLost)),
            "{committed:?}"
        );
        assert_eq!(dump(&test.store).await, before);
    }

    #[tokio::test]
    async fn a_step_that_fails_is_undone_and_the_transaction_goes_on() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("before", "kept").await.unwrap();

        let failed: Result<(), StoreError> = tx
            .conn
            .step(async |conn: &mut SqliteConnection| {
                sqlx::query("INSERT INTO meta (name, value) VALUES ('in the step', 'written')")
                    .execute(&mut *conn)
                    .await?;
                Err(StoreError::NoSuchMessage)
            })
            .await;
        assert!(
            matches!(failed, Err(StoreError::NoSuchMessage)),
            "{failed:?}"
        );

        assert_eq!(tx.meta("in the step").await.unwrap(), None);
        let kept: i64 = tx
            .conn
            .step(async |conn: &mut SqliteConnection| {
                sqlx::query("INSERT INTO meta (name, value) VALUES ('in a later step', 'kept')")
                    .execute(&mut *conn)
                    .await?;
                Ok(7)
            })
            .await
            .unwrap();
        assert_eq!(kept, 7);
        tx.commit().await.unwrap();

        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("before").await.unwrap().as_deref(), Some("kept"));
        assert_eq!(tx.meta("in the step").await.unwrap(), None);
        assert_eq!(
            tx.meta("in a later step").await.unwrap().as_deref(),
            Some("kept")
        );
    }
}
