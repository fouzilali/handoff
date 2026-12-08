//! Named sessions on the daemon's side (section 4, Named sessions).
//!
//! - A session that connects belongs to the named session of its working
//!   folder and optional custom name, which this device makes the first time
//!   a session starts there ([`for_folder_named`]). A chat of the web device
//!   belongs to one of its own ([`for_chat`]).
//! - The hub is told the session's label, its address form without the
//!   account: `<device>.<session>` ([`label`]).
//! - The account's other devices' named sessions are learnt from the
//!   account's live sessions and kept ([`remember_live`]), so that a sender
//!   here can name one when none of its sessions is open ([`resolve`]).
//! - `state/named.json` holds the folders of this device's named sessions,
//!   for `handoff notify` (section 9, Rules): [`write_state`].

use std::path::Path;

use handoff_core::address::{address_form, is_address_name};
use handoff_core::api::{KnownSessionInfo, SessionInfo};
use handoff_core::ids::{DeviceId, NamedSessionId, SessionId};
use serde::{Deserialize, Serialize};

use crate::daemon::core::Core;
use crate::daemon::lists;
use crate::daemon::protocol::{ErrorCode, IpcError};
use crate::daemon::receive::ipc_store;
use crate::daemon::targets::{self, device_form};
use crate::paths::{Home, write_private};
use crate::store::{NamedSession, StoreError};

/// The place of a chat of the web device in the store.
fn chat_place(session: &SessionId) -> String {
    format!("chat:{session}")
}

/// Trims trailing `/` characters from `folder`, preserving `"/"`.
fn trim_trailing_slash(folder: &str) -> String {
    match folder.trim_end_matches('/') {
        "" => "/".to_owned(),
        kept => kept.to_owned(),
    }
}

/// Canonicalizes `cwd` if possible and trims trailing `/`, matching
/// [`named_of_folder`].
fn canonical_place_sync(cwd: &Path) -> (String, Option<String>) {
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let place = trim_trailing_slash(&resolved.to_string_lossy());
    let base = resolved
        .file_name()
        .and_then(|base| address_form(&base.to_string_lossy()));
    (place, base)
}

/// Validates and normalizes an optional `HANDOFF_SESSION_NAME` value.
/// Empty or omitted names resolve to `None`; a non-empty name whose address
/// form produces nothing is refused (section 4, section 9).
pub(crate) fn normalize_custom_name(raw: Option<&str>) -> Result<Option<String>, IpcError> {
    let Some(raw) = raw.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    address_form(raw).map(Some).ok_or_else(|| {
        IpcError::new(
            ErrorCode::Invalid,
            "HANDOFF_SESSION_NAME must hold at least one letter or digit (a-z, 0-9)",
        )
    })
}

/// The named session of `(cwd, custom_name)` on this device. When
/// `custom_name` is `Some(name)` (already normalized via `address_form`), it
/// keys on `(canonical cwd, Some(name))` and uses `name` as its initial name
/// stem (section 4, Named sessions).
pub(crate) async fn for_folder_named(
    core: &Core,
    cwd: &Path,
    custom_name: Option<&str>,
) -> Result<NamedSession, StoreError> {
    let cwd = cwd.to_path_buf();
    let (place, folder_base) = tokio::task::spawn_blocking(move || canonical_place_sync(&cwd))
        .await
        .map_err(|_| StoreError::Corrupt {
            what: "a named session's folder",
        })?;
    let custom_key = custom_name.and_then(address_form);
    let base = custom_key.as_deref().or(folder_base.as_deref());
    let named = {
        let mut tx = core.store().begin().await?;
        let named = tx
            .named_session_for_with_name(core.device_id(), &place, custom_key.as_deref(), base)
            .await?;
        tx.commit().await?;
        named
    };
    // A file that is behind tells `notify` too little, and nothing else.
    let _ = write_state(core).await;
    Ok(named)
}

