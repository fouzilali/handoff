//! The plugin that tells a session of Hermes Agent that a message waits
//! (section 10, Notices, item 8, "Push, Hermes Agent").
//!
//! `init` offers to install it after it registered with Hermes, and this
//! module installs it, takes it out again and says whether it is there:
//! [`add`], [`remove`] and [`verify`]. It asks the person nothing: `init`
//! does.
//!
//! # What Hermes's documentation and source say
//!
//! Read on 2 December 2026:
//! <https://hermes-agent.nousresearch.com/docs/user-guide/features/plugins>,
//! <https://hermes-agent.nousresearch.com/docs/user-guide/features/hooks>,
//! <https://hermes-agent.nousresearch.com/docs/developer-guide/plugins>, and
//! the source on GitHub (`hermes_cli/plugins_injection.py`,
//! `hermes_cli/plugin_session.py`, `gateway/session_context.py`).
//!
//! - **A user plugin.** "Drop a directory into `~/.hermes/plugins/` with a
//!   `plugin.yaml` and Python code", whose `__init__.py` has
//!   `register(ctx)`.
//! - **Turned on by name.** "nothing with hooks or tools loads until you add
//!   the plugin's name to `plugins.enabled` in `~/.hermes/config.yaml`", and
//!   `plugins.disabled` is a "deny-list — always wins if a name appears in
//!   both".
//! - **Putting a message into a session.** "`ctx.inject_message(content:
//!   str, role: str = "user", *, session_key: str | None = None, origin:
//!   Mapping[str, Any] | None = None) -> bool`". "If the target session is
//!   **idle**, the message starts a new turn." Gateway injection "is
//!   disabled by default for every plugin. Grant it per plugin in
//!   `config.yaml`": `plugins.entries.<name>.allow_gateway_injection:
//!   true`.
//!
//! # What is written
//!
//! Three parts, each recorded under [`NAME`] apart from the others:
//!
//! 1. **The plugin's folder**, `plugins/handoff/` in Hermes's folder, with
//!    [`MANIFEST`] as `plugin.yaml`, [`PLUGIN`] as `__init__.py`, and
//!    `handoff.json` ([`settings`]): the command the plugin runs, the
//!    variables it runs it with, and the folder of the notices. The record
//!    keeps the folder (`plugin`) and the text written to each file
//!    (`plugin#plugin.yaml` and so on). A folder of that name that the record
//!    does not name is another plugin, which no backup can hold, and is
//!    left as it is: nothing is installed then.
//! 2. **`handoff` in the list `plugins.enabled`** of `config.yaml`, through
//!    [`YamlItem`]. One the person had there is theirs, and stays.
//! 3. **`plugins.entries.handoff`** with `allow_gateway_injection: true`,
//!    through [`YamlEntry`]: an entry of the person's own of that name that
//!    does not allow it is replaced, and put back by `remove`.
//!
//! A `plugins.disabled` that names `handoff` is the person's choice: nothing
//! is written, and the answer says so. Without the installed binary, when
//! `init` could only register `npx -y @handoffmd/cli mcp`, there is no
//! fixed path for the plugin to run, and nothing is written either.
//!
//! # Taking it out
//!
//! The switches go first, so that Hermes no longer loads the plugin, and
//! then the files, each while it is still what `init` wrote, `plugin.yaml`
//! last: the folders `init` made for it go with it when nothing else is in
//! them. Hermes imports `__init__.py`, and Python keeps what it compiled of
//! it in `__pycache__` beside it: that goes with the file
//! ([`Env::remove_python_cache`]). A file the person changed is theirs: it
//! stays, and the answer says so.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use super::env::{ATTEMPTS, KEEPS_CHANGING};
use super::hermes::{self, Hermes};
use super::yaml_file::{self, Shape, YamlEntry, YamlItem};
use super::{AdapterError, Change, Env, Json, Launch, Manual, Verification};

/// The name under which the record keeps the plugin, and which `init`
/// shows.
pub const NAME: &str = "Hermes Agent plugin";

/// The plugin's `__init__.py`: one file of this repository, carried in the
/// binary.
pub const PLUGIN: &str = include_str!("hermes_plugin/__init__.py");

/// The plugin's manifest, `plugin.yaml`.
pub const MANIFEST: &str = include_str!("hermes_plugin/plugin.yaml");

/// The plugin's name: its folder's, its manifest's, and the one in
/// `plugins.enabled`.
pub const PLUGIN_NAME: &str = "handoff";

/// The file of the plugin that says what it runs.
pub const SETTINGS_FILE: &str = "handoff.json";

