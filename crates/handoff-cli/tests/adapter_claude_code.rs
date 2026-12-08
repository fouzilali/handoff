//! The Claude Code adapter on sample configuration files and a stand-in for
//! the `claude` command (section 9, Agent tool adapters; section 12, stage 5
//! and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.claude.json` in it, and a closure in the place of
//! `claude`. No real Claude Code is run and no real configuration is read.
//!
//! # The stand-in
//!
//! [`claude`] does to the sandbox's `.claude.json` what the documentation of
//! 26 November 2026 says the real command does
//! (<https://code.claude.com/docs/en/mcp>,
//! <https://code.claude.com/docs/en/mcp-quickstart>).
//!
//! Documented, and kept by the stand-in:
//!
//! - `claude mcp add [options] <name> -- <command> [args...]`, with the
//!   options `--scope`, `--transport` and `--env`.
//! - The scope is `local` unless `--scope` says otherwise. A `user` server
//!   goes under the top-level `mcpServers` key of `~/.claude.json`, a
//!   `local` one under `projects.<path>.mcpServers` of the same file.
//! - `--env` takes every word after it that is not an option as a
//!   `KEY=value` pair, and rejects one that is not: the name of the server
//!   must not follow it directly.
//! - `add` refuses a name that is there at the same scope, with the words
//!   `MCP server <name> already exists in <scope> config`.
//! - `claude mcp remove <name> [--scope <scope>]`, which "reports `exists in
//!   multiple scopes`" for a name that is there more than once when no scope
//!   is given.
//! - The entry: `"type": "stdio"`, `"command"`, `"args"`, and `"env"`.
//! - What `add` and `remove` print when they succeed.
//! - `claude mcp add-json <name> <json> [--scope <scope>]`, which is given
//!   "the object inside `mcpServers`, not the wrapper", and reads an entry
//!   without `type` as a stdio server (read on 30 November 2026).
//! - `claude mcp get` and `claude mcp list` connect to the server. The
//!   stand-in answers them, and every test that looks checks that they were
//!   never run.
//! - With `CLAUDE_CONFIG_DIR` set, `.claude.json` is inside that folder.
//! - What `claude` prints when a change did not reach the file, and when it
//!   could not confirm one ([`NOT_SAVED`], [`NOT_REMOVED`], [`MAYBE_SAVED`]:
//!   <https://code.claude.com/docs/en/errors>). After the last, "The change
//!   may or may not be on disk" ([`Tool::add_saves_and_fails`]).
//!
//! Not documented, and kept by the stand-in as Claude Code 2.1.332 did it
//! on 30 November 2026, run with `CLAUDE_CONFIG_DIR` set to a scratch
//! folder ([`add_json`]):
//!
//! - `add-json` refuses a name that is there at the scope, with the words
//!   of `add`, and status 1.
//! - It saves the members it knows and leaves out the others: `cwd`,
//!   `disabled` and a member of the person's own were left out, and
//!   `timeout` and `alwaysLoad` were kept.
//! - It adds `"args": []` to a stdio entry without `args`, and writes no
//!   `type` where none was given.
//! - It refuses an entry with a `url` and no `type`, and a value that is
//!   not an object, each with status 1 and nothing saved.
//! - `add` writes `"env": {}` for a server without variables
//!   ([`Tool::empty_env`] is the stand-in doing that).
//!
//! The real command also puts the member it adds last in `mcpServers`. The
//! stand-in writes its file with the members in the order of their names,
//! so a member that is put back stands where it stood.
//!
//! Assumed, because the documentation does not say:
//!
//! - Which members `add-json` keeps beyond those that were tried: the
//!   stand-in keeps `type`, `command`, `args`, `env`, `timeout`,
//!   `alwaysLoad`, `url` and `headers`.
//! - The words of every other refusal, and the exit status 1 of them all.
//! - Whether `add` writes `"env": {}` for a server without variables. The
//!   stand-in does either ([`Tool::empty_env`]), and the adapter must read
//!   both as right.
//! - How the file is laid out, and that the last server leaves an empty
//!   `mcpServers` behind. The stand-in writes the file from what it parsed,
//!   as a tool that owns its file does, so the samples here are written the
//!   same way ([`written`]) and come back byte for byte.
//! - That a file that is blank counts as one with nothing in it.

#[path = "support/adapters.rs"]
mod support;

use std::path::{Path, PathBuf};

use handoff_cli::adapters::claude_code::ClaudeCode;
use handoff_cli::adapters::{
    Adapter, AdapterError, Change, Detection, Launch, Output, Verification,
};
use handoff_cli::paths::Home;
use serde_json::{Value, json};
use support::{
    Run, Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own,
    fail, ok,
};

/// Claude Code's file, inside the home directory.
const FILE: &str = ".claude.json";

/// Its backup, written before `claude` replaces a server of the person's
/// own.
const BACKUP: &str = ".claude.json.handoff-backup";

/// The project the stand-in is run in, for the servers of the `local`
/// scope.
const PROJECT: &str = "/work/project";

/// What `claude mcp add` prints when the change did not get into the file,
/// as the documentation gives it, cut short.
const NOT_SAVED: &str = "MCP server \"handoff\" was not saved to /home/user/.claude.json. If other \
                         Claude Code processes use that file, they may have kept it locked: add \
                         the server again\n";

/// The same after a remove.
const NOT_REMOVED: &str = "MCP server \"handoff\" was not removed from /home/user/.claude.json. If \
                           other Claude Code processes use that file, they may have kept it \
                           locked: remove the server again\n";

/// What `claude mcp add` prints when it could not read the file back.
const MAYBE_SAVED: &str = "MCP server \"handoff\" may not have been saved: \
                           /home/user/.claude.json could not be read to confirm the change \
                           (EACCES: permission denied, open '/home/user/.claude.json'). Run \
                           `claude mcp get handoff` to check, then add the server again if it is \
                           missing.\n";

/// How the stand-in behaves where the documentation leaves it open, and how
/// it fails when a test asks it to.
#[derive(Clone, Default)]
struct Tool {
    /// The file, when `CLAUDE_CONFIG_DIR` moves it.
    config: Option<PathBuf>,
    /// `add` writes `"env": {}` for a server without variables.
    empty_env: bool,
    /// `add` fails with these words and changes nothing.
    add_fails: Option<&'static str>,
    /// `add` saves the entry, and then fails with these words.
    add_saves_and_fails: Option<&'static str>,
    /// `remove` fails with these words and changes nothing.
    remove_fails: Option<&'static str>,
    /// `add-json` fails with these words and changes nothing.
    add_json_fails: Option<&'static str>,
}

/// A file as the stand-in writes it.
fn written(config: &Value) -> String {
    serde_json::to_string_pretty(config).unwrap()
}

/// The `claude` command. See the module's documentation.
fn claude(tool: Tool) -> impl Fn(&Run) -> Output + Send + Sync + 'static {
    move |run: &Run| {
        let file = tool.config.clone().unwrap_or_else(|| run.home.join(FILE));
        let args: Vec<&str> = run.args.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["mcp", "add", rest @ ..] => match (tool.add_fails, tool.add_saves_and_fails) {
                (Some(words), _) => fail(1, words),
                (None, Some(words)) => {
                    let added = add(&tool, &file, rest);
                    assert!(added.succeeded(), "{added:?}");
                    fail(1, words)
                }
                (None, None) => add(&tool, &file, rest),
            },
            ["mcp", "remove", rest @ ..] => match tool.remove_fails {
                Some(words) => fail(1, words),
                None => remove(&file, rest),
            },
            ["mcp", "add-json", rest @ ..] => match tool.add_json_fails {
                Some(words) => fail(1, words),
                None => add_json(&file, rest),
            },
            // These connect to the server they show, which starts it. No
            // test may get here.
            ["mcp", "get", name] => ok(&format!("{name}:\n  Status: ✔ Connected\n")),
            ["mcp", "list"] => ok("handoff: ✔ Connected\n"),
            _ => fail(1, "error: unknown command\n"),
        }
    }
}

/// What the file holds. A file that is missing or blank holds nothing.
fn read_config(file: &Path) -> Result<Value, Output> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => panic!("{}: {error}", file.display()),
    };
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).map_err(|_| {
        fail(
            1,
            "Configuration error in ~/.claude.json: the file is not valid JSON\n",
        )
    })
}

/// The servers of a scope in `config`, created when they are missing.
fn servers<'c>(config: &'c mut Value, scope: &str) -> &'c mut serde_json::Map<String, Value> {
    let holder = match scope {
        "user" => config,
        "local" => &mut config["projects"][PROJECT],
        other => panic!("the stand-in keeps no {other} scope"),
    };
    if holder.get("mcpServers").is_none() {
        holder["mcpServers"] = json!({});
    }
    holder["mcpServers"].as_object_mut().unwrap()
}

/// True when a scope of `config` holds a server of that name. Nothing is
/// created.
fn holds(config: &Value, scope: &str, name: &str) -> bool {
    let holder = match scope {
        "user" => config,
        _ => &config["projects"][PROJECT],
    };
    holder["mcpServers"].get(name).is_some()
}

