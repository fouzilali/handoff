//! The Muse Code adapter on sample settings files (section 9, Agent tool
//! adapters; section 12, acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.config/muse/settings.json` in it. `init` edits that
//! file. A stand-in for `muse` on the sandbox's `PATH` is there only to show
//! that it is never run. No real Muse Code is run and no real settings are
//! read.
//!
//! The samples are shaped as Muse Code's documentation of 2 December 2026
//! shapes its settings (<https://dev.meta.ai/docs/muse-code/configuration>,
//! <https://dev.meta.ai/docs/muse-code/extending>): `"schema_version": 1`,
//! and servers in the `mcp_servers` block, each with a `transport`.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::muse_code::MuseCode;
use handoff_cli::adapters::{Adapter, Change, Detection, Launch, Verification};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, fail,
};

/// Muse Code's settings, inside the home directory.
const FILE: &str = ".config/muse/settings.json";

/// Their backup.
const BACKUP: &str = ".config/muse/settings.json.handoff-backup";

/// Settings with other servers, other settings and a comment.
const SETTINGS: &str = r#"{
  "schema_version": 1,
  "tools": {
    "web_search": { "mode": "off" }
  },
  // Servers for every project.
  "mcp_servers": {
    "my-tools": { "transport": "stdio", "command": "my-mcp-server", "args": [] },
    "docs": {
      "transport": "streamable_http",
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" },
      "mode": "optional"
    }
  },
  "telemetry": { "enabled": false }
}
"#;

/// What must be in the file as often after every change as before.
const KEPT: [&str; 6] = [
    "\"schema_version\": 1",
    "\"web_search\": { \"mode\": \"off\" }",
    "// Servers for every project.",
    "\"my-tools\": { \"transport\": \"stdio\", \"command\": \"my-mcp-server\", \"args\": [] }",
    "\"Authorization\": \"Bearer ${DOCS_TOKEN}\"",
    "\"telemetry\": { \"enabled\": false }",
];

/// A sandbox with `content` as Muse Code's settings, and a stand-in for
/// `muse` that fails the test if it is ever run.
fn sandbox_with(content: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, content);
    sandbox.command("muse", |_| fail(1, "muse must not be run"));
    sandbox
}

/// No command of Muse Code was run.
fn nothing_was_run(sandbox: &Sandbox) {
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and nothing is started: {:?}",
        sandbox.all_runs()
    );
}

/// The member at `path` of the settings, read as JSON with comments.
fn member(sandbox: &Sandbox, file: &str, path: &[&str]) -> Option<serde_json::Value> {
    use handoff_cli::adapters::json_file::{self, Dialect};
    let text = sandbox.read(file)?;
    let found = json_file::get(&text, path, Dialect::Jsonc).unwrap()?;
    let mut compact = String::new();
    // Through serde_json, to compare with `json!` values.
    compact.push_str(&json_file::document(&["v"], &found));
    serde_json::from_str::<serde_json::Value>(&compact)
        .ok()
        .and_then(|value| value.get("v").cloned())
}

/// The entry `init` writes for `launch`: a stdio server, as the
/// documentation shapes one.
fn entry_of(launch: &Launch) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "transport": "stdio",
        "command": launch.command,
        "args": launch.args,
    });
    if !launch.env.is_empty() {
        entry["env"] = launch
            .env
            .iter()
            .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    entry
}

// ----- Detecting -----

#[test]
fn muse_code_is_found_by_its_command_or_by_its_folder() {
    let sandbox = Sandbox::new();
    assert_eq!(MuseCode.name(), "Muse Code");
    assert_eq!(MuseCode.detect(sandbox.env()), Detection::Absent);

    // `~/.config` alone is not Muse Code's.
    sandbox.folder(".config/amp");
    assert_eq!(MuseCode.detect(sandbox.env()), Detection::Absent);

    let folder = sandbox.folder(".config/muse");
    assert_eq!(MuseCode.detect(sandbox.env()), Detection::Folder(folder));

    sandbox.command("muse", |_| fail(1, "muse must not be run"));
    assert!(matches!(
        MuseCode.detect(sandbox.env()),
        Detection::Command(path) if path.ends_with("muse")
    ));
    assert_eq!(MuseCode.by_hand(sandbox.env(), &sandbox.launch()), None);
    nothing_was_run(&sandbox);
}