/// The list of `config.yaml` that turns a plugin on.
const ENABLED: [&str; 2] = ["plugins", "enabled"];

/// The list of `config.yaml` that keeps a plugin off.
const DISABLED: [&str; 2] = ["plugins", "disabled"];

/// The plugin's own settings in `config.yaml`.
const ENTRY: [&str; 3] = ["plugins", "entries", PLUGIN_NAME];

/// The setting that lets a plugin put a message into a session.
const INJECTION: &str = "allow_gateway_injection";

/// The name, in the note, of the plugin's folder.
const FOLDER_NOTE: &str = "plugin";

/// The argument of `handoff` the plugin runs.
const NOTIFY: [&str; 3] = ["notify", "--for", "hermes"];

/// The plugin's folder in Hermes's folder `hermes`.
pub fn plugin_folder(hermes: &Path) -> PathBuf {
    hermes.join("plugins").join(PLUGIN_NAME)
}

/// `handoff.json` for `launch`, whose command is the installed binary, and
/// for the folder of the notices: one line of JSON.
pub fn settings(launch: &Launch, notices: &Path) -> String {
    let command: Vec<String> = std::iter::once(launch.command.clone())
        .chain(NOTIFY.iter().map(|word| (*word).to_owned()))
        .collect();
    let env: serde_json::Map<String, serde_json::Value> = launch
        .env
        .iter()
        .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
        .collect();
    let settings = serde_json::json!({
        "command": command,
        "env": env,
        "notices": notices.to_string_lossy(),
    });
    format!("{settings}\n")
}

/// The plugin's files with their texts, in the order they are written: the
/// manifest first, so that the folders `init` makes are recorded with it.
fn files(launch: &Launch, notices: &Path) -> [(&'static str, String); 3] {
    [
        ("plugin.yaml", MANIFEST.to_owned()),
        ("__init__.py", PLUGIN.to_owned()),
        (SETTINGS_FILE, settings(launch, notices)),
    ]
}

/// The name, in the note, of the text written to a file of the plugin.
fn file_note(name: &str) -> String {
    format!("{FOLDER_NOTE}#{name}")
}

/// The plugin's entry in `config.yaml`.
fn entry_value() -> Shape {
    Shape::Map(vec![(INJECTION.to_owned(), Shape::Word("true"))])
}

/// True when the plugin's entry lets it put a message into a session.
fn entry_is_right(found: &Json) -> bool {
    found.get(INJECTION) == Some(&Json::Bool(true))
}

/// What a person pastes into `config.yaml` to turn the plugin on.
pub fn config_snippet() -> String {
    format!(
        "plugins:\n  enabled:\n    - {PLUGIN_NAME}\n  entries:\n    {PLUGIN_NAME}:\n      \
         {INJECTION}: true\n"
    )
}

/// The answer for what is left to the person.
fn by_hand(place: &Path, reason: String, entry: String) -> Change {
    Change::Manual(Manual {
        place: place.display().to_string(),
        reason,
        entry,
    })
}

/// Installs the plugin and turns it on, for `launch` and the folder of the
/// notices `notices`. See the module's documentation.
pub fn add(env: &Env, launch: &Launch, notices: &Path) -> Result<Change, AdapterError> {
    let Some(hermes_folder) = Hermes::folder(env) else {
        return Ok(Change::Manual(Manual {
            place: "Hermes Agent's folder".to_owned(),
            reason: hermes::NO_FOLDER.to_owned(),
            entry: config_snippet(),
        }));
    };
    let folder = plugin_folder(&hermes_folder);
    let config = hermes_folder.join(hermes::FILE);
    if !Path::new(&launch.command).is_absolute() {
        return Ok(by_hand(
            &folder,
            "`handoff init` could only register `npx -y @handoffmd/cli mcp`, so there is no fixed \
             path for the plugin to run, and it is not installed"
                .to_owned(),
            "the plugin, once `handoff init` has put handoff at its fixed path".to_owned(),
        ));
    }
    if let Some(reason) = hermes::unwritable(launch) {
        return Ok(by_hand(&folder, reason, settings(launch, notices)));
    }
    let text = match env.read(&config)? {
        None => String::new(),
        Some(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return Ok(by_hand(
                    &config,
                    "it is not UTF-8 text".to_owned(),
                    config_snippet(),
                ));
            }
        },
    };
    // The person turned it off.
    match yaml_file::list(&text, &DISABLED) {
        Ok(Some(names)) if names.contains(&Json::string(PLUGIN_NAME)) => {
            return Ok(by_hand(
                &config,
                format!(
                    "plugins.disabled names {PLUGIN_NAME}, which keeps the plugin off: take it out \
                     of that list and run `handoff init` again"
                ),
                config_snippet(),
            ));
        }
        Ok(_) => {}
        Err(error) => return Ok(by_hand(&config, error.to_string(), config_snippet())),
    }
    // The switches can be written, or nothing is.
    if let Some(reason) = switches_refused(&text) {
        return Ok(by_hand(&config, reason, config_snippet()));
    }
    // A folder of that name is `init`'s only when the record names it.
    let recorded = env.record().get(NAME)?;
    let ours = recorded
        .as_ref()
        .and_then(|note| note.get(FOLDER_NOTE))
        .is_some_and(|noted| Path::new(noted) == folder);
    if env.is_dir(&folder) && !ours {
        return Ok(by_hand(
            &folder,
            format!(
                "a plugin named {PLUGIN_NAME} that `handoff init` did not install is there, and no \
                 backup can hold a folder: it is left as it is"
            ),
            format!("the files of the plugin, from {}", folder.display()),
        ));
    }
    let installed = install_files(env, &folder, &files(launch, notices))?;
    if let Change::Manual(_) = installed {
        return Ok(installed);
    }
    let enabled = YamlItem {
        tool: NAME,
        file: config.clone(),
        path: &ENABLED,
        word: PLUGIN_NAME,
    }
    .register(env)?;
    if let Change::Manual(_) = enabled {
        return Ok(enabled);
    }
    let entry = YamlEntry {
        tool: NAME,
        file: config,
        path: &ENTRY,
    }
    .register(env, &entry_value(), &entry_is_right)?;
    Ok(match (&installed, &enabled, entry) {
        (_, _, Change::Manual(manual)) => Change::Manual(manual),
        (_, _, Change::ReplacedAfterBackup(backups)) => Change::ReplacedAfterBackup(backups),
        (Change::AlreadyRight, Change::AlreadyRight, Change::AlreadyRight) => Change::AlreadyRight,
        (Change::Replaced, _, _) | (_, _, Change::Replaced) => Change::Replaced,
        _ => Change::Added,
    })
}