/// `claude mcp add [options] <name> -- <command> [args...]`.
fn add(tool: &Tool, file: &Path, rest: &[&str]) -> Output {
    let Some(split) = rest.iter().position(|arg| *arg == "--") else {
        return fail(1, "error: missing the command after --\n");
    };
    let (options, command) = (&rest[..split], &rest[split + 1..]);
    let mut scope = "local";
    let mut transport = "stdio";
    let mut variables = serde_json::Map::new();
    let mut names = Vec::new();
    let mut at = 0;
    while at < options.len() {
        match options[at] {
            "--scope" | "-s" => {
                scope = options[at + 1];
                at += 2;
            }
            "--transport" | "-t" => {
                transport = options[at + 1];
                at += 2;
            }
            "--env" | "-e" => {
                at += 1;
                // Every word up to the next option is a pair.
                while at < options.len() && !options[at].starts_with('-') {
                    let Some((key, value)) = options[at].split_once('=') else {
                        return fail(
                            1,
                            &format!(
                                "error: Invalid environment variable format: {}, environment \
                                 variables should be added as: -e KEY1=value1 -e KEY2=value2\n",
                                options[at]
                            ),
                        );
                    };
                    variables.insert(key.to_owned(), Value::String(value.to_owned()));
                    at += 1;
                }
            }
            option if option.starts_with('-') => {
                return fail(1, &format!("error: unknown option '{option}'\n"));
            }
            name => {
                names.push(name);
                at += 1;
            }
        }
    }
    let [name] = names.as_slice() else {
        return fail(1, "error: missing required argument 'name'\n");
    };
    if command.is_empty() || transport != "stdio" {
        return fail(1, "error: a stdio server needs a command\n");
    }
    if !matches!(scope, "user" | "local") {
        return fail(1, &format!("error: Invalid scope: {scope}\n"));
    }
    let mut config = match read_config(file) {
        Ok(config) => config,
        Err(refusal) => return refusal,
    };
    if holds(&config, scope, name) {
        return fail(
            1,
            &format!("MCP server {name} already exists in {scope} config\n"),
        );
    }
    let mut entry = json!({ "type": "stdio", "command": command[0], "args": command[1..] });
    if tool.empty_env || !variables.is_empty() {
        entry["env"] = Value::Object(variables);
    }
    servers(&mut config, scope).insert((*name).to_owned(), entry);
    std::fs::write(file, written(&config)).unwrap();
    ok(&format!(
        "Added stdio MCP server {name} with command: {} to {scope} config\nFile modified: {}\n",
        command.join(" "),
        file.display()
    ))
}

/// The members of an entry that `add-json` saves. It leaves out every
/// other: see the module's documentation.
const SAVED_MEMBERS: [&str; 8] = [
    "type",
    "command",
    "args",
    "env",
    "timeout",
    "alwaysLoad",
    "url",
    "headers",
];

/// `claude mcp add-json <name> <json> [--scope <scope>]`, as Claude Code
/// 2.1.332 did it: see the module's documentation.
fn add_json(file: &Path, rest: &[&str]) -> Output {
    let (name, json, scope) = match rest {
        [name, json] => (*name, *json, "local"),
        [name, json, "--scope" | "-s", scope] | ["--scope" | "-s", scope, name, json] => {
            (*name, *json, *scope)
        }
        _ => return fail(1, "error: missing required argument 'json'\n"),
    };
    if !matches!(scope, "user" | "local") {
        return fail(1, &format!("error: Invalid scope: {scope}\n"));
    }
    let Ok(Value::Object(given)) = serde_json::from_str::<Value>(json) else {
        return fail(
            1,
            "Invalid configuration: not a JSON object. Check its quotes, commas and braces.\n",
        );
    };
    if given.contains_key("url") && !given.contains_key("type") {
        return fail(
            1,
            "Invalid configuration: it has a \"url\" but no \"type\". Add \"type\": \"http\" (or \
             \"sse\" / \"ws\").\n",
        );
    }
    let mut config = match read_config(file) {
        Ok(config) => config,
        Err(refusal) => return refusal,
    };
    if holds(&config, scope, name) {
        return fail(
            1,
            &format!("MCP server {name} already exists in {scope} config\n"),
        );
    }
    let mut entry: serde_json::Map<String, Value> = given
        .into_iter()
        .filter(|(member, _)| SAVED_MEMBERS.contains(&member.as_str()))
        .collect();
    let kind = match entry.get("type").and_then(Value::as_str) {
        Some(kind) => kind.to_owned(),
        None => "stdio".to_owned(),
    };
    if kind == "stdio" && !entry.contains_key("args") {
        entry.insert("args".to_owned(), json!([]));
    }
    servers(&mut config, scope).insert(name.to_owned(), Value::Object(entry));
    std::fs::write(file, written(&config)).unwrap();
    ok(&format!(
        "Added {kind} MCP server {name} to {scope} config\n"
    ))
}

/// `claude mcp remove <name> [--scope <scope>]`.
fn remove(file: &Path, rest: &[&str]) -> Output {
    let (name, scope) = match rest {
        [name] => (*name, None),
        [name, "--scope" | "-s", scope] | ["--scope" | "-s", scope, name] => (*name, Some(*scope)),
        _ => return fail(1, "error: missing required argument 'name'\n"),
    };
    let mut config = match read_config(file) {
        Ok(config) => config,
        Err(refusal) => return refusal,
    };
    let found: Vec<&str> = ["local", "user"]
        .into_iter()
        .filter(|scope| holds(&config, scope, name))
        .collect();
    let scope = match (scope, found.as_slice()) {
        (Some(scope), _) if found.contains(&scope) => scope,
        (Some(scope), _) => {
            return fail(
                1,
                &format!("No MCP server found with name: {name} in {scope} config\n"),
            );
        }
        (None, [scope]) => *scope,
        (None, []) => return fail(1, &format!("No MCP server found with name: {name}\n")),
        (None, _) => {
            return fail(
                1,
                &format!(
                    "MCP server \"{name}\" exists in multiple scopes: {}. Pass --scope to choose \
                     one.\n",
                    found.join(", ")
                ),
            );
        }
    };
    servers(&mut config, scope).remove(name);
    std::fs::write(file, written(&config)).unwrap();
    ok(&format!(
        "Removed MCP server \"{name}\" from {scope} config\nFile modified: {}\n",
        file.display()
    ))
}

/// A file as Claude Code keeps it: its own state, two servers for every
/// project, and one project with a server of its own that is also named
/// `handoff`.
fn sample() -> Value {
    json!({
        "numStartups": 42,
        "theme": "dark",
        "mcpServers": {
            "github": {
                "type": "stdio",
                "command": "npx",
                "args": ["-y", "@modelcontextprotocol/server-github"],
                "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_sample_token" }
            },
            "docs": { "type": "http", "url": "https://code.claude.com/docs/mcp" }
        },
        "projects": {
            PROJECT: {
                "hasTrustDialogAccepted": true,
                "mcpServers": {
                    "handoff": {
                        "type": "stdio",
                        "command": "/somewhere/else/handoff-dev",
                        "args": ["mcp"]
                    }
                }
            }
        }
    })
}

/// What Claude Code would read from its file.
fn parsed(sandbox: &Sandbox) -> Value {
    serde_json::from_str(&sandbox.read(FILE).unwrap()).unwrap()
}

