//! Pi (section 9, Agent tool adapters: the table's eighth row), and the
//! `handoff` skill (section 9, CLI mode).
//!
//! # What Pi's documentation says
//!
//! Read on 26 November 2026: <https://docs.pi.dev/latest/mcp>,
//! <https://docs.pi.dev/latest/cli>, <https://docs.pi.dev/latest/settings>,
//! <https://docs.pi.dev/latest/configuration>,
//! <https://docs.pi.dev/latest/environment-variables> and
//! <https://docs.pi.dev/latest/skills>. The pages show no date and no
//! version.
//!
//! - **MCP is built in.** "Pi connects to Model Context Protocol servers over
//!   stdio or streamable HTTP and makes their tools and resources available
//!   to the model."
//! - **The commands.** `pi mcp add <server> [options] -- <command>
//!   [args...]`: "Add or replace a stdio server in `mcp.json`; `--env
//!   KEY=VALUE` (repeatable) and `--cwd <dir>` set its environment and
//!   working directory. Arguments after the command are passed to it".
//!   `pi mcp remove <server>`: "Remove a server from `mcp.json`; stored OAuth
//!   credentials are kept". "`add` and `remove` change
//!   `~/.pi/agent/mcp.json`".
//! - **`pi mcp list`** "Connect to every enabled server and print its
//!   state, tools, and errors": it would start the server.
//! - **The file.** "Pi reads user-level servers from `~/.pi/agent/mcp.json`".
//!   An entry is a member of `mcpServers`, named after the server: "Stdio
//!   servers use `command`, `args`, `env`, and `cwd`." "`type` is optional. A
//!   `command` selects stdio and a `url` selects streamable HTTP." Both kinds
//!   also take `timeout`, `enabled`, `exposure`, `toolExposure` and
//!   `description`, and Pi's own `/mcp` screen writes some of them:
//!   "Exposure and enabled-state changes are saved to the file that defines
//!   the server without replacing unrelated content."
//! - **Comments.** The pages do not say whether `mcp.json` or
//!   `settings.json` may hold comments. Pi 1.7.0 reads `mcp.json` with
//!   `JSON.parse` (`dist/extensions/mcp/config.js`), and `pi mcp add`
//!   refuses a file with a comment ("Expected property name or '}' in
//!   JSON"), so `mcp.json` is read as JSON here, and a file with a comment
//!   is one that cannot be parsed. `settings.json` is only read, as JSONC,
//!   so that a comment does not hide `-builtin:mcp`.
//!
//! # Why `init` edits `mcp.json`, and runs no `pi`
//!
//! Section 9: "Prefer the tool's own `mcp add` command when it leaves the
//! rest of the tool's file as it was. Edit the config file when there is no
//! command, or when the command writes the file again." Pi's does. Run on
//! 27 November 2026, Pi 1.7.0 (`pi --version`) wrote the whole file again
//! with `JSON.stringify` and the indentation it found
//! (`dist/extensions/mcp/config.js`, "the file is rewritten with its
//! indentation"): an array on one line came back one element to a line, an
//! object on one line came back opened up, and a file without a final line
//! feed got one. After `pi mcp add handoff` and `pi mcp remove handoff`
//! such a file was not what it had been. Only a file in Pi's own layout
//! came back byte for byte. And the `pi` 0.85.1 that was on the same
//! machine has no `mcp` command at all: it took `pi mcp add handoff -- ...`
//! for a prompt to send to the model. So `init` edits `mcp.json` itself,
//! as it does Cursor's file, and never runs `pi`.
//! - **The agent directory.** "User-level configuration lives in the agent
//!   directory, which defaults to `~/.pi/agent`." "Set its location with the
//!   `PI_CODING_AGENT_DIR` environment variable". It holds `mcp.json`,
//!   `settings.json` and `skills/` ("User skills and supporting files").
//! - **Turning MCP off.** "The built-in extensions are named `builtin:mcp`,
//!   `builtin:llama.cpp`, `builtin:codemode`, and `builtin:tool-search` in
//!   `extensions`. They load by default; `-builtin:mcp` disables one." "To
//!   disable built-in MCP support without a replacement, disable `mcp` under
//!   Built-in in `pi config`, or set `"extensions": ["-builtin:mcp"]` in
//!   settings."
//! - **Skills.** "A skill is a directory containing `SKILL.md`". "Place the
//!   skill in your user or project skills directory. Directories containing
//!   `SKILL.md` are discovered recursively." "At startup, Pi scans configured
//!   skill locations and adds each skill's name, description, and path to the
//!   system prompt." Of the front matter: "Names use lowercase letters,
//!   numbers, and hyphens, with no leading, trailing, or consecutive hyphens.
//!   They can contain at most 64 characters; descriptions can contain at most
//!   1024." "Malformed `SKILL.md` files and declared skills without
//!   descriptions are not loaded."
//!
//! # Why Pi gets the skill as well as the server
//!
//! Section 9 has `init` do both for Pi. The documentation shows why the
//! server alone is not enough there. A server's tools have the exposure
//! `codemode` unless the person chose another: "Callable from `codemode`
//! scripts, but neither declared to the model nor listed in the codemode
//! description." And of the instructions of section 10 the model is shown
//! "one line from the configured `description` or, once connected, from the
//! server instructions." The skill carries those instructions in full.
//!
//! # Detecting Pi
//!
//! Pi is found by its agent directory: `~/.pi/agent`, or the folder
//! `PI_CODING_AGENT_DIR` names. It is not looked for on the `PATH`, because
//! `pi` is a name other programs have: Debian packages a `pi` that prints
//! the digits of the number
//! (<https://manpages.debian.org/bullseye/pi/pi.1.en.html>). A Pi that was
//! installed and never run has no agent directory yet, and is found by the
//! next `init` after its first run.
//!
//! # What is changed
//!
//! Two things, [`Change::Added`] when either was missing,
//! [`Change::Replaced`] when either was there and wrong and `init` had
//! written it, and [`Change::ReplacedAfterBackup`] when either was there
//! and wrong and `init` had not written it:
//!
//! 1. **The server**, while Pi's MCP support is on: the member
//!    `mcpServers.handoff` of `mcp.json` in the agent directory, `{"command":
//!    <path>, "args": ["mcp"]}`, with `"env": {"HANDOFF_HOME": <folder>}`
//!    when the handoff folder is not the default one. It is written through
//!    [`JsonEntry`]: backed up to `mcp.json.handoff-backup` before `init`
//!    first changes the file, every other byte kept, written atomically,
//!    and recorded under the entry's path (`mcpServers.handoff#file` and
//!    the other texts of [`json_file`]).
//! 2. **The skill**: the file `skills/handoff/SKILL.md` in the agent
//!    directory, with the text of [`SKILL`]. It is written through
//!    [`Env::write_over`]: a file that was there is backed up to
//!    `SKILL.md.handoff-backup` before `init` first changes it, and a file
//!    that is saved in the moment it is written is read again and the
//!    write starts over, [`ATTEMPTS`] times at most.
//!
//! Section 9: "An entry or a skill named `handoff` that `init` did not
//! write is replaced. `init` says so and names the backup that holds it."
//! By the record, `init` wrote a part when the record names it for this
//! agent directory. For a skill of the person's own, the backup is
//! `SKILL.md.handoff-backup`, and for a server of the person's own it is
//! `mcp.json.handoff-backup`. Where an older backup is in the way, which is
//! never replaced, nothing would hold the person's part: nothing is done
//! then, and the person gets the entry or the skill's text
//! ([`Change::Manual`]). The skill is looked at before the server is
//! changed.
//!
//! The server comes first. When it cannot be written, nothing else is
//! done, and the skill is not installed. When the skill cannot be written
//! after the server was added, the record names the server alone.
//!
//! An entry is right when it starts the same command with the same arguments
//! and the same variables, as a stdio server, in no folder of its own
//! (`cwd`). What else it holds is Pi's and the person's: `exposure`,
//! `toolExposure`, `description`, `timeout`, `enabled`. Such an entry is left
//! as it is, so that a second `init` does not undo what the person set in
//! `/mcp`. An entry the person turned off there
//! (`"enabled": false`) stays off, and `verify` says so.
//!
//! # When Pi's MCP support is off
//!
//! It is off when the `extensions` list of `settings.json` in the agent
//! directory holds `-builtin:mcp`. Then `register` installs the skill and
//! nothing else: it does not read `mcp.json`. `verify` looks at the skill
//! alone, and says that MCP is off. `unregister` still removes an entry
//! that was added before.
//!
//! A settings file that is missing, or that cannot be read as JSON, counts
//! as not having turned it off: on is Pi's default. More ways to turn it off
//! cannot be seen from here, and are not looked for: `--no-mcp` and
//! `--no-extensions` for one run, a project's own settings ("A
//! `+builtin:<name>` or `-builtin:<name>` entry in project settings
//! overrides the user setting"), and an extension that replaces the built-in
//! support.
//!
//! # Taking it out again
//!
//! Section 9: "`handoff init --remove` deletes every entry it added." The
//! record keeps the two parts apart, so `unregister` takes out the parts
//! the record says `register` put in, and those alone:
//!
//! - **The server.** It is taken out of `mcp.json` when the record says
//!   that `register` wrote it to this file: exactly the bytes that were put
//!   in when they are still there, and the member otherwise, and the file
//!   goes when `init` created it and it holds nothing else afterwards. A
//!   server the person wrote by hand, which `register` found right and left
//!   alone, is not in the record, and the file is not even read for it.
//! - **The skill.** The skill's file is deleted when the record says that
//!   `register` wrote that file and it still holds the text that was
//!   written, which may be the text of another version of handoff. A skill
//!   that was there and right when `register` looked is not in the record,
//!   and stays. One `register` wrote that the person has changed since is
//!   the person's: it stays, the record forgets it, and the answer says so
//!   ([`Change::Manual`]). A later `register` treats it as a skill of the
//!   person's own: it is replaced only where a backup can hold it.
//!
//! The skill's file is deleted only while it is what was read, as every
//! change of a tool's file is. The folders `skills/handoff` and `skills`
//! go with it when `init` made them and nothing else is in them (section 9:
//! "A file or a container that `init` created and that holds nothing else
//! afterwards goes with them"). A skill that did not exist before `init`
//! has no backup.
//!
//! Section 9: "The record keeps what was replaced, and `init --remove` puts
//! it back in the place of what `init` wrote: the same bytes in a file
//! `init` edits." So a skill or a server of the person's own that
//! `register` replaced is in the record, and `unregister` puts it back
//! ([`Change::PutBack`]): the skill's file gets the bytes it held, in the
//! place of the text `register` wrote, and the server's value goes back
//! where the value of `init`'s entry stands ([`JsonEntry::unregister`]).
//! The backup then goes, because the file is again what it holds. A part
//! the person has changed since `register` wrote it is theirs, and nothing
//! is put back over it.
//!
//! Where the record does not name Pi at all, there is nothing to tell the
//! parts apart by. `unregister` then takes out what bears the name: the
//! server named `handoff`, whoever wrote it, and a skill whose text is the
//! text of [`SKILL`]. A skill of that name with another text is left alone.
//! `init --remove` never asks for that: it calls an adapter only when the
//! record names its tool.
//!
//! What is left behind: a backup that holds a server or a skill of the
//! person's own that was replaced, until the file is again what it holds
//! ([`Env::done_with`]), which it is once the person's own is put back
//! into a file nobody changed in between.
//!
//! The record keeps, for this adapter, the texts of [`JsonEntry`] for the
//! server when `register` wrote it, and `skill`, the path of the skill file
//! it wrote, with `skill#text`, the text it wrote there, and
//! `skill#replaced`, the bytes of a skill of the person's own that it
//! replaced there, in hex: a file of the person's need not be text. Since
//! the record names the file each part was written to, `unregister` takes
//! each part from its recorded file even when `PI_CODING_AGENT_DIR` now
//! names another directory or is not an absolute path.
//!
//! # What is not handled
//!
//! - A `PI_CODING_AGENT_DIR` that is not an absolute path. The documentation
//!   does not say how Pi reads one, so nothing is changed and the person
//!   gets the entry to paste ([`Change::Manual`]).
//! - A Pi that is started with `--agent-dir <dir>`. That option "takes
//!   precedence over `PI_CODING_AGENT_DIR`" for one run, and nothing here
//!   can see it: the server and the skill go to the agent directory found
//!   as above.
//! - A handoff folder whose path holds `${`. Pi reads that in the value of a
//!   variable as a reference to another one ("`env` and `headers` values can
//!   use environment variables such as `${GITHUB_TOKEN}`"), so the server
//!   would be given another folder than the entry seems to say.

