//! `store.db`: everything the daemon remembers (section 9, "All state lives
//! in `store.db`").
//!
//! The file holds the device account, the public key of the account it
//! belongs to, ratchet state, device lists, contacts, messages with their
//! keys, the outbox and the count of re-key attempts.
//! `migrations/0001_init.sql` documents every table, and
//! `migrations/0002_targets.sql` the columns of a message's target.
//!
//! # How to use it
//!
//! [`Store::open`] opens the file with the folder's [`StorageKey`]. All
//! reading and writing happens in a [`Tx`], which is one database transaction:
//!
//! ```no_run
//! # use handoff_cli::paths::Home;
//! # use handoff_cli::storage_key::StorageKey;
//! # use handoff_cli::store::{Message, Store};
//! # use handoff_core::crypto::MessageKey;
//! # async fn example(message: &Message, key: &MessageKey) -> Result<(), Box<dyn std::error::Error>> {
//! let home = Home::from_env()?;
//! let store = Store::open(&home, StorageKey::load_or_create(&home)?).await?;
//!
//! let mut tx = store.begin().await?;
//! tx.insert_message(message).await?;
//! tx.put_message_key(&message.id, key).await?;
//! tx.commit().await?;
//! # Ok(())
//! # }
//! ```
//!
//! What a `Tx` did becomes visible, and is kept, only when [`Tx::commit`]
//! returns. A `Tx` that is dropped changes nothing.
//!
//! # What a commit promises
//!
//! When `commit` returns, SQLite has written the transaction to the file,
//! deleted its journal, and had the operating system sync the file and the
//! folder (`synchronous = EXTRA`). A crash of the daemon or of the system
//! does not undo it, and neither does a power cut.
//!
//! On macOS a plain sync is not enough for the last of these: it hands the
//! data to the drive and leaves it in the drive's own cache, so a power cut
//! could lose the last commits, and SQLite warns that the file itself could
//! be damaged. The store therefore opens with `PRAGMA fullfsync` on, which
//! makes every sync ask the drive to write its cache out as well
//! (`F_FULLFSYNC`). `store.db` holds the device's only keys and the ratchet
//! state, and section 6 has a ratchet change committed before its result is
//! used. Other systems do the same in a plain sync and ignore the setting.
//!
//! The price is time: on a Mac with a solid-state drive a commit takes some
//! tens of milliseconds instead of a few. A daemon that handles a few
//! messages a minute does not notice. Tests that open thousands of stores
//! would, so [`StoreOptions::for_tests`] opens a store without it. That is a
//! choice made in code alone: no environment variable, no file and no
//! command-line flag turns it off, and nothing that runs outside a test
//! may.
//!
//! # One writer
//!
//! The store has a single connection to the file, and a `Tx` holds it from
//! [`Store::begin`] until it is committed or dropped. A second `begin` waits
//! for the first to finish, so two transactions never interleave (section 6,
//! "One writer"). Keep a `Tx` short, and never hold one while waiting for the
//! hub.
//!
//! # Ratchet state
//!
//! The records `handoff-session` keeps for libsignal are reached only through
//! [`Tx::ratchet`] and [`Store::ratchet`], which run one ratchet operation
//! inside a transaction. An operation that fails leaves nothing behind, and
//! its result must not be used before the transaction is committed (section
//! 6, "One writer").
//!
//! # What is encrypted
//!
//! The device's private keys, every ratchet record and every message key are
//! sealed with the storage key before they reach the file, each for its own
//! slot (section 9). Nothing else is encrypted. No error and no `Debug` output
//! of this module holds a key, a ratchet record or a subject.
//!
//! # What is deleted is gone
//!
//! Whoever copies the folder may copy the storage key with it, so a deleted
//! message key must not survive in the file, not even sealed, and neither may
//! an earlier ratchet record that could derive it again (section 6, "Decrypt
//! once", and acceptance test 21). Three things see to that: SQLite overwrites
//! what it deletes or replaces (`secure_delete`), it keeps a rollback journal
//! that is gone after every commit and no write-ahead log, and a transaction
//! that deleted a message key or removed a ratchet record writes the tables
//! of sealed values anew before it commits ([`Tx::commit`]).
//!
//! One case is beyond the store. A session that was started when the hub had
//! no one-time pre-key left rests on keys the device keeps: its identity
//! key, its signed pre-key and its last-resort key. With a copy of the store
//! and the first ratchet message of that session, the session can be started
//! once more and the message key read, until the device has pruned the
//! upload those keys belong to (`prune_prekeys_before`). A test shows both
//! halves of this.

#![warn(missing_docs)]

mod account;
mod approved_threads;
mod conn;
mod contacts;
mod copies;
mod messages;
mod meta;
mod named;
mod outbox;
mod own_account;
mod ratchet;
mod slots;
#[cfg(test)]
pub(crate) mod testing;

use std::fmt;
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use handoff_session::SessionError;
use sqlx::sqlite::SqliteRow;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{ConnectOptions, Row, SqlitePool};
use zeroize::Zeroizing;

use crate::paths::{Home, PathError, is_private};
use crate::storage_key::StorageKey;
use conn::{Conn, Guard, REFUSED_BY_THE_COMMIT_HOOK};

pub use account::DeviceAccount;
pub use approved_threads::{ApprovedThread, CONTINUATION_MAX_TURNS, CONTINUATION_TTL_SECS};
pub use contacts::{Contact, StoredDeviceList};
pub use copies::InboxCopy;
pub use messages::{Direction, Holder, Message, Phase};
pub use named::NamedSession;
pub use outbox::{MAX_REKEYS, OutboxEntry};

/// The migrations, in order. A new schema version is a new entry here.
const MIGRATIONS: &[(i64, &str)] = &[
    (1, include_str!("../../migrations/0001_init.sql")),
    (2, include_str!("../../migrations/0002_targets.sql")),
    (3, include_str!("../../migrations/0003_named_sessions.sql")),
    (
        4,
        include_str!("../../migrations/0004_own_device_lists.sql"),
    ),
    (5, include_str!("../../migrations/0005_inbox_copies.sql")),
    (6, include_str!("../../migrations/0006_agent_chat.sql")),
];

/// What the storage-key check seals (see `storage_key_check` in the schema).
const KEY_CHECK_TEXT: &[u8] = b"handoff.md store";

/// How long [`Store::begin`] waits for the connection before it gives up.
const BEGIN_TIMEOUT: Duration = Duration::from_secs(30);