/// The named session of a chat of the web device: made when the chat first
/// connects and kept with it, named after the client's name (section 14,
/// Sessions).
pub(crate) async fn for_chat(
    core: &Core,
    session: &SessionId,
    client: &str,
) -> Result<NamedSession, StoreError> {
    let base = address_form(client);
    let mut tx = core.store().begin().await?;
    let named = tx
        .named_session_for(core.device_id(), &chat_place(session), base.as_deref())
        .await?;
    tx.commit().await?;
    Ok(named)
}

/// This device's address form, as the account's last verified list names
/// it, or as its own configuration does before it holds one.
pub(crate) async fn this_device_form(core: &Core) -> String {
    let listed = lists::stored(core, core.handle())
        .await
        .ok()
        .flatten()
        .and_then(|own| own.list().device(core.device_id()).map(device_form));
    listed
        .or_else(|| address_form(core.device_name()))
        .or_else(|| address_form(core.device_id().as_str()))
        .unwrap_or_default()
}

/// The label the hub is told for a session of `named` on this device: its
/// address form without the account, `<device>.<session>` (section 8,
/// Live events).
pub(crate) async fn label(core: &Core, named: &NamedSession) -> String {
    format!("{}.{}", this_device_form(core).await, named.name)
}

/// The name of a named session of another device in a label the hub
/// listed: what follows the first `.`, when it is a name in address form.
fn name_in_label(label: &str) -> Option<&str> {
    let (_, name) = label.split_once('.')?;
    is_address_name(name).then_some(name)
}

/// Keeps the named sessions of the account's other devices that `live`
/// shows, for as long as their device is on the account's list (section 4,
/// Named sessions). `listed` are the devices of the account's verified
/// list: one that is not on it is not kept, and what is kept of a device
/// that left it is forgotten.
pub(crate) async fn remember_live(
    core: &Core,
    live: &[SessionInfo],
    known_sessions: &[KnownSessionInfo],
    listed: &[DeviceId],
) -> Result<(), StoreError> {
    let mut tx = core.store().begin().await?;
    let entries = live
        .iter()
        .map(|s| (&s.device, &s.named, s.label.as_str()))
        .chain(
            known_sessions
                .iter()
                .map(|k| (&k.device, &k.named, k.label.as_str())),
        );
    for (device, named, label) in entries {
        if device == core.device_id() || !listed.contains(device) {
            continue;
        }
        let Some(name) = name_in_label(label) else {
            continue;
        };
        tx.remember_named_session(&NamedSession {
            id: named.clone(),
            device: device.clone(),
            name: name.to_owned(),
        })
        .await?;
    }
    tx.forget_named_sessions_except_on(listed).await?;
    tx.commit().await?;
    Ok(())
}

/// The id of the named session called `name` on `device` of the own
/// account (section 7, Targets: "A sender names a device or a named session
/// by its address form, and the client writes the id").
///
/// One this device made, or one it has seen. When it knows none of that
/// name on another device, it asks the hub for the account's live sessions
/// once, and keeps what it learns. A name it then still does not know names
/// nothing.
pub(crate) async fn resolve(
    core: &Core,
    device: &DeviceId,
    name: &str,
) -> Result<NamedSessionId, IpcError> {
    if let Some(id) = known(core, device, name).await? {
        return Ok(id);
    }
    if device != core.device_id() {
        learn(core).await;
        if let Some(id) = known(core, device, name).await? {
            return Ok(id);
        }
    }
    Err(targets::no_such_session())
}

/// The id of the named session called `name` on `device`, as the store
/// knows it now.
async fn known(
    core: &Core,
    device: &DeviceId,
    name: &str,
) -> Result<Option<NamedSessionId>, IpcError> {
    let mut tx = core.store().begin().await.map_err(ipc_store)?;
    tx.named_session_called(device, name)
        .await
        .map_err(ipc_store)
        .map(|found| found.map(|named| named.id))
}

