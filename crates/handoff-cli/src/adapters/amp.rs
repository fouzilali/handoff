//! Amp (section 9, Agent tool adapters: the table's seventh row).
//!
//! # What Amp's documentation says
//!
//! Read on 26 November 2026: <https://ampcode.com/docs/cli/settings> (last
//! changed that day), <https://ampcode.com/docs/customize/mcp> (19
//! November), <https://ampcode.com/docs/customize/skills>,
//! <https://ampcode.com/docs/customize/plugins>,
//! <https://ampcode.com/docs/cli> and the schema the settings page names,
//! <https://ampcode.com/cli-settings.schema.json>. Each page is also there
//! as plain Markdown, which is what the quotes were checked against:
//! <https://ampcode.com/docs/markdown/cli/settings> and so on.
//!
//! - **The file.** "Amp reads settings from these locations", and for a
//!   person's own settings on macOS and Linux: "`~/.config/amp/settings.json`
//!   or `~/.config/amp/settings.jsonc`". On Windows it is the same two names
//!   in `%USERPROFILE%\.config\amp`. The pages do not say which of the two
//!   Amp reads when both are there. Everywhere else they name the first
//!   alone, as in "User config (`amp.mcpServers` in
//!   `~/.config/amp/settings.json`)".
//! - **The key.** "All settings use the `amp.` prefix." The servers are the
//!   one setting `amp.mcpServers` ("Type: `object`", "Model Context Protocol
//!   servers that expose tools."): a member of the document whose name holds
//!   a dot, as in the page's example `"amp.mcpServers": { "playwright": {
//!   "command": "npx", "args": [...] } }`. It is not a member `mcpServers`
//!   of a member `amp`.
//! - **The entry.** A member of that object, named after the server, with
//!   "`command`/`args`/`env` for local servers". The skills page gives their
//!   types: "`command` (`string`) is the command to run", "`args`
//!   (`string[]`, optional) contains the command arguments", "`env`
//!   (`object`, optional) contains the environment variables". The schema's
//!   definition of a local server has these three and allows no other
//!   member, so the entry carries no `"type"`.
//! - **Comments.** No sentence says that a settings file may hold comments.
//!   The second name is `settings.jsonc`, and the settings page's own
//!   example of `amp.mcpPermissions` holds `//` comments. So both files are
//!   read as JSONC here: comments and a comma after a last member are kept,
//!   and none is ever written.
//! - **Amp's own commands.** "Local MCP configuration is stored in
//!   `amp.mcpServers`", and a server is added "via the CLI or in your
//!   configuration file": `amp mcp add context7 -- npx -y
//!   @upstash/context7-mcp`. The pages do not say which file that command
//!   writes. They name no command that removes or lists a local server:
//!   `amp mcp remote ... list` and `remove` are for definitions "stored by
//!   ampcode.com", and the others they name are `amp mcp approve`, `amp mcp
//!   doctor` and `amp mcp oauth`. Section 9 therefore has this adapter edit
//!   the file to add, to remove and to verify.
//! - **No approval.** "MCP servers in your global settings
//!   (`~/.config/amp/settings.json`) or passed via `--mcp-config` do not
//!   require approval."
//!
//! # Detecting Amp
//!
//! By its command `amp` on the `PATH` ("After installing, run `amp` to
//! start the Amp CLI"), or else by its folder `~/.config/amp`, which holds
//! its settings, its skills and its plugins.
//!
//! # Which of the two files
//!
//! - **One of them is there:** that one is edited.
//! - **Neither is there:** `settings.json` is created, the name the
//!   documentation gives first and the only one its other pages use. The
//!   folders above it are created too.
//! - **Both are there:** the documentation does not say which one Amp reads,
//!   so `register` changes neither and gives the person the entry to paste
//!   ([`Change::Manual`]). It answers [`Change::AlreadyRight`] only when
//!   both hold the right entry, and `verify` says "registered" only then.
//!   When the two files do not say the same, `verify` answers that it cannot
//!   tell, with what each file holds.
//!
//! # What is changed
//!
//! Only the member `handoff` of `"amp.mcpServers"`, through [`JsonEntry`]:
//! the file is backed up to `settings.json.handoff-backup` (or
//! `settings.jsonc.handoff-backup`) before its first change, every other
//! byte stays, and the write is atomic. A file that cannot be parsed is left
//! untouched, and the person gets the entry to paste. When the handoff
//! folder is not the default one, the entry carries it as `"env": {
//! "HANDOFF_HOME": ... }`.
//!
//! An entry is right when it is a local server of Amp that starts the launch
//! command: its `command`, `args` and `env` are the launch's, where no `env`
//! and an empty one say the same. Amp's schema allows a local server these
//! three members and no other (`"additionalProperties": false`, read again
//! on 27 November 2026), so an entry with any other member, `"type"` among
//! them, is not one Amp's own schema accepts, and is not called right.
//!
//! `unregister` takes out what the record says `register` wrote (section 9:
//! "`handoff init --remove` deletes every entry it added"). The record names
//! the one file that was written, and the value that was written there:
//!
//! - The entry named `handoff` in that file goes, also when the person has
//!   changed it since. Where it took the place of a server of the person's
//!   own, the record keeps that server's bytes, and they are put back where
//!   the entry stands ([`Change::PutBack`]; section 9: "`init --remove` puts
//!   it back in the place of what `init` wrote").
//! - The entry named `handoff` in the other file goes only when it says
//!   exactly what `register` wrote. That is so after the person renamed the
//!   file, and after they pasted the entry into the second file as `init`
//!   told them to. A server of the person's own under that name is theirs:
//!   the file is left byte for byte, and is not backed up.
//!
//! Where the record does not name Amp at all, there is nothing to tell the
//! entries apart by, and the entry named `handoff` goes from each file that
//! has one. `init --remove` never asks for that: it calls an adapter only
//! when the record names its tool.
//!
//! A file that existed is put back byte for byte, and its backup goes when
//! the file is again what it holds. A file that `register` created goes
//! when nothing else is in it, with the folders that were created above it
//! and are empty (section 9: "a file that did not exist does not exist").
//! When one of two files cannot be parsed, that
//! one is left untouched and is named to the person, and the other one is
//! still cleaned.
//!
//! No command of Amp is ever run, so nothing here starts the server.
//!
//! # What this adapter cannot know
//!
//! - A person can start Amp with `--settings-file <path>`, "to point Amp at
//!   a different user settings file". That file is not found here.
//! - The page on plugins says: "If `XDG_CONFIG_HOME` is set, put files or
//!   directories in `$XDG_CONFIG_HOME/amp/plugins/`." The settings page
//!   names no variable, so none is read here, and the file is the one that
//!   page gives. Whether Amp looks for its settings under `XDG_CONFIG_HOME`
//!   too is not documented.
//! - Amp replaces `${VAR_NAME}` in a server's configuration with an
//!   environment variable. A handoff folder whose path holds `${` would be
//!   changed by that. The documentation gives no way to write it literally.
//! - What else decides whether Amp starts the server: a server of the same
//!   name in a workspace's `.amp/settings.json` or in `--mcp-config` comes
//!   first, and a rule in `amp.mcpPermissions` can reject it. `verify` reads
//!   the one entry and says what it starts, and nothing about those.
//! - Another program whose command is `amp` is taken for Amp. `init` lists
//!   what it found and asks before it registers anything.

