//! Named sessions (section 4, Named sessions): the ones this device made,
//! each for one place, and the ones of the account's other devices that it
//! has seen among the account's live sessions.
//!
//! A place is the absolute path of a working folder, or `chat:` and the
//! session id of a chat on the web device (section 14, Sessions). Neither is
//! secret, and neither is ever written to a log.

use handoff_core::address::{MAX_NAME_CHARS, address_form};
use handoff_core::ids::{DeviceId, NamedSessionId};
use sqlx::sqlite::SqliteRow;

use super::{StoreError, Tx, column, corrupt};

/// One named session as the store keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedSession {
    /// Its id.
    pub id: NamedSessionId,
    /// The device it is on.
    pub device: DeviceId,
    /// Its name in address form.
    pub name: String,
}

fn named_of(row: &SqliteRow) -> Result<NamedSession, StoreError> {
    let id: String = column(row, "id", "a named session's id")?;
    let device: String = column(row, "device", "a named session's device")?;
    Ok(NamedSession {
        id: NamedSessionId::parse(&id).map_err(|_| corrupt("a named session's id"))?,
        device: DeviceId::parse(&device).map_err(|_| corrupt("a named session's device"))?,
        name: column(row, "name", "a named session's name")?,
    })
}

/// The name a new named session of `base` gets when `taken` are the names
/// the device has already: `base`, or `base-2`, `base-3` and so on, cut so
/// that it stays within 32 characters (section 4, Named sessions).
pub(crate) fn free_name(base: &str, taken: &[String]) -> String {
    if !taken.iter().any(|name| name == base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| {
            let suffix = format!("-{n}");
            let mut stem = base.to_owned();
            stem.truncate(MAX_NAME_CHARS - suffix.len());
            format!("{}{suffix}", stem.trim_end_matches('-'))
        })
        .find(|name| !taken.iter().any(|taken| taken == name))
        .expect("some number is free")
}

impl Tx {
    /// The named session this device made for `place` without a custom name,
    /// if it made one.
    pub async fn named_session_at(
        &mut self,
        place: &str,
    ) -> Result<Option<NamedSession>, StoreError> {
        self.named_session_at_with_name(place, None).await
    }

    /// The named session this device made for `(place, custom_name)`, if any.
    pub async fn named_session_at_with_name(
        &mut self,
        place: &str,
        custom_name: Option<&str>,
    ) -> Result<Option<NamedSession>, StoreError> {
        let row = sqlx::query(
            "SELECT id, device, name FROM named_sessions WHERE place = $1 AND custom_name IS $2",
        )
        .bind(place)
        .bind(custom_name)
        .fetch_optional(self.conn.get()?)
        .await?;
        row.as_ref().map(named_of).transpose()
    }

    /// The named session of `place` on `device`, which is this device: the
    /// one it made before, or a new one. A new one is named after `base`,
    /// which is in address form when it is given, or else after its own id
    /// (section 4, Named sessions).
    pub async fn named_session_for(
        &mut self,
        device: &DeviceId,
        place: &str,
        base: Option<&str>,
    ) -> Result<NamedSession, StoreError> {
        self.named_session_for_with_name(device, place, None, base)
            .await
    }