#![warn(missing_docs)]

use std::path::{Path, PathBuf};

use handoff_core::encoding::{hex_decode, hex_encode};

use super::env::{ATTEMPTS, KEEPS_CHANGING};
use super::json_file::{self, Dialect, JsonEntry, Lookup};
use super::{
    Adapter, AdapterError, Change, Detection, Env, Json, Launch, Manual, Note, SERVER_NAME,
    Verification, started_by,
};

/// The text of the `handoff` skill (section 9, CLI mode): the instructions
/// of section 10 with the commands in the place of the tools, and how to use
/// `handoff inbox`, `handoff send` and `handoff show <id>`. It is one file
/// of the repository, `skill/handoff/SKILL.md`, carried in the binary.
pub const SKILL: &str = include_str!("../../../../skill/handoff/SKILL.md");

/// The name of the skill (section 9), which is also the name of its folder.
pub const SKILL_NAME: &str = "handoff";

/// The tool's name in section 9's table.
const NAME: &str = "Pi";

/// The variable that names another agent directory than the default one.
const AGENT_DIR_VARIABLE: &str = "PI_CODING_AGENT_DIR";

/// The default agent directory, inside the home directory.
const AGENT_DIR: [&str; 2] = [".pi", "agent"];

/// The file in the agent directory that lists the MCP servers of every
/// project.
const SERVERS_FILE: &str = "mcp.json";