/// Asks the hub for the account's live sessions and keeps the named
/// sessions they show. What cannot be had is left out: this only ever adds
/// to what a sender can name.
pub(crate) async fn learn(core: &Core) {
    let Ok(live) = core.hub().sessions().await else {
        return;
    };
    let Ok(Some(own)) = lists::stored(core, core.handle()).await else {
        return;
    };
    let listed: Vec<DeviceId> = own.list().devices.iter().map(|d| d.id.clone()).collect();
    let _ = remember_live(core, &live.sessions, &live.known_sessions, &listed).await;
}

/// The name of a named session this device knows, by its id.
pub(crate) async fn name_of(core: &Core, id: &str) -> Option<String> {
    let mut tx = core.store().begin().await.ok()?;
    tx.named_session(id)
        .await
        .ok()
        .flatten()
        .map(|named| named.name)
}

/// What `state/named.json` holds (section 9, Rules).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedFile {
    /// The named sessions this device made for folders.
    pub named: Vec<NamedFolder>,
}

/// One named session of a folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedFolder {
    /// Its id.
    pub id: NamedSessionId,
    /// The folder's absolute path.
    pub folder: String,
    /// The optional custom name from `HANDOFF_SESSION_NAME`, normalized in
    /// address form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `state/named.json`.
pub fn state_file(home: &Home) -> std::path::PathBuf {
    home.state_dir().join("named.json")
}

/// Writes `state/named.json` from the store, atomically.
pub(crate) async fn write_state(core: &Core) -> Result<(), StoreError> {
    let folders = {
        let mut tx = core.store().begin().await?;
        tx.named_folder_entries().await?
    };
    let file = NamedFile {
        named: folders
            .into_iter()
            .map(|(id, folder, name)| NamedFolder { id, folder, name })
            .collect(),
    };
    let mut bytes = serde_json::to_vec(&file).expect("named sessions serialize");
    bytes.push(b'\n');
    let path = state_file(core.home());
    tokio::task::spawn_blocking(move || {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;

        let already_matches = std::fs::symlink_metadata(&path).ok().is_some_and(|meta| {
            let mode_ok = {
                #[cfg(unix)]
                {
                    (meta.permissions().mode() & 0o777) == 0o600
                }
                #[cfg(not(unix))]
                {
                    true
                }
            };
            meta.file_type().is_file()
                && mode_ok
                && std::fs::read(&path).is_ok_and(|existing| existing == bytes)
        });
        if already_matches {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            crate::paths::create_private_dir(parent)?;
        }
        write_private(&path, &bytes)
    })
    .await
    .map_err(|_| StoreError::Corrupt {
        what: "the writing of state/named.json",
    })?
    .map_err(|source| StoreError::Io {
        path: "state/named.json".into(),
        source,
    })
}

/// The named session `state/named.json` gives for the folder `cwd`, as
/// `handoff notify` reads it. `None` when the file says nothing of it or
/// cannot be read.
pub fn named_of_folder(home: &Home, cwd: &str) -> Option<NamedSessionId> {
    named_of_folder_with_name(home, cwd, None)
}