/// Why the store could not do what was asked.
///
/// No variant holds a key, a ratchet record, a subject or any other content
/// of the store.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The handoff folder cannot be used.
    #[error(transparent)]
    Folder(#[from] PathError),
    /// The file system refused.
    #[error("{path:?}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// What the file system said.
        #[source]
        source: io::Error,
    },
    /// `store.db` exists and group or others have access to it. The message
    /// says how to close it. Its mode is not changed here.
    #[error("{path:?} is open to other users. To fix it, run: chmod 600 {path:?}")]
    NotPrivate {
        /// The database file.
        path: PathBuf,
    },
    /// SQLite refused or failed.
    #[error("store.db: {0}")]
    Database(#[source] sqlx::Error),
    /// The file was sealed with another storage key than the one given, so
    /// nothing in it could be opened. No table and no row was changed.
    #[error("store.db was sealed with another storage key")]
    WrongStorageKey,
    /// The file was written by a newer version of handoff, which this
    /// version must not touch.
    #[error("store.db has schema version {found}, and this version of handoff knows up to {known}")]
    NewerSchema {
        /// The newest schema version recorded in the file.
        found: i64,
        /// The newest schema version this build knows.
        known: i64,
    },
    /// The thing is in the store already, and is never replaced.
    #[error("{what} is already in the store")]
    AlreadyExists {
        /// What was to be added.
        what: &'static str,
    },
    /// The store has no message with the id that was named.
    #[error("no message with that id is in the store")]
    NoSuchMessage,
    /// The device list has a lower version than one stored for the same
    /// handle before. A client accepts no such list (section 4), so it was
    /// not stored, and the stored one stays.
    #[error("the device list is older than the one already stored")]
    OlderDeviceList,
    /// The device list has the version of the one stored for the same handle
    /// and is not that list, byte for byte. Two lists carry one version, and
    /// a client keeps the list it has (section 4), so it was not stored.
    #[error("another device list with the same version is already stored")]
    OtherDeviceListOfThatVersion,
    /// The pin names another account key for a handle that is a contact
    /// already. A device never replaces the key it has pinned for a handle
    /// (section 4), so the pin was not stored, and the contact stays.
    #[error("that handle is already a contact under another account key")]
    OtherContactKey,
    /// The pin's `created_at` is not later than the `removed_at` of a
    /// removal of that contact this device holds, made on it or on another
    /// device of the account. A device does not take a contact back from
    /// such a pin (section 4), so the pin was not stored.
    #[error("that contact was removed after the pin was made")]
    PinOlderThanRemoval,
    /// A sealed value does not open: it was changed, moved to another place,
    /// or sealed with another storage key.
    #[error("the stored {what} does not open: it was changed, moved, or sealed with another key")]
    Unsealable {
        /// The kind of value.
        what: &'static str,
    },
    /// A stored value is not in the form this version writes.
    #[error("the stored {what} is not valid")]
    Corrupt {
        /// The kind of value.
        what: &'static str,
    },
    /// A number does not fit where it is to be stored.
    #[error("{what} is too large to store")]
    OutOfRange {
        /// The number.
        what: &'static str,
    },
    /// A ratchet operation run by [`Tx::ratchet`] or [`Store::ratchet`]
    /// failed. Nothing it did was kept.
    #[error(transparent)]
    Ratchet(SessionError),
    /// The transaction is lost, and nothing it did is kept. Either SQLite
    /// rolled it back by itself, which it does after an error such as a full
    /// disk or a failed write, or a call on it was dropped half way (see
    /// [`Tx`]). Nothing more can be done with it: drop the [`Tx`] and begin
    /// another.
    #[error(
        "the transaction was lost after an error or an abandoned call, and nothing it did is kept"
    )]
    TransactionLost,
}

impl From<sqlx::Error> for StoreError {
    fn from(error: sqlx::Error) -> Self {
        // A commit that the guard of `conn` refused is a statement that ran
        // after its transaction was gone.
        if let sqlx::Error::Database(database) = &error
            && database.code().as_deref() == Some(REFUSED_BY_THE_COMMIT_HOOK)
        {
            return Self::TransactionLost;
        }
        Self::Database(error)
    }
}

/// A stored value that this version did not write in that form.
fn corrupt(what: &'static str) -> StoreError {
    StoreError::Corrupt { what }
}

/// Reads one column of a row.
///
/// A value that cannot be read as what its column holds is one this version
/// did not write: SQLite keeps text as it is given, so a damaged file can
/// hold text that is not UTF-8. That is an error like any other damage, and
/// not a reason to stop the daemon.
fn column<'r, T>(row: &'r SqliteRow, name: &str, what: &'static str) -> Result<T, StoreError>
where
    T: sqlx::Decode<'r, sqlx::Sqlite> + sqlx::Type<sqlx::Sqlite>,
{
    row.try_get(name).map_err(|_| corrupt(what))
}

/// How a store is opened. The default is what the daemon and every command
/// use: a commit outlasts a power cut.
///
/// See "What a commit promises" in the module's documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreOptions {
    /// Whether a sync also has the drive write out its own cache (`PRAGMA
    /// fullfsync`).
    full_sync: bool,
}

impl Default for StoreOptions {
    /// Every commit is on the drive itself when it returns.
    fn default() -> Self {
        Self { full_sync: true }
    }
}

impl StoreOptions {
    /// For tests only: a store whose commits are synced, but which does not
    /// make the drive write out its own cache each time. On macOS such a
    /// commit is several times faster and can be lost in a power cut, which
    /// a test's temporary folder can afford. Everything else is as in the
    /// default.
    ///
    /// Never use this for a folder a person relies on. Nothing but a test
    /// calls it, and a test checks that no other code of this crate does.
    pub const fn for_tests() -> Self {
        Self { full_sync: false }
    }

    /// True when a commit of a store opened with these options outlasts a
    /// power cut.
    pub const fn survives_a_power_cut(self) -> bool {
        self.full_sync
    }
}

/// The open store. Cloning it is cheap and gives another handle to the same
/// connection.
#[derive(Clone)]
pub struct Store {
    pool: SqlitePool,
    key: Arc<StorageKey>,
    guard: Guard,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    /// Opens `store.db` in the folder, creating the file and its tables when
    /// they are missing and bringing an older schema up to date.
    ///
    /// The folder is created first when it is missing. The file is created
    /// with mode 0600, and an existing file that group or others have access
    /// to is refused with [`StoreError::NotPrivate`].
    ///
    /// A file written by a newer version of handoff is refused with
    /// [`StoreError::NewerSchema`]. `key` must be the storage key the file
    /// was first opened with: any other key is refused with
    /// [`StoreError::WrongStorageKey`]. Both are found out before any table
    /// or row is changed. Only a file that another program left in
    /// write-ahead log mode is put back to a rollback journal before that,
    /// which rewrites its header and takes its log in.
    ///
    /// Only the holder of the folder's lock opens the store (section 9):
    /// the daemon for as long as it runs, and setup while it makes the
    /// folder a device. `daemon::core::FolderLock` is that lock, and
    /// `daemon::core::Core::open` and `setup` take it before they come
    /// here. Another program that has the file open can make this fail and
    /// a transaction wait, and one that changes the file's journal mode
    /// takes away what this store does to make deleted values go.
    pub async fn open(home: &Home, key: StorageKey) -> Result<Self, StoreError> {
        Self::open_with_options(home, key, StoreOptions::default()).await
    }

    /// [`Store::open`] with options chosen by the caller. The daemon and
    /// the commands use [`Store::open`]. This exists so that a test can pass
    /// [`StoreOptions::for_tests`].
    pub async fn open_with_options(
        home: &Home,
        key: StorageKey,
        options: StoreOptions,
    ) -> Result<Self, StoreError> {
        Self::open_prepared(home, key, options, MIGRATIONS).await
    }