/// The entry `claude mcp add` writes for `launch`, as the documentation
/// shapes one.
fn entry_of(launch: &Launch) -> Value {
    let mut entry = json!({ "type": "stdio", "command": launch.command, "args": launch.args });
    if !launch.env.is_empty() {
        entry["env"] = launch
            .env
            .iter()
            .map(|(name, value)| (name.clone(), Value::String(value.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    entry
}

/// The arguments section 9 gives for registering `launch`, with the handoff
/// folder where the documentation wants a variable.
fn add_of(launch: &Launch) -> Vec<String> {
    let mut args = vec!["mcp", "add", "--scope", "user"];
    let variables: Vec<String> = launch
        .env
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    for variable in &variables {
        args.extend(["--env", variable.as_str()]);
    }
    args.extend(["--transport", "stdio", "handoff", "--"]);
    args.extend(launch.words());
    args.into_iter().map(str::to_owned).collect()
}

/// `claude mcp remove handoff --scope user`.
fn remove_args() -> Vec<String> {
    ["mcp", "remove", "handoff", "--scope", "user"]
        .map(str::to_owned)
        .into()
}

/// The run is `claude mcp add-json handoff <json> --scope user`, with one
/// line of JSON that says what `entry` says.
fn assert_adds_json(run: &[String], entry: &Value) {
    let [mcp, add_json, name, json, scope, user] = run else {
        panic!("{run:?}");
    };
    assert_eq!(
        [mcp, add_json, name, scope, user],
        ["mcp", "add-json", "handoff", "--scope", "user"],
        "{run:?}"
    );
    assert!(!json.contains('\n'), "one line: {json:?}");
    assert_eq!(&serde_json::from_str::<Value>(json).unwrap(), entry);
}

/// A sandbox with the sample file and the stand-in.
fn sandbox_with(config: &Value) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, written(config));
    sandbox.command("claude", claude(Tool::default()));
    sandbox
}

/// No run connected to a server: `get` and `list` do.
fn nothing_connected(sandbox: &Sandbox) {
    for args in sandbox.runs("claude") {
        assert!(
            !matches!(args[1].as_str(), "get" | "list"),
            "`claude {}` connects to the server, which starts it",
            args.join(" ")
        );
    }
}

// ----- Detecting -----

#[test]
fn claude_code_is_found_by_its_command_or_by_its_folder() {
    let sandbox = Sandbox::new();
    assert_eq!(ClaudeCode.name(), "Claude Code");
    assert_eq!(ClaudeCode.detect(sandbox.env()), Detection::Absent);

    // The file alone is not the folder, and a file of the folder's name is
    // not one either.
    sandbox.place(FILE, "{}");
    let file = sandbox.place(".claude", "not a folder");
    assert_eq!(ClaudeCode.detect(sandbox.env()), Detection::Absent);
    std::fs::remove_file(file).unwrap();

    let folder = sandbox.folder(".claude");
    assert_eq!(ClaudeCode.detect(sandbox.env()), Detection::Folder(folder));

    sandbox.command("claude", claude(Tool::default()));
    let found = ClaudeCode.detect(sandbox.env());
    assert!(
        matches!(&found, Detection::Command(path) if path.ends_with("claude")),
        "the command comes first: {found:?}"
    );
    assert!(sandbox.all_runs().is_empty(), "detecting runs nothing");
    assert_eq!(sandbox.files().len(), 1, "detecting creates nothing");
    // Everything of Claude Code is reached through its command.
    assert_eq!(ClaudeCode.by_hand(sandbox.env(), &sandbox.launch()), None);
}

#[test]
fn the_folder_that_claude_config_dir_names_is_claude_codes_folder() {
    let sandbox = Sandbox::new();
    sandbox.folder(".claude");
    sandbox.set_var("CLAUDE_CONFIG_DIR", sandbox.path("work/claude"));
    assert_eq!(
        ClaudeCode.detect(sandbox.env()),
        Detection::Absent,
        "~/.claude is not looked at when the variable names another folder"
    );
    let folder = sandbox.folder("work/claude");
    assert_eq!(ClaudeCode.detect(sandbox.env()), Detection::Folder(folder));
}

/// A `CLAUDE_CONFIG_DIR` that is not an absolute path names a folder that
/// depends on where a command happens to run. Nothing is read or written
/// under the directory `init` runs in: the person gets the command to run.
#[test]
fn a_claude_config_dir_that_is_not_an_absolute_path_is_left_to_the_person() {
    for value in ["relative/claude", "~/claude", "."] {
        let sandbox = sandbox_with(&sample());
        sandbox.set_var("CLAUDE_CONFIG_DIR", value);
        let launch = sandbox.launch();
        let before = sandbox.files();

        // The command still shows that Claude Code is there.
        assert!(
            matches!(ClaudeCode.detect(sandbox.env()), Detection::Command(_)),
            "{value}"
        );
        let verified = ClaudeCode.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Unknown(detail)
                if detail.contains("CLAUDE_CONFIG_DIR")),
            "{value}: {verified:?}"
        );

        let change = ClaudeCode.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{value} should be left to the person: {change:?}");
        };
        assert!(manual.reason.contains("CLAUDE_CONFIG_DIR"), "{manual:?}");
        assert_eq!(
            manual.entry,
            format!(
                "claude mcp add --scope user --transport stdio handoff -- {}",
                launch.command_line()
            ),
            "the command that would have been run"
        );

        let change = ClaudeCode.unregister(sandbox.env()).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{value}: {change:?}");
        };
        assert!(manual.reason.contains("CLAUDE_CONFIG_DIR"), "{manual:?}");
        assert_eq!(manual.entry, "claude mcp remove handoff --scope user");

        assert_eq!(sandbox.files(), before, "{value}: nothing was changed");
        assert!(sandbox.all_runs().is_empty(), "{value}: nothing was run");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }

    // Without the command, such a folder does not show Claude Code either:
    // it would be looked for under the directory `init` runs in.
    let sandbox = Sandbox::new();
    sandbox.folder(".claude");
    sandbox.set_var("CLAUDE_CONFIG_DIR", ".");
    assert_eq!(ClaudeCode.detect(sandbox.env()), Detection::Absent);
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_claude_code_a_configuration_with_other_servers() {
    let sandbox = sandbox_with(&sample());
    let before = sandbox.read(FILE).unwrap();
    let created = acceptance_17(
        &sandbox,
        &ClaudeCode,
        &[
            "\"github\": {",
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"ghp_sample_token\"",
            "\"docs\": {",
            "\"/somewhere/else/handoff-dev\"",
            "\"numStartups\": 42",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).unwrap(), before);
    assert_eq!(
        sandbox.files().len(),
        1,
        "Claude Code wrote its own file, and nothing was put beside it"
    );

    // Registered twice and removed twice, `claude` was asked to add once
    // and to remove once.
    assert_eq!(
        sandbox.runs("claude"),
        [add_of(&sandbox.launch()), remove_args()]
    );
}

#[test]
fn e2e_17_claude_code_a_configuration_without_servers() {
    for config in [
        json!({ "mcpServers": {} }),
        json!({ "numStartups": 1, "mcpServers": {}, "projects": {} }),
    ] {
        let sandbox = sandbox_with(&config);
        let created = acceptance_17(&sandbox, &ClaudeCode, &[]);
        assert!(created.is_empty(), "{created:?}");
        assert_eq!(sandbox.read(FILE).unwrap(), written(&config));
        nothing_connected(&sandbox);
    }
}

/// The texts of [`sample`] that must be there as often after any change.
const SAMPLE_KEPT: [&str; 5] = [
    "\"github\": {",
    "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"ghp_sample_token\"",
    "\"docs\": {",
    "\"/somewhere/else/handoff-dev\"",
    "\"numStartups\": 42",
];

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_claude_code_in_later_runs() {
    let sandbox = sandbox_with(&sample());
    let before = sandbox.read(FILE).unwrap();
    let created = acceptance_17_in_later_runs(&sandbox, &ClaudeCode, &SAMPLE_KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).unwrap(), before);
    assert_eq!(
        sandbox.runs("claude"),
        [add_of(&sandbox.launch()), remove_args()]
    );
    nothing_connected(&sandbox);
}

/// The same, starting from a server of the person's own under the name
/// `handoff`. Section 9: it "is replaced. `init` says so and names the
/// backup that holds it. The record keeps what was replaced, and `init
/// --remove` puts it back in the place of what `init` wrote: the same bytes
/// in a file `init` edits, and for Claude Code the same member with `claude
/// mcp add-json`." `claude` writes the file, and the old entry goes with
/// `claude mcp remove`, so the backup is written before `claude` is run.
///
/// The file comes back byte for byte here because the stand-in keeps the
/// servers in the order of their names. The real `claude` puts the member
/// it adds last: see the module's documentation.
#[test]
fn e2e_17_claude_code_over_a_server_of_the_persons_own_named_handoff() {
    let mut own = sample();
    own["mcpServers"]["handoff"] = json!({
        "type": "http",
        "url": "https://mine.example/mcp",
        "headers": { "Authorization": "Bearer sample_token_of_mine" }
    });
    let sandbox = sandbox_with(&own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &ClaudeCode, &SAMPLE_KEPT);
    assert_eq!(seen.before[Path::new(FILE)], written(&own).as_bytes());
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(
        seen.registered[Path::new(BACKUP)],
        written(&own).as_bytes(),
        "the backup held the person's own server, with its token"
    );
    assert_eq!(seen.removed[Path::new(FILE)], written(&own).as_bytes());
    assert_eq!(
        parsed(&sandbox)["mcpServers"]["handoff"],
        own["mcpServers"]["handoff"],
        "the same member"
    );
    let runs = sandbox.runs("claude");
    assert_eq!(
        runs[..3],
        [remove_args(), add_of(&sandbox.launch()), remove_args()],
        "the old entry is removed before the new one is added, and `init`'s before the \
         person's own is put back"
    );
    assert_adds_json(&runs[3], &own["mcpServers"]["handoff"]);
    assert_eq!(runs.len(), 4);
    nothing_connected(&sandbox);
}

#[test]
fn e2e_17_claude_code_a_missing_configuration_is_created_by_claude_and_left_without_servers() {
    let sandbox = Sandbox::new();
    sandbox.folder(".claude");
    sandbox.command("claude", claude(Tool::default()));
    let launch = sandbox.launch();
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(detail) if detail.ends_with(".claude.json is not there")
    ));

    let created = acceptance_17(&sandbox, &ClaudeCode, &[]);
    assert_eq!(
        created.into_iter().collect::<Vec<_>>(),
        [(
            Path::new(FILE).to_path_buf(),
            written(&json!({ "mcpServers": {} }))
        )],
        "what `claude mcp remove` leaves is left: the file is Claude Code's"
    );
    nothing_connected(&sandbox);
}

#[test]
fn a_configuration_without_the_servers_key_gets_the_entry_and_loses_only_the_entry() {
    for before in [
        written(&json!({ "numStartups": 3 })),
        "{}".to_owned(),
        String::new(),
        "\n".to_owned(),
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, &before);
        sandbox.command("claude", claude(Tool::default()));
        let launch = sandbox.launch();
        assert!(matches!(
            ClaudeCode.verify(sandbox.env(), &launch),
            Verification::NotRegistered(_)
        ));
        assert_eq!(
            ClaudeCode.register(sandbox.env(), &launch).unwrap(),
            Change::Added,
            "{before:?}"
        );
        assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
        assert!(ClaudeCode.verify(sandbox.env(), &launch).is_registered());
        assert_eq!(
            ClaudeCode.register(sandbox.env(), &launch).unwrap(),
            Change::AlreadyRight
        );
        assert_eq!(
            ClaudeCode.unregister(sandbox.env()).unwrap(),
            Change::Removed
        );
        // The stand-in leaves an empty `mcpServers`, as it would for any
        // other server. Everything else is what it was.
        let mut expected: Value = if before.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&before).unwrap()
        };
        expected["mcpServers"] = json!({});
        assert_eq!(parsed(&sandbox), expected, "{before:?}");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

