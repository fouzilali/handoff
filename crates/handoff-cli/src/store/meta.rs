//! Small named values: cursors, counters and marks the daemon keeps between
//! runs. They are plain text and must hold nothing secret.

use super::{StoreError, Tx};

impl Tx {
    /// The value stored under `name`, if there is one.
    pub async fn meta(&mut self, name: &str) -> Result<Option<String>, StoreError> {
        let value = sqlx::query_scalar("SELECT value FROM meta WHERE name = $1")
            .bind(name)
            .fetch_optional(self.conn.get()?)
            .await?;
        Ok(value)
    }

    /// Stores `value` under `name`, replacing an earlier value.
    ///
    /// The value is not encrypted. Never put a key or message content here.
    pub async fn set_meta(&mut self, name: &str, value: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO meta (name, value) VALUES ($1, $2) \
             ON CONFLICT (name) DO UPDATE SET value = excluded.value",
        )
        .bind(name)
        .bind(value)
        .execute(self.conn.get()?)
        .await?;
        Ok(())
    }

    /// Every name that starts with `prefix`, with its value, ordered by
    /// name. The daemon keeps some notes under names that end in an id, and
    /// finds them all this way.
    pub async fn metas_starting_with(
        &mut self,
        prefix: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        // Compared as text, character for character: `LIKE` would read `%`
        // and `_` in a prefix as wildcards, and ignores the case of letters.
        let found = sqlx::query_as(
            "SELECT name, value FROM meta WHERE substr(name, 1, length($1)) = $1 ORDER BY name",
        )
        .bind(prefix)
        .fetch_all(self.conn.get()?)
        .await?;
        Ok(found)
    }

    /// Removes the value stored under `name`. Returns whether there was one.
    pub async fn remove_meta(&mut self, name: &str) -> Result<bool, StoreError> {
        let removed = sqlx::query("DELETE FROM meta WHERE name = $1")
            .bind(name)
            .execute(self.conn.get()?)
            .await?
            .rows_affected();
        Ok(removed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::TestStore;

    #[tokio::test]
    async fn a_value_is_stored_replaced_and_removed_by_name() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();

        assert_eq!(tx.meta("cursor").await.unwrap(), None);
        assert!(!tx.remove_meta("cursor").await.unwrap());

        tx.set_meta("cursor", "41").await.unwrap();
        tx.set_meta("other", "kept").await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("41"));

        tx.set_meta("cursor", "42").await.unwrap();
        assert_eq!(tx.meta("cursor").await.unwrap().as_deref(), Some("42"));
        assert_eq!(tx.meta("other").await.unwrap().as_deref(), Some("kept"));

        assert!(tx.remove_meta("cursor").await.unwrap());
        assert_eq!(tx.meta("cursor").await.unwrap(), None);
        assert!(!tx.remove_meta("cursor").await.unwrap());
        assert_eq!(tx.meta("other").await.unwrap().as_deref(), Some("kept"));
    }

    #[tokio::test]
    async fn the_names_that_start_alike_are_found_together_and_no_others() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        for (name, value) in [
            ("note/b", "2"),
            ("note/a", "1"),
            ("note/", "0"),
            ("Note/c", "upper"),
            ("note", "short"),
            ("another/note/a", "elsewhere"),
            ("note_x", "an underscore is no wildcard"),
            ("no%e/x", "neither is a percent sign"),
        ] {
            tx.set_meta(name, value).await.unwrap();
        }
        let found = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect()
        };

        assert_eq!(
            tx.metas_starting_with("note/").await.unwrap(),
            found(&[("note/", "0"), ("note/a", "1"), ("note/b", "2")])
        );
        assert_eq!(
            tx.metas_starting_with("note_").await.unwrap(),
            found(&[("note_x", "an underscore is no wildcard")])
        );
        assert_eq!(
            tx.metas_starting_with("no%e").await.unwrap(),
            found(&[("no%e/x", "neither is a percent sign")])
        );
        assert!(tx.metas_starting_with("nothing").await.unwrap().is_empty());
        assert_eq!(tx.metas_starting_with("").await.unwrap().len(), 8);
    }

    #[tokio::test]
    async fn names_and_values_are_kept_exactly() {
        let test = TestStore::new().await;
        let mut tx = test.store.begin().await.unwrap();
        let cases = [
            ("", ""),
            ("empty value", ""),
            ("Case", "upper"),
            ("case", "lower"),
            ("unicode ünï", "wert mit ünïcode\nand a line feed"),
            ("quote's", "it's; DROP TABLE meta; --"),
        ];
        for (name, value) in cases {
            tx.set_meta(name, value).await.unwrap();
        }
        tx.commit().await.unwrap();

        let test = test.reopen().await;
        let mut tx = test.store.begin().await.unwrap();
        for (name, value) in cases {
            assert_eq!(
                tx.meta(name).await.unwrap().as_deref(),
                Some(value),
                "{name:?}"
            );
        }
    }
}
