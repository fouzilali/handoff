//! The OpenCode adapter on sample configuration files (section 9, Agent tool
//! adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.config/opencode/opencode.json` or `opencode.jsonc` in
//! it, shaped as the documentation of OpenCode 2 shapes one
//! (<https://opencode.ai/docs/config/>,
//! <https://opencode.ai/docs/mcp-servers/>, read on 2 December 2026). No
//! real OpenCode is run and no real configuration is read.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::opencode::{OpenCode, config_dir};
use handoff_cli::adapters::{Adapter, Change, Detection, Launch, Verification};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, ok,
};

/// OpenCode's folder, inside the home directory.
const FOLDER: &str = ".config/opencode";

/// Its two global files.
const JSON: &str = ".config/opencode/opencode.json";
const JSONC: &str = ".config/opencode/opencode.jsonc";

/// Their backups.
const JSON_BACKUP: &str = ".config/opencode/opencode.json.handoff-backup";
const JSONC_BACKUP: &str = ".config/opencode/opencode.jsonc.handoff-backup";

/// A global file with other settings and two servers, as the MCP page shows
/// them: a local one with a variable, and a remote one.
const OTHER_SERVERS: &str = r#"{
  "$schema": "https://opencode.ai/config.json",
  "model": "anthropic/claude-sonnet-5-5",
  "mcp": {
    "servers": {
      "everything": {
        "type": "local",
        "command": ["npx", "-y", "@modelcontextprotocol/server-everything"],
        "environment": {
          "MCP_API_KEY": "{env:MCP_API_KEY}"
        }
      },
      "context7": {
        "type": "remote",
        "url": "https://mcp.context7.com/mcp",
        "oauth": false,
        "headers": { "CONTEXT7_API_KEY": "{env:CONTEXT7_API_KEY}" }
      }
    }
  }
}
"#;

/// The same settings as a person writes JSONC by hand, as the
/// documentation's own examples do: comments, tabs, and commas after last
/// members.
const COMMENTED: &str = "{\n\t\"$schema\": \"https://opencode.ai/config.json\",\n\t// Use this \
model by default.\n\t\"model\": \"anthropic/claude-sonnet-5-5\",\n\t\"mcp\": {\n\t\t\"servers\": \
{\n\t\t\t/* local */\n\t\t\t\"everything\": {\n\t\t\t\t\"type\": \"local\",\n\t\t\t\t\"command\": \
[\"npx\", \"-y\", \"@modelcontextprotocol/server-everything\"], // pinned\n\t\t\t},\n\t\t},\n\t},\n}\n";

/// OpenCode 1's form, which OpenCode 2 still reads: a server directly under
/// `mcp`, with `enabled` and a timeout in milliseconds.
const OPENCODE_1: &str = r#"{
  "mcp": {
    "playwright": {
      "type": "local",
      "command": ["npx", "@playwright/mcp"],
      "enabled": true,
      "timeout": 30000
    }
  }
}
"#;

/// A string as JSON writes it.
fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// What OpenCode would read from a file: JSONC, read here by the parser of
/// the adapters.
fn parsed(sandbox: &Sandbox, file: &str) -> serde_json::Value {
    jsonc_to_json(&sandbox.read(file).unwrap())
}

/// A JSONC text as a value, its comments and commas after last members
/// taken out by the adapters' own parser.
fn jsonc_to_json(text: &str) -> serde_json::Value {
    use handoff_cli::adapters::json_file::{Dialect, Json, get};
    fn value_of(json: &Json) -> serde_json::Value {
        match json {
            Json::Null => serde_json::Value::Null,
            Json::Bool(flag) => serde_json::Value::Bool(*flag),
            Json::Number(text) => serde_json::from_str(text).unwrap(),
            Json::String(text) => serde_json::Value::String(text.clone()),
            Json::Array(elements) => elements.iter().map(value_of).collect(),
            Json::Object(members) => members
                .iter()
                .map(|(name, value)| (name.clone(), value_of(value)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
        }
    }
    let wrapped = format!("{{\"document\": {text}}}");
    value_of(
        &get(&wrapped, &["document"], Dialect::Jsonc)
            .unwrap()
            .unwrap(),
    )
}

/// The entry `init` writes for `launch`, as OpenCode's documentation shapes
/// a local server.
fn entry_of(launch: &Launch) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "type": "local",
        "command": launch.words(),
    });
    if !launch.env.is_empty() {
        entry["environment"] = launch
            .env
            .iter()
            .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    entry
}