// ----- The exact command and the exact entry -----

#[test]
fn the_command_that_is_run_is_the_one_of_section_9() {
    let sandbox = sandbox_with(&sample());
    let launch = sandbox.launch();
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.runs("claude"),
        [vec![
            "mcp",
            "add",
            "--scope",
            "user",
            "--transport",
            "stdio",
            "handoff",
            "--",
            sandbox.path(".handoff/bin/handoff").to_str().unwrap(),
            "mcp",
        ]],
        "claude mcp add --scope user --transport stdio handoff -- <cmd>"
    );
    assert!(Path::new(&launch.command).is_absolute());

    // What it left in the file is a path and `mcp`: no key, no hub and no
    // variable.
    let file = parsed(&sandbox);
    assert_eq!(
        file["mcpServers"]["handoff"],
        json!({
            "type": "stdio",
            "command": sandbox.path(".handoff/bin/handoff"),
            "args": ["mcp"],
        })
    );
    // The other servers and the project's own server are what they were.
    let original = sample();
    for other in ["github", "docs"] {
        assert_eq!(file["mcpServers"][other], original["mcpServers"][other]);
    }
    assert_eq!(file["mcpServers"].as_object().unwrap().len(), 3);
    assert_eq!(file["projects"], original["projects"]);
}

#[test]
fn a_handoff_folder_that_is_not_the_default_one_is_carried_with_the_env_option() {
    let sandbox = sandbox_with(&sample());
    let launch = sandbox.launch_elsewhere();
    assert_eq!(launch.env.len(), 1);
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let variable = format!("HANDOFF_HOME={}", launch.env[0].1);
    assert_eq!(
        sandbox.runs("claude"),
        [vec![
            "mcp",
            "add",
            "--scope",
            "user",
            "--env",
            variable.as_str(),
            "--transport",
            "stdio",
            "handoff",
            "--",
            launch.command.as_str(),
            "mcp",
        ]],
        "the transport stands between the variable and the name"
    );
    let file = parsed(&sandbox);
    assert_eq!(file["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(
        file["mcpServers"]["handoff"]["env"],
        json!({ "HANDOFF_HOME": launch.env[0].1 }),
        "HANDOFF_HOME and nothing else"
    );
    assert!(ClaudeCode.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );

    // The entry for the default folder is another entry.
    let verified = ClaudeCode.verify(sandbox.env(), &sandbox.launch());
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.ends_with("mcp, with HANDOFF_HOME set")),
        "{verified:?}"
    );
    assert_eq!(
        ClaudeCode
            .register(sandbox.env(), &sandbox.launch())
            .unwrap(),
        Change::Replaced
    );
    assert_eq!(
        parsed(&sandbox)["mcpServers"]["handoff"],
        entry_of(&sandbox.launch())
    );
}

#[test]
fn without_the_installed_binary_the_launch_through_npx_is_registered() {
    let sandbox = sandbox_with(&sample());
    let launch = Launch::of(sandbox.handoff());
    assert_eq!(launch.command, "npx");
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.runs("claude")[0][4..],
        [
            "--transport",
            "stdio",
            "handoff",
            "--",
            "npx",
            "-y",
            "@handoffmd/cli",
            "mcp"
        ]
    );
    assert_eq!(
        parsed(&sandbox)["mcpServers"]["handoff"],
        json!({ "type": "stdio", "command": "npx", "args": ["-y", "@handoffmd/cli", "mcp"] })
    );
    assert!(ClaudeCode.verify(sandbox.env(), &launch).is_registered());
    // Once the binary is in its place, the entry is not the right one.
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &sandbox.launch()),
        Verification::Different(detail) if detail.ends_with("it starts npx -y @handoffmd/cli mcp")
    ));
}

#[test]
fn what_claude_writes_is_read_as_right_with_an_empty_env_and_without_one() {
    for empty_env in [false, true] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, written(&sample()));
        sandbox.command(
            "claude",
            claude(Tool {
                empty_env,
                ..Tool::default()
            }),
        );
        let launch = sandbox.launch();
        assert_eq!(
            ClaudeCode.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        assert_eq!(
            parsed(&sandbox)["mcpServers"]["handoff"]
                .get("env")
                .is_some(),
            empty_env
        );
        assert!(
            ClaudeCode.verify(sandbox.env(), &launch).is_registered(),
            "empty_env: {empty_env}"
        );
        assert_eq!(
            ClaudeCode.register(sandbox.env(), &launch).unwrap(),
            Change::AlreadyRight,
            "empty_env: {empty_env}"
        );
        assert_eq!(sandbox.runs("claude").len(), 1, "added once");
    }
}

// ----- An entry that is there already -----

#[test]
fn an_entry_that_is_right_is_left_alone_and_nothing_is_run() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    // Written by hand: on one line, in another order, without the type.
    let by_hand = format!(
        "{{\"mcpServers\": {{\"handoff\": {{\"args\": [\"mcp\"], \"command\": {}}}, \"github\": \
         {{\"command\": \"npx\"}}}}}}",
        Value::String(launch.command.clone())
    );
    sandbox.place(FILE, &by_hand);
    sandbox.command("claude", claude(Tool::default()));

    assert!(ClaudeCode.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), by_hand, "not a byte changed");
    assert_eq!(sandbox.files().len(), 1);
    assert!(sandbox.all_runs().is_empty(), "`claude` was not run at all");
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "an entry `init` did not add is not recorded as its own"
    );
}

#[test]
fn an_entry_that_starts_something_else_is_removed_and_added_again() {
    let mut stale = sample();
    stale["mcpServers"]["handoff"] =
        json!({ "type": "stdio", "command": "/old/place/handoff", "args": ["mcp"], "env": {} });
    let sandbox = sandbox_with(&stale);
    let launch = sandbox.launch();

    let verified = ClaudeCode.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.ends_with("it starts /old/place/handoff mcp")),
        "{verified:?}"
    );
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
        "`init` did not write that entry, so the answer names the backup that holds it"
    );
    assert_eq!(sandbox.read(BACKUP).unwrap(), written(&stale));
    assert_eq!(
        sandbox.runs("claude"),
        [remove_args(), add_of(&launch)],
        "`add` refuses a name that is there, so the entry is removed first"
    );
    let file = parsed(&sandbox);
    assert_eq!(file["mcpServers"]["handoff"], entry_of(&launch));
    for other in ["github", "docs"] {
        assert_eq!(file["mcpServers"][other], stale["mcpServers"][other]);
    }
    assert_eq!(file["projects"], stale["projects"]);
    assert!(ClaudeCode.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), ["Claude Code"]);

    // Removing puts back what the entry was before `init`, with `claude
    // mcp add-json` (section 9), and the backup goes with the file being
    // what it holds.
    assert_eq!(
        ClaudeCode.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).unwrap(), written(&stale));
    assert_eq!(sandbox.read(BACKUP), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    let runs = sandbox.runs("claude");
    assert_eq!(runs[2], remove_args());
    assert_adds_json(&runs[3], &stale["mcpServers"]["handoff"]);
    assert_eq!(runs.len(), 4);
    nothing_connected(&sandbox);
}

/// Registering twice does not lose what the first one replaced, also when
/// the second replaces the entry `init` added: the record goes on keeping
/// the person's own server.
#[test]
fn a_server_of_the_persons_own_is_put_back_also_after_init_replaced_its_own_entry() {
    let mut own = sample();
    own["mcpServers"]["handoff"] = json!({
        "type": "stdio",
        "command": "/opt/mine/notes",
        "args": ["--serve"],
        "env": { "TOKEN": "sample_token_of_mine" }
    });
    let sandbox = sandbox_with(&own);
    assert_eq!(
        ClaudeCode
            .register(sandbox.env(), &sandbox.launch_elsewhere())
            .unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
    );
    let launch = sandbox.launch();
    for expected in [Change::Replaced, Change::AlreadyRight] {
        assert_eq!(
            ClaudeCode.register(&sandbox.later(), &launch).unwrap(),
            expected
        );
    }
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(sandbox.read(BACKUP).unwrap(), written(&own));

    assert_eq!(
        ClaudeCode.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).unwrap(), written(&own));
    assert_eq!(sandbox.read(BACKUP), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    nothing_connected(&sandbox);
}