    /// [`Store::open`] with a list of migrations chosen by the caller.
    #[cfg(test)]
    async fn open_with(
        home: &Home,
        key: StorageKey,
        migrations: &[(i64, &'static str)],
    ) -> Result<Self, StoreError> {
        Self::open_prepared(home, key, StoreOptions::default(), migrations).await
    }

    /// Connects to the file, checks that this build and this key may use it,
    /// and brings its schema up to date with `migrations`.
    async fn open_prepared(
        home: &Home,
        key: StorageKey,
        options: StoreOptions,
        migrations: &[(i64, &'static str)],
    ) -> Result<Self, StoreError> {
        let store = Self::connect(home, key, options).await?;
        if let Err(error) = store.prepare(migrations).await {
            store.pool.close().await;
            return Err(error);
        }
        Ok(store)
    }

    /// Connects to `store.db`, making the folder and an empty file first when
    /// they are missing. Nothing in the file is read or changed yet.
    async fn connect(
        home: &Home,
        key: StorageKey,
        options: StoreOptions,
    ) -> Result<Self, StoreError> {
        home.ensure()?;
        let path = home.store_db();
        prepare_file(&path)?;

        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(false)
            .foreign_keys(true)
            // A rollback journal, not a write-ahead log: the journal is
            // deleted with every commit, so no older copy of a page stays in
            // a file beside the database.
            .journal_mode(SqliteJournalMode::Delete)
            // A commit is written and synced before it returns (section 6,
            // "One writer": "commits before the result is used"). EXTRA
            // syncs the folder too, once the journal is deleted: with FULL,
            // a crash straight after a commit could bring the journal back
            // and with it undo the commit. What a sync does not cover is in
            // the module's documentation.
            .synchronous(SqliteSynchronous::Extra)
            // On macOS a sync alone leaves the commit in the drive's own
            // cache, where a power cut can lose it. With this, every sync
            // also has the drive write that cache out (F_FULLFSYNC). Other
            // systems do that in a sync already, and ignore the setting.
            // Only a test opens a store without it.
            .pragma("fullfsync", if options.full_sync { "ON" } else { "OFF" })
            // What is deleted or replaced is overwritten with zeros in the
            // file, so a deleted message key and an earlier ratchet state do
            // not stay behind in unused space (section 6, "Decrypt once").
            .pragma("secure_delete", "ON")
            // Nothing of the store goes to a temporary file elsewhere.
            .pragma("temp_store", "MEMORY")
            .disable_statement_logging();
        // One connection, kept for as long as the store is open: there is
        // one writer (section 6).
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .acquire_timeout(BEGIN_TIMEOUT);
        // From here on, nothing is kept in the file that was not committed
        // by a transaction of `conn`: see that module.
        let guard = Guard::default();
        let pool = guard.watching(pool).connect_with(options).await?;

        Ok(Self {
            pool,
            key: Arc::new(key),
            guard,
        })
    }

    /// Makes sure that this key may use the file, and brings the file's
    /// schema up to date.
    async fn prepare(&self, migrations: &[(i64, &'static str)]) -> Result<(), StoreError> {
        // No table and no row is changed before the file is known to be one
        // this build may touch and to belong to this key. A file that is new
        // gets its mark once its tables exist.
        refuse_newer_schema(&self.pool, migrations).await?;
        self.check_key().await?;
        self.migrate(migrations).await?;
        self.mark_with_key().await
    }

    /// Applies every migration that the file has not seen yet, each in a
    /// transaction of its own.
    async fn migrate(&self, migrations: &[(i64, &'static str)]) -> Result<(), StoreError> {
        let mut conn = Conn::begin(&self.pool, &self.guard).await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY) STRICT",
        )
        .execute(conn.get()?)
        .await?;
        conn.commit().await?;

        for (version, sql) in migrations {
            let mut conn = Conn::begin(&self.pool, &self.guard).await?;
            let applied: Option<i64> =
                sqlx::query_scalar("SELECT version FROM schema_migrations WHERE version = $1")
                    .bind(version)
                    .fetch_optional(conn.get()?)
                    .await?;
            if applied.is_none() {
                sqlx::raw_sql(*sql).execute(conn.get()?).await?;
                sqlx::query("INSERT INTO schema_migrations (version) VALUES ($1)")
                    .bind(version)
                    .execute(conn.get()?)
                    .await?;
            }
            conn.commit().await?;
        }
        Ok(())
    }

    /// Starts a transaction. It waits until every earlier transaction of this
    /// store has been committed or dropped, and gives up with an error if
    /// that takes longer than 30 seconds: a transaction is meant to be short.
    pub async fn begin(&self) -> Result<Tx, StoreError> {
        Ok(Tx {
            conn: Conn::begin(&self.pool, &self.guard).await?,
            key: Arc::clone(&self.key),
            removed_a_sealed_value: false,
        })
    }

    /// Closes the connection. A transaction that is still open is waited for.
    /// Every later call on this store, or on a clone of it, fails.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Checks that a file which is marked as belonging to a storage key
    /// belongs to this one. A file without a mark passes: it is new.
    ///
    /// Nothing is written here, so a key that is refused changes nothing.
    async fn check_key(&self) -> Result<(), StoreError> {
        let mut conn = self.pool.acquire().await?;
        let has_table: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'storage_key_check'",
        )
        .fetch_optional(&mut *conn)
        .await?;
        if has_table.is_none() {
            return Ok(());
        }
        let sealed: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT sealed FROM storage_key_check WHERE id = 1")
                .fetch_optional(&mut *conn)
                .await?;
        let Some(sealed) = sealed else {
            return Ok(());
        };
        // A value that opens was sealed with this key for this slot. What it
        // says is checked too, for a complete answer.
        let opened = self.key.open(slots::KEY_CHECK, &sealed);
        if !opened.is_ok_and(|text| text.as_slice() == KEY_CHECK_TEXT) {
            return Err(StoreError::WrongStorageKey);
        }
        Ok(())
    }

    /// Marks a new file as belonging to this storage key, and makes sure
    /// that the mark the file then carries is this key's.
    ///
    /// A mark that is there already stays. It can be another key's only if
    /// another process opened the new file at the same moment with a key of
    /// its own, which the daemon's lock is there to prevent (section 9).
    /// Should it happen, the process that came second is refused here and
    /// never seals anything with a key the file does not belong to.
    async fn mark_with_key(&self) -> Result<(), StoreError> {
        let mut conn = Conn::begin(&self.pool, &self.guard).await?;
        sqlx::query(
            "INSERT INTO storage_key_check (id, sealed) VALUES (1, $1) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(self.key.seal(slots::KEY_CHECK, KEY_CHECK_TEXT))
        .execute(conn.get()?)
        .await?;
        conn.commit().await?;
        self.check_key().await
    }
}

/// Makes sure `store.db` exists and is private before SQLite opens it.
///
/// SQLite would create the file with mode 0644. An empty file is a valid
/// empty database, so the file is made here first, with mode 0600 from the
/// moment it exists. SQLite gives its journal the mode of the database.
fn prepare_file(path: &Path) -> Result<(), StoreError> {
    let failed = |source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if is_private(path).map_err(failed)? {
                Ok(())
            } else {
                Err(StoreError::NotPrivate {
                    path: path.to_path_buf(),
                })
            }
        }
        Err(error) => Err(failed(error)),
    }
}

/// Refuses a file whose schema is ahead of this build. Nothing is written,
/// and nothing else in the file is read first: a newer version may keep
/// everything in another form, the proof of its storage key included.
async fn refuse_newer_schema(
    pool: &SqlitePool,
    migrations: &[(i64, &'static str)],
) -> Result<(), StoreError> {
    let has_table: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'schema_migrations'",
    )
    .fetch_optional(pool)
    .await?;
    if has_table.is_none() {
        return Ok(());
    }
    let known = migrations.iter().map(|(version, _)| *version).max();
    let found: Option<i64> = sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations")
        .fetch_one(pool)
        .await?;
    if let (Some(found), Some(known)) = (found, known)
        && found > known
    {
        return Err(StoreError::NewerSchema { found, known });
    }
    Ok(())
}

/// One database transaction on the store.
///
/// Everything a `Tx` reads is one consistent state of the store, and
/// everything it writes is kept together or not at all: nothing is visible to
/// a later transaction, or survives a crash, before [`Tx::commit`] has
/// returned. Dropping a `Tx` undoes what it did.
///
/// A `Tx` holds the store's only connection, so finish it soon: never keep
/// one open across a request to the hub, and never begin a second one, or
/// call [`Store::ratchet`], while the same task still holds one. The second
/// would wait for the first, which cannot finish.
///
/// A transaction can be lost before it is committed. After some errors, such
/// as a full disk or a write that failed, SQLite rolls the whole transaction
/// back by itself. And when a call to [`Tx::ratchet`] is dropped half way, as
/// a timeout around it does, nobody knows whether its writes were made. In
/// both cases every later call on that `Tx`, [`Tx::commit`] included, fails
/// with [`StoreError::TransactionLost`]. Nothing is ever written outside a
/// transaction, and no commit is reported that did not happen.
///
/// Dropping any other call half way leaves the transaction usable, with the
/// call's one write made or not made.
///
/// Drop a `Tx` inside the Tokio runtime. Giving the connection back to the
/// store needs the runtime, and outside it the drop panics.
#[must_use = "a transaction changes nothing until it is committed"]
pub struct Tx {
    conn: Conn,
    key: Arc<StorageKey>,
    /// Set once this transaction has deleted a message key or removed a
    /// ratchet record. See [`Tx::commit`].
    removed_a_sealed_value: bool,
}

impl fmt::Debug for Tx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tx").finish_non_exhaustive()
    }
}

impl Tx {
    /// Keeps everything this transaction did. When this returns `Ok`, SQLite
    /// has written the changes to the file and synced it: see "What a commit
    /// promises" in the module's documentation.
    ///
    /// A transaction that deleted a message key, or in which a ratchet
    /// operation removed a record, first writes the tables of sealed values
    /// anew. No deleted key, no removed record and no earlier version of a
    /// ratchet record is then left anywhere in the file (section 6, "Decrypt
    /// once"). That costs about as much as the ratchet state is large, once
    /// for each such transaction.
    pub async fn commit(mut self) -> Result<(), StoreError> {
        if self.removed_a_sealed_value {
            self.rewrite_sealed_tables().await?;
        }
        self.conn.commit().await
    }

    /// Writes `message_keys` and `ratchet_records` anew: reads every row,
    /// empties the table and puts the rows back.
    ///
    /// Deleting a message key is only worth something if the key cannot be
    /// had again from the file. An earlier version of a session record could
    /// derive it once more, so no such version may be left behind either.
    /// The same holds for a pre-key that was used up or pruned: a session
    /// could be started again from it.
    ///
    /// `secure_delete` overwrites a value when it is deleted or replaced. It
    /// does not clear the unused gap of a page that SQLite rebuilds while it
    /// rebalances a table, and a copy of a value that was current at that
    /// moment can stay there after the value itself is replaced.
    ///
    /// Emptying a whole table makes SQLite clear every page of it: the pages
    /// it frees are zeroed, and so is the one it keeps. The rows that go back
    /// are the current ones only. SQLite clears a table in one step, and not
    /// row by row, only if the table has no trigger and no foreign key, which
    /// is why `message_keys` has none. A test checks that it still does.
    ///
    /// The rows go through here as bytes, their names too, and are put back
    /// as they were. Whether a row is one this version could read is not
    /// judged here: a damaged record must not keep a message key from being
    /// deleted.
    async fn rewrite_sealed_tables(&mut self) -> Result<(), StoreError> {
        let what = "message key";
        let keys = sqlx::query(
            "SELECT CAST(message_id AS BLOB) AS name, sealed FROM message_keys \
             ORDER BY message_id",
        )
        .fetch_all(self.conn.get()?)
        .await?;
        sqlx::query("DELETE FROM message_keys")
            .execute(self.conn.get()?)
            .await?;
        for row in &keys {
            sqlx::query(
                "INSERT INTO message_keys (message_id, sealed) VALUES (CAST($1 AS TEXT), $2)",
            )
            .bind(column::<Vec<u8>>(row, "name", what)?)
            .bind(column::<Vec<u8>>(row, "sealed", what)?)
            .execute(self.conn.get()?)
            .await?;
        }

        let what = "ratchet record";
        let records = sqlx::query(
            "SELECT CAST(kind AS BLOB) AS kind_name, CAST(key AS BLOB) AS name, sealed \
             FROM ratchet_records ORDER BY kind, key",
        )
        .fetch_all(self.conn.get()?)
        .await?;
        sqlx::query("DELETE FROM ratchet_records")
            .execute(self.conn.get()?)
            .await?;
        for row in &records {
            sqlx::query(
                "INSERT INTO ratchet_records (kind, key, sealed) \
                 VALUES (CAST($1 AS TEXT), CAST($2 AS TEXT), $3)",
            )
            .bind(column::<Vec<u8>>(row, "kind_name", what)?)
            .bind(column::<Vec<u8>>(row, "name", what)?)
            .bind(column::<Vec<u8>>(row, "sealed", what)?)
            .execute(self.conn.get()?)
            .await?;
        }
        Ok(())
    }

    /// Undoes everything this transaction did. Dropping the `Tx` does the
    /// same. This form reports a failure to do so.
    pub async fn rollback(self) -> Result<(), StoreError> {
        self.conn.rollback().await
    }

    /// Seals a value for a slot with the storage key.
    fn seal(&self, slot: &str, plaintext: &[u8]) -> Vec<u8> {
        self.key.seal(slot, plaintext)
    }

    /// Opens a sealed value of a slot. `what` names the kind of value in the
    /// error.
    fn unseal(
        &self,
        slot: &str,
        sealed: &[u8],
        what: &'static str,
    ) -> Result<Zeroizing<Vec<u8>>, StoreError> {
        self.key
            .open(slot, sealed)
            .map_err(|_| StoreError::Unsealable { what })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use sqlx::Row;

    use super::testing::*;
    use super::*;
    use crate::paths::testing::home_in;

    #[tokio::test]
    async fn open_creates_the_folder_and_store_db() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let key = StorageKey::load_or_create(&home).unwrap();

        let store = Store::open(&home, key).await.unwrap();

        assert!(home.store_db().is_file());
        let mut tx = store.begin().await.unwrap();
        assert_eq!(tx.meta("nothing yet").await.unwrap(), None);
        tx.commit().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn open_creates_store_db_with_mode_0600_in_a_folder_of_mode_0700() {
        use crate::paths::testing::mode_of;

        let test = TestStore::new().await;
        assert_eq!(mode_of(test.home.root()), 0o700);
        assert_eq!(mode_of(&test.home.store_db()), 0o600);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_journal_of_a_running_transaction_is_private_and_gone_after_the_commit() {
        use crate::paths::testing::{mode_of, names_in};

        let test = TestStore::new().await;
        let journal = test.home.root().join("store.db-journal");

        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        assert!(journal.exists(), "{:?}", names_in(test.home.root()));
        assert_eq!(mode_of(&journal), 0o600);
        tx.commit().await.unwrap();

        assert_only_store_db(&test.home);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn everything_these_modules_create_in_the_folder_is_closed_to_other_users() {
        use handoff_core::ids::{DeviceId, Handle, MessageId};

        use crate::config::Config;
        use crate::paths::testing::mode_of;
        use crate::paths::{create_private_dir, write_private, write_private_new};

        // Everything the client's local state consists of, made the way the
        // daemon makes it, in a folder that did not exist.
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let key = StorageKey::load_or_create(&home).unwrap();
        let store = Store::open(&home, key).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        // While the transaction is open, SQLite's journal is in the folder too.
        check_modes(home.root(), &mut Vec::new());
        tx.commit().await.unwrap();
        Config {
            hub: "https://hub.example".to_owned(),
            handle: Handle::parse("finley").unwrap(),
            device_id: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            device_name: "macbook".to_owned(),
        }
        .save(&home)
        .unwrap();
        let id = MessageId::parse("msg_01JDK5Z8Q4T7W9X2R6M3N0B1CV").unwrap();
        create_private_dir(&home.inbox_files_dir(&id)).unwrap();
        write_private(&home.inbox_message_file(&id), b"an accepted message").unwrap();
        write_private_new(&home.inbox_files_dir(&id).join("records.csv"), b"a,b\n").unwrap();
        create_private_dir(&home.outbox_files_dir(&id)).unwrap();
        write_private(&home.outbox_message_file(&id), b"a sent message").unwrap();
        write_private(&home.invites_file(), b"{}").unwrap();
        write_private(&home.state_dir().join("notice"), b"1").unwrap();

        let mut seen = Vec::new();
        check_modes(home.root(), &mut seen);
        for expected in [
            "config.json",
            "device.key",
            "store.db",
            "invites.json",
            "inbox",
            "outbox",
            "state",
            "bin",
            "files",
            "message.md",
            "records.csv",
        ] {
            assert!(
                seen.iter().any(|name| name == expected),
                "{expected}: {seen:?}"
            );
        }

        /// Walks a folder: mode 0700 for every folder, 0600 for every file.
        fn check_modes(folder: &std::path::Path, seen: &mut Vec<String>) {
            assert_eq!(mode_of(folder), 0o700, "{folder:?}");
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                seen.push(entry.file_name().into_string().unwrap());
                if entry.file_type().unwrap().is_dir() {
                    check_modes(&entry.path(), seen);
                } else {
                    assert_eq!(mode_of(&entry.path()), 0o600, "{:?}", entry.path());
                }
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_store_db_open_to_other_users_is_refused_with_the_way_to_fix_it() {
        use crate::paths::testing::{mode_of, set_mode};

        for open_mode in [0o644, 0o640, 0o604, 0o660] {
            let test = TestStore::new().await;
            let (dir, home) = test.close().await;
            set_mode(&home.store_db(), open_mode);

            let key = StorageKey::load(&home).unwrap().unwrap();
            let error = Store::open(&home, key).await.unwrap_err();

            assert!(
                matches!(&error, StoreError::NotPrivate { path } if *path == home.store_db()),
                "{open_mode:o}: {error:?}"
            );
            let message = error.to_string();
            assert!(message.contains("chmod 600"), "{message}");
            assert!(
                message.contains(home.store_db().to_str().unwrap()),
                "{message}"
            );
            assert_eq!(
                mode_of(&home.store_db()),
                open_mode,
                "the mode is not changed"
            );
            drop(dir);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn open_refuses_a_folder_open_to_other_users() {
        use crate::paths::testing::set_mode;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        fs::create_dir(home.root()).unwrap();
        set_mode(home.root(), 0o755);

        let error = Store::open(&home, StorageKey::generate())
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::Folder(PathError::NotPrivate { .. })),
            "{error:?}"
        );
        assert!(!home.store_db().exists());
    }

    #[tokio::test]
    async fn the_connection_keeps_the_settings_the_store_relies_on() {
        // Opened the way the daemon opens it, and not the way a test does.
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let key = StorageKey::load_or_create(&home).unwrap();
        let store = Store::open(&home, key).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        let foreign_keys: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(foreign_keys, 1, "a key or outbox entry needs its message");
        let synchronous: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(
            synchronous, 3,
            "EXTRA: the file and its folder are synced when a commit returns"
        );
        let fullfsync: i64 = sqlx::query_scalar("PRAGMA fullfsync")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(
            fullfsync, 1,
            "a sync asks the drive to write out its own cache, so a commit outlasts a power cut"
        );
        let secure_delete: i64 = sqlx::query_scalar("PRAGMA secure_delete")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(
            secure_delete, 1,
            "what is deleted is overwritten with zeros"
        );
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(journal_mode, "delete", "no log of older pages is kept");
        let temp_store: i64 = sqlx::query_scalar("PRAGMA temp_store")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(
            temp_store, 2,
            "MEMORY: no temporary file outside the folder"
        );
    }

    /// The settings of a store's connection that a commit and a deletion
    /// rely on, each as SQLite reports it.
    async fn settings_of(store: &Store) -> Vec<(&'static str, String)> {
        let mut tx = store.begin().await.unwrap();
        let mut settings = Vec::new();
        for (name, pragma) in [
            ("foreign_keys", "PRAGMA foreign_keys"),
            ("synchronous", "PRAGMA synchronous"),
            ("fullfsync", "PRAGMA fullfsync"),
            ("secure_delete", "PRAGMA secure_delete"),
            ("temp_store", "PRAGMA temp_store"),
        ] {
            let value: i64 = sqlx::query_scalar(pragma)
                .fetch_one(tx.conn.raw())
                .await
                .unwrap();
            settings.push((name, value.to_string()));
        }
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        settings.push(("journal_mode", journal_mode));
        settings
    }

    #[tokio::test]
    async fn a_store_is_opened_without_the_full_sync_only_when_a_test_asks_for_it() {
        // The default, by both constructors, is the store a person relies on.
        assert_eq!(StoreOptions::default(), StoreOptions { full_sync: true });
        assert!(StoreOptions::default().survives_a_power_cut());
        assert!(!StoreOptions::for_tests().survives_a_power_cut());

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let key = || StorageKey::load_or_create(&home).unwrap();

        let store = Store::open(&home, key()).await.unwrap();
        let by_default = settings_of(&store).await;
        store.close().await;
        let store = Store::open_with_options(&home, key(), StoreOptions::default())
            .await
            .unwrap();
        assert_eq!(settings_of(&store).await, by_default);
        store.close().await;
        assert!(
            by_default.contains(&("fullfsync", "1".to_owned())),
            "{by_default:?}"
        );

        // A test's store differs in that one setting and in nothing else:
        // its commits are still synced, and what it deletes is still gone.
        let store = Store::open_with_options(&home, key(), StoreOptions::for_tests())
            .await
            .unwrap();
        let for_tests = settings_of(&store).await;
        store.close().await;
        let differing: Vec<_> = by_default
            .iter()
            .zip(&for_tests)
            .filter(|(default, test)| default != test)
            .collect();
        assert_eq!(
            differing,
            [(
                &("fullfsync", "1".to_owned()),
                &("fullfsync", "0".to_owned())
            )]
        );

        // The choice is made at each opening and is not kept in the file: a
        // folder that a test opened is opened with the full sync again.
        let store = Store::open(&home, key()).await.unwrap();
        assert_eq!(settings_of(&store).await, by_default);
    }

    #[test]
    fn nothing_outside_a_test_opens_a_store_without_the_full_sync() {
        // No environment variable, file or flag turns the full sync off:
        // the one way is `StoreOptions::for_tests()`, in code. This reads
        // the sources of the crate and finds every place that calls it. Each
        // must be test code: a file named `testing.rs`, or a module that is
        // compiled for tests only.
        fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    rust_files(&path, out);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }
        /// The lines of a file that are compiled into the binary: all of
        /// them up to its first module that is for tests only. Such modules
        /// stand at the end of a file.
        fn shipped_lines(text: &str) -> Vec<&str> {
            let lines: Vec<&str> = text.lines().collect();
            let test_module = lines.windows(2).position(|pair| {
                let module = pair[1].trim();
                pair[0].trim() == "#[cfg(test)]"
                    && module.ends_with('{')
                    && ["mod ", "pub(crate) mod ", "pub(super) mod ", "pub mod "]
                        .iter()
                        .any(|start| module.starts_with(start))
            });
            lines[..test_module.unwrap_or(lines.len())].to_vec()
        }
        assert_eq!(
            shipped_lines(
                "a();\n#[cfg(test)]\nfn only_one_item() {}\nb();\n#[cfg(test)]\nmod tests {\n    c();\n}\n"
            ),
            ["a();", "#[cfg(test)]", "fn only_one_item() {}", "b();"]
        );

        let call = ["for_", "tests("].concat();
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&source, &mut files);
        assert!(files.len() > 10, "the walk found the crate's sources");

        let (mut definitions, mut calls_in_tests) = (0, 0);
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            let is_test_file = file.file_name().is_some_and(|name| name == "testing.rs");
            let shipped = if is_test_file {
                Vec::new()
            } else {
                shipped_lines(&text)
            };
            let mut calls_shipped = 0;
            for (number, line) in shipped.iter().enumerate() {
                let code = line.split("//").next().unwrap_or_default();
                if !code.contains(&call) {
                    continue;
                }
                calls_shipped += 1;
                // The one place outside a test is where it is defined.
                assert!(
                    code.contains("pub const fn ") && file.ends_with("store/mod.rs"),
                    "{}:{} opens a store without the full sync outside a test: {line}",
                    file.display(),
                    number + 1
                );
                definitions += 1;
            }
            calls_in_tests += text.matches(&call).count() - calls_shipped;
        }
        assert_eq!(definitions, 1, "the scan finds the definition");
        assert!(calls_in_tests > 1, "the scan finds the calls in tests");
    }

    #[tokio::test]
    async fn a_store_db_left_in_write_ahead_log_mode_is_brought_back_to_a_rollback_journal() {
        use sqlx::Connection;
        use sqlx::sqlite::SqliteJournalMode;

        // A write-ahead log keeps older copies of pages in a file beside the
        // database, where a deleted key could outlive its deletion.
        let test = TestStore::new().await;
        let (dir, home) = test.close().await;
        let mut other_tool = SqliteConnectOptions::new()
            .filename(home.store_db())
            .journal_mode(SqliteJournalMode::Wal)
            .connect()
            .await
            .unwrap();
        sqlx::query("INSERT INTO meta (name, value) VALUES ('written in wal mode', 'kept')")
            .execute(&mut other_tool)
            .await
            .unwrap();
        other_tool.close().await.unwrap();

        let store = open(&home).await;
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.meta("written in wal mode").await.unwrap().as_deref(),
            Some("kept")
        );
        tx.set_meta("cursor", "41").await.unwrap();
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(journal_mode, "delete");
        tx.commit().await.unwrap();

        assert_only_store_db(&home);
        drop(dir);
    }

    /// Opens the store as tests do ([`open`]), and tries again for up to
    /// 5 seconds while SQLite reports the file as busy (result code 5). Any
    /// other failure, and a file that stays busy, fails the test.
    async fn open_once_no_longer_busy(home: &Home) -> Store {
        for _ in 0..200 {
            let key = StorageKey::load(home).unwrap().unwrap();
            match Store::open_with_options(home, key, StoreOptions::for_tests()).await {
                Ok(store) => return store,
                Err(StoreError::Database(sqlx::Error::Database(busy)))
                    if busy.code().as_deref() == Some("5") =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(other) => panic!("the store did not open: {other:?}"),
            }
        }
        panic!("the store was still busy 5 seconds after the other program had gone");
    }

    #[tokio::test]
    async fn a_store_db_that_another_program_keeps_in_write_ahead_log_mode_is_refused() {
        use sqlx::Connection;
        use sqlx::sqlite::SqliteJournalMode;

        // While another program has the file open in write-ahead log mode,
        // SQLite cannot leave that mode. The store must then not open at
        // all: it would run with a log beside it that keeps older copies of
        // pages. SQLite reports the file as locked, and that ends the open.
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();
        let (dir, home) = test.close().await;
        let mut other_tool = SqliteConnectOptions::new()
            .filename(home.store_db())
            .journal_mode(SqliteJournalMode::Wal)
            .connect()
            .await
            .unwrap();
        let seen: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM meta")
            .fetch_one(&mut other_tool)
            .await
            .unwrap();
        assert_eq!(seen, 1);

        let key = StorageKey::load(&home).unwrap().unwrap();
        let error = Store::open(&home, key).await.unwrap_err();
        // SQLITE_BUSY, which is result code 5.
        assert!(
            matches!(
                &error,
                StoreError::Database(sqlx::Error::Database(busy))
                    if busy.code().as_deref() == Some("5")
            ),
            "{error:?}"
        );

        // Once the other program is gone, the store opens as it should.
        // The open that was refused above left a connection of its own,
        // which SQLite closes a moment after the error came back, on
        // another thread. Until it is closed the file is still held in
        // write-ahead log mode, and an open says busy once more. So this
        // waits while SQLite says busy, and for nothing else.
        other_tool.close().await.unwrap();
        let store = open_once_no_longer_busy(&home).await;
        let mut tx = store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("41"));
        let journal_mode: String = sqlx::query_scalar("PRAGMA journal_mode")
            .fetch_one(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(journal_mode, "delete");
        tx.commit().await.unwrap();
        assert_only_store_db(&home);
        drop(dir);
    }

    #[tokio::test]
    async fn sqlite_clears_each_table_of_sealed_values_in_one_step() {
        // `Tx::commit` relies on this after a message key was deleted: a
        // table cleared in one step has every page zeroed, where rows deleted
        // one by one leave the unused gaps of the pages as they were. SQLite
        // does it for a DELETE without WHERE on a table that has no trigger
        // and no foreign key. Its plan then holds the one instruction `Clear`
        // and no loop over the rows.
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        for (table, plan) in [
            ("message_keys", "EXPLAIN DELETE FROM message_keys"),
            ("ratchet_records", "EXPLAIN DELETE FROM ratchet_records"),
        ] {
            let instructions: Vec<String> = sqlx::query(plan)
                .fetch_all(tx.conn.raw())
                .await
                .unwrap()
                .iter()
                .map(|row| row.get::<String, _>("opcode"))
                .collect();
            assert!(
                instructions.iter().any(|opcode| opcode == "Clear"),
                "{table}: {instructions:?}"
            );
            for row_by_row in ["Rewind", "Next", "Delete"] {
                assert!(
                    !instructions.iter().any(|opcode| opcode == row_by_row),
                    "{table}: {instructions:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_reopened_store_keeps_its_data_and_the_migration_ran_once() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();

        // Twice, to show that reopening is not a one-off.
        let test = test.reopen().await;
        let test = test.reopen().await;

        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("41"));
        let versions: Vec<i64> =
            sqlx::query_scalar("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(tx.conn.raw())
                .await
                .unwrap();
        assert_eq!(versions, every_version());
    }

    /// A migration no build has yet: the one after the last of
    /// [`MIGRATIONS`].
    const LATER_MIGRATION: &str =
        "CREATE TABLE added_later (id INTEGER PRIMARY KEY, note TEXT NOT NULL) STRICT;
         INSERT INTO added_later (id, note) VALUES (1, 'made by a later migration');";

    /// The versions of [`MIGRATIONS`], in order.
    fn every_version() -> Vec<i64> {
        MIGRATIONS.iter().map(|(version, _)| *version).collect()
    }

    /// The version [`LATER_MIGRATION`] stands for.
    const LATER: i64 = MIGRATIONS.len() as i64 + 1;

    /// The migrations of this build, and one more after them.
    fn with_a_later_migration() -> Vec<(i64, &'static str)> {
        let mut migrations = MIGRATIONS.to_vec();
        migrations.push((LATER, LATER_MIGRATION));
        migrations
    }

    #[tokio::test]
    async fn a_later_migration_is_applied_once_to_a_store_that_has_data() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let first = MIGRATIONS;
        let both = with_a_later_migration();

        let store = Store::open_with(&home, StorageKey::load_or_create(&home).unwrap(), first)
            .await
            .unwrap();
        let mut tx = store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();
        store.close().await;

        for _ in 0..2 {
            let key = StorageKey::load(&home).unwrap().unwrap();
            let store = Store::open_with(&home, key, &both).await.unwrap();
            let mut tx = store.begin().await.unwrap();
            assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("41"));
            let notes: Vec<String> = sqlx::query_scalar("SELECT note FROM added_later")
                .fetch_all(tx.conn.raw())
                .await
                .unwrap();
            assert_eq!(notes, ["made by a later migration"], "applied exactly once");
            let versions: Vec<i64> =
                sqlx::query_scalar("SELECT version FROM schema_migrations ORDER BY version")
                    .fetch_all(tx.conn.raw())
                    .await
                    .unwrap();
            assert_eq!(versions, [every_version(), vec![LATER]].concat());
            drop(tx);
            store.close().await;
        }
    }

    #[tokio::test]
    async fn a_migration_that_fails_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let mut broken = MIGRATIONS.to_vec();
        broken.push((
            LATER,
            "CREATE TABLE half_made (id INTEGER PRIMARY KEY) STRICT; THIS IS NOT SQL;",
        ));

        let key = StorageKey::load_or_create(&home).unwrap();
        let error = Store::open_with(&home, key, &broken).await.unwrap_err();
        assert!(matches!(error, StoreError::Database(_)), "{error:?}");

        // The migrations before it stay, the broken one left nothing behind,
        // and the store opens with the migrations that work.
        let key = StorageKey::load(&home).unwrap().unwrap();
        let store = Store::open_with(&home, key, MIGRATIONS).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        let tables: Vec<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_schema WHERE name = 'half_made'")
                .fetch_all(tx.conn.raw())
                .await
                .unwrap();
        assert!(tables.is_empty());
    }

    #[tokio::test]
    async fn a_store_written_by_a_newer_version_is_refused_and_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let newer = with_a_later_migration();
        let store = Store::open_with(&home, StorageKey::load_or_create(&home).unwrap(), &newer)
            .await
            .unwrap();
        store.close().await;
        let before = fs::read(home.store_db()).unwrap();

        let key = StorageKey::load(&home).unwrap().unwrap();
        let error = Store::open(&home, key).await.unwrap_err();

        assert!(
            matches!(error, StoreError::NewerSchema { found, known } if found == LATER && known == LATER - 1),
            "{error:?}"
        );
        assert_eq!(fs::read(home.store_db()).unwrap(), before);
    }

    #[tokio::test]
    async fn a_newer_store_is_called_newer_also_when_its_key_check_cannot_be_read() {
        // A later version may keep the proof of its key in another form.
        // This version must then say that the file is newer, and not that
        // it was sealed with another key.
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let newer = with_a_later_migration();
        let store = Store::open_with(&home, StorageKey::load_or_create(&home).unwrap(), &newer)
            .await
            .unwrap();
        let mut tx = store.begin().await.unwrap();
        sqlx::query("UPDATE storage_key_check SET sealed = x'00'")
            .execute(tx.conn.raw())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        store.close().await;
        let before = fs::read(home.store_db()).unwrap();

        let key = StorageKey::load(&home).unwrap().unwrap();
        let error = Store::open(&home, key).await.unwrap_err();

        assert!(
            matches!(error, StoreError::NewerSchema { found, known } if found == LATER && known == LATER - 1),
            "{error:?}"
        );
        assert_eq!(fs::read(home.store_db()).unwrap(), before);
    }

    #[tokio::test]
    async fn of_two_first_starts_with_different_keys_only_one_gets_the_store() {
        // The daemon's lock keeps two processes from opening one folder
        // (section 9). Should it happen all the same, on a new folder, each
        // finds the file without a mark and brings a key of its own. Only
        // one can mark the file, and the other must not go on with a key the
        // file does not belong to: what it sealed would never open again.
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let late = Store::connect(&home, StorageKey::generate(), StoreOptions::default())
            .await
            .unwrap();
        late.check_key().await.unwrap();

        // Meanwhile the other process opens the store, and marks it.
        let first = open(&home).await;
        let mut tx = first.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();
        let before = dump(&first).await;

        // The late one goes on from where it was.
        late.migrate(MIGRATIONS).await.unwrap();
        let error = late.mark_with_key().await.unwrap_err();
        assert!(matches!(error, StoreError::WrongStorageKey), "{error:?}");
        late.close().await;

        assert_eq!(dump(&first).await, before);
    }

    #[tokio::test]
    async fn opening_with_another_storage_key_fails_cleanly_and_changes_nothing() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();
        let (dir, home) = test.close().await;
        let before = fs::read(home.store_db()).unwrap();

        let error = Store::open(&home, StorageKey::generate())
            .await
            .unwrap_err();

        assert!(matches!(error, StoreError::WrongStorageKey), "{error:?}");
        assert_eq!(
            fs::read(home.store_db()).unwrap(),
            before,
            "a key that is refused changes nothing"
        );
        assert_only_store_db(&home);

        // The right key still opens it.
        let key = StorageKey::load(&home).unwrap().unwrap();
        let store = Store::open(&home, key).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("41"));
        drop(dir);
    }

    #[tokio::test]
    async fn another_storage_key_is_refused_before_a_pending_migration_runs() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let first = MIGRATIONS;
        let both = with_a_later_migration();
        let store = Store::open_with(&home, StorageKey::load_or_create(&home).unwrap(), first)
            .await
            .unwrap();
        store.close().await;
        let before = fs::read(home.store_db()).unwrap();

        let error = Store::open_with(&home, StorageKey::generate(), &both)
            .await
            .unwrap_err();

        assert!(matches!(error, StoreError::WrongStorageKey), "{error:?}");
        assert_eq!(
            fs::read(home.store_db()).unwrap(),
            before,
            "the migration did not run for a key that was refused"
        );

        // With the right key the migration runs.
        let key = StorageKey::load(&home).unwrap().unwrap();
        let store = Store::open_with(&home, key, &both).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        let versions: Vec<i64> =
            sqlx::query_scalar("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(tx.conn.raw())
                .await
                .unwrap();
        assert_eq!(versions, [every_version(), vec![LATER]].concat());
    }

    /// Migration 2 (section 7, Targets): a store that was written before a
    /// message could name a target gets the three columns, and every
    /// message it held has no target.
    #[tokio::test]
    async fn the_targets_migration_gives_the_messages_of_an_older_store_no_target() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let before = [MIGRATIONS[0]];
        let store = Store::open_with(&home, StorageKey::load_or_create(&home).unwrap(), &before)
            .await
            .unwrap();
        // A row as the first version of the schema held it.
        let (alice, bobby) = (Party::new("alice"), Party::new("bobby"));
        let old = message(
            &alice,
            &bobby,
            Direction::Incoming,
            1,
            "2026-11-23T10:15:00Z",
        );
        let mut tx = store.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO messages (id, thread, re, status, direction, peer, from_device, \
             subject, created_at, expires_at, attachment_sizes, envelope, sig, hub_state, \
             delivered, phase, held_by, sent_by_session) \
             VALUES ($1, $1, NULL, NULL, 'incoming', $2, $3, $4, $5, $6, '[]', $7, $8, \
             'waiting', 0, 'pending', NULL, NULL)",
        )
        .bind(old.id.as_str())
        .bind(old.peer.to_string())
        .bind(old.from_device.as_str())
        .bind(old.subject.as_str())
        .bind(old.created_at.unix())
        .bind(old.expires_at.unix())
        .bind(old.envelope.envelope.as_slice())
        .bind(old.envelope.sig.as_bytes().as_slice())
        .execute(tx.conn.raw())
        .await
        .unwrap();
        tx.commit().await.unwrap();
        store.close().await;