/// The texts of [`OTHER_SERVERS`] that must stay as they are.
const KEPT: [&str; 5] = [
    "\"model\": \"anthropic/claude-sonnet-5-5\"",
    "\"everything\": {",
    "\"MCP_API_KEY\": \"{env:MCP_API_KEY}\"",
    "\"context7\": {",
    "\"headers\": { \"CONTEXT7_API_KEY\": \"{env:CONTEXT7_API_KEY}\" }",
];

// ----- Detecting -----

#[test]
fn opencode_is_found_by_its_command_or_by_its_folder() {
    let sandbox = Sandbox::new();
    assert_eq!(OpenCode.name(), "OpenCode");
    assert_eq!(OpenCode.detect(sandbox.env()), Detection::Absent);

    // A file of that name is not OpenCode's folder, and other tools'
    // folders beside it are not OpenCode.
    sandbox.folder(".config/amp");
    let file = sandbox.place(FOLDER, "not a folder");
    assert_eq!(OpenCode.detect(sandbox.env()), Detection::Absent);
    std::fs::remove_file(file).unwrap();

    let folder = sandbox.folder(FOLDER);
    assert_eq!(OpenCode.detect(sandbox.env()), Detection::Folder(folder));
    assert!(sandbox.files().is_empty(), "detecting creates nothing");
    assert_eq!(OpenCode.by_hand(sandbox.env(), &sandbox.launch()), None);

    let by_command = Sandbox::new();
    by_command.command("opencode", |_| ok(""));
    assert!(matches!(
        OpenCode.detect(by_command.env()),
        Detection::Command(path) if path.ends_with("opencode")
    ));
    assert!(by_command.all_runs().is_empty(), "finding it runs nothing");
}

/// Section 9: "OpenCode's source takes the folder that `OPENCODE_CONFIG_DIR`
/// names, else `opencode` in the folder `XDG_CONFIG_HOME` names, else
/// `~/.config/opencode`."
#[test]
fn the_folder_is_the_one_opencode_config_dir_or_xdg_config_home_names() {
    let sandbox = Sandbox::new();
    assert_eq!(
        config_dir(sandbox.env()),
        Some(sandbox.path(".config/opencode"))
    );

    sandbox.set_var("XDG_CONFIG_HOME", sandbox.path("xdg"));
    assert_eq!(
        config_dir(sandbox.env()),
        Some(sandbox.path("xdg/opencode"))
    );
    let xdg = sandbox.folder("xdg/opencode");
    assert_eq!(OpenCode.detect(sandbox.env()), Detection::Folder(xdg));

    sandbox.set_var("OPENCODE_CONFIG_DIR", sandbox.path("dotfiles/opencode"));
    assert_eq!(
        config_dir(sandbox.env()),
        Some(sandbox.path("dotfiles/opencode"))
    );
    assert_eq!(OpenCode.detect(sandbox.env()), Detection::Absent);

    // It is registered in that folder, and nowhere else.
    sandbox.place("dotfiles/opencode/opencode.json", OTHER_SERVERS);
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        OpenCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        parsed(&sandbox, "dotfiles/opencode/opencode.json")["mcp"]["servers"]["handoff"],
        entry_of(&launch)
    );
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert!(OpenCode.verify(sandbox.env(), &launch).is_registered());
}

/// Section 9: "A folder variable that is not an absolute path ... is not
/// followed: `init` prints the entry instead."
#[test]
fn a_folder_variable_that_is_not_an_absolute_path_is_not_followed() {
    for variable in ["OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME"] {
        let sandbox = Sandbox::new();
        sandbox.place(JSON, OTHER_SERVERS);
        sandbox.folder("relative");
        sandbox.set_var(variable, "relative");
        let before = sandbox.files();
        let launch = sandbox.launch();

        assert_eq!(config_dir(sandbox.env()), None, "{variable}");
        assert_eq!(OpenCode.detect(sandbox.env()), Detection::Absent);
        let Change::Manual(manual) = OpenCode.register(sandbox.env(), &launch).unwrap() else {
            panic!("{variable}: the entry is given to paste");
        };
        assert!(
            manual.reason.contains("is not an absolute path"),
            "{manual:?}"
        );
        assert!(manual.entry.contains("\"servers\": {"), "{manual:?}");
        assert!(
            manual.entry.contains(&quoted(&launch.command)),
            "{manual:?}"
        );
        assert!(matches!(
            OpenCode.verify(sandbox.env(), &launch),
            Verification::Unknown(_)
        ));
        assert!(matches!(
            OpenCode.unregister(sandbox.env()).unwrap(),
            Change::Manual(_)
        ));
        assert_eq!(sandbox.files(), before, "{variable}: nothing was changed");
        assert!(!sandbox.env().record().file().exists());
    }
}