/// Section 9: "A part the person has changed otherwise is theirs", and
/// "`init --remove` leaves it, says so, and forgets it". Nothing is put
/// back over it, and `claude` is not run. Where the person took `init`'s
/// entry out, nothing stands in its place, and nothing is put back either.
#[test]
fn a_server_of_the_persons_own_is_not_put_back_over_an_entry_the_person_changed_since() {
    let mut own = sample();
    own["mcpServers"]["handoff"] =
        json!({ "type": "stdio", "command": "/opt/mine/notes", "args": [] });
    for gone in [false, true] {
        let sandbox = sandbox_with(&own);
        let launch = sandbox.launch();
        ClaudeCode.register(sandbox.env(), &launch).unwrap();
        let mut theirs = parsed(&sandbox);
        if gone {
            theirs["mcpServers"]
                .as_object_mut()
                .unwrap()
                .remove("handoff");
        } else {
            theirs["mcpServers"]["handoff"]["command"] = json!("/opt/newer/notes");
        }
        sandbox.place(FILE, written(&theirs));
        let runs = sandbox.runs("claude").len();

        let answer = ClaudeCode.unregister(&sandbox.later()).unwrap();
        if gone {
            assert_eq!(answer, Change::NothingToRemove);
        } else {
            let Change::Manual(manual) = &answer else {
                panic!("{answer:?}");
            };
            assert!(
                manual.reason.contains("was changed since"),
                "{}",
                manual.reason
            );
        }
        assert_eq!(sandbox.runs("claude").len(), runs, "`claude` was not run");
        assert_eq!(sandbox.read(FILE).unwrap(), written(&theirs));
        assert_eq!(
            sandbox.read(BACKUP).unwrap(),
            written(&own),
            "what the person had before `init` is still in the backup"
        );
        assert!(
            sandbox.env().record().tools().unwrap().is_empty(),
            "the record forgets the entry, and what it replaced with it"
        );
    }
}

/// `claude mcp add-json` saves the members it knows. A server a person
/// wrote by hand, without `args` or with a member Claude Code does not
/// know, does not come back saying the same. This adapter never writes the
/// file itself, so it says so in an error: the entry `init` added is out,
/// and the backup still holds the file with the person's server. The error
/// shows nothing of the server.
#[test]
fn a_server_claude_saves_with_other_members_is_an_error_that_names_the_backup() {
    for found in [
        json!({ "command": "/opt/mine/notes", "env": { "TOKEN": "sample_token_of_mine" } }),
        json!({
            "type": "stdio",
            "command": "/opt/mine/notes",
            "args": ["--serve"],
            "env": { "TOKEN": "sample_token_of_mine" },
            "cwd": "/opt/mine"
        }),
    ] {
        let mut own = sample();
        own["mcpServers"]["handoff"] = found.clone();
        let sandbox = sandbox_with(&own);
        ClaudeCode
            .register(sandbox.env(), &sandbox.launch())
            .unwrap();

        let error = ClaudeCode.unregister(&sandbox.later()).unwrap_err();
        let said = error.to_string();
        assert!(
            said.starts_with(
                "`claude mcp add-json handoff <the server that was there> --scope user` failed: \
                 it reported no failure, and the server named handoff in"
            ),
            "{said}"
        );
        assert!(
            said.contains("is not as it was before `handoff init`")
                && said.contains("The server `handoff init` added is out")
                && said.contains(&sandbox.path(BACKUP).display().to_string()),
            "{said}"
        );
        assert!(
            !said.contains("sample_token_of_mine") && !said.contains("/opt/mine"),
            "nothing of the person's server is shown: {said}"
        );
        // What `claude` saved is there, and the backup holds what it was.
        let now = parsed(&sandbox)["mcpServers"]["handoff"].clone();
        assert_ne!(now, found);
        assert_eq!(now["command"], found["command"]);
        assert_eq!(now["env"], found["env"]);
        assert_eq!(sandbox.read(BACKUP).unwrap(), written(&own));
        assert!(
            sandbox.env().record().tools().unwrap().is_empty(),
            "the entry `init` added is out, so the record no longer names it"
        );
        nothing_connected(&sandbox);
    }
}

/// When `claude mcp add-json` refuses the person's server, or fails, the
/// error has its own words and never the server. The entry `init` added is
/// out by then, and the backup holds the file with the person's server.
#[test]
fn when_add_json_fails_the_error_has_claudes_words_and_the_backup_keeps_the_server() {
    // A server of the person's own that Claude Code itself does not take:
    // a `url` and no `type`.
    let unreadable = json!({
        "url": "https://mine.example/mcp",
        "headers": { "Authorization": "Bearer sample_token_of_mine" }
    });
    let readable = json!({
        "type": "http",
        "url": "https://mine.example/mcp",
        "headers": { "Authorization": "Bearer sample_token_of_mine" }
    });
    for (found, tool, words) in [
        (
            unreadable,
            Tool::default(),
            "Invalid configuration: it has a \"url\" but no \"type\". Add \"type\": \"http\" (or \
             \"sse\" / \"ws\").",
        ),
        (
            readable,
            Tool {
                add_json_fails: Some(NOT_SAVED),
                ..Tool::default()
            },
            NOT_SAVED.trim_end(),
        ),
    ] {
        let mut own = sample();
        own["mcpServers"]["handoff"] = found;
        let sandbox = Sandbox::new();
        sandbox.place(FILE, written(&own));
        sandbox.command("claude", claude(tool));
        assert_eq!(
            ClaudeCode
                .register(sandbox.env(), &sandbox.launch())
                .unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
        );

        let error = ClaudeCode.unregister(&sandbox.later()).unwrap_err();
        let AdapterError::Failed {
            command,
            status,
            message,
        } = &error
        else {
            panic!("{error:?}");
        };
        assert_eq!(
            command,
            "claude mcp add-json handoff <the server that was there> --scope user"
        );
        assert_eq!(*status, Some(1));
        assert_eq!(
            *message,
            format!(
                "{words}. The server `handoff init` added is out, and {} holds the file with \
                 the server that was there before it",
                sandbox.path(BACKUP).display()
            )
        );
        assert!(!error.to_string().contains("sample_token_of_mine"));
        assert_eq!(
            sandbox.read(FILE).unwrap(),
            written(&sample()),
            "neither `init`'s entry nor the person's is in the file"
        );
        assert_eq!(sandbox.read(BACKUP).unwrap(), written(&own));
        assert!(sandbox.env().record().tools().unwrap().is_empty());
        nothing_connected(&sandbox);
    }
}

/// When `init`'s entry cannot be removed, nothing is put back over it, and
/// the record keeps both, for a later `init --remove`.
#[test]
fn when_inits_entry_cannot_be_removed_nothing_is_put_back_and_the_record_keeps_it() {
    let mut own = sample();
    own["mcpServers"]["handoff"] =
        json!({ "type": "stdio", "command": "/opt/mine/notes", "args": [] });
    let sandbox = sandbox_with(&own);
    let launch = sandbox.launch();
    ClaudeCode.register(sandbox.env(), &launch).unwrap();
    let registered = sandbox.read(FILE).unwrap();
    sandbox.command(
        "claude",
        claude(Tool {
            remove_fails: Some(NOT_REMOVED),
            ..Tool::default()
        }),
    );
    let error = ClaudeCode.unregister(&sandbox.later()).unwrap_err();
    assert!(error.to_string().contains("was not removed"), "{error}");
    assert_eq!(sandbox.read(FILE).unwrap(), registered);
    assert_eq!(sandbox.env().record().tools().unwrap(), ["Claude Code"]);
    assert!(
        !sandbox
            .runs("claude")
            .iter()
            .any(|args| args[1] == "add-json"),
        "nothing is put back while `init`'s entry is there"
    );

    // With a `claude` that works again, a later `init --remove` does both.
    sandbox.command("claude", claude(Tool::default()));
    assert_eq!(
        ClaudeCode.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).unwrap(), written(&own));
    assert_eq!(sandbox.read(BACKUP), None);
}

/// The backup is never replaced. Where one from an earlier change is in
/// the way, nothing would hold the person's own server, so `claude` is not
/// run to take it out: the person gets the command.
#[test]
fn a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    let mut own = sample();
    own["mcpServers"]["handoff"] = json!({ "type": "stdio", "command": "/opt/mine" });
    let sandbox = sandbox_with(&own);
    sandbox.place(BACKUP, "what an earlier init found");
    let launch = sandbox.launch();
    let change = ClaudeCode.register(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(
        manual
            .reason
            .contains(&sandbox.path(BACKUP).display().to_string()),
        "{}",
        manual.reason
    );
    assert!(
        manual.entry.starts_with("claude mcp add"),
        "{}",
        manual.entry
    );
    assert!(sandbox.all_runs().is_empty(), "`claude` was not run");
    assert_eq!(sandbox.read(FILE).unwrap(), written(&own));
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some("what an earlier init found")
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn an_entry_that_is_no_stdio_server_is_replaced() {
    for (found, starts) in [
        (
            json!({ "type": "http", "url": "https://example.com/mcp" }),
            "nothing this program can read",
        ),
        (json!("handoff mcp"), "nothing this program can read"),
        (
            json!({ "command": "npx", "args": ["-y", "@handoffmd/cli", "mcp"] }),
            "npx -y @handoffmd/cli mcp",
        ),
    ] {
        let sandbox = sandbox_with(&json!({ "mcpServers": { "handoff": found } }));
        let launch = sandbox.launch();
        let verified = ClaudeCode.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Different(detail)
                if detail.ends_with(&format!("it starts {starts}"))),
            "{verified:?}"
        );
        assert_eq!(
            ClaudeCode.register(sandbox.env(), &launch).unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
            "{found}"
        );
        assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    }
}

#[test]
fn a_server_of_one_project_that_is_named_handoff_is_not_the_entry() {
    // The sample has one, under `projects`. It is not looked at, and the
    // commands name the user scope, so `claude` leaves it alone as well.
    let sandbox = sandbox_with(&sample());
    let launch = sandbox.launch();
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(detail)
            if detail.ends_with(".claude.json has no server named handoff under mcpServers")
    ));
    assert_eq!(
        ClaudeCode.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.all_runs().is_empty());

    ClaudeCode.register(sandbox.env(), &launch).unwrap();
    assert_eq!(
        ClaudeCode.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        parsed(&sandbox)["projects"],
        sample()["projects"],
        "the project's own server stays"
    );
}