/// Where the entry is in that file.
const PATH: [&str; 2] = ["mcpServers", SERVER_NAME];

/// The grammar `mcp.json` is read with: Pi reads it with `JSON.parse`.
const SERVERS_DIALECT: Dialect = Dialect::Json;

/// Pi's settings, in the agent directory.
const SETTINGS_FILE: &str = "settings.json";

/// The member of the settings that lists extensions.
const EXTENSIONS: [&str; 1] = ["extensions"];

/// The entry of that list that turns Pi's built-in MCP support off.
const MCP_OFF: &str = "-builtin:mcp";

/// The folder of the agent directory that holds the person's skills.
const SKILLS_FOLDER: &str = "skills";

/// The file of a skill in the skill's folder.
const SKILL_FILE: &str = "SKILL.md";

/// The name, in this adapter's note in the record, of the path of the skill
/// file that `register` wrote.
const SKILL_NOTE: &str = "skill";

/// The name, in the note, of the text of the skill that `register` wrote.
const SKILL_TEXT_NOTE: &str = "skill#text";

/// The name, in the note, of the bytes of a skill of the person's own that
/// `register` replaced, in hex (section 9: "The record keeps what was
/// replaced").
const SKILL_REPLACED_NOTE: &str = "skill#replaced";

/// The skill of the person's own that the record's note says `register`
/// replaced in `file`. `None` when it replaced none there, or the note does
/// not hold it in a form that can be read.
fn skill_replaced(note: Option<&Note>, file: &Path) -> Option<Vec<u8>> {
    let note = note.filter(|note| note.get(SKILL_NOTE) == Some(&*file.to_string_lossy()))?;
    hex_decode(
        "the skill that was replaced",
        note.get(SKILL_REPLACED_NOTE)?,
    )
    .ok()
}