/// Section 9: `init` "never runs `opencode`".
#[test]
fn no_command_of_opencode_is_ever_run() {
    let sandbox = Sandbox::new();
    sandbox.command("opencode", |_| ok(""));
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        OpenCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert!(OpenCode.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(OpenCode.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and nothing is started: {:?}",
        sandbox.all_runs()
    );
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_opencode_a_file_with_other_servers() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let created = acceptance_17(&sandbox, &OpenCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        sandbox.read(JSON_BACKUP),
        None,
        "the file is again what the backup held, so the backup is gone"
    );
    assert_eq!(sandbox.files().len(), 1);
}

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_opencode_in_later_runs() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let created = acceptance_17_in_later_runs(&sandbox, &OpenCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.files().len(), 1, "no backup is left");
}

/// The same, starting from a server of the person's own under the name
/// `handoff`. Section 9: it "is replaced. `init` says so and names the
/// backup that holds it. The record keeps what was replaced, and `init
/// --remove` puts it back in the place of what `init` wrote".
#[test]
fn e2e_17_opencode_over_a_server_of_the_persons_own_named_handoff() {
    let sandbox = Sandbox::new();
    let own = OTHER_SERVERS.replace(
        "      \"context7\": {",
        "      \"handoff\": {\n        \"type\": \"remote\",\n        \"url\": \
         \"https://handoff.example/mcp\",\n        \"headers\": { \"TOKEN\": \
         \"sample_token_of_mine\" }\n      },\n      \"context7\": {",
    );
    assert_ne!(own, OTHER_SERVERS);
    sandbox.place(JSON, &own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &OpenCode, &KEPT);
    assert_eq!(seen.backups, [Path::new(JSON_BACKUP)]);
    assert_eq!(seen.registered[Path::new(JSON_BACKUP)], own.as_bytes());
    assert_eq!(
        seen.removed[Path::new(JSON)],
        own.as_bytes(),
        "the person's own server, with its token, is in the place of the entry `init` wrote"
    );
    assert_eq!(seen.removed.keys().collect::<Vec<_>>(), [Path::new(JSON)]);
}

#[test]
fn the_entry_follows_the_other_servers_and_every_other_byte_stays() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        OpenCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let expected = OTHER_SERVERS.replace(
        "        \"headers\": { \"CONTEXT7_API_KEY\": \"{env:CONTEXT7_API_KEY}\" }\n      }\n",
        &format!(
            "        \"headers\": {{ \"CONTEXT7_API_KEY\": \"{{env:CONTEXT7_API_KEY}}\" }}\n      \
             }},\n      \"handoff\": {{\n        \"type\": \"local\",\n        \"command\": [{}, \
             \"mcp\"]\n      }}\n",
            quoted(&launch.command)
        ),
    );
    assert_ne!(expected, OTHER_SERVERS);
    assert_eq!(sandbox.read(JSON).unwrap(), expected);
}

/// Section 9: "`init` writes `{ "type": "local", "command": ["<path>",
/// "mcp"] }`, the program and its arguments in one list".
#[test]
fn the_entry_is_a_local_server_with_the_command_and_mcp_and_nothing_else() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let file = parsed(&sandbox, JSON);
    assert_eq!(
        file["mcp"]["servers"]["handoff"],
        serde_json::json!({
            "type": "local",
            "command": [sandbox.path(".handoff/bin/handoff"), "mcp"],
        }),
        "a path and `mcp`: no key, no hub and no variable"
    );
    let original = jsonc_to_json(OTHER_SERVERS);
    for other in ["everything", "context7"] {
        assert_eq!(
            file["mcp"]["servers"][other],
            original["mcp"]["servers"][other]
        );
    }
    assert_eq!(file["model"], original["model"]);
    assert_eq!(file["mcp"]["servers"].as_object().unwrap().len(), 3);
}

