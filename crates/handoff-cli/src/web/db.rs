//! `web.db`: what the web device must remember (section 14, Operation).
//!
//! It is a SQLite file in the handoff folder, mode 0600, with the registered
//! clients, the grants of the connected chats, the owner's browser sessions,
//! the owner's one-time code and the tokens given to cards. `handoff web`
//! reads and writes it, and so do `handoff web code`, `web clients` and `web
//! disconnect`, each in a process of its own.
//!
//! A token, a code or a cookie is kept only as its SHA-256
//! ([`crate::web::secrets::Kept`]). A row is found by the finder of what was
//! presented, and accepted only when the hashes are equal by `sodium_memcmp`.
//! No query is built from input: every statement is a fixed text with
//! numbered parameters.
//!
//! Every change that reads before it writes runs in one transaction that
//! takes the write lock when it begins, so two processes never act on the
//! same row at once: a code is used once, and a refresh token is replaced
//! once.

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use handoff_core::ids::{MessageId, SessionId};
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{ConnectOptions, Sqlite, SqlitePool, Transaction};

use crate::paths::{Home, is_private};
use crate::web::secrets::{self, Kept};

/// Section 14: the owner's one-time code works for 10 minutes.
pub const OWNER_CODE_SECONDS: i64 = 10 * 60;
/// Section 14: five wrong tries cancel the owner's code.
pub const OWNER_CODE_TRIES: i64 = 5;
/// Section 14: the owner's session is good for 30 days from its last use.
pub const BROWSER_SECONDS: i64 = 30 * 24 * 60 * 60;
/// Section 14: the code of `/oauth/authorize` works for 60 seconds.
pub const AUTH_CODE_SECONDS: i64 = 60;
/// Section 14: an access token is good for 1 hour.
pub const ACCESS_SECONDS: i64 = 60 * 60;
/// Section 14: a refresh token is good for 30 days.
pub const REFRESH_SECONDS: i64 = 30 * 24 * 60 * 60;
/// Section 14: a card's token is good for 10 minutes.
pub const CARD_TOKEN_SECONDS: i64 = 10 * 60;
/// Section 14: five wrong tokens for one message cancel every token given
/// for it.
pub const CARD_TOKEN_TRIES: i64 = 5;

/// How long a registered client that no chat was connected with is kept.
/// Anybody who finds the address can register one, so they do not pile up.
const UNCONNECTED_CLIENT_SECONDS: i64 = 24 * 60 * 60;
/// The most registered clients without a connected chat that are kept. The
/// oldest go first.
const MAX_UNCONNECTED_CLIENTS: i64 = 256;
/// The most tokens for cards that wait at one time. A chat is given one with
/// every "Approval needed", and the oldest go first.
const MAX_CARD_TOKENS: i64 = 1024;

/// The name of the file in the handoff folder.
pub const FILE_NAME: &str = "web.db";

/// The tables. Nothing here holds a token, a code or a cookie: `finder` and
/// `hash` are both SHA-256 values (see `secrets`).
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS clients (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    redirects TEXT NOT NULL,
    created BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS grants (
    client TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    redirect_host TEXT NOT NULL,
    session TEXT NOT NULL,
    created BIGINT NOT NULL,
    last_call BIGINT
);
CREATE TABLE IF NOT EXISTS tokens (
    hash TEXT PRIMARY KEY,
    finder TEXT NOT NULL,
    kind TEXT NOT NULL,
    client TEXT NOT NULL,
    expires BIGINT NOT NULL,
    used BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS tokens_finder ON tokens (finder);
CREATE TABLE IF NOT EXISTS codes (
    hash TEXT PRIMARY KEY,
    finder TEXT NOT NULL,
    client TEXT NOT NULL,
    redirect TEXT NOT NULL,
    challenge TEXT NOT NULL,
    expires BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS codes_finder ON codes (finder);
CREATE TABLE IF NOT EXISTS owner_code (
    one INTEGER PRIMARY KEY CHECK (one = 1),
    hash TEXT NOT NULL,
    expires BIGINT NOT NULL,
    wrong BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS browsers (
    hash TEXT PRIMARY KEY,
    finder TEXT NOT NULL,
    last_used BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS browsers_finder ON browsers (finder);
CREATE TABLE IF NOT EXISTS card_tokens (
    hash TEXT PRIMARY KEY,
    finder TEXT NOT NULL,
    message TEXT NOT NULL,
    session TEXT NOT NULL,
    expires BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS card_tokens_finder ON card_tokens (finder);
CREATE TABLE IF NOT EXISTS card_tries (
    message TEXT PRIMARY KEY,
    wrong BIGINT NOT NULL
);
";

/// Why `web.db` could not be used.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The file could not be made or looked at.
    #[error("{path:?} cannot be used: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: io::Error,
    },
    /// Other users can read the file.
    #[error("{path:?} can be read by other users. Close it with `chmod 600` and try again")]
    NotPrivate {
        /// The file.
        path: PathBuf,
    },
    /// SQLite failed.
    #[error("web.db cannot be read or written ({0})")]
    Sql(#[from] sqlx::Error),
}

/// A registered client (RFC 7591).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Client {
    /// Its id.
    pub id: String,
    /// The name it registered under, cleaned.
    pub name: String,
    /// The redirect addresses it registered, each on the list.
    pub redirects: Vec<String>,
}

/// A connected chat: a client with a grant (section 14, Sessions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chat {
    /// The id of its client, which `handoff web disconnect` takes.
    pub id: String,
    /// The client's name as it registered.
    pub name: String,
    /// The host of the redirect address it was connected through.
    pub redirect_host: String,
    /// Its session on the web device.
    pub session: SessionId,
    /// When it was connected.
    pub connected: i64,
    /// When it last called a tool.
    pub last_call: Option<i64>,
}

/// Who calls `/mcp`: the chat a valid access token belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// The id of the chat's client.
    pub client: String,
    /// The client's name as it registered.
    pub name: String,
    /// The chat's session on the web device.
    pub session: SessionId,
}

/// What a token request is given: the new secrets, as they are kept.
pub(crate) struct NewTokens {
    /// The access token.
    pub(crate) access: Kept,
    /// The refresh token.
    pub(crate) refresh: Kept,
}

/// Why a token request was refused. Each is `invalid_grant` to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrantError {
    /// No such code or refresh token, or it is used up or too old.
    Unknown,
    /// It was given to another client, or for another redirect address.
    NotThisClients,
    /// The verifier does not answer the challenge of the code.
    WrongVerifier,
    /// A refresh token came a second time. Its grant was ended.
    UsedTwice,
}

impl GrantError {
    /// The reason code for the log.
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Unknown => "unknown_grant",
            Self::NotThisClients => "not_this_clients",
            Self::WrongVerifier => "wrong_verifier",
            Self::UsedTwice => "refresh_used_twice",
        }
    }
}