// ----- When it cannot be done -----

#[test]
fn a_claude_that_fails_is_an_error_with_its_own_words_and_nothing_is_recorded() {
    let sandbox = Sandbox::new();
    let before = written(&sample());
    sandbox.place(FILE, &before);
    sandbox.command(
        "claude",
        claude(Tool {
            add_fails: Some(
                "\u{1b}[31mMCP server \"handoff\" was not saved to \
                 /home/user/.claude.json.\u{1b}[0m\nTry again.\n",
            ),
            ..Tool::default()
        }),
    );
    let launch = sandbox.launch();
    let error = ClaudeCode.register(sandbox.env(), &launch).unwrap_err();
    assert!(matches!(
        error,
        AdapterError::Failed {
            status: Some(1),
            ..
        }
    ));
    assert_eq!(
        error.to_string(),
        format!(
            "`claude mcp add --scope user --transport stdio handoff -- {} mcp` failed: [31mMCP \
             server \"handoff\" was not saved to /home/user/.claude.json. [0m",
            launch.command
        ),
        "the first line of what claude said, without its control characters"
    );
    assert_eq!(sandbox.read(FILE).unwrap(), before, "nothing is half done");
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "nothing was added, so nothing is recorded"
    );
    assert!(!ClaudeCode.verify(sandbox.env(), &launch).is_registered());
}

/// Claude Code's documentation: "Before v2.1.283, `claude mcp add`, `claude
/// mcp add-json`, and `claude mcp remove` reported success even when the
/// change didn't reach the file." So a success is not believed: the file is
/// read once more, and an entry that is not there is an error. `init` never
/// says "registered" for nothing.
#[test]
fn an_add_that_reports_success_and_saved_nothing_is_an_error() {
    let sandbox = Sandbox::new();
    let before = written(&sample());
    sandbox.place(FILE, &before);
    // An older `claude`: it says that it added the server, and did not.
    sandbox.command("claude", |run: &Run| match run.args[1].as_str() {
        "add" => ok("Added stdio MCP server handoff to user config\n"),
        _ => fail(1, "error: unknown command\n"),
    });
    let launch = sandbox.launch();

    let error = ClaudeCode.register(sandbox.env(), &launch).unwrap_err();
    let AdapterError::Failed {
        command,
        status,
        message,
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(
        *command,
        format!(
            "claude mcp add --scope user --transport stdio handoff -- {} mcp",
            launch.command
        )
    );
    assert_eq!(*status, Some(0), "claude itself reported no failure");
    assert!(
        message.contains(".claude.json has no server named handoff"),
        "{message}"
    );
    assert_eq!(sandbox.read(FILE).unwrap(), before);
    assert_eq!(
        sandbox.runs("claude"),
        [add_of(&launch)],
        "one add, no more"
    );
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "nothing was added, so nothing is recorded"
    );
    assert!(!ClaudeCode.verify(sandbox.env(), &launch).is_registered());
}

/// The same when `claude` saved an entry that is not the one it was asked
/// for. That entry is there because `init` asked, so the record keeps
/// Claude Code, and `init --remove` takes the entry out.
#[test]
fn an_add_that_saved_another_entry_than_asked_is_an_error_and_stays_recorded() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, written(&sample()));
    let real = claude(Tool::default());
    sandbox.command("claude", move |run: &Run| {
        if run.args[1] == "add" {
            // It drops the argument of the server.
            let mut config: Value =
                serde_json::from_str(&std::fs::read_to_string(run.home.join(FILE)).unwrap())
                    .unwrap();
            config["mcpServers"]["handoff"] =
                json!({ "type": "stdio", "command": run.args.last().unwrap(), "args": [] });
            std::fs::write(run.home.join(FILE), written(&config)).unwrap();
            ok("Added stdio MCP server handoff to user config\n")
        } else {
            real(run)
        }
    });
    let launch = sandbox.launch();

    let error = ClaudeCode.register(sandbox.env(), &launch).unwrap_err();
    let AdapterError::Failed {
        status, message, ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(*status, Some(0));
    assert!(
        message.contains("is not the one it was asked to add"),
        "{message}"
    );
    assert_eq!(sandbox.env().record().tools().unwrap(), ["Claude Code"]);
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &launch),
        Verification::Different(_)
    ));
    assert_eq!(
        ClaudeCode.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(parsed(&sandbox), sample());
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn when_the_old_entry_cannot_be_removed_nothing_is_added_over_it() {
    let mut stale = sample();
    stale["mcpServers"]["handoff"] = json!({ "command": "/old/place/handoff", "args": ["mcp"] });
    let sandbox = Sandbox::new();
    sandbox.place(FILE, written(&stale));
    sandbox.command(
        "claude",
        claude(Tool {
            remove_fails: Some(NOT_REMOVED),
            ..Tool::default()
        }),
    );
    let error = ClaudeCode
        .register(sandbox.env(), &sandbox.launch())
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "`claude mcp remove handoff --scope user` failed: {}",
            NOT_REMOVED.trim_end()
        )
    );
    assert_eq!(sandbox.runs("claude"), [remove_args()], "no add was tried");
    assert_eq!(sandbox.read(FILE).unwrap(), written(&stale));
    assert!(sandbox.env().record().tools().unwrap().is_empty());

    // The same when it is `init --remove` that asks.
    let error = ClaudeCode.unregister(sandbox.env()).unwrap_err();
    assert!(matches!(error, AdapterError::Failed { .. }));
    assert_eq!(sandbox.read(FILE).unwrap(), written(&stale));
}

#[test]
fn when_the_add_fails_after_the_old_entry_was_removed_the_old_entry_stays_removed() {
    let mut stale = sample();
    stale["mcpServers"]["handoff"] = json!({ "command": "/old/place/handoff", "args": ["mcp"] });
    let sandbox = sandbox_with(&stale);
    let launch = sandbox.launch();
    // An earlier run of `init` had registered the old place.
    let old = Launch {
        command: "/old/place/handoff".to_owned(),
        ..launch.clone()
    };
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &old).unwrap(),
        Change::AlreadyRight
    );
    sandbox
        .env()
        .record()
        .put("Claude Code", &Default::default())
        .unwrap();

    sandbox.command(
        "claude",
        claude(Tool {
            add_fails: Some(NOT_SAVED),
            ..Tool::default()
        }),
    );
    let error = ClaudeCode.register(sandbox.env(), &launch).unwrap_err();
    assert!(
        error
            .to_string()
            .ends_with(&format!(" mcp` failed: {}", NOT_SAVED.trim_end())),
        "the words of the add: {error}"
    );
    assert_eq!(sandbox.runs("claude"), [remove_args(), add_of(&launch)]);
    // The entry that started something else is gone, and nothing else is.
    assert_eq!(sandbox.read(FILE).unwrap(), written(&sample()));
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "no entry is there, so none is recorded as added"
    );
}

#[test]
fn an_add_that_says_it_failed_and_saved_the_entry_keeps_claude_code_in_the_record() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, written(&sample()));
    sandbox.command(
        "claude",
        claude(Tool {
            add_saves_and_fails: Some(MAYBE_SAVED),
            ..Tool::default()
        }),
    );
    let launch = sandbox.launch();
    let error = ClaudeCode.register(sandbox.env(), &launch).unwrap_err();
    assert!(matches!(error, AdapterError::Failed { .. }), "{error}");
    assert!(
        error
            .to_string()
            .ends_with(&format!(" mcp` failed: {}", MAYBE_SAVED.trim_end())),
        "{error}"
    );
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(
        sandbox.env().record().tools().unwrap(),
        ["Claude Code"],
        "the entry is there, and `init --remove` must know it added it"
    );

    // The next run finds it right, and removing takes it out.
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(
        ClaudeCode.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).unwrap(), written(&sample()));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn a_failure_does_not_take_an_earlier_registration_out_of_the_record() {
    let sandbox = sandbox_with(&sample());
    let launch = sandbox.launch();
    ClaudeCode.register(sandbox.env(), &launch).unwrap();
    assert_eq!(sandbox.env().record().tools().unwrap(), ["Claude Code"]);

    // The binary moved, and this time `claude` fails.
    sandbox.command(
        "claude",
        claude(Tool {
            remove_fails: Some("locked\n"),
            ..Tool::default()
        }),
    );
    let moved = sandbox.launch_elsewhere();
    assert!(ClaudeCode.register(sandbox.env(), &moved).is_err());
    assert_eq!(
        sandbox.env().record().tools().unwrap(),
        ["Claude Code"],
        "the entry `init` added is still there, and still its own"
    );
    assert!(ClaudeCode.verify(sandbox.env(), &launch).is_registered());
}