/// Section 9: "with `"environment": { "HANDOFF_HOME": "<folder>" }` for a
/// handoff folder that is not the default one".
#[test]
fn a_handoff_folder_that_is_not_the_default_one_is_carried_in_the_entrys_environment() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch_elsewhere();
    assert_eq!(launch.env.len(), 1);
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let file = parsed(&sandbox, JSON);
    assert_eq!(file["mcp"]["servers"]["handoff"], entry_of(&launch));
    assert_eq!(
        file["mcp"]["servers"]["handoff"]["environment"],
        serde_json::json!({ "HANDOFF_HOME": launch.env[0].1 }),
        "HANDOFF_HOME and nothing else"
    );
    assert!(file["mcp"]["servers"]["handoff"].get("env").is_none());
    assert!(OpenCode.verify(sandbox.env(), &launch).is_registered());
    // The entry for the default folder is another entry.
    assert!(matches!(
        OpenCode.verify(sandbox.env(), &sandbox.launch()),
        Verification::Different(_)
    ));
}

#[test]
fn e2e_17_opencode_a_jsonc_file_with_comments_tabs_and_commas_after_last_members() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, COMMENTED);
    let created = acceptance_17(
        &sandbox,
        &OpenCode,
        &[
            "// Use this model by default.",
            "/* local */",
            "// pinned",
            "\"everything\": {",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(COMMENTED));
}

#[test]
fn in_a_file_written_by_hand_the_entry_takes_the_files_tabs_and_commas() {
    let sandbox = Sandbox::new();
    sandbox.place(JSONC, COMMENTED);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let expected = COMMENTED.replace(
        "// pinned\n\t\t\t},\n",
        &format!(
            "// pinned\n\t\t\t}},\n\t\t\t\"handoff\": {{\n\t\t\t\t\"type\": \"local\",\n\t\t\t\t\
             \"command\": [{}, \"mcp\"]\n\t\t\t}},\n",
            quoted(&launch.command)
        ),
    );
    assert_eq!(sandbox.read(JSONC).unwrap(), expected);
}