/// `web.db`, open.
#[derive(Clone, Debug)]
pub struct Db {
    pool: SqlitePool,
}

type Tx = Transaction<'static, Sqlite>;

impl Db {
    /// Opens `web.db` in the handoff folder, making it with mode 0600 when
    /// it is not there. A file that other users can read is refused.
    pub async fn open(home: &Home) -> Result<Self, DbError> {
        Self::open_at(&home.root().join(FILE_NAME)).await
    }

    /// [`Db::open`] for a path.
    pub async fn open_at(path: &Path) -> Result<Self, DbError> {
        prepare_file(path)?;
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(false)
            // A rollback journal: it is deleted with every commit, and
            // SQLite gives it the mode of the database.
            .journal_mode(SqliteJournalMode::Delete)
            .synchronous(SqliteSynchronous::Full)
            // What is deleted is overwritten in the file.
            .pragma("secure_delete", "ON")
            .pragma("temp_store", "MEMORY")
            // `handoff web code` writes while `handoff web` runs.
            .busy_timeout(Duration::from_secs(10))
            .disable_statement_logging();
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        Ok(Self { pool })
    }

    /// Closes the file.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// A transaction that holds the write lock from its start.
    async fn begin(&self) -> Result<Tx, sqlx::Error> {
        self.pool.begin_with("BEGIN IMMEDIATE").await
    }

    // ----- The owner's one-time code and browser sessions -----