#[test]
fn without_the_command_the_person_gets_the_command_to_run() {
    // Claude Code is there by its folder only: the desktop app, or a
    // `claude` that is not on this PATH.
    let sandbox = Sandbox::new();
    sandbox.folder(".claude");
    let before = written(&sample());
    sandbox.place(FILE, &before);
    assert!(ClaudeCode.detect(sandbox.env()).is_present());

    let launch = sandbox.launch_elsewhere();
    let change = ClaudeCode.register(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert_eq!(manual.reason, "the command `claude` is not on the PATH");
    assert_eq!(
        manual.entry,
        format!(
            "claude mcp add --scope user --env HANDOFF_HOME={} --transport stdio handoff -- {} mcp",
            launch.env[0].1, launch.command
        ),
        "the command that would have been run, for a shell"
    );
    assert_eq!(sandbox.read(FILE).unwrap(), before);
    assert!(sandbox.env().record().tools().unwrap().is_empty());

    // An entry that is right needs no command to be found right.
    let mut right = sample();
    right["mcpServers"]["handoff"] = entry_of(&launch);
    sandbox.place(FILE, written(&right));
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    // And it cannot be removed without the command either.
    let change = ClaudeCode.unregister(sandbox.env()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.entry, "claude mcp remove handoff --scope user");
    assert_eq!(sandbox.read(FILE).unwrap(), written(&right));
}

#[test]
fn a_configuration_that_cannot_be_parsed_is_left_to_the_person_and_nothing_is_run() {
    for broken in [
        // Cut off in the middle.
        "{\n  \"mcpServers\": {\n    \"github\": {\n",
        // Not an object where the servers should be: the entry may or may
        // not be there.
        "{\"mcpServers\": {}, \"mcpServers\": {}}",
        // Claude Code's file is JSON: a comment makes it something else.
        "{\n  // mine\n  \"mcpServers\": {}\n}\n",
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, broken);
        sandbox.command("claude", claude(Tool::default()));
        let launch = sandbox.launch();

        let verified = ClaudeCode.verify(sandbox.env(), &launch);
        let Verification::Unknown(detail) = &verified else {
            panic!("{broken:?}: {verified:?}");
        };
        assert!(detail.contains(".claude.json cannot be read"), "{detail}");
        assert!(!detail.contains('\n'), "one line: {detail:?}");

        let change = ClaudeCode.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{broken:?} should be left to the person: {change:?}");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert!(
            manual.reason.contains(".claude.json cannot be read"),
            "{}",
            manual.reason
        );
        assert_eq!(
            manual.entry,
            format!(
                "claude mcp add --scope user --transport stdio handoff -- {} mcp",
                launch.command
            )
        );

        let change = ClaudeCode.unregister(sandbox.env()).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{broken:?}: {change:?}");
        };
        assert_eq!(manual.entry, "claude mcp remove handoff --scope user");

        assert_eq!(sandbox.read(FILE).as_deref(), Some(broken), "untouched");
        assert_eq!(sandbox.files().len(), 1);
        assert!(sandbox.all_runs().is_empty(), "{broken:?}: nothing was run");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

#[test]
fn the_command_a_person_is_given_is_quoted_for_a_shell() {
    let sandbox = Sandbox::new();
    sandbox.folder(".claude");
    let home = {
        let folder = sandbox.path("my handoff");
        Home::resolve(move |name| {
            (name == "HANDOFF_HOME").then(|| std::ffi::OsString::from(folder.as_os_str()))
        })
        .unwrap()
    };
    let launch = Launch::installed(&home);
    let Change::Manual(manual) = ClaudeCode.register(sandbox.env(), &launch).unwrap() else {
        panic!("no command, so it is left to the person");
    };
    if cfg!(unix) {
        assert_eq!(
            manual.entry,
            format!(
                "claude mcp add --scope user --env 'HANDOFF_HOME={}' --transport stdio handoff -- \
                 '{}' mcp",
                home.root().display(),
                launch.command
            )
        );
    }
}

// ----- Verifying -----

#[test]
fn verify_reads_the_file_runs_nothing_and_changes_nothing() {
    let sandbox = Sandbox::new();
    sandbox.command("claude", claude(Tool::default()));
    let launch = sandbox.launch();

    // No file.
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(detail) if detail.ends_with(".claude.json is not there")
    ));
    assert!(sandbox.files().is_empty());

    // No entry.
    sandbox.place(FILE, written(&sample()));
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));

    // The entry.
    ClaudeCode.register(sandbox.env(), &launch).unwrap();
    let runs = sandbox.all_runs().len();
    let files = sandbox.files();
    let verified = ClaudeCode.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with(&format!(".claude.json starts {}", launch.command_line()))),
        "{verified:?}"
    );

    // Another entry.
    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &sandbox.launch_elsewhere()),
        Verification::Different(_)
    ));

    // A file that is not text at all.
    let sandbox_two = Sandbox::new();
    sandbox_two.place(FILE, [0xff, 0xfe, 0x00]);
    assert!(matches!(
        ClaudeCode.verify(sandbox_two.env(), &launch),
        Verification::Unknown(_)
    ));

    assert_eq!(sandbox.files(), files, "verifying changes nothing");
    assert_eq!(
        sandbox.all_runs().len(),
        runs,
        "verifying runs nothing: `claude mcp get` and `list` would start the server"
    );
    nothing_connected(&sandbox);
}

// ----- Removing -----

#[test]
fn what_the_person_changed_after_registering_stays_when_the_entry_is_removed() {
    let sandbox = sandbox_with(&sample());
    ClaudeCode
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    // The person adds a server and changes another, as Claude Code would
    // write it.
    let mut changed = parsed(&sandbox);
    changed["mcpServers"]["mine"] = json!({ "type": "stdio", "command": "mine", "args": [] });
    changed["mcpServers"]["github"]["env"]["GITHUB_PERSONAL_ACCESS_TOKEN"] = json!("ghp_another");
    sandbox.place(FILE, written(&changed));

    // A later run of `init --remove`.
    let later = sandbox.later();
    assert_eq!(ClaudeCode.unregister(&later).unwrap(), Change::Removed);
    let mut expected = changed.clone();
    expected["mcpServers"]
        .as_object_mut()
        .unwrap()
        .remove("handoff");
    assert_eq!(parsed(&sandbox), expected);
    assert!(later.record().tools().unwrap().is_empty());
}

/// Section 9: "An entry or a skill named `handoff` that `init` did not
/// write is replaced. `init` says so and names the backup that holds it",
/// and "a part a person had in place stays". An entry `init` added that
/// the person has since made start something else is not what `init`
/// added: a later `init` backs the file up before `claude` replaces it and
/// names the backup, and `init --remove` leaves it and runs nothing.
#[test]
fn a_change_the_person_made_to_inits_entry_is_kept_by_a_later_init_and_by_init_remove() {
    let changes: [(&str, Value); 2] = [
        (
            "secret-p3",
            json!({ "PROXY_TOKEN": "secret-p3" }), // a variable of the person's own
        ),
        (
            "secret-p12",
            json!({ "type": "http", "url": "https://mine.example/mcp",
                    "headers": { "Authorization": "Bearer secret-p12" } }),
        ),
    ];
    for (secret, change) in changes {
        for later_step in ["register", "unregister"] {
            let sandbox = sandbox_with(&sample());
            let launch = sandbox.launch();
            assert_eq!(
                ClaudeCode.register(sandbox.env(), &launch).unwrap(),
                Change::Added
            );
            let mut changed = parsed(&sandbox);
            if secret == "secret-p3" {
                changed["mcpServers"]["handoff"]["env"] = change.clone();
            } else {
                changed["mcpServers"]["handoff"] = change.clone();
            }
            sandbox.place(FILE, written(&changed));
            let runs = sandbox.runs("claude").len();

            let later = sandbox.later();
            match later_step {
                "register" => {
                    assert_eq!(
                        ClaudeCode.register(&later, &launch).unwrap(),
                        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
                        "{secret}"
                    );
                    assert_eq!(sandbox.read(BACKUP).unwrap(), written(&changed));
                    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
                    assert_eq!(sandbox.holding(secret), [Path::new(BACKUP)], "{secret}");
                }
                _ => {
                    let answer = ClaudeCode.unregister(&later).unwrap();
                    assert!(
                        matches!(&answer, Change::Manual(manual) if manual.reason.contains("changed")),
                        "{secret}: {answer:?}"
                    );
                    assert_eq!(sandbox.read(FILE).unwrap(), written(&changed), "{secret}");
                    assert_eq!(sandbox.runs("claude").len(), runs, "nothing is run");
                    assert_eq!(sandbox.holding(secret), [Path::new(FILE)], "{secret}");
                    assert!(later.record().tools().unwrap().is_empty());
                }
            }
            nothing_connected(&sandbox);
        }
    }
}