/// OpenCode 2 reads OpenCode 1's form, and the two may stand side by side in
/// one file: "OpenCode recognizes mixed V1 and V2 members within `mcp`".
#[test]
fn e2e_17_opencode_a_file_in_opencode_1s_form() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OPENCODE_1);
    let created = acceptance_17(
        &sandbox,
        &OpenCode,
        &[
            "\"playwright\": {",
            "\"enabled\": true",
            "\"timeout\": 30000",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
    // Between the two, OpenCode 1's server and `init`'s stand side by side.
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let file = parsed(&sandbox, JSON);
    assert_eq!(file["mcp"]["playwright"]["enabled"], true);
    assert_eq!(file["mcp"]["servers"]["handoff"], entry_of(&launch));
}

#[test]
fn e2e_17_opencode_a_file_with_windows_line_endings_and_no_final_line_feed() {
    let sandbox = Sandbox::new();
    let windows = OTHER_SERVERS.trim_end().replace('\n', "\r\n");
    sandbox.place(JSON, &windows);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let registered = sandbox.read(JSON).unwrap();
    assert_eq!(
        registered.matches('\n').count(),
        registered.matches("\r\n").count(),
        "every line of the file ends as its lines did"
    );
    assert!(
        registered.ends_with('}'),
        "no line feed is added at the end"
    );
    OpenCode.unregister(sandbox.env()).unwrap();
    assert_eq!(sandbox.read(JSON).unwrap(), windows);

    let created = acceptance_17(&sandbox, &OpenCode, &["\"everything\": {"]);
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn e2e_17_opencode_a_file_on_one_line() {
    let sandbox = Sandbox::new();
    let one_line = r#"{"$schema":"https://opencode.ai/config.json","mcp":{"servers":{"everything":{"type":"local","command":["npx","-y","server-everything"]}}},"model":"anthropic/claude-sonnet-5-5"}"#;
    sandbox.place(JSON, one_line);
    let created = acceptance_17(
        &sandbox,
        &OpenCode,
        &[
            r#""everything":{"type":"local","command":["npx","-y","server-everything"]}"#,
            r#""model":"anthropic/claude-sonnet-5-5""#,
        ],
    );
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn e2e_17_opencode_a_file_without_servers() {
    for empty in [
        "{}",
        "{}\n",
        "{\n  \"$schema\": \"https://opencode.ai/config.json\"\n}\n",
        "{\"mcp\": {}}\n",
        "{\"mcp\": {\"servers\": {}}}\n",
        "{\n  \"mcp\": {\n    \"timeout\": { \"startup\": 45000 }\n  }\n}\n",
        // Comments and no servers.
        "{\n  // none yet\n  \"mcp\": {\n    \"servers\": {\n      // add them here\n    },\n  },\n}\n",
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(JSONC, empty);
        let created = acceptance_17(&sandbox, &OpenCode, &[]);
        assert!(created.is_empty(), "{empty:?}: {created:?}");
        assert_eq!(sandbox.read(JSONC).as_deref(), Some(empty));
    }
}

#[test]
fn e2e_17_opencode_an_empty_file() {
    for blank in ["", "\n", "  \r\n"] {
        let sandbox = Sandbox::new();
        sandbox.place(JSON, blank);
        let created = acceptance_17(&sandbox, &OpenCode, &[]);
        assert!(created.is_empty(), "{blank:?}: {created:?}");
        assert_eq!(sandbox.read(JSON).as_deref(), Some(blank));
    }
}

/// Section 9: "creates `opencode.json` when neither is there, as `opencode
/// mcp add --global` does", and "a file that did not exist does not exist".
#[test]
fn e2e_17_opencode_a_missing_file_is_created_and_does_not_exist_afterwards() {
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = Sandbox::new();
        sandbox.folder(FOLDER);
        let launch = sandbox.launch();
        assert!(matches!(
            OpenCode.verify(sandbox.env(), &launch),
            Verification::NotRegistered(detail) if detail.ends_with("opencode.json is not there")
        ));
        let created = check(&sandbox, &OpenCode, &[]);
        assert!(created.is_empty(), "{created:?}");
        assert!(sandbox.files().is_empty(), "no file and no backup");
        assert!(
            sandbox.path(FOLDER).is_dir(),
            "OpenCode's folder was there before, and stays"
        );
        assert!(!sandbox.env().record().file().exists(), "no record is left");

        assert_eq!(
            OpenCode.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        assert_eq!(
            parsed(&sandbox, JSON)["mcp"]["servers"]["handoff"],
            entry_of(&launch)
        );
        assert_eq!(
            sandbox.read(JSONC),
            None,
            "the file created is opencode.json"
        );
    }
}

/// OpenCode found by its command alone has no folder yet: `init` makes the
/// folders for the file, and `init --remove` takes them away again.
#[test]
fn e2e_17_opencode_found_by_its_command_alone_gets_its_folder_and_loses_it_again() {
    let sandbox = Sandbox::new();
    sandbox.command("opencode", |_| ok(""));
    let created = acceptance_17(&sandbox, &OpenCode, &[]);
    assert!(created.is_empty(), "{created:?}");
    assert!(
        sandbox.folders().is_empty(),
        "`.config` and `.config/opencode` go with the file: {:?}",
        sandbox.folders()
    );
    assert!(sandbox.all_runs().is_empty());
}

// ----- Two files -----

/// Section 9: "`init` edits `opencode.jsonc` when it is there and
/// `opencode.json` otherwise": OpenCode reads both, and what `opencode.jsonc`
/// says comes last.
#[test]
fn e2e_17_opencode_with_both_files_the_one_read_last_is_edited() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    sandbox.place(JSONC, COMMENTED);
    let created = acceptance_17(&sandbox, &OpenCode, &["// pinned"]);
    assert!(created.is_empty(), "{created:?}");

    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        parsed(&sandbox, JSONC)["mcp"]["servers"]["handoff"],
        entry_of(&launch)
    );
    assert_eq!(
        sandbox.read(JSON_BACKUP),
        None,
        "opencode.json was not touched"
    );
    assert!(sandbox.read(JSONC_BACKUP).is_some());
}

/// The server OpenCode takes is the one of the file it reads last. A right
/// one is not written again, also when it is in `opencode.json` and
/// `opencode.jsonc` names none.
#[test]
fn a_right_entry_in_the_file_opencode_takes_it_from_is_left_alone() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    // The person makes an `opencode.jsonc` beside it, without a server.
    sandbox.place(JSONC, "{\n  \"theme\": \"opencode\",\n}\n");
    let before = sandbox.files();
    assert_eq!(
        OpenCode.register(&sandbox.later(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.files(), before, "byte for byte");
    let Verification::Registered(detail) = OpenCode.verify(sandbox.env(), &launch) else {
        panic!("registered");
    };
    assert!(detail.contains("opencode.json starts"), "{detail}");

    // `init --remove` takes it from the file the record names.
    assert_eq!(
        OpenCode.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        sandbox.read(JSONC).as_deref(),
        Some("{\n  \"theme\": \"opencode\",\n}\n")
    );
}

/// When `opencode.jsonc` comes to hold a server of the person's own named
/// `handoff`, it is the one OpenCode takes. A later `init` takes `init`'s
/// entry out of `opencode.json` first, and puts its own in the place of the
/// person's in `opencode.jsonc`, so that the record names one file.
#[test]
fn an_entry_moves_to_the_file_opencode_reads_last_and_comes_out_of_the_other() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let theirs = "{\n  \"mcp\": {\n    \"servers\": {\n      \"handoff\": { \"type\": \"remote\", \
                  \"url\": \"https://mine.example/mcp\" }\n    }\n  }\n}\n";
    sandbox.place(JSONC, theirs);
    assert!(matches!(
        OpenCode.verify(sandbox.env(), &launch),
        Verification::Different(_)
    ));

    let replaced = OpenCode.register(&sandbox.later(), &launch).unwrap();
    assert_eq!(
        replaced,
        Change::ReplacedAfterBackup(vec![sandbox.path(JSONC_BACKUP)])
    );
    assert_eq!(
        sandbox.read(JSON).as_deref(),
        Some(OTHER_SERVERS),
        "`init`'s entry is out of opencode.json"
    );
    assert_eq!(sandbox.read(JSON_BACKUP), None);
    assert_eq!(
        parsed(&sandbox, JSONC)["mcp"]["servers"]["handoff"],
        entry_of(&launch)
    );
    assert!(OpenCode.verify(sandbox.env(), &launch).is_registered());

    assert_eq!(
        OpenCode.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(JSONC).as_deref(), Some(theirs));
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.files().len(), 2, "no backup is left");
}