/// True when the record's note says that `register` wrote the skill's file
/// `file` and it still holds the text that was written then: one the
/// person has changed since is theirs (section 9: "a part a person had in
/// place stays"). `read` is what the file holds now.
fn skill_is_inits(note: Option<&Note>, file: &Path, read: Option<&[u8]>) -> bool {
    note.is_some_and(|note| {
        note.get(SKILL_NOTE) == Some(&*file.to_string_lossy())
            && note
                .get(SKILL_TEXT_NOTE)
                .is_some_and(|text| read == Some(text.as_bytes()))
    })
}

/// True when the record's note names the skill's file `file`, whatever it
/// holds now.
fn skill_is_noted(note: Option<&Note>, file: &Path) -> bool {
    note.is_some_and(|note| note.get(SKILL_NOTE) == Some(&*file.to_string_lossy()))
}

/// Why a skill `init` installed and the person changed since is left: no
/// backup holds what the person put there.
fn skill_changed(file: &Path) -> String {
    format!(
        "the handoff skill at {} was changed since `handoff init` installed it, and no backup \
         can hold what it holds now, so it is left as it is",
        file.display()
    )
}

/// What is said when the agent directory cannot be told.
pub(crate) const NO_AGENT_DIR: &str = "PI_CODING_AGENT_DIR is not an absolute path, so the folder Pi keeps \
its files in cannot be told from here";

/// The adapter for Pi.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pi;

/// What became of the skill's file in [`Pi::install_skill`].
enum Installed {
    /// The skill was written. `own_backup` is the backup that holds a skill
    /// of the person's own that it replaced, and `other` says whether
    /// another text was there.
    Written {
        own_backup: Option<PathBuf>,
        other: bool,
    },
    /// The skill was there, as this binary carries it.
    Right,
    /// It is left to the person.
    ByHand(Manual),
}

/// Why something of the person's own under the name `handoff` in `file`
/// is not replaced: nothing would hold it.
fn not_kept(file: &Path) -> String {
    format!(
        "something named {SERVER_NAME} is in {} that `handoff init` did not write, and no backup \
         can hold it: {} is from an earlier change, and a backup is never replaced. Move that \
         backup away and run `handoff init` again, or do this yourself",
        file.display(),
        super::env::backup_of(file).display()
    )
}

/// One of the two things `register` puts in place, as it is found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// It is not there.
    Missing,
    /// It is there, and it is the one `register` puts there.
    Right,
    /// Something else is there under its name.
    Other,
}

impl Pi {
    /// Pi's agent directory: the folder `PI_CODING_AGENT_DIR` names, or
    /// `~/.pi/agent`. `None` when the variable is set to something that is
    /// not an absolute path.
    pub(crate) fn agent_dir(env: &Env) -> Option<PathBuf> {
        match env.var(AGENT_DIR_VARIABLE) {
            Some(named) => Some(PathBuf::from(named)).filter(|folder| folder.is_absolute()),
            None => Some(
                AGENT_DIR
                    .iter()
                    .fold(env.home().to_path_buf(), |folder, name| folder.join(name)),
            ),
        }
    }