    /// The named session of `(place, custom_name)` on `device`, which is
    /// this device: the one it made before, or a new one using `base` as its
    /// initial name stem.
    pub async fn named_session_for_with_name(
        &mut self,
        device: &DeviceId,
        place: &str,
        custom_name: Option<&str>,
        base: Option<&str>,
    ) -> Result<NamedSession, StoreError> {
        if let Some(known) = self.named_session_at_with_name(place, custom_name).await? {
            return Ok(known);
        }
        let id = NamedSessionId::generate();
        let base = base
            .map(str::to_owned)
            .or_else(|| address_form(id.as_str()))
            .ok_or_else(|| corrupt("a named session's name"))?;
        let taken: Vec<String> =
            sqlx::query_scalar("SELECT name FROM named_sessions WHERE device = $1")
                .bind(device.as_str())
                .fetch_all(self.conn.get()?)
                .await?;
        let name = free_name(&base, &taken);
        sqlx::query(
            "INSERT INTO named_sessions (id, device, name, place, custom_name) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id.as_str())
        .bind(device.as_str())
        .bind(&name)
        .bind(place)
        .bind(custom_name)
        .execute(self.conn.get()?)
        .await?;
        Ok(NamedSession {
            id,
            device: device.clone(),
            name,
        })
    }

    /// Remembers a named session of another device of the account, as the
    /// account's live sessions showed it. One that is known already is left
    /// as it is: a name is chosen once and kept. One whose name another
    /// named session of that device has is not taken.
    pub async fn remember_named_session(&mut self, seen: &NamedSession) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO named_sessions (id, device, name, place, custom_name) \
             VALUES ($1, $2, $3, NULL, NULL) \
             ON CONFLICT DO NOTHING",
        )
        .bind(seen.id.as_str())
        .bind(seen.device.as_str())
        .bind(&seen.name)
        .execute(self.conn.get()?)
        .await?;
        Ok(())
    }

    /// The named session called `name` on `device`, if this device knows
    /// one.
    pub async fn named_session_called(
        &mut self,
        device: &DeviceId,
        name: &str,
    ) -> Result<Option<NamedSession>, StoreError> {
        let row = sqlx::query(
            "SELECT id, device, name FROM named_sessions WHERE device = $1 AND name = $2",
        )
        .bind(device.as_str())
        .bind(name)
        .fetch_optional(self.conn.get()?)
        .await?;
        row.as_ref().map(named_of).transpose()
    }

    /// The named session with this id, if this device knows it.
    pub async fn named_session(&mut self, id: &str) -> Result<Option<NamedSession>, StoreError> {
        let row = sqlx::query("SELECT id, device, name FROM named_sessions WHERE id = $1")
            .bind(id)
            .fetch_optional(self.conn.get()?)
            .await?;
        row.as_ref().map(named_of).transpose()
    }

    /// The named sessions this device made for folders, each with the
    /// folder's path: what `state/named.json` held before custom names.
    pub async fn named_folders(&mut self) -> Result<Vec<(NamedSessionId, String)>, StoreError> {
        self.named_folder_entries().await.map(|entries| {
            entries
                .into_iter()
                .map(|(id, place, _)| (id, place))
                .collect()
        })
    }

    /// The named sessions this device made for folders, each with the
    /// folder's path and optional `HANDOFF_SESSION_NAME` value: what
    /// `state/named.json` holds (section 9, Rules).
    pub async fn named_folder_entries(
        &mut self,
    ) -> Result<Vec<(NamedSessionId, String, Option<String>)>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, place, custom_name FROM named_sessions WHERE place IS NOT NULL \
             AND substr(place, 1, 5) != 'chat:' \
             ORDER BY place, COALESCE(custom_name, ''), id",
        )
        .fetch_all(self.conn.get()?)
        .await?;
        rows.iter()
            .map(|row| {
                let id: String = column(row, "id", "a named session's id")?;
                Ok((
                    NamedSessionId::parse(&id).map_err(|_| corrupt("a named session's id"))?,
                    column(row, "place", "a named session's folder")?,
                    column(row, "custom_name", "a named session's custom name")?,
                ))
            })
            .collect()
    }

    /// Forgets the named sessions of every device that is not one of
    /// `devices`: a device that left the account's list takes its named
    /// sessions with it (section 4, Named sessions). Returns how many were
    /// forgotten.
    pub async fn forget_named_sessions_except_on(
        &mut self,
        devices: &[DeviceId],
    ) -> Result<u64, StoreError> {
        let rows = sqlx::query("SELECT DISTINCT device FROM named_sessions")
            .fetch_all(self.conn.get()?)
            .await?;
        let mut forgotten = 0;
        for row in &rows {
            let device: String = column(row, "device", "a named session's device")?;
            if devices.iter().any(|kept| kept.as_str() == device) {
                continue;
            }
            forgotten += sqlx::query("DELETE FROM named_sessions WHERE device = $1")
                .bind(&device)
                .execute(self.conn.get()?)
                .await?
                .rows_affected();
        }
        Ok(forgotten)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testing::TestStore;

    fn device(n: u8) -> DeviceId {
        DeviceId::parse(&format!("dev_{:012}", n)).unwrap()
    }

    #[test]
    fn a_name_that_is_taken_gets_a_number() {
        let taken = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(free_name("api", &taken(&[])), "api");
        assert_eq!(free_name("api", &taken(&["web"])), "api");
        assert_eq!(free_name("api", &taken(&["api"])), "api-2");
        assert_eq!(free_name("api", &taken(&["api", "api-2"])), "api-3");
        let long = "a".repeat(32);
        let named = free_name(&long, &taken(&[&long]));
        assert_eq!(named, format!("{}-2", "a".repeat(30)));
        assert!(handoff_core::address::is_address_name(&named));
        let dashed = format!("{}-b", "a".repeat(29));
        assert!(handoff_core::address::is_address_name(&free_name(
            &dashed,
            &taken(&[&dashed])
        )));
    }

    /// Section 4, Named sessions: "every later session in that folder
    /// belongs to the same named session", and "When another named session
    /// of the device already has that name, the device adds `-2`, `-3`".
    #[tokio::test]
    async fn a_folder_keeps_its_named_session_and_a_second_folder_of_one_name_is_numbered() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        let first = tx
            .named_session_for(&device(1), "/work/api", Some("api"))
            .await
            .unwrap();
        assert_eq!(first.name, "api");
        let again = tx
            .named_session_for(&device(1), "/work/api", Some("api"))
            .await
            .unwrap();
        assert_eq!(again, first);
        let second = tx
            .named_session_for(&device(1), "/other/api", Some("api"))
            .await
            .unwrap();
        assert_eq!(second.name, "api-2");
        assert_ne!(second.id, first.id);
        let nameless = tx.named_session_for(&device(1), "/", None).await.unwrap();
        assert_eq!(
            nameless.name,
            nameless.id.as_str().replace('_', "-"),
            "a folder whose name gives nothing is named after the id"
        );
        assert_eq!(
            tx.named_session_called(&device(1), "api-2").await.unwrap(),
            Some(second.clone())
        );
        let folders = tx.named_folders().await.unwrap();
        assert_eq!(folders.len(), 3);
        assert!(folders.contains(&(first.id.clone(), "/work/api".to_owned())));
    }

    #[tokio::test]
    async fn named_sessions_seen_elsewhere_are_kept_and_go_with_their_device() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        let seen = NamedSession {
            id: NamedSessionId::parse("sid_7k2m9q4x1c8p").unwrap(),
            device: device(2),
            name: "api".to_owned(),
        };
        tx.remember_named_session(&seen).await.unwrap();
        tx.remember_named_session(&seen).await.unwrap();
        // A name is chosen once and kept: the same id under another name
        // changes nothing.
        let renamed = NamedSession {
            name: "web".to_owned(),
            ..seen.clone()
        };
        tx.remember_named_session(&renamed).await.unwrap();
        assert_eq!(
            tx.named_session(seen.id.as_str()).await.unwrap(),
            Some(seen.clone())
        );
        assert_eq!(
            tx.named_session_called(&device(2), "api").await.unwrap(),
            Some(seen.clone())
        );
        assert!(tx.named_folders().await.unwrap().is_empty());
        let mine = tx
            .named_session_for(&device(1), "/work/api", Some("api"))
            .await
            .unwrap();

        assert_eq!(
            tx.forget_named_sessions_except_on(&[device(1)])
                .await
                .unwrap(),
            1
        );
        assert_eq!(tx.named_session(seen.id.as_str()).await.unwrap(), None);
        assert_eq!(
            tx.named_session(mine.id.as_str()).await.unwrap(),
            Some(mine)
        );
    }
}