// ----- OpenCode 1's place -----

/// Section 9: "where the file `init` edits has a server named `handoff`
/// directly under `mcp` that does not start `<cmd>`, `init` changes nothing
/// and prints the entry to paste". One that does start it is right.
#[test]
fn a_server_named_handoff_in_opencode_1s_place_is_left_to_the_person() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let other = "{\n  \"mcp\": {\n    \"handoff\": {\n      \"type\": \"local\",\n      \
                 \"command\": [\"/old/handoff\", \"mcp\"],\n      \"enabled\": true\n    }\n  \
                 }\n}\n";
    sandbox.place(JSON, other);
    assert!(matches!(
        OpenCode.verify(sandbox.env(), &launch),
        Verification::Different(detail) if detail.contains("it starts /old/handoff mcp")
    ));
    let Change::Manual(manual) = OpenCode.register(sandbox.env(), &launch).unwrap() else {
        panic!("left to the person");
    };
    assert!(
        manual.reason.contains("where OpenCode 1 keeps it"),
        "{manual:?}"
    );
    assert!(manual.entry.contains("\"servers\": {"), "{manual:?}");
    assert_eq!(sandbox.read(JSON).as_deref(), Some(other));
    assert_eq!(sandbox.files().len(), 1, "no backup");
    assert!(!sandbox.env().record().file().exists(), "nothing recorded");

    // A server there that starts this handoff is right as it is.
    let right = format!(
        "{{\"mcp\": {{\"handoff\": {{\"type\": \"local\", \"command\": [{}, \"mcp\"], \
         \"enabled\": true}}}}}}\n",
        quoted(&launch.command)
    );
    sandbox.place(JSON, &right);
    assert_eq!(
        OpenCode.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(JSON).as_deref(), Some(right.as_str()));
    assert!(OpenCode.verify(sandbox.env(), &launch).is_registered());
}