    /// The entry `mcpServers.handoff` of `mcp.json` in `file`.
    fn entry_of(file: PathBuf) -> JsonEntry<'static> {
        JsonEntry {
            tool: NAME,
            file,
            path: &PATH,
            dialect: SERVERS_DIALECT,
        }
    }

    /// The entry `mcpServers.handoff` of `mcp.json` in the agent directory.
    fn entry(agent_dir: &Path) -> JsonEntry<'static> {
        Self::entry_of(agent_dir.join(SERVERS_FILE))
    }

    /// The file of the skill in the agent directory.
    fn skill_file(agent_dir: &Path) -> PathBuf {
        agent_dir
            .join(SKILLS_FOLDER)
            .join(SKILL_NAME)
            .join(SKILL_FILE)
    }

    /// The skill's file as it is found.
    fn skill(env: &Env, file: &Path) -> Result<Part, AdapterError> {
        Ok(Self::part_of(env.read(file)?.as_deref()))
    }

    /// What a skill's file that holds `read` is: `None` for no file.
    fn part_of(read: Option<&[u8]>) -> Part {
        match read {
            None => Part::Missing,
            Some(text) if text == SKILL.as_bytes() => Part::Right,
            Some(_) => Part::Other,
        }
    }

    /// What a person does when the skill cannot be installed: put its text
    /// in the file.
    fn skill_by_hand(file: &Path, reason: String) -> Manual {
        Manual {
            place: file.display().to_string(),
            reason,
            entry: SKILL.to_owned(),
        }
    }

    /// Writes the skill's file, after the record was given `note`: through
    /// [`Env::write_over`], so that a file saved in the moment is read
    /// again and the write starts over from it, [`ATTEMPTS`] times at most.
    /// `before` is the record of Pi to go back to when nothing is written.
    ///
    /// The note that is recorded also says what is replaced. A skill of the
    /// person's own is kept in it, to be put back. A skill `init` wrote
    /// itself is not: the note goes on keeping what the first of `init`'s
    /// took the place of, so that a second `init` does not lose it. Where
    /// no skill is there, nothing is replaced, and the note keeps none.
    fn install_skill(
        env: &Env,
        file: &Path,
        note: &Note,
        before: Option<&Note>,
    ) -> Result<Installed, AdapterError> {
        for _ in 0..ATTEMPTS {
            let read = env.read(file)?;
            let part = Self::part_of(read.as_deref());
            // Whether `init` wrote the skill that is there, by the record as
            // it was before this registration.
            let inits = skill_is_inits(before, file, read.as_deref());
            let mut own_backup = None;
            let mut note = note.clone();
            match part {
                Part::Right => return Ok(Installed::Right),
                Part::Other if !inits => {
                    let own = read.as_deref().unwrap_or_default();
                    note.set(SKILL_REPLACED_NOTE, hex_encode(own));
                    match env.keeps(file, own)? {
                        Some(backup) => own_backup = Some(backup),
                        None => {
                            env.record().restore(NAME, before)?;
                            let reason = if skill_is_noted(before, file) {
                                skill_changed(file)
                            } else {
                                not_kept(file)
                            };
                            return Ok(Installed::ByHand(Self::skill_by_hand(file, reason)));
                        }
                    }
                }
                Part::Other => {}
                Part::Missing => {
                    note.remove(SKILL_REPLACED_NOTE);
                }
            }
            env.record().put(NAME, &note)?;
            match env.write_over(file, read.as_deref(), SKILL.as_bytes()) {
                Ok(true) => {
                    return Ok(Installed::Written {
                        own_backup,
                        other: part == Part::Other,
                    });
                }
                Ok(false) => {
                    // The file is no longer what was read: once more, from
                    // what it holds now.
                    env.record().restore(NAME, before)?;
                }
                Err(error) => {
                    if !json_file::holds(env, file, SKILL.as_bytes()) {
                        let _ = env.record().restore(NAME, before);
                    }
                    return Err(error);
                }
            }
        }
        Ok(Installed::ByHand(Self::skill_by_hand(
            file,
            KEEPS_CHANGING.to_owned(),
        )))
    }

    /// Deletes the skill's file, when it is still what was read, and the
    /// folders `init` made for it with it. A file that is changed every time
    /// it is read is left: [`Change::Manual`].
    fn remove_skill(env: &Env, file: &Path) -> Result<Option<Change>, AdapterError> {
        for _ in 0..ATTEMPTS {
            let Some(read) = env.read(file)? else {
                break;
            };
            if env.remove_over(file, &read)? {
                break;
            }
            if env.read(file)?.is_none() {
                break;
            }
        }
        if env.read(file)?.is_some() {
            return Ok(Some(Change::Manual(Manual {
                place: file.display().to_string(),
                reason: KEEPS_CHANGING.to_owned(),
                entry: format!("the file {}", file.display()),
            })));
        }
        env.done_with(file)?;
        Ok(None)
    }

    /// Puts a skill of the person's own back in the skill's file: `original`
    /// are the bytes it held before `register` replaced it, and `read` is
    /// what the file holds now, the text `register` wrote. A file that is
    /// no longer that is the person's again, and is left:
    /// [`Change::Manual`]. Afterwards the backup goes when the file is
    /// again what it holds.
    fn put_skill_back(
        env: &Env,
        file: &Path,
        read: &[u8],
        original: &[u8],
    ) -> Result<Option<Change>, AdapterError> {
        for _ in 0..ATTEMPTS {
            if env.write_over(file, Some(read), original)? {
                env.done_with(file)?;
                return Ok(None);
            }
            if env.read(file)?.as_deref() != Some(read) {
                break;
            }
        }
        Ok(Some(Change::Manual(Manual {
            place: file.display().to_string(),
            reason: KEEPS_CHANGING.to_owned(),
            entry: format!("the file {}", file.display()),
        })))
    }

    /// True when the settings in the agent directory turn Pi's built-in MCP
    /// support off: their `extensions` list holds `-builtin:mcp`. Settings
    /// that are missing or cannot be read as JSON do not turn it off.
    fn mcp_is_off(env: &Env, agent_dir: &Path) -> Result<bool, AdapterError> {
        let Some(bytes) = env.read(&agent_dir.join(SETTINGS_FILE))? else {
            return Ok(false);
        };
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(false);
        };
        let Ok(Some(extensions)) = json_file::get(&text, &EXTENSIONS, Dialect::Jsonc) else {
            return Ok(false);
        };
        Ok(extensions.as_array().is_some_and(|extensions| {
            extensions
                .iter()
                .any(|extension| extension.as_str() == Some(MCP_OFF))
        }))
    }

    /// What `verify` finds in an agent directory.
    fn verified(
        env: &Env,
        launch: &Launch,
        agent_dir: &Path,
    ) -> Result<Verification, AdapterError> {
        let skill_file = Self::skill_file(agent_dir);
        let skill = Self::skill(env, &skill_file)?;
        let skill_file = skill_file.display();
        let other_skill = format!("{skill_file} is not the one `handoff init` installs");

        if Self::mcp_is_off(env, agent_dir)? {
            let off = format!(
                "Pi's MCP support is turned off in {}",
                agent_dir.join(SETTINGS_FILE).display()
            );
            return Ok(match skill {
                Part::Missing => Verification::NotRegistered(format!(
                    "{off}, and the handoff skill is not at {skill_file}"
                )),
                Part::Other => Verification::Different(format!("{off}, and {other_skill}")),
                Part::Right => Verification::Registered(format!(
                    "{off}, and the handoff skill is at {skill_file}"
                )),
            });
        }

        let entry = Self::entry(agent_dir);
        let file = entry.file.display();
        let found = match entry.lookup(env)? {
            Lookup::NoFile => {
                return Ok(Verification::NotRegistered(format!("{file} is not there")));
            }
            Lookup::Unreadable(reason) => {
                return Ok(Verification::Unknown(format!(
                    "{file} cannot be read: {reason}"
                )));
            }
            Lookup::NoEntry => {
                return Ok(Verification::NotRegistered(format!(
                    "{file} has no server named {SERVER_NAME}"
                )));
            }
            Lookup::Entry(found) => found,
        };
        if let Some(difference) = difference(&found, launch) {
            return Ok(Verification::Different(format!(
                "the server named {SERVER_NAME} in {file} is not the one `handoff init` adds: \
                 {difference}"
            )));
        }
        let starts = format!("{file} starts {}", launch.command_line());
        Ok(match skill {
            Part::Missing => Verification::NotRegistered(format!(
                "{starts}, but the handoff skill is not at {skill_file}"
            )),
            Part::Other => Verification::Different(other_skill),
            Part::Right => {
                let off = if found.get("enabled") == Some(&Json::Bool(false)) {
                    ", where the server is turned off (`enabled`)"
                } else {
                    ""
                };
                Verification::Registered(format!(
                    "{starts}{off}, and the handoff skill is at {skill_file}"
                ))
            }
        })
    }
}

