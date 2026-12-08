//! `config.json`: which hub, which account and which device this folder is
//! signed in as (section 9, "Local files").
//!
//! The file holds nothing secret. It names the hub's URL, the account's handle
//! and this device's id and name, and it is there exactly when the device is
//! signed in. The keys of the device are in `store.db`.

#![warn(missing_docs)]

use std::fs;
use std::io;
use std::path::PathBuf;

use handoff_core::devicelist::validate_device_name;
use handoff_core::ids::{DeviceId, Handle};
use serde::{Deserialize, Serialize};

use crate::paths::{Home, PathError, PendingFile, prepare_private};

/// The contents of `config.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The hub's URL, as `init` took it from `HANDOFF_HUB` (section 9,
    /// "Hub"). Whoever connects to it checks it first (section 11,
    /// requirement 11).
    pub hub: String,
    /// The handle of the account this device belongs to.
    pub handle: Handle,
    /// This device's id in the account's device list.
    pub device_id: DeviceId,
    /// The name the person gave this device: 1 to 64 characters, with no
    /// control characters and no line separators (section 4). A file with
    /// any other name is not read, and no other name is written.
    pub device_name: String,
}

/// Why `config.json` could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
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
    /// The file is there but is not a configuration: it is not JSON, or a
    /// member is missing or invalid. This is never read as "not signed in".
    #[error("{path:?} is not a valid configuration: {reason}")]
    Malformed {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
    /// The configuration to write has a device name that is not one. Nothing
    /// was written.
    #[error(
        "a device name is 1 to 64 characters, with no control characters and no line separators"
    )]
    InvalidDeviceName,
}

impl Config {
    /// Reads `config.json`. `None` means the file is not there: this folder
    /// is not signed in.
    ///
    /// Members this version does not know are ignored. A file that is there
    /// but cannot be read as a configuration is an error.
    pub fn load(home: &Home) -> Result<Option<Self>, ConfigError> {
        let path = home.config_file();
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(ConfigError::Io { path, source }),
        };
        let config: Self = match serde_json::from_slice(&bytes) {
            Ok(config) => config,
            Err(error) => {
                return Err(ConfigError::Malformed {
                    path,
                    reason: error.to_string(),
                });
            }
        };
        if !is_device_name(&config.device_name) {
            return Err(ConfigError::Malformed {
                path,
                reason: "device_name is not a device name".to_owned(),
            });
        }
        Ok(Some(config))
    }

    /// Writes `config.json` with mode 0600, atomically, replacing an earlier
    /// one. The folder is created first when it is missing.
    ///
    /// A device name that section 4 does not allow is refused with
    /// [`ConfigError::InvalidDeviceName`] before anything is written.
    pub fn save(&self, home: &Home) -> Result<(), ConfigError> {
        let path = home.config_file();
        self.prepare(home)?
            .commit()
            .map_err(|source| ConfigError::Io { path, source })
    }

    /// The first half of [`Config::save`]: writes the configuration to a
    /// temporary file beside `config.json` and flushes it. The folder is not
    /// signed in until the result is committed, which is one rename.
    ///
    /// Setup uses this to have everything written before it asks the hub for
    /// something that cannot be taken back (section 9, `init`).
    pub fn prepare(&self, home: &Home) -> Result<PendingFile, ConfigError> {
        if !is_device_name(&self.device_name) {
            return Err(ConfigError::InvalidDeviceName);
        }
        home.ensure()?;
        let path = home.config_file();
        let mut json = serde_json::to_vec_pretty(self).map_err(|error| ConfigError::Malformed {
            path: path.clone(),
            reason: error.to_string(),
        })?;
        json.push(b'\n');
        prepare_private(&path, &json).map_err(|source| ConfigError::Io { path, source })
    }
}