/// OpenCode 2 takes `mcp.servers` for a server of OpenCode 1 when it has a
/// server's `type`. Such a file is not edited.
#[test]
fn a_server_of_opencode_1_named_servers_is_left_alone() {
    let sandbox = Sandbox::new();
    let odd = "{\"mcp\": {\"servers\": {\"type\": \"local\", \"command\": [\"servers-mcp\"]}}}\n";
    sandbox.place(JSON, odd);
    let launch = sandbox.launch();
    assert!(matches!(
        OpenCode.register(sandbox.env(), &launch).unwrap(),
        Change::Manual(_)
    ));
    assert!(matches!(
        OpenCode.verify(sandbox.env(), &launch),
        Verification::Unknown(_)
    ));
    assert_eq!(sandbox.read(JSON).as_deref(), Some(odd));
    // A server named `type` under `mcp.servers` is only a server.
    let named_type = "{\"mcp\": {\"servers\": {\"type\": {\"type\": \"local\", \"command\": \
                      [\"t\"]}}}}\n";
    sandbox.place(JSON, named_type);
    assert_eq!(
        OpenCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
}

// ----- An entry that is there already -----

/// Section 9: "`disabled`, `codemode`, `timeout`, `protocol` and `pool` say
/// how OpenCode uses the server and leave it right. An entry the person
/// turned off with `"disabled": true` stays off, and `doctor` says so."
#[test]
fn what_the_person_set_on_the_entry_leaves_it_right_and_doctor_says_when_it_is_off() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let ours = format!("\"command\": [{}", quoted(&launch.command));
    let with_more = sandbox.read(JSON).unwrap().replace(
        &ours,
        &format!(
            "\"disabled\": true,\n        \"codemode\": false,\n        \"timeout\": {{ \
             \"startup\": 45000 }},\n        \"protocol\": \"legacy\",\n        {ours}"
        ),
    );
    assert_eq!(with_more.matches("\"disabled\": true").count(), 1);
    sandbox.place(JSON, &with_more);
    assert_eq!(
        OpenCode.register(&sandbox.later(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(JSON).unwrap(), with_more, "left as it is");
    let Verification::Registered(detail) = OpenCode.verify(sandbox.env(), &launch) else {
        panic!("registered");
    };
    assert!(
        detail.ends_with(", where the server is turned off (`disabled`)"),
        "{detail}"
    );
    // And it is still `init`'s to take out.
    assert_eq!(
        OpenCode.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(JSON).as_deref(), Some(OTHER_SERVERS));
}

/// An entry that starts the server in a folder of its own, or with other
/// variables, is another entry: the session's working directory and the
/// handoff folder are what `init` sets.
#[test]
fn an_entry_with_a_folder_or_variables_of_its_own_is_another_entry() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    for (member, said) in [
        ("\"cwd\": \"/tmp\"", "a folder of its own (`cwd`)"),
        (
            "\"environment\": { \"HANDOFF_HOME\": \"/srv/handoff\" }",
            "other environment variables",
        ),
    ] {
        let theirs = format!(
            "{{\"mcp\": {{\"servers\": {{\"handoff\": {{\"type\": \"local\", \"command\": [{}, \
             \"mcp\"], {member}}}}}}}}}\n",
            quoted(&launch.command)
        );
        sandbox.place(JSON, &theirs);
        assert!(matches!(
            OpenCode.verify(sandbox.env(), &launch),
            Verification::Different(detail) if detail.contains(said)
        ));
    }
}

/// Section 9: "A part that the record names is `init`'s while every member
/// `init` wrote is there with the same value and it sets the same
/// variables." OpenCode keeps the variables in `environment`: one a person
/// adds there makes the entry theirs, and `init --remove` leaves it.
#[test]
fn a_variable_the_person_adds_makes_the_entry_theirs() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let changed = sandbox.read(JSON).unwrap().replace(
        "\"handoff\": {\n        \"type\": \"local\",",
        "\"handoff\": {\n        \"type\": \"local\",\n        \"environment\": { \"DEBUG\": \"1\" \
         },",
    );
    assert_eq!(changed.matches("DEBUG").count(), 1);
    sandbox.place(JSON, &changed);
    let Change::Manual(manual) = OpenCode.unregister(&sandbox.later()).unwrap() else {
        panic!("left to the person");
    };
    assert!(manual.reason.contains("was changed since"), "{manual:?}");
    assert_eq!(sandbox.read(JSON).unwrap(), changed, "left as it is");
    assert!(
        !sandbox
            .later()
            .record()
            .tools()
            .unwrap()
            .contains(&"OpenCode".to_owned()),
        "and forgotten"
    );
}

// ----- A file that cannot be parsed -----