#[test]
fn the_folder_xdg_config_home_names_holds_muse_codes_folder() {
    let sandbox = Sandbox::new();
    sandbox.folder(".config/muse");
    let config = sandbox.folder("xdg");
    sandbox.set_var("XDG_CONFIG_HOME", config.as_os_str());
    // `~/.config/muse` is not Muse Code's folder while the variable names
    // another.
    assert_eq!(MuseCode.detect(sandbox.env()), Detection::Absent);
    let folder = sandbox.folder("xdg/muse");
    assert_eq!(MuseCode.detect(sandbox.env()), Detection::Folder(folder));

    sandbox.set_var("XDG_CONFIG_HOME", "xdg");
    assert_eq!(MuseCode.detect(sandbox.env()), Detection::Absent);
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_muse_code_settings_with_other_servers_and_a_comment() {
    let sandbox = sandbox_with(SETTINGS);
    let created = acceptance_17(&sandbox, &MuseCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    assert_eq!(sandbox.read(BACKUP), None, "no backup is left");
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_muse_code_in_later_runs() {
    let sandbox = sandbox_with(SETTINGS);
    let created = acceptance_17_in_later_runs(&sandbox, &MuseCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS));
    assert_eq!(sandbox.files().len(), 1, "no backup is left");
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_muse_code_over_a_server_of_the_persons_own_named_handoff() {
    let own = SETTINGS.replace(
        "    \"docs\": {",
        "    \"handoff\": { \"transport\": \"stdio\", \"command\": \"/opt/other/handoff-notes\", \
         \"env\": { \"TOKEN\": \"sample_token_of_mine\" } },\n    \"docs\": {",
    );
    assert_ne!(own, SETTINGS);
    let sandbox = sandbox_with(&own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, &MuseCode, &KEPT);
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert_eq!(
        seen.removed[Path::new(FILE)],
        own.as_bytes(),
        "the person's own server is back in the place of the entry `init` wrote"
    );
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_muse_code_settings_without_servers() {
    let text = "{\n  \"schema_version\": 1,\n  \"telemetry\": { \"enabled\": false }\n}\n";
    let sandbox = sandbox_with(text);
    let created = acceptance_17(&sandbox, &MuseCode, &["\"telemetry\""]);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(text));
}

#[test]
fn e2e_17_muse_code_settings_with_windows_line_endings_and_no_final_line_feed() {
    let text = SETTINGS.trim_end().replace('\n', "\r\n");
    let sandbox = sandbox_with(&text);
    let created = acceptance_17(&sandbox, &MuseCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE), Some(text));
}

/// Section 9: "A file that `init` creates holds it beside the entry, and
/// `init --remove` deletes that file again when it holds nothing else."
#[test]
fn e2e_17_muse_code_missing_settings_are_created_with_schema_version_1_and_go_again() {
    let sandbox = Sandbox::new();
    sandbox.command("muse", |_| fail(1, "muse must not be run"));
    let launch = sandbox.launch();
    assert_eq!(
        MuseCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        member(&sandbox, FILE, &["schema_version"]),
        Some(serde_json::json!(1)),
        "Muse Code fails every command without it"
    );
    assert_eq!(
        member(&sandbox, FILE, &["mcp_servers", "handoff"]),
        Some(entry_of(&launch))
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "{{\n  \"schema_version\": 1,\n  \"mcp_servers\": {{\n    \"handoff\": {{\n      \
             \"transport\": \"stdio\",\n      \"command\": {},\n      \"args\": [\"mcp\"]\n    \
             }}\n  }}\n}}\n",
            serde_json::Value::String(launch.command.clone())
        )
    );
    assert_eq!(sandbox.read(BACKUP), None, "there was nothing to back up");

    let created = {
        // The rest of acceptance test 17 from here: a second `init` and
        // `init --remove`, each a run of its own.
        assert_eq!(
            MuseCode.register(&sandbox.later(), &launch).unwrap(),
            Change::AlreadyRight
        );
        assert_eq!(
            MuseCode.unregister(&sandbox.later()).unwrap(),
            Change::Removed
        );
        sandbox.files()
    };
    assert!(created.is_empty(), "{created:?}");
    assert!(sandbox.folders().is_empty(), "{:?}", sandbox.folders());
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_eq!(
        MuseCode.unregister(&sandbox.later()).unwrap(),
        Change::NothingToRemove
    );
    nothing_was_run(&sandbox);
}

#[test]
fn e2e_17_muse_code_the_folder_that_xdg_config_home_names() {
    let sandbox = Sandbox::new();
    sandbox.place("xdg/muse/settings.json", SETTINGS);
    sandbox.place(FILE, SETTINGS);
    sandbox.set_var("XDG_CONFIG_HOME", sandbox.path("xdg").as_os_str());
    let created = acceptance_17(&sandbox, &MuseCode, &KEPT);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(
        sandbox.read("xdg/muse/settings.json").as_deref(),
        Some(SETTINGS)
    );
    let launch = sandbox.launch();
    MuseCode.register(sandbox.env(), &launch).unwrap();
    assert_eq!(
        sandbox.read(FILE).as_deref(),
        Some(SETTINGS),
        "`~/.config/muse` is not looked at"
    );
    assert_eq!(
        member(
            &sandbox,
            "xdg/muse/settings.json",
            &["mcp_servers", "handoff"]
        ),
        Some(entry_of(&launch))
    );
}

// ----- What is written, and what is not -----

#[test]
fn the_entry_is_a_stdio_server_with_the_command_and_mcp_and_nothing_else() {
    let sandbox = sandbox_with(SETTINGS);
    let launch = sandbox.launch();
    assert_eq!(
        MuseCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        member(&sandbox, FILE, &["mcp_servers", "handoff"]),
        Some(serde_json::json!({
            "transport": "stdio",
            "command": sandbox.path(".handoff/bin/handoff"),
            "args": ["mcp"],
        })),
        "a path and `mcp`: no mode, no key, no hub and no variable"
    );
    assert_eq!(member(&sandbox, FILE, &["mcpServers"]), None);

    let elsewhere = sandbox_with(SETTINGS);
    let launch = elsewhere.launch_elsewhere();
    MuseCode.register(elsewhere.env(), &launch).unwrap();
    assert_eq!(
        member(&elsewhere, FILE, &["mcp_servers", "handoff"]),
        Some(entry_of(&launch))
    );
    assert!(MuseCode.verify(elsewhere.env(), &launch).is_registered());
    assert!(matches!(
        MuseCode.verify(elsewhere.env(), &elsewhere.launch()),
        Verification::Different(_)
    ));
}

#[test]
fn settings_without_schema_version_1_are_left_untouched_and_the_entry_is_given_to_paste() {
    for text in [
        "{\n  \"mcp_servers\": {}\n}\n",
        "{\n  \"schema_version\": 2,\n  \"mcp_servers\": {}\n}\n",
        "{\n  \"schema_version\": \"1\"\n}\n",
        "",
        "{ not json",
    ] {
        let sandbox = sandbox_with(text);
        let launch = sandbox.launch();
        let Change::Manual(manual) = MuseCode.register(sandbox.env(), &launch).unwrap() else {
            panic!("{text:?} is not edited");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert!(
            manual.reason.contains("schema_version") || manual.reason.contains("not valid JSON"),
            "{text:?}: {}",
            manual.reason
        );
        let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(pasted["schema_version"], serde_json::json!(1));
        assert_eq!(pasted["mcp_servers"]["handoff"], entry_of(&launch));
        assert_eq!(sandbox.read(FILE).as_deref(), Some(text), "untouched");
        assert_eq!(sandbox.read(BACKUP), None);
        assert!(
            matches!(
                MuseCode.verify(sandbox.env(), &launch),
                Verification::Unknown(_)
            ),
            "{text:?}"
        );
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

#[test]
fn a_handoff_folder_whose_path_holds_a_dollar_sign_is_left_to_the_person() {
    let sandbox = sandbox_with(SETTINGS);
    let launch = Launch {
        command: "/srv/hand$off/bin/handoff".to_owned(),
        args: vec!["mcp".to_owned()],
        env: vec![("HANDOFF_HOME".to_owned(), "/srv/hand$off".to_owned())],
    };
    let Change::Manual(manual) = MuseCode.register(sandbox.env(), &launch).unwrap() else {
        panic!("Muse Code would change the entry");
    };
    assert!(manual.reason.contains("`$`"), "{}", manual.reason);
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS), "untouched");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn an_xdg_config_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    let sandbox = sandbox_with(SETTINGS);
    sandbox.set_var("XDG_CONFIG_HOME", ".config");
    let launch = sandbox.launch();
    let before = sandbox.files();
    let Change::Manual(manual) = MuseCode.register(sandbox.env(), &launch).unwrap() else {
        panic!("the folder cannot be told");
    };
    assert!(
        manual.reason.contains("XDG_CONFIG_HOME"),
        "{}",
        manual.reason
    );
    assert!(matches!(
        MuseCode.verify(sandbox.env(), &launch),
        Verification::Unknown(_)
    ));
    assert!(matches!(
        MuseCode.unregister(sandbox.env()).unwrap(),
        Change::Manual(_)
    ));
    assert_eq!(sandbox.files(), before);
}

#[test]
fn init_remove_takes_the_entry_from_the_settings_the_record_names() {
    for named in ["xdg", "relative"] {
        let sandbox = sandbox_with(SETTINGS);
        sandbox.place("xdg/muse/settings.json", SETTINGS);
        let launch = sandbox.launch();
        assert_eq!(
            MuseCode.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        let value = if named == "xdg" {
            sandbox.path(named).into_os_string()
        } else {
            named.into()
        };
        sandbox.set_var("XDG_CONFIG_HOME", value);
        assert_eq!(
            MuseCode.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{named}"
        );
        assert_eq!(sandbox.read(FILE).as_deref(), Some(SETTINGS), "{named}");
        assert_eq!(
            sandbox.read("xdg/muse/settings.json").as_deref(),
            Some(SETTINGS),
            "{named}"
        );
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

// ----- What is right -----

#[test]
fn an_entry_that_is_right_is_left_alone_whatever_else_the_person_set_for_it() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let command = serde_json::Value::String(launch.command.clone());
    for right in [
        format!("{{\"transport\": \"stdio\", \"command\": {command}, \"args\": [\"mcp\"]}}"),
        format!(
            "{{\"args\": [\"mcp\"], \"mode\": \"optional\", \"enabled\": false, \"command\": \
             {command}, \"transport\": \"stdio\", \"framing\": \"newline\"}}"
        ),
    ] {
        let text = format!(
            "{{\n  \"schema_version\": 1,\n  \"mcp_servers\": {{\n    \"handoff\": {right}\n  \
             }}\n}}\n"
        );
        sandbox.place(FILE, &text);
        assert_eq!(
            MuseCode.register(sandbox.env(), &launch).unwrap(),
            Change::AlreadyRight,
            "{right}"
        );
        assert_eq!(sandbox.read(FILE), Some(text), "byte for byte");
        assert!(MuseCode.verify(sandbox.env(), &launch).is_registered());
    }
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn an_entry_without_the_stdio_transport_is_another_entry() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let command = serde_json::Value::String(launch.command.clone());
    for other in [
        format!("{{\"command\": {command}, \"args\": [\"mcp\"]}}"),
        format!(
            "{{\"transport\": \"streamable_http\", \"command\": {command}, \"args\": [\"mcp\"]}}"
        ),
        format!("{{\"transport\": \"stdio\", \"command\": {command}, \"args\": []}}"),
    ] {
        let text = format!(
            "{{\n  \"schema_version\": 1,\n  \"mcp_servers\": {{\n    \"handoff\": {other}\n  \
             }}\n}}\n"
        );
        sandbox.place(FILE, &text);
        assert!(
            matches!(
                MuseCode.verify(sandbox.env(), &launch),
                Verification::Different(_)
            ),
            "{other}"
        );
    }
}

/// Section 9: "The settings also accept the key `mcpServers`, and `init`
/// and `doctor` look at `mcp_servers` alone, the key the documentation
/// names."
#[test]
fn a_server_under_mcp_servers_written_the_other_way_is_not_looked_at() {
    let text = "{\n  \"schema_version\": 1,\n  \"mcpServers\": {\n    \"handoff\": { \
                \"command\": \"/opt/other/handoff\", \"args\": [\"mcp\"] }\n  }\n}\n";
    let sandbox = sandbox_with(text);
    let launch = sandbox.launch();
    assert!(matches!(
        MuseCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));
    assert_eq!(
        MuseCode.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        member(&sandbox, FILE, &["mcpServers", "handoff", "command"]),
        Some(serde_json::json!("/opt/other/handoff")),
        "the other key is the person's, and stays"
    );
    assert_eq!(
        MuseCode.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(text));
}

#[test]
fn verify_says_where_it_looked_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let file = sandbox.path(FILE);
    assert_eq!(
        MuseCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!("{} is not there", file.display()))
    );
    sandbox.place(FILE, SETTINGS);
    assert_eq!(
        MuseCode.verify(sandbox.env(), &launch),
        Verification::NotRegistered(format!("{} has no server named handoff", file.display()))
    );
    MuseCode.register(sandbox.env(), &launch).unwrap();
    let before = sandbox.files();
    assert_eq!(
        MuseCode.verify(sandbox.env(), &launch),
        Verification::Registered(format!(
            "{} starts {}",
            file.display(),
            launch.command_line()
        ))
    );
    assert_eq!(sandbox.files(), before);
}