/// Why the two switches cannot be written into `text`, the text of
/// `config.yaml`: tried on the text, before anything is written. `None`
/// when they can, or are there already.
fn switches_refused(text: &str) -> Option<String> {
    let name = Json::string(PLUGIN_NAME);
    let enabled = match yaml_file::list(text, &ENABLED) {
        Ok(Some(names)) if names.contains(&name) => text.to_owned(),
        Ok(_) => match yaml_file::add_item(text, &ENABLED, PLUGIN_NAME) {
            Ok(edit) => edit.text,
            Err(error) => return Some(error.to_string()),
        },
        Err(error) => return Some(error.to_string()),
    };
    let tried = match yaml_file::get(&enabled, &ENTRY) {
        Ok(Some(found)) if entry_is_right(&found) => return None,
        Ok(Some(_)) => yaml_file::replace(&enabled, &ENTRY, &entry_value()).map(|_| ()),
        Ok(None) => yaml_file::add(&enabled, &ENTRY, &entry_value()).map(|_| ()),
        Err(error) => Err(error),
    };
    tried.err().map(|error| error.to_string())
}

/// Writes the plugin's files into `folder`, each while it is what was read,
/// after the record says what is written. A file that is there with the
/// text the record says `init` wrote is replaced; one with another text is
/// the person's, and nothing more is written then.
fn install_files(
    env: &Env,
    folder: &Path,
    files: &[(&'static str, String)],
) -> Result<Change, AdapterError> {
    let mut wrote_new = false;
    let mut replaced = false;
    for (name, text) in files {
        let path = folder.join(name);
        let mut done = false;
        for _ in 0..ATTEMPTS {
            let read = env.read(&path)?;
            if read.as_deref() == Some(text.as_bytes()) {
                done = true;
                break;
            }
            let before = env.record().get(NAME)?;
            let mut note = before.clone().unwrap_or_default();
            if let Some(read) = &read
                && note.get(&file_note(name)).map(str::as_bytes) != Some(read.as_slice())
            {
                return Ok(by_hand(
                    &path,
                    "it was changed since `handoff init` wrote it, so it is left as it is"
                        .to_owned(),
                    format!("the file {} as this handoff writes it", path.display()),
                ));
            }
            note.set(FOLDER_NOTE, folder.to_string_lossy());
            note.set(&file_note(name), text.as_str());
            env.record().put(NAME, &note)?;
            match env.write_over(&path, read.as_deref(), text.as_bytes()) {
                Ok(true) => {
                    wrote_new |= read.is_none();
                    replaced |= read.is_some();
                    done = true;
                    break;
                }
                Ok(false) => env.record().restore(NAME, before.as_ref())?,
                Err(error) => {
                    let _ = env.record().restore(NAME, before.as_ref());
                    return Err(error);
                }
            }
        }
        if !done {
            return Ok(by_hand(
                &path,
                KEEPS_CHANGING.to_owned(),
                format!("the file {}", path.display()),
            ));
        }
    }
    Ok(if replaced {
        Change::Replaced
    } else if wrote_new {
        Change::Added
    } else {
        Change::AlreadyRight
    })
}

/// Takes out what the record says [`add`] wrote: the switches first, then
/// the files. See the module's documentation.
pub fn remove(env: &Env) -> Result<Change, AdapterError> {
    let Some(note) = env.record().get(NAME)? else {
        return Ok(Change::NothingToRemove);
    };
    let mut outcomes = Vec::new();
    if let Some(file) = note.get(&format!("{}#file", ENTRY.join("."))) {
        outcomes.push(
            YamlEntry {
                tool: NAME,
                file: PathBuf::from(file),
                path: &ENTRY,
            }
            .unregister(env)?,
        );
    }
    if let Some(file) = note.get(&format!("{}#file", ENABLED.join("."))) {
        outcomes.push(
            YamlItem {
                tool: NAME,
                file: PathBuf::from(file),
                path: &ENABLED,
                word: PLUGIN_NAME,
            }
            .unregister(env)?,
        );
    }
    if let Some(folder) = note.get(FOLDER_NOTE) {
        outcomes.push(remove_files(env, Path::new(folder))?);
    }
    if let Some(manual) = outcomes.iter().find_map(|outcome| match outcome {
        Change::Manual(manual) => Some(manual.clone()),
        _ => None,
    }) {
        return Ok(Change::Manual(manual));
    }
    Ok(if outcomes.contains(&Change::PutBack) {
        Change::PutBack
    } else if outcomes.contains(&Change::Removed) {
        Change::Removed
    } else {
        Change::NothingToRemove
    })
}

/// Deletes the plugin's files that are still what `init` wrote, and what
/// Python made of `__init__.py`, the manifest last. Forgets them all.
fn remove_files(env: &Env, folder: &Path) -> Result<Change, AdapterError> {
    let mut removed = false;
    let mut left = None;
    let mut source_gone = false;
    for name in [SETTINGS_FILE, "__init__.py", "plugin.yaml"] {
        let path = folder.join(name);
        let written = env
            .record()
            .get(NAME)?
            .and_then(|note| note.get(&file_note(name)).map(str::to_owned));
        if name == "plugin.yaml" && source_gone {
            // What Python made of `__init__.py`, which is gone: before the
            // last file, so that its folders are empty when it goes.
            env.remove_python_cache(&folder.join("__init__.py"))?;
        }
        let mut gone = false;
        for _ in 0..ATTEMPTS {
            match env.read(&path)? {
                None => {
                    gone = true;
                    break;
                }
                Some(read) if written.as_deref().map(str::as_bytes) == Some(read.as_slice()) => {
                    if env.remove_over(&path, &read)? {
                        removed = true;
                        gone = true;
                        break;
                    }
                }
                Some(_) => break,
            }
        }
        if name == "__init__.py" {
            source_gone = gone;
        }
        if !gone && left.is_none() {
            left = Some(Manual {
                place: path.display().to_string(),
                reason: "it was changed since `handoff init` wrote it, so it is left as it is: \
                         delete it yourself if it is not yours"
                    .to_owned(),
                entry: format!("the file {}", path.display()),
            });
        }
        env.done_with(&path)?;
        if let Some(mut note) = env.record().get(NAME)? {
            note.remove(&file_note(name));
            env.record().put(NAME, &note)?;
        }
    }
    if let Some(mut note) = env.record().get(NAME)? {
        note.remove(FOLDER_NOTE);
        if note.is_empty() {
            env.record().forget(NAME)?;
        } else {
            env.record().put(NAME, &note)?;
        }
    }
    Ok(match left {
        Some(manual) => Change::Manual(manual),
        None if removed => Change::Removed,
        None => Change::NothingToRemove,
    })
}

/// Says whether the plugin is installed for `launch` and turned on, for
/// `handoff doctor`. It reads the files, and runs nothing.
pub fn verify(env: &Env, launch: &Launch, notices: &Path) -> Verification {
    let Some(hermes_folder) = Hermes::folder(env) else {
        return Verification::Unknown(hermes::NO_FOLDER.to_owned());
    };
    let folder = plugin_folder(&hermes_folder);
    for (name, text) in files(launch, notices) {
        let path = folder.join(name);
        match env.read(&path) {
            Err(error) => return Verification::Unknown(error.to_string()),
            Ok(None) => {
                return Verification::NotRegistered(format!("{} is not there", path.display()));
            }
            Ok(Some(read)) if read != text.as_bytes() => {
                return Verification::Different(format!(
                    "{} is not the one this `handoff init` writes",
                    path.display()
                ));
            }
            Ok(Some(_)) => {}
        }
    }
    let config = hermes_folder.join(hermes::FILE);
    let shown = config.display();
    let text = match env.read(&config) {
        Err(error) => return Verification::Unknown(error.to_string()),
        Ok(None) => return Verification::NotRegistered(format!("{shown} is not there")),
        Ok(Some(bytes)) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return Verification::Unknown(format!("{shown} cannot be read: it is not UTF-8"));
            }
        },
    };
    let found = (|| -> Result<_, yaml_file::YamlError> {
        Ok((
            yaml_file::list(&text, &DISABLED)?.unwrap_or_default(),
            yaml_file::list(&text, &ENABLED)?.unwrap_or_default(),
            yaml_file::get(&text, &ENTRY)?,
        ))
    })();
    let (disabled, enabled, entry) = match found {
        Ok(found) => found,
        Err(error) => return Verification::Unknown(format!("{shown} cannot be read: {error}")),
    };
    let name = Json::string(PLUGIN_NAME);
    if disabled.contains(&name) {
        return Verification::Different(format!(
            "plugins.disabled in {shown} names {PLUGIN_NAME}, so Hermes Agent does not load the \
             plugin"
        ));
    }
    if !enabled.contains(&name) {
        return Verification::NotRegistered(format!(
            "plugins.enabled in {shown} does not name {PLUGIN_NAME}"
        ));
    }
    if !entry.as_ref().is_some_and(entry_is_right) {
        return Verification::NotRegistered(format!(
            "plugins.entries.{PLUGIN_NAME}.{INJECTION} in {shown} is not true, so the plugin may \
             not put a message into a session"
        ));
    }
    Verification::Registered(format!(
        "the plugin is in {}, and {shown} turns it on",
        folder.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 10, Notices, item 8: `handoff.json` has the shape the item
    /// shows, with the absolute path of the binary, and `HANDOFF_HOME` for a
    /// folder that is not the default one.
    #[test]
    fn the_settings_name_the_binary_its_variables_and_the_notices() {
        let launch = Launch {
            command: "/home/me/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        };
        assert_eq!(
            settings(&launch, Path::new("/home/me/.handoff/state/notices")),
            "{\"command\":[\"/home/me/.handoff/bin/handoff\",\"notify\",\"--for\",\"hermes\"],\
             \"env\":{},\"notices\":\"/home/me/.handoff/state/notices\"}\n"
        );
        let moved = Launch {
            env: vec![("HANDOFF_HOME".to_owned(), "/srv/handoff".to_owned())],
            ..launch
        };
        let text = settings(&moved, Path::new("/srv/handoff/state/notices"));
        let read: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            read["env"],
            serde_json::json!({"HANDOFF_HOME": "/srv/handoff"})
        );
    }

    /// What a person pastes reads as what `init` writes.
    #[test]
    fn the_snippet_to_paste_turns_the_plugin_on() {
        let snippet = config_snippet();
        assert_eq!(
            yaml_file::list(&snippet, &ENABLED).unwrap(),
            Some(vec![Json::string(PLUGIN_NAME)])
        );
        assert!(entry_is_right(
            &yaml_file::get(&snippet, &ENTRY).unwrap().unwrap()
        ));
        assert_eq!(
            entry_value().json(),
            yaml_file::get(&snippet, &ENTRY).unwrap().unwrap()
        );
    }

    /// The manifest names the plugin as `plugins.enabled` does, and the
    /// hooks the plugin registers.
    #[test]
    fn the_manifest_names_the_plugin_and_its_hooks() {
        assert_eq!(
            yaml_file::get(MANIFEST, &["name"]).unwrap(),
            Some(Json::string(PLUGIN_NAME))
        );
        let hooks = yaml_file::list(MANIFEST, &["provides_hooks"])
            .unwrap()
            .unwrap();
        for hook in &hooks {
            let name = hook.as_str().unwrap();
            assert!(
                PLUGIN.contains(&format!("ctx.register_hook(\"{name}\"")),
                "{name}"
            );
        }
        assert_eq!(
            PLUGIN.matches("ctx.register_hook(").count(),
            hooks.len(),
            "the manifest names every hook the plugin registers"
        );
    }
}