#[test]
fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_entry_is_given_to_paste() {
    for broken in [
        "{ \"mcp\": ",
        "{ \"mcp\": { \"servers\": {} }, \"mcp\": {} }",
        "not json",
        "// a comment and no value\n",
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(JSONC, broken);
        let launch = sandbox.launch();
        let Change::Manual(manual) = OpenCode.register(sandbox.env(), &launch).unwrap() else {
            panic!("{broken:?}: left to the person");
        };
        assert_eq!(manual.place, sandbox.path(JSONC).display().to_string());
        assert!(
            manual.entry.contains(&quoted(&launch.command)),
            "{manual:?}"
        );
        assert_eq!(sandbox.read(JSONC).as_deref(), Some(broken));
        assert_eq!(sandbox.files().len(), 1, "{broken:?}: no backup");
        assert!(matches!(
            OpenCode.verify(sandbox.env(), &launch),
            Verification::Unknown(detail) if detail.contains("cannot be read")
        ));
    }
}

/// When the file OpenCode reads last cannot be parsed here, nothing else is
/// looked at: OpenCode's own reader may find a server in it that takes the
/// place of a right one in `opencode.json`.
#[test]
fn an_unreadable_opencode_jsonc_is_left_to_the_person_whatever_opencode_json_holds() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();
    let broken = "{ \"mcp\": { \"servers\": { \"handoff\": ";
    sandbox.place(JSONC, broken);
    let before = sandbox.files();
    let Change::Manual(manual) = OpenCode.register(&sandbox.later(), &launch).unwrap() else {
        panic!("left to the person");
    };
    assert_eq!(manual.place, sandbox.path(JSONC).display().to_string());
    assert_eq!(sandbox.files(), before, "nothing was changed");
    assert!(matches!(
        OpenCode.verify(sandbox.env(), &launch),
        Verification::Unknown(_)
    ));
}

// ----- Taking it out where it was written -----

/// Section 9: "`init --remove` takes each part from the file the record
/// names, also when a folder variable names another folder now."
#[test]
fn init_remove_takes_the_entry_from_the_folder_it_was_written_to() {
    let sandbox = Sandbox::new();
    sandbox.place("first/opencode.json", OTHER_SERVERS);
    sandbox.place("second/opencode.json", OTHER_SERVERS);
    sandbox.set_var("OPENCODE_CONFIG_DIR", sandbox.path("first"));
    let launch = sandbox.launch();
    OpenCode.register(sandbox.env(), &launch).unwrap();

    sandbox.set_var("OPENCODE_CONFIG_DIR", sandbox.path("second"));
    assert_eq!(
        OpenCode.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read("first/opencode.json").as_deref(),
        Some(OTHER_SERVERS)
    );
    assert_eq!(
        sandbox.read("second/opencode.json").as_deref(),
        Some(OTHER_SERVERS)
    );
    assert_eq!(sandbox.files().len(), 2, "no backup is left");

    // Also when the variable is now one that is not followed.
    let moved = Sandbox::new();
    moved.place(JSON, OTHER_SERVERS);
    OpenCode.register(moved.env(), &moved.launch()).unwrap();
    moved.set_var("XDG_CONFIG_HOME", "relative");
    assert_eq!(
        OpenCode.unregister(&moved.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(moved.read(JSON).as_deref(), Some(OTHER_SERVERS));
}

/// Before the file is replaced it is read again. What OpenCode or the
/// person saved in that moment is kept: the entry is put into the file as
/// it is then.
#[test]
fn what_is_saved_while_init_edits_the_file_is_kept() {
    let sandbox = Sandbox::new();
    sandbox.place(JSON, OTHER_SERVERS);
    let file = sandbox.path(JSON);
    let saved_once = std::sync::atomic::AtomicBool::new(false);
    let env = sandbox.pausing(move |path| {
        if path == file && !saved_once.swap(true, std::sync::atomic::Ordering::SeqCst) {
            std::fs::write(
                path,
                OTHER_SERVERS.replace("claude-sonnet-5-5", "claude-opus-5"),
            )
            .unwrap();
        }
    });
    let launch = sandbox.launch();
    assert_eq!(OpenCode.register(&env, &launch).unwrap(), Change::Added);
    let file = parsed(&sandbox, JSON);
    assert_eq!(
        file["model"], "anthropic/claude-opus-5",
        "what was saved stays"
    );
    assert_eq!(file["mcp"]["servers"]["handoff"], entry_of(&launch));
}