/// Section 4: a device name is 1 to 64 characters with no control
/// characters, no line separators (U+2028, U+2029) and none of the direction
/// controls U+202A to U+202E and U+2066 to U+2069. The device list holds the
/// same name under the same rule, which is the core's.
pub(crate) fn is_device_name(name: &str) -> bool {
    validate_device_name(name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::{home_in, names_in};

    fn sample() -> Config {
        Config {
            hub: "https://hub.example".to_owned(),
            handle: Handle::parse("finley").unwrap(),
            device_id: DeviceId::parse("dev_7k2m9q4x1c8p").unwrap(),
            device_name: "macbook".to_owned(),
        }
    }

    #[test]
    fn load_is_none_when_there_is_no_file_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());

        assert_eq!(Config::load(&home).unwrap(), None);
        assert!(!home.root().exists(), "reading creates nothing");

        home.ensure().unwrap();
        assert_eq!(Config::load(&home).unwrap(), None);
    }

    #[test]
    fn save_then_load_gives_the_same_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());

        sample().save(&home).unwrap();

        assert_eq!(Config::load(&home).unwrap(), Some(sample()));
        assert!(names_in(home.root()).contains(&"config.json".to_owned()));
    }

    #[test]
    fn a_prepared_configuration_does_not_sign_the_folder_in_until_it_is_committed() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());

        let pending = sample().prepare(&home).unwrap();
        assert_eq!(
            Config::load(&home).unwrap(),
            None,
            "written, and not yet in its place"
        );
        assert!(!home.config_file().exists());

        pending.commit().unwrap();
        assert_eq!(Config::load(&home).unwrap(), Some(sample()));
        assert!(
            names_in(home.root())
                .iter()
                .all(|name| !name.starts_with(".tmp-")),
            "{:?}",
            names_in(home.root())
        );
    }

    #[test]
    fn a_prepared_configuration_that_is_given_up_leaves_the_folder_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());

        drop(sample().prepare(&home).unwrap());
        assert_eq!(Config::load(&home).unwrap(), None);
        assert!(
            names_in(home.root())
                .iter()
                .all(|name| !name.starts_with(".tmp-")),
            "{:?}",
            names_in(home.root())
        );

        // One that is there stays, too.
        sample().save(&home).unwrap();
        let mut other = sample();
        other.device_name = "another name".to_owned();
        drop(other.prepare(&home).unwrap());
        assert_eq!(Config::load(&home).unwrap(), Some(sample()));
    }

    #[test]
    fn the_file_is_json_with_the_four_members_of_section_9() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        sample().save(&home).unwrap();

        let text = fs::read_to_string(home.config_file()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "hub": "https://hub.example",
                "handle": "finley",
                "device_id": "dev_7k2m9q4x1c8p",
                "device_name": "macbook",
            })
        );
        assert!(text.ends_with('\n'), "a text file ends with a line feed");
    }

    #[cfg(unix)]
    #[test]
    fn save_creates_the_folder_with_mode_0700_and_the_file_with_mode_0600() {
        use crate::paths::testing::mode_of;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        sample().save(&home).unwrap();

        assert_eq!(mode_of(home.root()), 0o700);
        assert_eq!(mode_of(&home.config_file()), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn save_refuses_a_folder_open_to_other_users() {
        use crate::paths::testing::set_mode;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        fs::create_dir(home.root()).unwrap();
        set_mode(home.root(), 0o755);

        let error = sample().save(&home).unwrap_err();

        assert!(
            matches!(error, ConfigError::Folder(PathError::NotPrivate { .. })),
            "{error:?}"
        );
        assert!(!home.config_file().exists());
    }

    #[test]
    fn save_replaces_the_earlier_file_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        sample().save(&home).unwrap();

        let mut changed = sample();
        changed.hub = "http://localhost:8787".to_owned();
        changed.device_name = "a name with \"quotes\" and ünïcode".to_owned();
        changed.save(&home).unwrap();

        assert_eq!(Config::load(&home).unwrap(), Some(changed));
        assert!(
            names_in(home.root())
                .iter()
                .all(|name| !name.starts_with(".tmp-")),
            "{:?}",
            names_in(home.root())
        );
    }

    #[test]
    fn members_this_version_does_not_know_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        fs::write(
            home.config_file(),
            br#"{
                "hub": "https://hub.example",
                "added_later": { "anything": [1, 2, 3] },
                "handle": "finley",
                "device_id": "dev_7k2m9q4x1c8p",
                "device_name": "macbook",
                "v": 2
            }"#,
        )
        .unwrap();

        assert_eq!(Config::load(&home).unwrap(), Some(sample()));
    }

    #[test]
    fn a_file_that_is_not_a_configuration_is_an_error_and_never_not_signed_in() {
        let complete = r#"{"hub":"https://hub.example","handle":"finley","device_id":"dev_7k2m9q4x1c8p","device_name":"macbook"}"#;
        let cases: Vec<(&str, String)> = vec![
            ("empty", String::new()),
            ("not json", "hub = https://hub.example".to_owned()),
            ("cut short", complete[..complete.len() - 9].to_owned()),
            ("an array", "[]".to_owned()),
            ("null", "null".to_owned()),
            (
                "no hub",
                complete.replace(r#""hub":"https://hub.example","#, ""),
            ),
            (
                "no device_name",
                complete.replace(r#","device_name":"macbook""#, ""),
            ),
            (
                "a handle that is not one",
                complete.replace("finley", "Not A Handle"),
            ),
            (
                "a device id that is not one",
                complete.replace("dev_7k2m9q4x1c8p", "dev_x"),
            ),
            (
                "hub is not text",
                complete.replace(r#""https://hub.example""#, "8787"),
            ),
            (
                "a member twice",
                complete.replace(
                    r#""handle":"finley""#,
                    r#""handle":"finley","handle":"elena""#,
                ),
            ),
            ("trailing text", format!("{complete} and more")),
        ];

        for (what, text) in cases {
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path());
            home.ensure().unwrap();
            fs::write(home.config_file(), &text).unwrap();

            let result = Config::load(&home);

            assert!(
                matches!(&result, Err(ConfigError::Malformed { path, .. }) if *path == home.config_file()),
                "{what}: {result:?}"
            );
            assert_eq!(
                fs::read_to_string(home.config_file()).unwrap(),
                text,
                "{what}: a file that cannot be read is left as it is"
            );
        }
    }

    #[test]
    fn a_device_name_that_section_4_does_not_allow_is_refused_when_read_and_when_written() {
        // Section 4: 1 to 64 characters, with no control characters and no
        // line separators. The name is printed in a terminal.
        let too_long = "x".repeat(65);
        let not_names = [
            "",
            too_long.as_str(),
            "mac\nbook",
            "mac\tbook",
            "mac\u{1b}[2Jbook",
            "mac\u{2028}book",
            "mac\u{2029}book",
            // None of the direction controls U+202A to U+202E and U+2066
            // to U+2069.
            "mac\u{202A}book",
            "mac\u{202E}book",
            "mac\u{2066}book",
            "\u{2067}macbook\u{2069}",
        ];
        for name in not_names {
            let dir = tempfile::tempdir().unwrap();
            let home = home_in(dir.path());
            home.ensure().unwrap();
            let text = serde_json::json!({
                "hub": "https://hub.example",
                "handle": "finley",
                "device_id": "dev_7k2m9q4x1c8p",
                "device_name": name,
            })
            .to_string();
            fs::write(home.config_file(), &text).unwrap();
            let result = Config::load(&home);
            assert!(
                matches!(&result, Err(ConfigError::Malformed { .. })),
                "{name:?}: {result:?}"
            );

            let mut config = sample();
            config.device_name = name.to_owned();
            let result = config.save(&home);
            assert!(
                matches!(&result, Err(ConfigError::InvalidDeviceName)),
                "{name:?}: {result:?}"
            );
            assert_eq!(
                fs::read_to_string(home.config_file()).unwrap(),
                text,
                "{name:?}: nothing was written"
            );
        }

        // The longest name there is: 64 characters, however many bytes.
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let mut config = sample();
        config.device_name = "ü".repeat(64);
        config.save(&home).unwrap();
        assert_eq!(Config::load(&home).unwrap(), Some(config));
    }

    #[test]
    fn a_folder_where_the_file_should_be_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        fs::create_dir(home.config_file()).unwrap();

        let result = Config::load(&home);
        assert!(matches!(result, Err(ConfigError::Io { .. })), "{result:?}");
    }

    /// Section 7: local own-account trust "lives only in `store.db`", and
    /// section 9, Local files: `config.json` holds the hub URL, the handle
    /// and the device's id and name. A file that says trust is on, as an
    /// earlier version wrote it and as anything on the machine can, still
    /// loads, and says nothing of trust: the member is one this version does
    /// not know. Saving the configuration writes no such member.
    #[test]
    fn req_05_a_config_json_that_names_own_account_trust_loads_and_holds_no_such_setting() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        sample().save(&home).unwrap();
        let text = fs::read_to_string(home.config_file()).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["trust_own_account"] = serde_json::json!(true);
        fs::write(
            home.config_file(),
            serde_json::to_vec_pretty(&value).unwrap(),
        )
        .unwrap();

        let loaded = Config::load(&home).unwrap().expect("the file loads");
        assert_eq!(loaded, sample());

        loaded.save(&home).unwrap();
        let text = fs::read_to_string(home.config_file()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        let members: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(members, ["device_id", "device_name", "handle", "hub"]);
    }
}