/// The named session `state/named.json` gives for `(cwd, custom_name)` when
/// `handoff notify` checks which named session owns notices in this working
/// folder (section 9, Rules). An empty `custom_name` is treated as `None`; a
/// non-empty name whose address form produces nothing resolves to `None`.
pub fn named_of_folder_with_name(
    home: &Home,
    cwd: &str,
    custom_name: Option<&str>,
) -> Option<NamedSessionId> {
    let wanted_name = match custom_name.filter(|s| !s.is_empty()) {
        Some(raw) => Some(address_form(raw)?),
        None => None,
    };
    let bytes = std::fs::read(state_file(home)).ok()?;
    let file: NamedFile = serde_json::from_slice(&bytes).ok()?;
    // A folder is the same with a `/` at its end, and by any path that
    // leads to it: a tool may give `/var/...` where the server was told
    // `/private/var/...`, through a symbolic link.
    let resolved = |folder: &str| std::fs::canonicalize(folder).ok();
    let (cwd_text, cwd_real) = (trim_trailing_slash(cwd), resolved(cwd));
    file.named
        .into_iter()
        .find(|named| {
            named.name == wanted_name
                && (trim_trailing_slash(&named.folder) == cwd_text
                    || (cwd_real.is_some() && resolved(&named.folder) == cwd_real))
        })
        .map(|named| named.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 10, "A message for one session": a session whose `cwd` is
    /// the folder of a named session, by whatever path leads there, a `/`
    /// at its end or a symbolic link on the way.
    #[cfg(unix)]
    #[test]
    fn a_folder_is_found_by_any_path_that_leads_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("home");
        let home = Home::resolve(|name| {
            (name == crate::paths::HOME_VAR).then(|| root.clone().into_os_string())
        })
        .unwrap();
        std::fs::create_dir_all(home.state_dir()).unwrap();
        let real = dir.path().join("work").join("api");
        std::fs::create_dir_all(&real).unwrap();
        let real = std::fs::canonicalize(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(real.parent().unwrap(), &link).unwrap();
        let id = NamedSessionId::parse("sid_api000000000").unwrap();
        let file = NamedFile {
            named: vec![NamedFolder {
                id: id.clone(),
                folder: real.to_string_lossy().into_owned(),
                name: None,
            }],
        };
        std::fs::write(state_file(&home), serde_json::to_vec(&file).unwrap()).unwrap();

        let by = |path: &std::path::Path| named_of_folder(&home, &path.to_string_lossy());
        assert_eq!(by(&real), Some(id.clone()));
        assert_eq!(by(&link.join("api")), Some(id.clone()));
        assert_eq!(
            named_of_folder(&home, &format!("{}/", real.to_string_lossy())),
            Some(id)
        );
        assert_eq!(by(real.parent().unwrap()), None);
        assert_eq!(by(&link.join("web")), None);
    }

    #[test]
    fn the_name_in_a_label_is_what_follows_the_device() {
        assert_eq!(name_in_label("macbook.api"), Some("api"));
        assert_eq!(name_in_label("build-server.my-project"), Some("my-project"));
        assert_eq!(name_in_label("macbook"), None);
        assert_eq!(name_in_label("macbook/api"), None);
        assert_eq!(name_in_label("macbook.API"), None);
        assert_eq!(name_in_label("macbook.a.b"), None);
    }

    #[cfg(unix)]
    #[test]
    fn custom_session_names_stay_distinct_in_same_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("home");
        let home = Home::resolve(|name| {
            (name == crate::paths::HOME_VAR).then(|| root.clone().into_os_string())
        })
        .unwrap();
        std::fs::create_dir_all(home.state_dir()).unwrap();
        let folder = dir.path().join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let folder_str = std::fs::canonicalize(&folder)
            .unwrap()
            .to_string_lossy()
            .into_owned();

        let id_default = NamedSessionId::parse("sid_default00000").unwrap();
        let id_auth = NamedSessionId::parse("sid_auth00000000").unwrap();
        let id_billing = NamedSessionId::parse("sid_billing00000").unwrap();
        let file = NamedFile {
            named: vec![
                NamedFolder {
                    id: id_default.clone(),
                    folder: folder_str.clone(),
                    name: None,
                },
                NamedFolder {
                    id: id_auth.clone(),
                    folder: folder_str.clone(),
                    name: Some("auth".to_owned()),
                },
                NamedFolder {
                    id: id_billing.clone(),
                    folder: folder_str.clone(),
                    name: Some("billing".to_owned()),
                },
            ],
        };
        std::fs::write(state_file(&home), serde_json::to_vec(&file).unwrap()).unwrap();

        assert_eq!(
            named_of_folder_with_name(&home, &folder_str, None),
            Some(id_default.clone())
        );
        assert_eq!(
            named_of_folder_with_name(&home, &folder_str, Some("")),
            Some(id_default)
        );
        assert_eq!(
            named_of_folder_with_name(&home, &folder_str, Some("auth")),
            Some(id_auth)
        );
        assert_eq!(
            named_of_folder_with_name(&home, &folder_str, Some("BILLING")),
            Some(id_billing)
        );
        assert_eq!(
            named_of_folder_with_name(&home, &folder_str, Some("!!!")),
            None
        );
    }
}