#![warn(missing_docs)]

use std::path::PathBuf;

use super::json_file::{Dialect, JsonEntry, Lookup, Written};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, SERVER_NAME, Verification,
    started_by, starts,
};

/// The tool's name in section 9's table.
const NAME: &str = "Amp";

/// The command that starts Amp.
const COMMAND: &str = "amp";

/// Amp's folder in the home directory: `.config/amp`.
const FOLDER: [&str; 2] = [".config", "amp"];

/// The two names Amp's settings file may have, the one that is created
/// first.
const FILES: [&str; 2] = ["settings.json", "settings.jsonc"];

/// Where the entry is in the settings: the member `handoff` of the one
/// setting `amp.mcpServers`.
const PATH: [&str; 2] = ["amp.mcpServers", SERVER_NAME];

/// The members Amp's schema allows a local server.
const MEMBERS: [&str; 3] = ["command", "args", "env"];

/// What is said when both files are there and do not say the same.
const UNDECIDED: &str =
    "both files are there, and Amp's documentation does not say which of them Amp reads";

/// The adapter for Amp.
#[derive(Clone, Copy, Debug, Default)]
pub struct Amp;

impl Amp {
    /// Amp's folder: `~/.config/amp`.
    fn folder(env: &Env) -> PathBuf {
        FOLDER
            .iter()
            .fold(env.home().to_path_buf(), |path, part| path.join(part))
    }