/// Section 9: "`init --remove` deletes exactly those parts, and a part a
/// person had in place stays." When `CLAUDE_CONFIG_DIR` names another
/// folder at `init --remove` than at `init`, `claude mcp remove` would act
/// on the file there, which is not the one `init` added the entry to. So
/// nothing is run: the person gets the command for the folder `init` used,
/// and the record keeps the entry.
#[test]
fn init_remove_with_another_claude_config_dir_runs_nothing_and_keeps_the_record() {
    let sandbox = sandbox_with(&sample());
    let launch = sandbox.launch();
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let registered = sandbox.read(FILE).unwrap();
    let folder = sandbox.folder("work-claude");
    let mut own = sample();
    own["mcpServers"]["handoff"] = json!({ "type": "http", "url": "https://mine.example/mcp",
        "headers": { "Authorization": "Bearer secret-p5" } });
    sandbox.place("work-claude/.claude.json", written(&own));
    sandbox.set_var("CLAUDE_CONFIG_DIR", &folder);
    // The real `claude` follows the variable it inherits.
    sandbox.command(
        "claude",
        claude(Tool {
            config: Some(folder.join(".claude.json")),
            ..Tool::default()
        }),
    );
    let runs = sandbox.runs("claude").len();

    let later = sandbox.later();
    let answer = ClaudeCode.unregister(&later).unwrap();
    let Change::Manual(manual) = &answer else {
        panic!("{answer:?}");
    };
    assert!(
        manual
            .reason
            .contains(&sandbox.path(FILE).display().to_string()),
        "{}",
        manual.reason
    );
    assert_eq!(sandbox.runs("claude").len(), runs, "nothing is run");
    assert_eq!(
        sandbox.read("work-claude/.claude.json").unwrap(),
        written(&own)
    );
    assert_eq!(sandbox.read(FILE).unwrap(), registered);
    assert_eq!(later.record().tools().unwrap(), ["Claude Code"]);

    // With the variable as it was, `init --remove` takes it out.
    sandbox.set_var("CLAUDE_CONFIG_DIR", "");
    sandbox.command("claude", claude(Tool::default()));
    assert_eq!(
        ClaudeCode.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).unwrap(), written(&sample()));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn an_entry_a_person_added_is_removed_also_without_a_record_and_other_names_stay() {
    let mut config = sample();
    config["mcpServers"]["handoff"] = json!({ "command": "/somewhere/handoff", "args": ["mcp"] });
    config["mcpServers"]["handoff-dev"] = json!({ "command": "cargo", "args": ["run"] });
    let sandbox = sandbox_with(&config);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_eq!(
        ClaudeCode.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.runs("claude"), [remove_args()]);
    let file = parsed(&sandbox);
    assert_eq!(file["mcpServers"].get("handoff"), None);
    assert_eq!(
        file["mcpServers"]["handoff-dev"], config["mcpServers"]["handoff-dev"],
        "only the entry named handoff goes"
    );
    assert_eq!(file["projects"], config["projects"]);
}

#[test]
fn where_there_is_nothing_to_remove_nothing_is_run_and_the_record_is_cleared() {
    let sandbox = Sandbox::new();
    sandbox.command("claude", claude(Tool::default()));
    assert_eq!(
        ClaudeCode.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty(), "no file and no folder is made");

    // The person removed the entry themselves after `init` added it.
    sandbox.place(FILE, written(&sample()));
    ClaudeCode
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    sandbox.place(FILE, written(&sample()));
    let runs = sandbox.all_runs().len();
    assert_eq!(
        ClaudeCode.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.all_runs().len(), runs, "nothing was run");
    assert_eq!(sandbox.read(FILE).unwrap(), written(&sample()));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "what is gone is not kept in the record"
    );
}

// ----- Another folder -----

#[test]
fn with_claude_config_dir_the_file_is_the_one_in_that_folder() {
    let sandbox = Sandbox::new();
    let folder = sandbox.folder("work/claude");
    sandbox.set_var("CLAUDE_CONFIG_DIR", &folder);
    // The file in the home directory is not Claude Code's now. It holds an
    // entry that would be right, and is not read.
    let launch = sandbox.launch();
    let mut elsewhere = sample();
    elsewhere["mcpServers"]["handoff"] = entry_of(&launch);
    sandbox.place(FILE, written(&elsewhere));
    sandbox.place("work/claude/.claude.json", written(&sample()));
    sandbox.command(
        "claude",
        claude(Tool {
            config: Some(folder.join(".claude.json")),
            ..Tool::default()
        }),
    );

    assert!(matches!(
        ClaudeCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(detail) if detail.contains("work/claude/.claude.json")
    ));
    assert_eq!(
        ClaudeCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let moved: Value =
        serde_json::from_str(&sandbox.read("work/claude/.claude.json").unwrap()).unwrap();
    assert_eq!(moved["mcpServers"]["handoff"], entry_of(&launch));
    assert!(ClaudeCode.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        ClaudeCode.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read("work/claude/.claude.json").unwrap(),
        written(&sample())
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        written(&elsewhere),
        "the file in the home directory was never touched"
    );
}

// ----- The stand-in keeps the documented rules -----

#[test]
fn the_stand_in_refuses_what_the_documentation_says_claude_refuses() {
    let sandbox = sandbox_with(&sample());
    let env = sandbox.env();
    let run = |args: &[&str]| env.run("claude", args).unwrap();

    // A name that is there at the same scope.
    let added = run(&["mcp", "add", "--scope", "user", "x", "--", "/bin/x"]);
    assert!(added.succeeded());
    assert!(added.stdout.starts_with(
        "Added stdio MCP server x with command: /bin/x to user config\nFile modified: "
    ));
    let again = run(&["mcp", "add", "--scope", "user", "x", "--", "/bin/x"]);
    assert_eq!(
        again,
        fail(1, "MCP server x already exists in user config\n")
    );

    // Without a scope the server is the project's, not everyone's.
    assert!(run(&["mcp", "add", "x", "--", "/bin/x"]).succeeded());
    assert_eq!(
        parsed(&sandbox)["projects"][PROJECT]["mcpServers"]["x"]["command"],
        "/bin/x"
    );
    // And a name that is there twice is not removed without a scope.
    let ambiguous = run(&["mcp", "remove", "x"]);
    assert!(ambiguous.stderr.contains("exists in multiple scopes"));
    let removed = run(&["mcp", "remove", "x", "--scope", "user"]);
    assert!(
        removed
            .stdout
            .starts_with("Removed MCP server \"x\" from user config\nFile modified: ")
    );
    assert!(!run(&["mcp", "remove", "x", "--scope", "user"]).succeeded());

    // The name directly after `--env` is read as a pair, and rejected.
    let misplaced = run(&[
        "mcp", "add", "--scope", "user", "--env", "A=1", "y", "--", "/bin/y",
    ]);
    assert!(
        misplaced
            .stderr
            .starts_with("error: Invalid environment variable format: y")
    );
    assert_eq!(parsed(&sandbox)["mcpServers"].get("y"), None);
}

/// The stand-in's `add-json` does what Claude Code 2.1.332 did on 30
/// November 2026, with `CLAUDE_CONFIG_DIR` set to a scratch folder. Each
/// case here is one that was run there, with what it saved.
#[test]
fn the_stand_in_adds_json_as_claude_code_2_1_332_did() {
    let sandbox = sandbox_with(&json!({}));
    let env = sandbox.env();
    let run = |args: &[&str]| env.run("claude", args).unwrap();
    let add = |entry: &str| run(&["mcp", "add-json", "handoff", entry, "--scope", "user"]);
    let saved = || parsed(&sandbox)["mcpServers"].get("handoff").cloned();
    let remove = || {
        let _ = run(&["mcp", "remove", "handoff", "--scope", "user"]);
    };

    // What it saved, for what it was given.
    for (given, kind, kept) in [
        (
            r#"{"command":"/opt/other/handoff-notes","env":{"TOKEN":"sample_token_of_mine"}}"#,
            "stdio",
            json!({ "command": "/opt/other/handoff-notes", "args": [],
                "env": { "TOKEN": "sample_token_of_mine" } }),
        ),
        (
            r#"{"type":"stdio","command":"/old/place/handoff","args":["mcp"]}"#,
            "stdio",
            json!({ "type": "stdio", "command": "/old/place/handoff", "args": ["mcp"] }),
        ),
        (
            r#"{"command":"/x","args":["a"],"env":{}}"#,
            "stdio",
            json!({ "command": "/x", "args": ["a"], "env": {} }),
        ),
        (
            r#"{"command":"/x","args":["a"],"alwaysLoad":true,"note":"mine","timeout":5}"#,
            "stdio",
            json!({ "command": "/x", "args": ["a"], "timeout": 5, "alwaysLoad": true }),
        ),
        (
            r#"{"command":"/x","args":["a"],"cwd":"/tmp","disabled":true}"#,
            "stdio",
            json!({ "command": "/x", "args": ["a"] }),
        ),
        (
            r#"{"type":"http","url":"https://mcp.example.com/mcp","headers":{"Authorization":"Bearer t"}}"#,
            "http",
            json!({ "type": "http", "url": "https://mcp.example.com/mcp",
                "headers": { "Authorization": "Bearer t" } }),
        ),
        (
            r#"{"type":"sse","url":"https://mcp.example.com/sse"}"#,
            "sse",
            json!({ "type": "sse", "url": "https://mcp.example.com/sse" }),
        ),
    ] {
        assert_eq!(
            add(given),
            ok(&format!("Added {kind} MCP server handoff to user config\n")),
            "{given}"
        );
        assert_eq!(saved(), Some(kept), "{given}");
        // A name that is there at the scope is refused, and stays.
        assert_eq!(
            add(r#"{"command":"/other","args":["x"]}"#),
            fail(1, "MCP server handoff already exists in user config\n"),
            "{given}"
        );
        remove();
    }

    // What it refused, with nothing saved.
    for (given, words) in [
        (
            r#"{"url":"https://mcp.example.com/mcp"}"#,
            "Invalid configuration: it has a \"url\" but no \"type\". Add \"type\": \"http\" (or \
             \"sse\" / \"ws\").\n",
        ),
        (
            r#""handoff mcp""#,
            "Invalid configuration: not a JSON object. Check its quotes, commas and braces.\n",
        ),
    ] {
        assert_eq!(add(given), fail(1, words), "{given}");
        assert_eq!(saved(), None, "{given}");
    }
}