/// Why an entry does not start `launch` as `register` has Pi write it, in
/// one line. `None` when it does.
///
/// What counts is what is started: the command, its arguments, its
/// variables, that it is a stdio server, and that it has no folder of its
/// own. The members with which Pi and the person say how the server is
/// used do not count. See the module's documentation.
fn difference(found: &Json, launch: &Launch) -> Option<String> {
    let starts = || Some(format!("it starts {}", started_by(found)));
    let Some(command) = found.get("command").and_then(Json::as_str) else {
        return starts();
    };
    // "`type` is optional. A `command` selects stdio and a `url` selects
    // streamable HTTP."
    let stdio = match found.get("type") {
        None => true,
        Some(kind) => kind.as_str() == Some("stdio"),
    };
    if !stdio || found.get("url").is_some() {
        return Some("it is not a stdio server (`type` or `url`)".to_owned());
    }
    let arguments: Option<Vec<&str>> = match found.get("args") {
        None => Some(Vec::new()),
        Some(arguments) => arguments
            .as_array()
            .and_then(|arguments| arguments.iter().map(Json::as_str).collect()),
    };
    if command != launch.command || arguments.is_none_or(|arguments| arguments != launch.args) {
        return starts();
    }
    if found.get("cwd").is_some() {
        return Some("it starts the server in a folder of its own (`cwd`)".to_owned());
    }
    // No variables and an empty list of them say the same.
    let variables = |entry: &Json| {
        entry
            .get("env")
            .cloned()
            .unwrap_or_else(|| Json::Object(Vec::new()))
    };
    if !variables(found).same_as(&variables(&launch.entry())) {
        return Some(
            "it gives the server other environment variables than `handoff init` does".to_owned(),
        );
    }
    None
}