    /// The entry in each of the two files Amp may read: `settings.json`,
    /// then `settings.jsonc`.
    fn entries(env: &Env) -> [JsonEntry<'static>; 2] {
        let folder = Self::folder(env);
        FILES.map(|file| JsonEntry {
            tool: NAME,
            file: folder.join(file),
            path: &PATH,
            dialect: Dialect::Jsonc,
        })
    }

    /// True when the entry named `handoff` in this file is one `register`
    /// wrote, by what the record says: the file is the one the record
    /// names, or the entry says exactly what was written.
    fn is_inits(
        entry: &JsonEntry<'_>,
        env: &Env,
        written: Option<&Written>,
    ) -> Result<bool, AdapterError> {
        let Some(written) = written else {
            return Ok(false);
        };
        if written.file == entry.file {
            return Ok(true);
        }
        Ok(match (entry.lookup(env)?, &written.value) {
            (Lookup::Entry(found), Some(value)) => found.same_as(value),
            // No entry, an entry in a file that cannot be read, or a record
            // without the value: nothing says that this one is `init`'s.
            _ => false,
        })
    }

    /// What one file says about the entry.
    fn verified(entry: &JsonEntry<'_>, env: &Env, launch: &Launch) -> Verification {
        let file = entry.file.display();
        match entry.lookup(env) {
            Err(error) => Verification::Unknown(error.to_string()),
            Ok(Lookup::NoFile) => Verification::NotRegistered(format!("{file} is not there")),
            Ok(Lookup::Unreadable(reason)) => {
                Verification::Unknown(format!("{file} cannot be read: {reason}"))
            }
            Ok(Lookup::NoEntry) => {
                Verification::NotRegistered(format!("{file} has no server named {SERVER_NAME}"))
            }
            Ok(Lookup::Entry(found)) if is_right(&found, launch) => {
                Verification::Registered(format!("{file} starts {}", launch.command_line()))
            }
            Ok(Lookup::Entry(found)) => Verification::Different(format!(
                "the server named {SERVER_NAME} in {file} is not the one `handoff init` writes: \
                 it starts {}",
                started_by(&found)
            )),
        }
    }
}

/// True when `entry` is a local server of Amp that starts `launch`: see the
/// module's documentation.
fn is_right(entry: &Json, launch: &Launch) -> bool {
    let allowed = matches!(entry, Json::Object(members)
        if members.iter().all(|(name, _)| MEMBERS.contains(&name.as_str())));
    allowed && starts(entry, launch)
}