        let key = StorageKey::load(&home).unwrap().unwrap();
        let store = Store::open(&home, key).await.unwrap();
        let mut tx = store.begin().await.unwrap();
        let read = tx.message(&old.id).await.unwrap().unwrap();
        assert_eq!(read.to_device, None);
        assert_eq!(read.to_session, None);
        assert_eq!(read.from_session, None);
        assert_eq!(read.subject, old.subject);

        // And a message with a target is kept with it.
        let mut targeted = message(
            &alice,
            &bobby,
            Direction::Incoming,
            2,
            "2026-11-23T10:16:00Z",
        );
        targeted.to_device = Some(bobby.device_id.clone());
        targeted.to_session = Some("macbook/api".to_owned());
        targeted.from_session = Some("server/my project".to_owned());
        tx.insert_message(&targeted).await.unwrap();
        assert_eq!(tx.message(&targeted.id).await.unwrap().unwrap(), targeted);
    }

    #[tokio::test]
    async fn the_storage_key_check_is_a_sealed_value_of_its_own_slot() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        let rows = sqlx::query("SELECT id, sealed FROM storage_key_check")
            .fetch_all(tx.conn.raw())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let sealed: Vec<u8> = rows[0].get("sealed");
        assert_eq!(
            tx.key.open("store/key-check", &sealed).unwrap().as_slice(),
            b"handoff.md store"
        );
    }

    #[tokio::test]
    async fn a_transaction_that_is_dropped_or_rolled_back_changes_nothing() {
        let test = TestStore::new().await;
        {
            let mut tx = test.store.begin().await.unwrap();
            tx.set_meta("cursor", "dropped").await.unwrap();
        }
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap(), None);
        tx.set_meta("cursor", "rolled back").await.unwrap();
        tx.rollback().await.unwrap();

        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap(), None);
        tx.set_meta("cursor", "kept").await.unwrap();
        tx.commit().await.unwrap();

        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("kept"));
    }

    #[tokio::test]
    async fn a_transaction_that_sqlite_rolled_back_refuses_everything_that_follows() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("committed earlier", "kept").await.unwrap();
        tx.commit().await.unwrap();
        let before = dump(&test.store).await;

        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("before the failure", "written").await.unwrap();
        // The value needs pages the file may not get. After this error
        // SQLite has rolled the whole transaction back by itself, and the
        // connection is in no transaction at all.
        forbid_growth(&mut tx).await;
        let error = tx
            .set_meta("too large", &"x".repeat(1 << 20))
            .await
            .unwrap_err();
        assert!(matches!(error, StoreError::Database(_)), "{error:?}");
        allow_growth(&mut tx).await;

        // Whatever ran now would be kept at once and on its own, with the
        // first half of the transaction gone.
        let after = tx.set_meta("after the failure", "written").await;
        assert!(
            matches!(after, Err(StoreError::TransactionLost)),
            "{after:?}"
        );
        let read = tx.meta("committed earlier").await;
        assert!(matches!(read, Err(StoreError::TransactionLost)), "{read:?}");
        let committed = tx.commit().await;
        assert!(
            matches!(committed, Err(StoreError::TransactionLost)),
            "{committed:?}"
        );

        assert_eq!(dump(&test.store).await, before);
        // The store itself goes on.
        let mut tx = test.store.begin().await.unwrap();
        tx.set_meta("cursor", "41").await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("41"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_second_transaction_waits_for_the_first_to_finish() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        let test = TestStore::new().await;
        let first_done = Arc::new(AtomicBool::new(false));

        let mut first = test.store.begin().await.unwrap();
        first.set_meta("order", "first").await.unwrap();

        let second = {
            let (store, first_done) = (test.store.clone(), Arc::clone(&first_done));
            tokio::spawn(async move {
                let mut tx = store.begin().await.unwrap();
                assert!(
                    first_done.load(Ordering::Acquire),
                    "the second transaction began while the first was still open"
                );
                let seen = tx.meta("order").await.unwrap();
                tx.set_meta("order", "second").await.unwrap();
                tx.commit().await.unwrap();
                seen
            })
        };

        // Give the second task every chance to get in, if it could.
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!second.is_finished());
        first_done.store(true, Ordering::Release);
        first.commit().await.unwrap();

        assert_eq!(second.await.unwrap().as_deref(), Some("first"));
        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(tx.meta("order").await.unwrap().as_deref(), Some("second"));
    }

    #[tokio::test]
    async fn a_closed_store_refuses_further_use() {
        let test = TestStore::new().await;
        let clone = test.store.clone();
        test.store.close().await;
        assert!(matches!(clone.begin().await, Err(StoreError::Database(_))));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_store_and_its_transactions_can_move_between_the_daemons_tasks() {
        // The daemon serves each client in a task of its own. What it awaits
        // there has to be `Send`, or the task cannot be spawned.
        fn sendable<T: Send>(value: T) -> T {
            value
        }
        fn shareable<T: Send + Sync + Clone>(_: &T) {}

        let test = TestStore::new().await;
        shareable(&test.store);
        let store = test.store.clone();
        let worked = tokio::spawn(sendable(async move {
            let mut tx = sendable(store.begin()).await.unwrap();
            sendable(tx.set_meta("from another task", "yes"))
                .await
                .unwrap();
            let sessions = sendable(tx.ratchet(|records| {
                records
                    .keys(handoff_session::RecordKind::Session)
                    .map_err(SessionError::from)
            }))
            .await
            .unwrap();
            let tx = sendable(tx);
            sendable(tx.commit()).await.unwrap();
            sessions
        }))
        .await
        .unwrap();
        assert!(worked.is_empty());

        let mut tx = test.store.begin().await.unwrap();
        assert_eq!(
            tx.meta("from another task").await.unwrap().as_deref(),
            Some("yes")
        );
    }

    #[tokio::test]
    async fn req_01_debug_output_of_the_store_and_a_transaction_shows_nothing() {
        let test = TestStore::new().await;
        let tx = test.store.begin().await.unwrap();
        assert_eq!(format!("{:?}", test.store), "Store { .. }");
        assert_eq!(format!("{tx:?}"), "Tx { .. }");
    }
}