impl Adapter for Pi {
    fn name(&self) -> &'static str {
        NAME
    }

    fn detect(&self, env: &Env) -> Detection {
        match Self::agent_dir(env) {
            Some(folder) if env.is_dir(&folder) => Detection::Folder(folder),
            _ => Detection::Absent,
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let Some(agent_dir) = Self::agent_dir(env) else {
            return Ok(Change::Manual(Manual {
                place: "Pi's agent directory".to_owned(),
                reason: NO_AGENT_DIR.to_owned(),
                entry: json_file::document(&PATH, &launch.entry()),
            }));
        };
        let entry = Self::entry(&agent_dir);
        let server = if Self::mcp_is_off(env, &agent_dir)? {
            // There is no server to add. See the module's documentation.
            Part::Right
        } else {
            match entry.lookup(env)? {
                Lookup::NoFile | Lookup::NoEntry => Part::Missing,
                Lookup::Entry(found) if difference(&found, launch).is_none() => Part::Right,
                Lookup::Entry(_) => Part::Other,
                Lookup::Unreadable(reason) => {
                    return Ok(Change::Manual(Manual {
                        place: entry.file.display().to_string(),
                        reason,
                        entry: entry.snippet(&launch.entry()),
                    }));
                }
            }
        };
        let skill_file = Self::skill_file(&agent_dir);
        let skill_read = env.read(&skill_file)?;
        let skill = Self::part_of(skill_read.as_deref());
        if server == Part::Right && skill == Part::Right {
            return Ok(Change::AlreadyRight);
        }
        // Section 9: "An entry or a skill named `handoff` that `init` did
        // not write is replaced. `init` says so and names the backup that
        // holds it." Where no backup can hold the person's skill, nothing
        // is done, also to the server: see the module's documentation.
        let recorded = env.record().get(NAME)?;
        let own_skill = skill == Part::Other
            && !skill_is_inits(recorded.as_ref(), &skill_file, skill_read.as_deref());
        if own_skill
            && env
                .keeps(&skill_file, skill_read.as_deref().unwrap_or_default())?
                .is_none()
        {
            let reason = if skill_is_noted(recorded.as_ref(), &skill_file) {
                skill_changed(&skill_file)
            } else {
                not_kept(&skill_file)
            };
            return Ok(Change::Manual(Self::skill_by_hand(&skill_file, reason)));
        }

        // Each part that is put in is noted by itself, so that `unregister`
        // takes out exactly those (section 9: "deletes every entry it
        // added"). A part that was right is not noted: it is not `init`'s.
        let mut backups = Vec::new();
        let mut replaced = false;
        if server != Part::Right {
            match entry.register(env, &launch.entry())? {
                Change::Replaced => replaced = true,
                Change::ReplacedAfterBackup(backup) => backups.extend(backup),
                Change::Manual(manual) => return Ok(Change::Manual(manual)),
                Change::Added
                | Change::AlreadyRight
                | Change::Removed
                | Change::PutBack
                | Change::NothingToRemove => {}
            }
        }
        if skill != Part::Right {
            // The record as the server's registration left it.
            let recorded = env.record().get(NAME)?;
            let mut note = recorded.clone().unwrap_or_default();
            note.set(SKILL_NOTE, skill_file.to_string_lossy());
            note.set(SKILL_TEXT_NOTE, SKILL);
            match Self::install_skill(env, &skill_file, &note, recorded.as_ref())? {
                Installed::Written { own_backup, other } => {
                    replaced |= other;
                    backups.extend(own_backup);
                }
                Installed::Right => {}
                Installed::ByHand(manual) => return Ok(Change::Manual(manual)),
            }
        }
        Ok(if !backups.is_empty() {
            Change::ReplacedAfterBackup(backups)
        } else if replaced {
            Change::Replaced
        } else {
            Change::Added
        })
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        // What the record says `register` put in, part by part (section 9:
        // "`init --remove` takes each part from the file the record names,
        // also when a folder variable names another folder now"). Without a
        // record for Pi there is nothing to tell the parts apart by, and
        // what bears the name goes: see the module's documentation.
        let note = env.record().get(NAME)?;
        let (entry, skill_file) = match &note {
            Some(note) => {
                let entry = Self::entry(Path::new(""))
                    .written(env)?
                    .map(|written| Self::entry_of(written.file));
                let skill_file = note.get(SKILL_NOTE).map(PathBuf::from);
                (entry, skill_file)
            }
            None => {
                let Some(agent_dir) = Self::agent_dir(env) else {
                    return Ok(Change::Manual(Manual {
                        place: "Pi's agent directory".to_owned(),
                        reason: NO_AGENT_DIR.to_owned(),
                        entry: format!(
                            "the member {} of {SERVERS_FILE}, and the folder \
                             {SKILLS_FOLDER}/{SKILL_NAME}",
                            PATH.join(" > ")
                        ),
                    }));
                };
                (
                    Some(Self::entry(&agent_dir)),
                    Some(Self::skill_file(&agent_dir)),
                )
            }
        };
        let noted_skill = skill_file
            .as_deref()
            .is_some_and(|file| skill_is_noted(note.as_ref(), file));
        let skill_read = match &skill_file {
            Some(file) => env.read(file)?,
            None => None,
        };
        // A skill `register` wrote that the person has changed since is
        // theirs: it stays.
        let mut skill_left = None;
        let skill = match (&skill_file, Self::part_of(skill_read.as_deref())) {
            (None, _) | (_, Part::Missing) => false,
            // The text this binary carries. With a record, the file is this
            // adapter's only when the record says that `register` wrote it:
            // one that was there and right was left alone, and stays.
            (_, Part::Right) => note.is_none() || noted_skill,
            // Another text than this binary carries. The file is this
            // adapter's when the record says that `register` wrote it, and
            // it still holds the text that was written then.
            (Some(file), Part::Other)
                if skill_is_inits(note.as_ref(), file, skill_read.as_deref()) =>
            {
                true
            }
            (Some(file), Part::Other) => {
                if noted_skill {
                    skill_left = Some(Manual {
                        place: file.display().to_string(),
                        reason: format!(
                            "{}: delete it yourself if it is not yours",
                            skill_changed(file)
                        ),
                        entry: format!("the file {}", file.display()),
                    });
                }
                false
            }
        };
        // A server the record does not say `register` wrote is the
        // person's, and the file is not read for it.
        let mut removed = false;
        let mut put_back = false;
        let mut server_left = None;
        if let Some(entry) = entry {
            let written_here = |env: &Env| -> Result<bool, AdapterError> {
                Ok(entry
                    .written(env)?
                    .is_some_and(|written| written.file == entry.file))
            };
            let noted = written_here(env)?;
            match entry.unregister(env)? {
                Change::Removed => removed = true,
                // A server of the person's own that `register` replaced is
                // in its place again.
                Change::PutBack => put_back = true,
                // A server the person changed since `register` wrote it is
                // left, and the record no longer names it. The skill is a
                // part of its own, and still goes.
                Change::Manual(manual) if noted && !written_here(env)? => {
                    server_left = Some(manual);
                }
                Change::Manual(mut manual) => {
                    if skill && let Some(file) = &skill_file {
                        manual
                            .entry
                            .push_str(&format!(", and the file {}", file.display()));
                    }
                    return Ok(Change::Manual(manual));
                }
                Change::Added
                | Change::AlreadyRight
                | Change::Replaced
                | Change::ReplacedAfterBackup(_)
                | Change::NothingToRemove => {}
            }
        }
        if let Some(skill_file) = &skill_file {
            if skill {
                // Section 9: a skill of the person's own that `register`
                // replaced is put back in the place of the one `init` wrote.
                let left = match (skill_replaced(note.as_ref(), skill_file), &skill_read) {
                    (Some(original), Some(read)) => {
                        put_back = true;
                        Self::put_skill_back(env, skill_file, read, &original)?
                    }
                    _ => Self::remove_skill(env, skill_file)?,
                };
                if let Some(left) = left {
                    return Ok(left);
                }
            } else if skill_left.is_some() || noted_skill {
                // The person's skill is not `init`'s to take out, or it is
                // already gone, so its file is not `init`'s to keep a record of.
                env.done_with(skill_file)?;
            }
        }
        // The skill is out of the record now.
        if let Some(mut note) = env.record().get(NAME)? {
            if let Some(skill_file) = &skill_file
                && note.get(SKILL_NOTE) == Some(&*skill_file.to_string_lossy())
            {
                note.remove(SKILL_NOTE);
                note.remove(SKILL_TEXT_NOTE);
                note.remove(SKILL_REPLACED_NOTE);
            }
            if note.is_empty() {
                env.record().forget(NAME)?;
            } else {
                env.record().put(NAME, &note)?;
            }
        }
        Ok(if let Some(left) = server_left.or(skill_left) {
            Change::Manual(left)
        } else if put_back {
            Change::PutBack
        } else if removed || skill {
            Change::Removed
        } else {
            Change::NothingToRemove
        })
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let Some(agent_dir) = Self::agent_dir(env) else {
            return Verification::Unknown(NO_AGENT_DIR.to_owned());
        };
        Self::verified(env, launch, &agent_dir)
            .unwrap_or_else(|error| Verification::Unknown(error.to_string()))
    }
}