impl Adapter for Amp {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        if let Some(command) = env.find_command(COMMAND) {
            return Detection::Command(command);
        }
        let folder = Self::folder(env);
        if env.is_dir(&folder) {
            Detection::Folder(folder)
        } else {
            Detection::Absent
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let value = launch.entry();
        let [json, jsonc] = Self::entries(env);
        // An entry that starts the launch command is right, and is not
        // written again.
        let right = |entry: &JsonEntry<'_>| -> Result<bool, AdapterError> {
            Ok(matches!(entry.lookup(env)?, Lookup::Entry(found) if is_right(&found, launch)))
        };
        match (env.is_file(&json.file), env.is_file(&jsonc.file)) {
            // The one that is there, and `settings.json` when neither is.
            (_, false) if right(&json)? => Ok(Change::AlreadyRight),
            (_, false) => json.register(env, &value),
            (false, true) if right(&jsonc)? => Ok(Change::AlreadyRight),
            (false, true) => jsonc.register(env, &value),
            (true, true) => {
                // Which of the two Amp reads is not known. Nothing is
                // written, and nothing is to be done only when both are
                // right already.
                for entry in [&json, &jsonc] {
                    if !right(entry)? {
                        return Ok(Change::Manual(Manual {
                            place: format!("{} or {}", json.file.display(), jsonc.file.display()),
                            reason: UNDECIDED.to_owned(),
                            entry: json.snippet(&value),
                        }));
                    }
                }
                Ok(Change::AlreadyRight)
            }
        }
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        let entries = Self::entries(env);
        // What the record says `register` wrote: which of the two files,
        // and which value. Both are read before anything is taken out.
        let recorded = env.record().get(NAME)?.is_some();
        let written = entries[0].written(env)?;
        let mut removed = false;
        let mut put_back = false;
        let mut by_hand: Option<Manual> = None;
        for entry in &entries {
            // Both names are looked at: the person may have renamed the
            // file since, or pasted the entry into the other one. With a
            // record, an entry goes only when it is one `register` wrote.
            if recorded && !Self::is_inits(entry, env, written.as_ref())? {
                continue;
            }
            match entry.unregister(env)? {
                Change::Removed => removed = true,
                // A server of the person's own that `register` replaced is
                // in its place again.
                Change::PutBack => put_back = true,
                Change::Manual(manual) => {
                    by_hand = Some(match by_hand {
                        None => manual,
                        Some(first) => Manual {
                            place: format!("{} and {}", first.place, manual.place),
                            reason: format!("{}; {}", first.reason, manual.reason),
                            entry: first.entry,
                        },
                    });
                }
                _ => {}
            }
        }
        if recorded && written.is_none() {
            // A record that names Amp and no file of it says nothing that
            // could be taken out. It goes, so that it is not asked again.
            env.record().forget(NAME)?;
        }
        Ok(match by_hand {
            Some(manual) => Change::Manual(manual),
            None if put_back => Change::PutBack,
            None if removed => Change::Removed,
            None => Change::NothingToRemove,
        })
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let [json, jsonc] = Self::entries(env);
        match (env.is_file(&json.file), env.is_file(&jsonc.file)) {
            (false, false) => Verification::NotRegistered(format!(
                "neither {} nor {} is in {}",
                FILES[0],
                FILES[1],
                Self::folder(env).display()
            )),
            (true, false) => Self::verified(&json, env, launch),
            (false, true) => Self::verified(&jsonc, env, launch),
            (true, true) => {
                let first = Self::verified(&json, env, launch);
                let second = Self::verified(&jsonc, env, launch);
                let both = format!("{}; {}", first.detail(), second.detail());
                match (&first, &second) {
                    (Verification::Registered(_), Verification::Registered(_)) => {
                        Verification::Registered(both)
                    }
                    (Verification::NotRegistered(_), Verification::NotRegistered(_)) => {
                        Verification::NotRegistered(both)
                    }
                    (Verification::Different(_), Verification::Different(_)) => {
                        Verification::Different(both)
                    }
                    (Verification::Unknown(_), Verification::Unknown(_)) => {
                        Verification::Unknown(both)
                    }
                    // The two files do not say the same.
                    _ => Verification::Unknown(format!("{both}: {UNDECIDED}")),
                }
            }
        }
    }
}