    /// Keeps a new one-time code for the owner, in the place of any earlier
    /// one: one code is good at a time (section 14, "Signing in as the
    /// owner").
    pub(crate) async fn set_owner_code(&self, code: &Kept, now: i64) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO owner_code (one, hash, expires, wrong) VALUES (1, $1, $2, 0) \
             ON CONFLICT (one) DO UPDATE SET hash = $1, expires = $2, wrong = 0",
        )
        .bind(code.hash.to_string())
        .bind(now + OWNER_CODE_SECONDS)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Tries what somebody entered as the owner's code. True for the code
    /// that is good now, which is used up by this. A wrong try is counted,
    /// and the fifth cancels the code (section 14).
    pub(crate) async fn try_owner_code(&self, entered: &str, now: i64) -> Result<bool, DbError> {
        let entered = Kept::of(entered);
        let mut tx = self.begin().await?;
        let row: Option<(String, i64, i64)> =
            sqlx::query_as("SELECT hash, expires, wrong FROM owner_code WHERE one = 1")
                .fetch_optional(&mut *tx)
                .await?;
        let Some((kept, expires, wrong)) = row else {
            return Ok(false);
        };
        let right = expires > now && entered.is(&kept);
        if right || expires <= now || wrong + 1 >= OWNER_CODE_TRIES {
            sqlx::query("DELETE FROM owner_code WHERE one = 1")
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("UPDATE owner_code SET wrong = wrong + 1 WHERE one = 1")
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(right)
    }

    /// Keeps a browser session of the owner.
    pub(crate) async fn add_browser(&self, cookie: &Kept, now: i64) -> Result<(), DbError> {
        sqlx::query("INSERT INTO browsers (hash, finder, last_used) VALUES ($1, $2, $3)")
            .bind(cookie.hash.to_string())
            .bind(&cookie.finder)
            .bind(now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// True when the cookie is a session of the owner that was used within
    /// the last 30 days. It counts as used now.
    pub(crate) async fn browser(&self, cookie: &Kept, now: i64) -> Result<bool, DbError> {
        let mut tx = self.begin().await?;
        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT hash, last_used FROM browsers WHERE finder = $1")
                .bind(&cookie.finder)
                .fetch_all(&mut *tx)
                .await?;
        let Some((kept, _)) = rows
            .into_iter()
            .find(|(kept, last_used)| cookie.is(kept) && last_used + BROWSER_SECONDS > now)
        else {
            return Ok(false);
        };
        sqlx::query("UPDATE browsers SET last_used = $1 WHERE hash = $2")
            .bind(now)
            .bind(kept)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    // ----- Clients -----

    /// Registers a client and returns its id. Clients that no chat was
    /// connected with go after a day, and the oldest of them when there are
    /// more than 256.
    pub(crate) async fn register_client(
        &self,
        name: &str,
        redirects: &[String],
        now: i64,
    ) -> Result<String, DbError> {
        let id = secrets::random_id("wcl_");
        let listed = serde_json::to_string(redirects).unwrap_or_else(|_| "[]".to_owned());
        let mut tx = self.begin().await?;
        sqlx::query("INSERT INTO clients (id, name, redirects, created) VALUES ($1, $2, $3, $4)")
            .bind(&id)
            .bind(name)
            .bind(listed)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        prune_clients(&mut tx, now).await?;
        tx.commit().await?;
        Ok(id)
    }

    /// The registered client with this id.
    pub(crate) async fn client(&self, id: &str) -> Result<Option<Client>, DbError> {
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT name, redirects FROM clients WHERE id = $1")
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(name, redirects)| Client {
            id: id.to_owned(),
            name,
            redirects: serde_json::from_str(&redirects).unwrap_or_default(),
        }))
    }

    // ----- Codes and tokens -----

    /// Keeps the code `/oauth/authorize` gave a client, with what it was
    /// given for: the client, the redirect address and the PKCE challenge.
    pub(crate) async fn add_code(
        &self,
        code: &Kept,
        client: &str,
        redirect: &str,
        challenge: &str,
        now: i64,
    ) -> Result<(), DbError> {
        sqlx::query(
            "INSERT INTO codes (hash, finder, client, redirect, challenge, expires) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(code.hash.to_string())
        .bind(&code.finder)
        .bind(client)
        .bind(redirect)
        .bind(challenge)
        .bind(now + AUTH_CODE_SECONDS)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Exchanges a code for the grant of a connected chat: the code must be
    /// one that was given within the last 60 seconds, to this client, for
    /// this redirect address, and the verifier must answer its challenge
    /// (section 14, Connecting a chat).
    ///
    /// The code is used up by the try, whatever comes of it. A grant the
    /// client had before is ended, with its tokens: a client has one grant.
    pub(crate) async fn exchange_code(
        &self,
        code: &str,
        client: &str,
        redirect: &str,
        verifier: &str,
        new: &NewTokens,
        now: i64,
    ) -> Result<Result<(), GrantError>, DbError> {
        let presented = Kept::of(code);
        let mut tx = self.begin().await?;
        let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
            "SELECT hash, client, redirect, challenge, expires FROM codes WHERE finder = $1",
        )
        .bind(&presented.finder)
        .fetch_all(&mut *tx)
        .await?;
        let Some((kept, for_client, for_redirect, challenge, expires)) =
            rows.into_iter().find(|row| presented.is(&row.0))
        else {
            return Ok(Err(GrantError::Unknown));
        };
        // It works once.
        sqlx::query("DELETE FROM codes WHERE hash = $1")
            .bind(kept)
            .execute(&mut *tx)
            .await?;
        let registered: Option<(String, String)> =
            sqlx::query_as("SELECT name, redirects FROM clients WHERE id = $1")
                .bind(client)
                .fetch_optional(&mut *tx)
                .await?;
        let refused = if expires <= now {
            Some(GrantError::Unknown)
        } else if for_client != client || for_redirect != redirect || registered.is_none() {
            Some(GrantError::NotThisClients)
        } else if !secrets::pkce_holds(verifier, &challenge) {
            Some(GrantError::WrongVerifier)
        } else {
            None
        };
        if let Some(refused) = refused {
            tx.commit().await?;
            return Ok(Err(refused));
        }
        let name = registered.map(|(name, _)| name).unwrap_or_default();

        end_grant(&mut tx, client).await?;
        sqlx::query(
            "INSERT INTO grants (client, name, redirect_host, session, created) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(client)
        .bind(name)
        .bind(crate::web::config::redirect_host(redirect))
        // Section 4: a session id is chosen at random, by libsodium.
        .bind(SessionId::generate().as_str())
        .bind(now)
        .execute(&mut *tx)
        .await?;
        add_tokens(&mut tx, client, new, now).await?;
        tx.commit().await?;
        Ok(Ok(()))
    }

    /// Replaces a refresh token: the one presented is used up, and the new
    /// tokens take its place (section 14: "a refresh token good for 30 days
    /// that is replaced at every use"). A refresh token that comes a second
    /// time ends its grant.
    pub(crate) async fn refresh(
        &self,
        token: &str,
        client: &str,
        new: &NewTokens,
        now: i64,
    ) -> Result<Result<(), GrantError>, DbError> {
        let presented = Kept::of(token);
        let mut tx = self.begin().await?;
        let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT hash, client, expires, used FROM tokens \
             WHERE finder = $1 AND kind = 'refresh'",
        )
        .bind(&presented.finder)
        .fetch_all(&mut *tx)
        .await?;
        let Some((kept, for_client, expires, used)) =
            rows.into_iter().find(|row| presented.is(&row.0))
        else {
            return Ok(Err(GrantError::Unknown));
        };
        if for_client != client {
            return Ok(Err(GrantError::NotThisClients));
        }
        if used != 0 {
            end_grant(&mut tx, &for_client).await?;
            tx.commit().await?;
            return Ok(Err(GrantError::UsedTwice));
        }
        let granted: Option<(String,)> =
            sqlx::query_as("SELECT client FROM grants WHERE client = $1")
                .bind(client)
                .fetch_optional(&mut *tx)
                .await?;
        if expires <= now || granted.is_none() {
            return Ok(Err(GrantError::Unknown));
        }
        // Kept, as used, until it would have run out: so that a second use
        // is known for what it is.
        sqlx::query("UPDATE tokens SET used = $1 WHERE hash = $2")
            .bind(now.max(1))
            .bind(kept)
            .execute(&mut *tx)
            .await?;
        add_tokens(&mut tx, client, new, now).await?;
        tx.commit().await?;
        Ok(Ok(()))
    }

    /// The chat an access token belongs to, while the token is good and its
    /// grant lives (section 11, requirement 14).
    pub(crate) async fn caller(&self, token: &str, now: i64) -> Result<Option<Caller>, DbError> {
        let presented = Kept::of(token);
        let rows: Vec<(String, String, i64)> = sqlx::query_as(
            "SELECT hash, client, expires FROM tokens WHERE finder = $1 AND kind = 'access'",
        )
        .bind(&presented.finder)
        .fetch_all(&self.pool)
        .await?;
        let Some((_, client, _)) = rows
            .into_iter()
            .find(|(kept, _, expires)| presented.is(kept) && *expires > now)
        else {
            return Ok(None);
        };
        let grant: Option<(String, String)> =
            sqlx::query_as("SELECT name, session FROM grants WHERE client = $1")
                .bind(&client)
                .fetch_optional(&self.pool)
                .await?;
        Ok(grant.and_then(|(name, session)| {
            Some(Caller {
                client,
                name,
                session: SessionId::parse(&session).ok()?,
            })
        }))
    }

    // ----- Connected chats -----

    /// The connected chats, the oldest first.
    pub async fn chats(&self) -> Result<Vec<Chat>, DbError> {
        let rows: Vec<(String, String, String, String, i64, Option<i64>)> = sqlx::query_as(
            "SELECT client, name, redirect_host, session, created, last_call FROM grants \
             ORDER BY created, rowid",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, name, redirect_host, session, connected, last_call)| {
                Some(Chat {
                    id,
                    name,
                    redirect_host,
                    session: SessionId::parse(&session).ok()?,
                    connected,
                    last_call,
                })
            })
            .collect())
    }

    /// Ends a connected chat: its grant and every token of it. Returns the
    /// chat's name, or `None` when no chat with this id is connected.
    pub async fn disconnect(&self, id: &str) -> Result<Option<String>, DbError> {
        let mut tx = self.begin().await?;
        let name: Option<(String,)> = sqlx::query_as("SELECT name FROM grants WHERE client = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
        if name.is_some() {
            end_grant(&mut tx, id).await?;
        }
        tx.commit().await?;
        Ok(name.map(|(name,)| name))
    }

    /// The session of a chat while it is connected.
    pub(crate) async fn session_of(&self, id: &str) -> Result<Option<String>, DbError> {
        let row: Option<(String,)> = sqlx::query_as("SELECT session FROM grants WHERE client = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.map(|(session,)| session))
    }

    /// Notes that a chat called a tool now.
    pub(crate) async fn called(&self, id: &str, now: i64) -> Result<(), DbError> {
        sqlx::query("UPDATE grants SET last_call = $1 WHERE client = $2")
            .bind(now)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    // ----- Tokens for cards -----

    /// Keeps a token given to a card for one message and one session, good
    /// for 10 minutes (section 14, "Approving on the web").
    pub(crate) async fn add_card_token(
        &self,
        token: &Kept,
        message: &MessageId,
        session: &SessionId,
        now: i64,
    ) -> Result<(), DbError> {
        let mut tx = self.begin().await?;
        sqlx::query("DELETE FROM card_tokens WHERE expires <= $1")
            .bind(now)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO card_tokens (hash, finder, message, session, expires) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(token.hash.to_string())
        .bind(&token.finder)
        .bind(message.as_str())
        .bind(session.as_str())
        .bind(now + CARD_TOKEN_SECONDS)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM card_tokens WHERE hash IN (SELECT hash FROM card_tokens \
             ORDER BY expires DESC, rowid DESC LIMIT -1 OFFSET $1)",
        )
        .bind(MAX_CARD_TOKENS)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Uses a card's token. True only for a token the device gave for this
    /// message and this session within the last 10 minutes, and only once:
    /// it is used up by this.
    ///
    /// Anything else is a wrong token for the message: an unknown one, one
    /// that was used, a late one, and one that was given for another message
    /// or to another session. The fifth wrong token for a message cancels
    /// every token given for it. Wrong tokens are counted while a token for
    /// the message waits: without one there is nothing they could hit.
    pub(crate) async fn use_card_token(
        &self,
        token: &str,
        message: &MessageId,
        session: &SessionId,
        now: i64,
    ) -> Result<bool, DbError> {
        let presented = Kept::of(token);
        let mut tx = self.begin().await?;
        let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT hash, message, session, expires FROM card_tokens WHERE finder = $1",
        )
        .bind(&presented.finder)
        .fetch_all(&mut *tx)
        .await?;
        let right = rows
            .into_iter()
            .find(|(kept, for_message, for_session, expires)| {
                presented.is(kept)
                    && for_message == message.as_str()
                    && for_session == session.as_str()
                    && *expires > now
            });
        if let Some((kept, ..)) = right {
            sqlx::query("DELETE FROM card_tokens WHERE hash = $1")
                .bind(kept)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM card_tries WHERE message = $1")
                .bind(message.as_str())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(true);
        }
        let (waiting,): (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM card_tokens WHERE message = $1 AND expires > $2")
                .bind(message.as_str())
                .bind(now)
                .fetch_one(&mut *tx)
                .await?;
        if waiting == 0 {
            sqlx::query("DELETE FROM card_tries WHERE message = $1")
                .bind(message.as_str())
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO card_tries (message, wrong) VALUES ($1, 1) \
             ON CONFLICT (message) DO UPDATE SET wrong = wrong + 1",
        )
        .bind(message.as_str())
        .execute(&mut *tx)
        .await?;
        let (wrong,): (i64,) = sqlx::query_as("SELECT wrong FROM card_tries WHERE message = $1")
            .bind(message.as_str())
            .fetch_one(&mut *tx)
            .await?;
        if wrong >= CARD_TOKEN_TRIES {
            sqlx::query("DELETE FROM card_tokens WHERE message = $1")
                .bind(message.as_str())
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM card_tries WHERE message = $1")
                .bind(message.as_str())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(false)
    }

    // ----- Keeping the file small -----

    /// Removes what has run out: tokens, codes, browser sessions, the
    /// owner's code, tokens of cards, and clients nobody connected.
    pub(crate) async fn prune(&self, now: i64) -> Result<(), DbError> {
        let mut tx = self.begin().await?;
        for statement in [
            "DELETE FROM tokens WHERE expires <= $1",
            "DELETE FROM codes WHERE expires <= $1",
            "DELETE FROM owner_code WHERE expires <= $1",
            "DELETE FROM card_tokens WHERE expires <= $1",
        ] {
            sqlx::query(statement).bind(now).execute(&mut *tx).await?;
        }
        sqlx::query("DELETE FROM browsers WHERE last_used <= $1")
            .bind(now - BROWSER_SECONDS)
            .execute(&mut *tx)
            .await?;
        // A count of wrong tokens means something only while a token waits.
        sqlx::query(
            "DELETE FROM card_tries WHERE message NOT IN (SELECT message FROM card_tokens)",
        )
        .execute(&mut *tx)
        .await?;
        prune_clients(&mut tx, now).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Ends the grant of a client, with every token of it.
async fn end_grant(tx: &mut Tx, client: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM tokens WHERE client = $1")
        .bind(client)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM grants WHERE client = $1")
        .bind(client)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Keeps a new access token and a new refresh token of a client.
async fn add_tokens(
    tx: &mut Tx,
    client: &str,
    new: &NewTokens,
    now: i64,
) -> Result<(), sqlx::Error> {
    for (token, kind, seconds) in [
        (&new.access, "access", ACCESS_SECONDS),
        (&new.refresh, "refresh", REFRESH_SECONDS),
    ] {
        sqlx::query(
            "INSERT INTO tokens (hash, finder, kind, client, expires) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(token.hash.to_string())
        .bind(&token.finder)
        .bind(kind)
        .bind(client)
        .bind(now + seconds)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Removes the clients no chat is connected with that are older than a day,
/// and the oldest of the rest beyond 256, each with the codes given to it.
async fn prune_clients(tx: &mut Tx, now: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM clients WHERE created <= $1 AND id NOT IN (SELECT client FROM grants)",
    )
    .bind(now - UNCONNECTED_CLIENT_SECONDS)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM clients WHERE id IN (SELECT id FROM clients \
         WHERE id NOT IN (SELECT client FROM grants) \
         ORDER BY created DESC, rowid DESC LIMIT -1 OFFSET $1)",
    )
    .bind(MAX_UNCONNECTED_CLIENTS)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM codes WHERE client NOT IN (SELECT id FROM clients)")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Makes sure `web.db` exists and is private before SQLite opens it. SQLite
/// would create it with mode 0644, so it is made here, with mode 0600 from
/// the moment it exists (section 14, Operation).
fn prepare_file(path: &Path) -> Result<(), DbError> {
    let failed = |source| DbError::Io {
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
                Err(DbError::NotPrivate {
                    path: path.to_path_buf(),
                })
            }
        }
        Err(error) => Err(failed(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn open() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open_at(&dir.path().join(FILE_NAME)).await.unwrap();
        (dir, db)
    }

    fn new_tokens() -> (String, String, NewTokens) {
        let access = secrets::random_with(secrets::ACCESS_PREFIX);
        let refresh = secrets::random_with(secrets::REFRESH_PREFIX);
        let new = NewTokens {
            access: Kept::of(&access),
            refresh: Kept::of(&refresh),
        };
        (access, refresh, new)
    }

    const NOW: i64 = 1_800_000_000;
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const REDIRECT: &str = "https://claude.ai/api/mcp/auth_callback";

    /// A connected chat: a client, a code, and the exchange. Returns the
    /// client's id and its tokens.
    async fn connected(db: &Db, name: &str, now: i64) -> (String, String, String) {
        let client = db
            .register_client(name, &[REDIRECT.to_owned()], now)
            .await
            .unwrap();
        let code = secrets::random_with(secrets::CODE_PREFIX);
        let challenge = secrets::pkce_challenge(VERIFIER);
        db.add_code(&Kept::of(&code), &client, REDIRECT, &challenge, now)
            .await
            .unwrap();
        let (access, refresh, new) = new_tokens();
        let exchanged = db
            .exchange_code(&code, &client, REDIRECT, VERIFIER, &new, now)
            .await
            .unwrap();
        assert_eq!(exchanged, Ok(()));
        (client, access, refresh)
    }

    /// Section 14, Operation: "`web.db` in the handoff folder, mode 0600".
    #[cfg(unix)]
    #[tokio::test]
    async fn the_file_has_mode_0600_and_one_others_can_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, db) = open().await;
        let path = dir.path().join(FILE_NAME);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        db.set_owner_code(&Kept::of("abcdefghijkl"), NOW)
            .await
            .unwrap();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            assert_eq!(mode(&entry.unwrap().path()), 0o600);
        }
        db.close().await;

        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            Db::open_at(&path).await,
            Err(DbError::NotPrivate { .. })
        ));
    }

    /// Section 14: "It works once, for 10 minutes. Five wrong tries cancel
    /// it."
    #[tokio::test]
    async fn the_owners_code_works_once_for_10_minutes_and_five_wrong_tries_cancel_it() {
        let (_dir, db) = open().await;
        let code = secrets::owner_code();
        // No code was made: nothing is right.
        assert!(!db.try_owner_code(&code, NOW).await.unwrap());

        // Once.
        db.set_owner_code(&Kept::of(&code), NOW).await.unwrap();
        assert!(db.try_owner_code(&code, NOW + 1).await.unwrap());
        assert!(!db.try_owner_code(&code, NOW + 2).await.unwrap());

        // For 10 minutes.
        db.set_owner_code(&Kept::of(&code), NOW).await.unwrap();
        assert!(
            !db.try_owner_code(&code, NOW + OWNER_CODE_SECONDS)
                .await
                .unwrap()
        );
        db.set_owner_code(&Kept::of(&code), NOW).await.unwrap();
        assert!(
            db.try_owner_code(&code, NOW + OWNER_CODE_SECONDS - 1)
                .await
                .unwrap()
        );

        // Four wrong tries leave it, and the fifth cancels it.
        db.set_owner_code(&Kept::of(&code), NOW).await.unwrap();
        for _ in 0..4 {
            assert!(!db.try_owner_code("aaaaaaaaaaaa", NOW).await.unwrap());
        }
        assert!(db.try_owner_code(&code, NOW).await.unwrap());
        db.set_owner_code(&Kept::of(&code), NOW).await.unwrap();
        for _ in 0..5 {
            assert!(!db.try_owner_code("aaaaaaaaaaaa", NOW).await.unwrap());
        }
        assert!(!db.try_owner_code(&code, NOW).await.unwrap());

        // A new code takes the place of the one before, with its count.
        let (first, second) = (secrets::owner_code(), secrets::owner_code());
        db.set_owner_code(&Kept::of(&first), NOW).await.unwrap();
        for _ in 0..4 {
            assert!(!db.try_owner_code("aaaaaaaaaaaa", NOW).await.unwrap());
        }
        db.set_owner_code(&Kept::of(&second), NOW).await.unwrap();
        assert!(!db.try_owner_code(&first, NOW).await.unwrap());
        assert!(db.try_owner_code(&second, NOW).await.unwrap());
    }

    /// Section 14: "good for 30 days from its last use".
    #[tokio::test]
    async fn a_browser_session_is_good_for_30_days_from_its_last_use() {
        let (_dir, db) = open().await;
        let cookie = Kept::of(&secrets::random_secret());
        assert!(!db.browser(&cookie, NOW).await.unwrap());
        db.add_browser(&cookie, NOW).await.unwrap();
        assert!(
            !db.browser(&Kept::of(&secrets::random_secret()), NOW)
                .await
                .unwrap()
        );

        let day = 24 * 60 * 60;
        // Used on day 29: good for 30 days more.
        assert!(db.browser(&cookie, NOW + 29 * day).await.unwrap());
        assert!(db.browser(&cookie, NOW + 58 * day).await.unwrap());
        // Not used for 30 days: over, and it stays over.
        assert!(!db.browser(&cookie, NOW + 88 * day).await.unwrap());
        db.prune(NOW + 88 * day).await.unwrap();
        assert!(!db.browser(&cookie, NOW + 58 * day).await.unwrap());
    }

    /// Section 14: "The code it gives works once, for 60 seconds", for the
    /// client and the redirect address it was given for, with PKCE.
    #[tokio::test]
    async fn a_code_works_once_for_60_seconds_for_its_client_with_its_verifier() {
        let (_dir, db) = open().await;
        let client = db
            .register_client("Claude", &[REDIRECT.to_owned()], NOW)
            .await
            .unwrap();
        let other = db
            .register_client("Other", &[REDIRECT.to_owned()], NOW)
            .await
            .unwrap();
        let challenge = secrets::pkce_challenge(VERIFIER);
        let give = || async {
            let code = secrets::random_with(secrets::CODE_PREFIX);
            db.add_code(&Kept::of(&code), &client, REDIRECT, &challenge, NOW)
                .await
                .unwrap();
            code
        };
        let try_it = |code: String,
                      client: String,
                      redirect: &'static str,
                      verifier: &'static str,
                      now: i64| {
            let db = db.clone();
            async move {
                let (_, _, new) = new_tokens();
                db.exchange_code(&code, &client, redirect, verifier, &new, now)
                    .await
                    .unwrap()
            }
        };
        let wrong = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXl";

        // A code nobody was given.
        let unknown = secrets::random_with(secrets::CODE_PREFIX);
        assert_eq!(
            try_it(unknown, client.clone(), REDIRECT, VERIFIER, NOW).await,
            Err(GrantError::Unknown)
        );
        // Late.
        assert_eq!(
            try_it(give().await, client.clone(), REDIRECT, VERIFIER, NOW + 60).await,
            Err(GrantError::Unknown)
        );
        // Another client, and another redirect address.
        assert_eq!(
            try_it(give().await, other.clone(), REDIRECT, VERIFIER, NOW).await,
            Err(GrantError::NotThisClients)
        );
        assert_eq!(
            try_it(
                give().await,
                client.clone(),
                "https://chatgpt.com/connector_platform_oauth_redirect",
                VERIFIER,
                NOW
            )
            .await,
            Err(GrantError::NotThisClients)
        );
        // The wrong verifier, and then the right one for the same code:
        // the code was used up by the first try.
        let code = give().await;
        assert_eq!(
            try_it(code.clone(), client.clone(), REDIRECT, wrong, NOW).await,
            Err(GrantError::WrongVerifier)
        );
        assert_eq!(
            try_it(code, client.clone(), REDIRECT, VERIFIER, NOW).await,
            Err(GrantError::Unknown)
        );
        assert!(db.chats().await.unwrap().is_empty());

        // The right one, within the time: once.
        let code = give().await;
        assert_eq!(
            try_it(code.clone(), client.clone(), REDIRECT, VERIFIER, NOW + 59).await,
            Ok(())
        );
        assert_eq!(
            try_it(code, client.clone(), REDIRECT, VERIFIER, NOW + 59).await,
            Err(GrantError::Unknown)
        );
        let chats = db.chats().await.unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(
            (
                chats[0].id.as_str(),
                chats[0].name.as_str(),
                chats[0].redirect_host.as_str()
            ),
            (client.as_str(), "Claude", "claude.ai")
        );
    }

    /// Section 14: "an access token good for 1 hour and a refresh token good
    /// for 30 days that is replaced at every use. A refresh token that is
    /// used twice ends its grant."
    #[tokio::test]
    async fn req_14_tokens_run_out_are_replaced_and_a_refresh_token_used_twice_ends_its_grant() {
        let (_dir, db) = open().await;
        let (client, access, refresh) = connected(&db, "Claude", NOW).await;
        let (other, other_access, other_refresh) = connected(&db, "ChatGPT", NOW).await;

        // The access token: for 1 hour, and only it.
        let caller = db.caller(&access, NOW + 3599).await.unwrap().unwrap();
        assert_eq!(
            (caller.client.as_str(), caller.name.as_str()),
            (client.as_str(), "Claude")
        );
        assert_eq!(db.caller(&access, NOW + 3600).await.unwrap(), None);
        assert_eq!(db.caller(&refresh, NOW).await.unwrap(), None);
        let unknown = secrets::random_with(secrets::ACCESS_PREFIX);
        assert_eq!(db.caller(&unknown, NOW).await.unwrap(), None);
        assert_eq!(db.caller("", NOW).await.unwrap(), None);

        // A refresh token of another client is not this client's.
        let (_, _, new) = new_tokens();
        assert_eq!(
            db.refresh(&other_refresh, &client, &new, NOW)
                .await
                .unwrap(),
            Err(GrantError::NotThisClients)
        );
        // An access token is no refresh token.
        assert_eq!(
            db.refresh(&access, &client, &new, NOW).await.unwrap(),
            Err(GrantError::Unknown)
        );

        // Replaced at every use: the new ones work, for their own time.
        let later = NOW + 3000;
        let (access2, refresh2, new) = new_tokens();
        assert_eq!(
            db.refresh(&refresh, &client, &new, later).await.unwrap(),
            Ok(())
        );
        assert!(db.caller(&access2, later + 3599).await.unwrap().is_some());
        assert_eq!(db.caller(&access2, later + 3600).await.unwrap(), None);
        let (access3, refresh3, new) = new_tokens();
        assert_eq!(
            db.refresh(&refresh2, &client, &new, later).await.unwrap(),
            Ok(())
        );
        assert!(db.caller(&access3, later).await.unwrap().is_some());

        // The first one comes a second time: the grant is ended, with every
        // token of it, also the newest.
        let (_, _, new) = new_tokens();
        assert_eq!(
            db.refresh(&refresh, &client, &new, later).await.unwrap(),
            Err(GrantError::UsedTwice)
        );
        assert_eq!(db.caller(&access3, later).await.unwrap(), None);
        assert_eq!(db.caller(&access2, later).await.unwrap(), None);
        let (_, _, new) = new_tokens();
        assert_eq!(
            db.refresh(&refresh3, &client, &new, later).await.unwrap(),
            Err(GrantError::Unknown)
        );
        let chats = db.chats().await.unwrap();
        assert_eq!(chats.len(), 1, "the other chat is still connected");
        assert_eq!(chats[0].id, other);
        assert!(db.caller(&other_access, later).await.unwrap().is_some());

        // A refresh token is good for 30 days.
        let (_, _, new) = new_tokens();
        assert_eq!(
            db.refresh(&other_refresh, &other, &new, NOW + REFRESH_SECONDS)
                .await
                .unwrap(),
            Err(GrantError::Unknown)
        );
        let (_, _, new) = new_tokens();
        assert_eq!(
            db.refresh(&other_refresh, &other, &new, NOW + REFRESH_SECONDS - 1)
                .await
                .unwrap(),
            Ok(())
        );
    }

    /// Section 14: "`handoff web disconnect <id>` ends one", and a client
    /// that is connected again has one grant.
    #[tokio::test]
    async fn req_14_a_disconnected_chat_has_no_token_that_works() {
        let (_dir, db) = open().await;
        let (client, access, refresh) = connected(&db, "Claude", NOW).await;
        let session = db.chats().await.unwrap()[0].session.clone();
        assert_eq!(
            db.session_of(&client).await.unwrap().as_deref(),
            Some(session.as_str())
        );
        db.called(&client, NOW + 5).await.unwrap();
        assert_eq!(db.chats().await.unwrap()[0].last_call, Some(NOW + 5));

        assert_eq!(db.disconnect("wcl_000000000000").await.unwrap(), None);
        assert_eq!(
            db.disconnect(&client).await.unwrap().as_deref(),
            Some("Claude")
        );
        assert_eq!(db.disconnect(&client).await.unwrap(), None);
        assert_eq!(db.caller(&access, NOW).await.unwrap(), None);
        let (_, _, new) = new_tokens();
        assert_eq!(
            db.refresh(&refresh, &client, &new, NOW).await.unwrap(),
            Err(GrantError::Unknown)
        );
        assert!(db.chats().await.unwrap().is_empty());
        assert_eq!(db.session_of(&client).await.unwrap(), None);

        // Connected again with the same client: the grant before is ended.
        let code = secrets::random_with(secrets::CODE_PREFIX);
        let challenge = secrets::pkce_challenge(VERIFIER);
        let mut tokens = Vec::new();
        for _ in 0..2 {
            db.add_code(&Kept::of(&code), &client, REDIRECT, &challenge, NOW)
                .await
                .unwrap();
            let (access, _, new) = new_tokens();
            assert_eq!(
                db.exchange_code(&code, &client, REDIRECT, VERIFIER, &new, NOW)
                    .await
                    .unwrap(),
                Ok(())
            );
            tokens.push(access);
        }
        assert_eq!(db.chats().await.unwrap().len(), 1);
        assert_eq!(db.caller(&tokens[0], NOW).await.unwrap(), None);
        assert!(db.caller(&tokens[1], NOW).await.unwrap().is_some());
    }

    /// Anybody can register a client, so those nobody connected do not stay.
    #[tokio::test]
    async fn clients_that_no_chat_was_connected_with_do_not_pile_up() {
        let (_dir, db) = open().await;
        let (connected_client, _, _) = connected(&db, "Claude", NOW).await;
        let mut ids = Vec::new();
        for n in 0..(MAX_UNCONNECTED_CLIENTS + 10) {
            ids.push(
                db.register_client("x", &[REDIRECT.to_owned()], NOW + n)
                    .await
                    .unwrap(),
            );
        }
        // The oldest ten are gone, and the rest are there.
        for id in &ids[..10] {
            assert_eq!(db.client(id).await.unwrap(), None);
        }
        for id in [&ids[10], ids.last().unwrap()] {
            assert_eq!(db.client(id).await.unwrap().unwrap().redirects, [REDIRECT]);
        }
        // After a day they go. The one a chat is connected with stays.
        db.prune(NOW + 2 * UNCONNECTED_CLIENT_SECONDS)
            .await
            .unwrap();
        assert_eq!(db.client(ids.last().unwrap()).await.unwrap(), None);
        assert_eq!(
            db.client(&connected_client).await.unwrap().unwrap().name,
            "Claude"
        );
    }

    /// Section 14, "Approving on the web": a card's token is for one message
    /// and one session, works once, for 10 minutes, and "five wrong tokens
    /// for one message cancel every token given for it".
    #[tokio::test]
    async fn req_13_a_cards_token_works_once_for_its_message_and_session_for_10_minutes() {
        let (_dir, db) = open().await;
        let message = MessageId::generate(1);
        let other_message = MessageId::generate(2);
        let session = SessionId::parse("ses_7k2m9q4x1c8p").unwrap();
        let other_session = SessionId::parse("ses_000000000001").unwrap();
        let give = |message: MessageId, session: SessionId| {
            let db = db.clone();
            async move {
                let token = secrets::random_secret();
                db.add_card_token(&Kept::of(&token), &message, &session, NOW)
                    .await
                    .unwrap();
                token
            }
        };

        // Once.
        let token = give(message.clone(), session.clone()).await;
        assert!(
            db.use_card_token(&token, &message, &session, NOW)
                .await
                .unwrap()
        );
        assert!(
            !db.use_card_token(&token, &message, &session, NOW)
                .await
                .unwrap()
        );

        // Not from another session, and not for another message.
        let token = give(message.clone(), session.clone()).await;
        assert!(
            !db.use_card_token(&token, &message, &other_session, NOW)
                .await
                .unwrap()
        );
        assert!(
            !db.use_card_token(&token, &other_message, &session, NOW)
                .await
                .unwrap()
        );
        // Not late.
        assert!(
            !db.use_card_token(&token, &message, &session, NOW + CARD_TOKEN_SECONDS)
                .await
                .unwrap()
        );
        // It is still good in time: three wrong tokens were counted for the
        // message, and that cancels nothing.
        assert!(
            db.use_card_token(&token, &message, &session, NOW + CARD_TOKEN_SECONDS - 1)
                .await
                .unwrap()
        );

        // Five wrong tokens for a message cancel every token given for it,
        // and none given for another message.
        let first = give(message.clone(), session.clone()).await;
        let second = give(message.clone(), other_session.clone()).await;
        let elsewhere = give(other_message.clone(), session.clone()).await;
        for _ in 0..4 {
            let wrong = secrets::random_secret();
            assert!(
                !db.use_card_token(&wrong, &message, &session, NOW)
                    .await
                    .unwrap()
            );
        }
        assert!(
            !db.use_card_token("", &message, &session, NOW)
                .await
                .unwrap()
        );
        assert!(
            !db.use_card_token(&first, &message, &session, NOW)
                .await
                .unwrap()
        );
        assert!(
            !db.use_card_token(&second, &message, &other_session, NOW)
                .await
                .unwrap()
        );
        assert!(
            db.use_card_token(&elsewhere, &other_message, &session, NOW)
                .await
                .unwrap()
        );

        // A token given after that is good, and the count began anew.
        let token = give(message.clone(), session.clone()).await;
        for _ in 0..4 {
            assert!(
                !db.use_card_token("wrong", &message, &session, NOW)
                    .await
                    .unwrap()
            );
        }
        assert!(
            db.use_card_token(&token, &message, &session, NOW)
                .await
                .unwrap()
        );
    }

    /// Section 14, Operation, and section 11, requirement 14: "Tokens, codes
    /// and cookies are stored only as hashes."
    #[tokio::test]
    async fn req_14_nothing_secret_is_in_the_file_in_the_clear() {
        let (dir, db) = open().await;
        let owner_code = secrets::owner_code();
        db.set_owner_code(&Kept::of(&owner_code), NOW)
            .await
            .unwrap();
        let cookie = secrets::random_secret();
        db.add_browser(&Kept::of(&cookie), NOW).await.unwrap();
        let (client, access, refresh) = connected(&db, "Claude", NOW).await;
        let pending = secrets::random_with(secrets::CODE_PREFIX);
        db.add_code(
            &Kept::of(&pending),
            &client,
            REDIRECT,
            &secrets::pkce_challenge(VERIFIER),
            NOW,
        )
        .await
        .unwrap();
        let card = secrets::random_secret();
        let session = db.chats().await.unwrap()[0].session.clone();
        db.add_card_token(&Kept::of(&card), &MessageId::generate(1), &session, NOW)
            .await
            .unwrap();
        db.close().await;

        let mut bytes = Vec::new();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            bytes.extend(std::fs::read(entry.unwrap().path()).unwrap());
        }
        let text = String::from_utf8_lossy(&bytes);
        for (what, value) in [
            ("the owner's code", owner_code.as_str()),
            ("the cookie", cookie.as_str()),
            ("the access token", &access[4..]),
            ("the refresh token", &refresh[4..]),
            ("the code", &pending[4..]),
            ("the card's token", card.as_str()),
            ("the verifier", VERIFIER),
        ] {
            assert!(!text.contains(value), "{what} is in web.db");
        }
        // What is there is the SHA-256 of each.
        for value in [&owner_code, &cookie, &access, &refresh, &pending, &card] {
            let hash = Kept::of(value).hash.to_string();
            assert!(text.contains(&hash), "the hash of a value is kept");
        }
    }
}
