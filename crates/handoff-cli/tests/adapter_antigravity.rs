//! The Antigravity adapter on sample configuration files (section 9, Agent
//! tool adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.gemini/config/mcp_config.json` in it. No real
//! Antigravity is run and no real configuration is read.
//!
//! Antigravity shares the folder `~/.gemini` with Gemini CLI, whose own
//! file is `~/.gemini/settings.json`. Several tests here put that file in
//! the sandbox too, to show that this adapter never takes Gemini CLI for
//! Antigravity and never touches its file.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::antigravity::Antigravity;
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Launch, Verification};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, ok,
};

/// Antigravity's file, inside the home directory.
const FILE: &str = ".gemini/config/mcp_config.json";

/// Its backup.
const BACKUP: &str = ".gemini/config/mcp_config.json.handoff-backup";

/// Gemini CLI's file, which is not Antigravity's.
const GEMINI_FILE: &str = ".gemini/settings.json";

/// What a Gemini CLI user has in it.
const GEMINI_SETTINGS: &str = "{\n  \"mcpServers\": {\n    \"github\": {\n      \"command\": \
                               \"npx\"\n    }\n  }\n}";

/// A file with a local and a remote server, as the example of Antigravity's
/// documentation has them.
const OTHER_SERVERS: &str = r#"{
  "mcpServers": {
    "sqlite-explorer": {
      "command": "node",
      "args": ["/usr/local/bin/sqlite-mcp-server.js"],
      "env": {
        "SQLITE_DB_PATH": "/var/data/app.db"
      }
    },
    "my-remote-server": {
      "serverUrl": "https://api.example.com/mcp/",
      "headers": {
        "Authorization": "Bearer sample_api_token"
      }
    }
  }
}
"#;

/// The same servers, written by hand: tabs, comments, and commas after
/// last members.
const COMMENTED: &str = "// Servers for every workspace.\n{\n\t\"mcpServers\": {\n\t\t/* The \
database of the app. */\n\t\t\"sqlite-explorer\": {\n\t\t\t\"command\": \"node\",\n\t\t\t\"args\": \
[\"/usr/local/bin/sqlite-mcp-server.js\"], // pinned\n\t\t},\n\t\t\"my-remote-server\": { \
\"serverUrl\": \"https://api.example.com/mcp/\" }, // remote\n\t},\n}\n";

/// A string as JSON writes it.
fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// What Antigravity would read from its file.
fn parsed(sandbox: &Sandbox) -> serde_json::Value {
    serde_json::from_str(&sandbox.read(FILE).unwrap()).unwrap()
}

/// The entry `init` writes for `launch`, as Antigravity's documentation
/// shapes a local server: `command`, `args` and, when there is a variable,
/// `env`. There is no `type`.
fn entry_of(launch: &Launch) -> serde_json::Value {
    let mut entry = serde_json::json!({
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
fn antigravity_is_absent_from_an_empty_home_and_from_one_with_only_gemini_cli() {
    let sandbox = Sandbox::new();
    assert_eq!(Antigravity.name(), "Antigravity IDE and CLI");
    assert_eq!(Antigravity.detect(sandbox.env()), Detection::Absent);

    // What Gemini CLI leaves in the folder the two share, and its command.
    sandbox.place(GEMINI_FILE, GEMINI_SETTINGS);
    sandbox.place(".gemini/oauth_creds.json", "{}");
    sandbox.folder(".gemini/tmp");
    sandbox.command("gemini", |_| ok(""));
    assert_eq!(
        Antigravity.detect(sandbox.env()),
        Detection::Absent,
        "~/.gemini alone, and the command `gemini`, are Gemini CLI"
    );

    // A file with the name of one of Antigravity's folders is not a folder.
    let file = sandbox.place(".gemini/config", "not a folder");
    assert_eq!(Antigravity.detect(sandbox.env()), Detection::Absent);
    std::fs::remove_file(file).unwrap();
    assert!(sandbox.all_runs().is_empty(), "detecting runs nothing");
}

#[test]
fn antigravity_is_found_by_the_command_agy() {
    let sandbox = Sandbox::new();
    sandbox.command("agy", |_| ok(""));
    let found = Antigravity.detect(sandbox.env());
    assert!(
        matches!(&found, Detection::Command(path) if path.ends_with("agy")),
        "{found:?}"
    );
    // The command wins over a folder: it is what the person runs.
    sandbox.folder(".gemini/config");
    assert!(matches!(
        Antigravity.detect(sandbox.env()),
        Detection::Command(_)
    ));
    assert!(sandbox.all_runs().is_empty(), "detecting runs nothing");
    assert!(sandbox.files().is_empty(), "detecting creates nothing");
}

#[test]
fn antigravity_is_found_by_each_of_its_folders_under_the_shared_one() {
    for folder in [
        // Where the file of the servers is, and the app's `config.json`.
        ".gemini/config",
        // The command line tool's own settings.
        ".gemini/antigravity-cli",
        // What the app and the IDE keep.
        ".gemini/antigravity",
    ] {
        let sandbox = Sandbox::new();
        // Gemini CLI is there as well, and does not get in the way.
        sandbox.place(GEMINI_FILE, GEMINI_SETTINGS);
        let path = sandbox.folder(folder);
        assert_eq!(
            Antigravity.detect(sandbox.env()),
            Detection::Folder(path),
            "{folder}"
        );
        assert_eq!(sandbox.files().len(), 1, "detecting creates nothing");
    }

    // With several of them, the one that holds the file is named.
    let sandbox = Sandbox::new();
    sandbox.folder(".gemini/antigravity");
    sandbox.folder(".gemini/antigravity-cli");
    let config = sandbox.folder(".gemini/config");
    assert_eq!(Antigravity.detect(sandbox.env()), Detection::Folder(config));
}

#[test]
fn no_command_is_ever_run_and_gemini_clis_file_is_never_touched() {
    let sandbox = Sandbox::new();
    for name in ["agy", "gemini", "antigravity"] {
        sandbox.command(name, |_| ok(""));
    }
    sandbox.place(GEMINI_FILE, GEMINI_SETTINGS);
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert!(Antigravity.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert!(Antigravity.by_hand(sandbox.env(), &launch).is_some());
    assert_eq!(
        Antigravity.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and nothing is started: {:?}",
        sandbox.all_runs()
    );
    assert_eq!(
        sandbox.read(GEMINI_FILE).as_deref(),
        Some(GEMINI_SETTINGS),
        "Gemini CLI's file is Gemini CLI's"
    );
    assert_eq!(
        sandbox.read(".gemini/settings.json.handoff-backup"),
        None,
        "and it was not even backed up"
    );
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_antigravity_a_file_with_other_servers() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    sandbox.place(GEMINI_FILE, GEMINI_SETTINGS);
    let created = acceptance_17(
        &sandbox,
        &Antigravity,
        &[
            "\"sqlite-explorer\": {",
            "\"SQLITE_DB_PATH\": \"/var/data/app.db\"",
            "\"my-remote-server\": {",
            "\"Authorization\": \"Bearer sample_api_token\"",
            // Gemini CLI's server, in Gemini CLI's file.
            "\"github\": {",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        sandbox.read(BACKUP),
        None,
        "the file is again what the backup held, so the backup is gone"
    );
    assert_eq!(sandbox.read(GEMINI_FILE).as_deref(), Some(GEMINI_SETTINGS));
    assert_eq!(sandbox.files().len(), 2);
}

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_antigravity_in_later_runs() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let created = acceptance_17_in_later_runs(
        &sandbox,
        &Antigravity,
        &[
            "\"sqlite-explorer\": {",
            "\"SQLITE_DB_PATH\": \"/var/data/app.db\"",
            "\"my-remote-server\": {",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.files().len(), 1, "no backup is left");
}

/// The same, starting from a server of the person's own under the name
/// `handoff`. Section 9: it "is replaced. `init` says so and names the
/// backup that holds it. The record keeps what was replaced, and `init
/// --remove` puts it back in the place of what `init` wrote: the same bytes
/// in a file `init` edits." So the file is byte for byte what it was, and
/// the backup, which held it all along, goes.
#[test]
fn e2e_17_antigravity_over_a_server_of_the_persons_own_named_handoff() {
    let sandbox = Sandbox::new();
    let own = OTHER_SERVERS.replace(
        "    \"my-remote-server\": {",
        "    \"handoff\": {\n      \"serverUrl\": \"https://mine.example/mcp/\",\n      \
         \"headers\": { \"Authorization\": \"Bearer sample_token_of_mine\" }\n    },\n    \
         \"my-remote-server\": {",
    );
    assert_ne!(own, OTHER_SERVERS);
    sandbox.place(FILE, &own);
    let seen = acceptance_17_over_the_persons_own(
        &sandbox,
        &Antigravity,
        &[
            "\"sqlite-explorer\": {",
            "\"SQLITE_DB_PATH\": \"/var/data/app.db\"",
            "\"my-remote-server\": {",
        ],
    );
    assert_eq!(seen.backups, [Path::new(BACKUP)]);
    assert_eq!(seen.registered[Path::new(BACKUP)], own.as_bytes());
    assert_eq!(
        seen.removed[Path::new(FILE)],
        own.as_bytes(),
        "the person's own server, with its token, is in the place of the entry `init` wrote"
    );
    assert_eq!(
        seen.removed.keys().collect::<Vec<_>>(),
        [Path::new(FILE)],
        "the file is again what the backup held, so the backup is gone"
    );
}

#[test]
fn the_entry_follows_the_other_servers_and_every_other_byte_stays() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let expected = OTHER_SERVERS.replace(
        "        \"Authorization\": \"Bearer sample_api_token\"\n      }\n    }\n",
        &format!(
            "        \"Authorization\": \"Bearer sample_api_token\"\n      }}\n    }},\n    \
             \"handoff\": {{\n      \"command\": {},\n      \"args\": [\"mcp\"]\n    }}\n",
            quoted(&launch.command)
        ),
    );
    assert_ne!(expected, OTHER_SERVERS);
    assert_eq!(sandbox.read(FILE).unwrap(), expected);
}

#[test]
fn the_entry_has_the_command_and_mcp_and_nothing_else() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    Antigravity.register(sandbox.env(), &launch).unwrap();
    let file = parsed(&sandbox);
    // The shape of the documentation's local server, `sqlite-explorer`:
    // `command` and `args`, and no `type`.
    assert_eq!(
        file["mcpServers"]["handoff"],
        serde_json::json!({
            "command": sandbox.path(".handoff/bin/handoff"),
            "args": ["mcp"],
        }),
        "a path and `mcp`: no key, no hub, no variable and no type"
    );
    assert!(Path::new(&launch.command).is_absolute());
    // The other servers are what they were.
    let original: serde_json::Value = serde_json::from_str(OTHER_SERVERS).unwrap();
    for other in ["sqlite-explorer", "my-remote-server"] {
        assert_eq!(file["mcpServers"][other], original["mcpServers"][other]);
    }
    assert_eq!(file["mcpServers"].as_object().unwrap().len(), 3);
}

#[test]
fn a_handoff_folder_that_is_not_the_default_one_is_carried_in_the_entrys_env() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch_elsewhere();
    assert_eq!(launch.env.len(), 1);
    Antigravity.register(sandbox.env(), &launch).unwrap();
    let file = parsed(&sandbox);
    assert_eq!(file["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(
        file["mcpServers"]["handoff"]["env"],
        serde_json::json!({ "HANDOFF_HOME": launch.env[0].1 }),
        "HANDOFF_HOME and nothing else"
    );
    assert!(Antigravity.verify(sandbox.env(), &launch).is_registered());
    // The entry for the default folder is another entry.
    assert!(matches!(
        Antigravity.verify(sandbox.env(), &sandbox.launch()),
        Verification::Different(_)
    ));
}

#[test]
fn an_entry_without_the_folder_is_another_one_for_a_folder_that_is_not_the_default() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    // The entry was written while the folder needed no variable.
    let plain = sandbox.launch();
    Antigravity.register(sandbox.env(), &plain).unwrap();
    // The same binary now has to be told its folder.
    let with_folder = Launch {
        env: vec![("HANDOFF_HOME".to_owned(), "/srv/handoff".to_owned())],
        ..plain.clone()
    };
    let verified = Antigravity.verify(sandbox.env(), &with_folder);
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.ends_with("it starts the same command with other environment variables")),
        "an entry without the variable would start a server that looks in the wrong folder: \
         {verified:?}"
    );
    assert_eq!(
        Antigravity.register(sandbox.env(), &with_folder).unwrap(),
        Change::Replaced
    );
    assert_eq!(
        parsed(&sandbox)["mcpServers"]["handoff"],
        entry_of(&with_folder)
    );
    assert!(
        Antigravity
            .verify(sandbox.env(), &with_folder)
            .is_registered()
    );
}

#[test]
fn e2e_17_antigravity_a_file_with_comments_tabs_and_commas_after_last_members() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, COMMENTED);
    let created = acceptance_17(
        &sandbox,
        &Antigravity,
        &[
            "// Servers for every workspace.",
            "/* The database of the app. */",
            "// pinned",
            "// remote",
            "\"sqlite-explorer\": {",
            "\"my-remote-server\": { \"serverUrl\": \"https://api.example.com/mcp/\" },",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn in_a_file_written_by_hand_the_entry_takes_the_files_tabs_and_commas() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, COMMENTED);
    let launch = sandbox.launch();
    Antigravity.register(sandbox.env(), &launch).unwrap();
    let expected = COMMENTED.replace(
        "}, // remote\n",
        &format!(
            "}}, // remote\n\t\t\"handoff\": {{\n\t\t\t\"command\": {},\n\t\t\t\"args\": \
             [\"mcp\"]\n\t\t}},\n",
            quoted(&launch.command)
        ),
    );
    assert_ne!(expected, COMMENTED);
    assert_eq!(sandbox.read(FILE).unwrap(), expected);
}

#[test]
fn e2e_17_antigravity_a_file_with_windows_line_endings_and_no_final_line_feed() {
    let sandbox = Sandbox::new();
    let windows = OTHER_SERVERS.trim_end().replace('\n', "\r\n");
    sandbox.place(FILE, &windows);
    let launch = sandbox.launch();
    Antigravity.register(sandbox.env(), &launch).unwrap();
    let registered = sandbox.read(FILE).unwrap();
    assert_eq!(
        registered.matches('\n').count(),
        registered.matches("\r\n").count(),
        "every line of the file ends as its lines did"
    );
    assert!(
        registered.ends_with('}'),
        "no line feed is added at the end"
    );
    Antigravity.unregister(sandbox.env()).unwrap();
    assert_eq!(sandbox.read(FILE).unwrap(), windows);

    let created = acceptance_17(
        &sandbox,
        &Antigravity,
        &["\"sqlite-explorer\": {", "\"my-remote-server\": {"],
    );
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn e2e_17_antigravity_a_file_on_one_line() {
    let sandbox = Sandbox::new();
    let one_line = r#"{"mcpServers":{"sqlite-explorer":{"command":"node","args":["server.js"]}},"other":[1,2]}"#;
    sandbox.place(FILE, one_line);
    let created = acceptance_17(
        &sandbox,
        &Antigravity,
        &[
            r#""sqlite-explorer":{"command":"node","args":["server.js"]}"#,
            r#""other":[1,2]"#,
        ],
    );
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn e2e_17_antigravity_a_file_without_servers() {
    for empty in [
        "{}",
        "{}\n",
        "{ }\n",
        "{\n}\n",
        "{\"mcpServers\": {}}\n",
        "{\n  \"mcpServers\": {\n  }\n}\n",
        "{\n    \"other\": true\n}\n",
        // Comments and no servers.
        "{\n  // none yet\n  \"mcpServers\": {\n    // add them here\n  }\n}\n",
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, empty);
        let created = acceptance_17(&sandbox, &Antigravity, &[]);
        assert!(created.is_empty(), "{empty:?}: {created:?}");
        assert_eq!(sandbox.read(FILE).as_deref(), Some(empty));
    }
}

#[test]
fn e2e_17_antigravity_an_empty_file() {
    for blank in ["", "\n", "  \r\n"] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, blank);
        let launch = sandbox.launch();
        assert!(matches!(
            Antigravity.verify(sandbox.env(), &launch),
            Verification::NotRegistered(_)
        ));
        let created = acceptance_17(&sandbox, &Antigravity, &[]);
        assert!(created.is_empty(), "{blank:?}: {created:?}");
        assert_eq!(
            sandbox.read(FILE).as_deref(),
            Some(blank),
            "the file is empty again, as it was"
        );
    }
}

#[test]
fn an_empty_file_becomes_a_document_with_just_the_entry() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, "");
    let launch = sandbox.launch();
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "{{\n  \"mcpServers\": {{\n    \"handoff\": {{\n      \"command\": {},\n      \
             \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
            quoted(&launch.command)
        )
    );
}

/// Section 9: "a file that did not exist does not exist", and neither does
/// a folder that `init` made for it.
#[test]
fn e2e_17_antigravity_a_missing_file_is_created_and_does_not_exist_afterwards() {
    // Once with the folder of the file there, and once with only one of
    // Antigravity's other folders: the folder of the file is then created,
    // and goes again with the file.
    for folder in [".gemini/config", ".gemini/antigravity-cli"] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = Sandbox::new();
            sandbox.folder(folder);
            let launch = sandbox.launch();
            assert!(matches!(
                Antigravity.verify(sandbox.env(), &launch),
                Verification::NotRegistered(detail)
                    if detail.ends_with("mcp_config.json is not there")
            ));

            let created = check(&sandbox, &Antigravity, &[]);
            assert!(created.is_empty(), "{folder}: {created:?}");
            assert!(sandbox.files().is_empty(), "{folder}: no file, no backup");
            assert!(sandbox.path(folder).is_dir(), "a folder that was there");
            assert_eq!(
                sandbox.path(".gemini/config").exists(),
                folder == ".gemini/config",
                "{folder}: the folder `init` made for the file goes with the file"
            );
            assert!(!sandbox.env().record().file().exists(), "no record is left");

            // Registering again creates the file again.
            assert_eq!(
                Antigravity.register(sandbox.env(), &launch).unwrap(),
                Change::Added
            );
            assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
            assert_eq!(sandbox.read(BACKUP), None, "there was nothing to back up");
        }
    }
}

/// What Antigravity does when a server is changed in its own screens: it
/// writes its file again, in its own layout. The bytes `init` put in are
/// then not found, and the entry goes by its structure.
fn written_anew(sandbox: &Sandbox) {
    let text = serde_json::to_string_pretty(&parsed(sandbox)).unwrap();
    sandbox.place(FILE, text);
}

/// Section 9: "A file or a container that `init` created and that holds
/// nothing else afterwards goes with them", and a container the person had
/// stays, also an empty one.
#[test]
fn after_antigravity_wrote_its_file_anew_what_init_created_goes_and_what_was_there_stays() {
    for (before, after) in [
        // `mcpServers` was created for the entry.
        ("{\n  \"other\": true\n}\n", Some("{\n  \"other\": true\n}")),
        ("{}\n", Some("{}")),
        // It was there, with nothing in it.
        ("{\"mcpServers\": {}}\n", Some("{\n  \"mcpServers\": {}\n}")),
        // The file held no document.
        ("", Some("")),
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, before);
        let launch = sandbox.launch();
        assert_eq!(
            Antigravity.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        written_anew(&sandbox);
        assert_eq!(
            Antigravity.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{before:?}"
        );
        assert_eq!(sandbox.read(FILE).as_deref(), after, "{before:?}");
    }

    // A file that `init` created, in a folder that `init` made.
    let sandbox = Sandbox::new();
    sandbox.folder(".gemini");
    let launch = sandbox.launch();
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    written_anew(&sandbox);
    assert_eq!(
        Antigravity.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert!(sandbox.files().is_empty());
    assert!(!sandbox.path(".gemini/config").exists());
    assert!(
        sandbox.path(".gemini").is_dir(),
        "the folder that was there"
    );
}

/// Before the file is replaced it is read again. What Antigravity saved in
/// that moment is kept: the entry is put into the file as it is then.
#[test]
fn what_antigravity_saves_while_init_edits_the_file_is_kept() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    let saved = OTHER_SERVERS.replace("sample_api_token", "token_saved_just_now");
    let once = std::sync::atomic::AtomicBool::new(false);
    let env = {
        let saved = saved.clone();
        sandbox.pausing(move |path| {
            if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(path, &saved).unwrap();
            }
        })
    };
    assert_eq!(Antigravity.register(&env, &launch).unwrap(), Change::Added);
    let registered = sandbox.read(FILE).unwrap();
    assert!(registered.contains("token_saved_just_now"), "{registered}");
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(saved.as_str()));

    assert_eq!(
        Antigravity.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(saved.as_str()));
    assert_eq!(sandbox.read(BACKUP), None);
}

#[test]
fn with_the_command_and_no_folder_yet_nothing_is_created_and_the_entry_is_given_to_paste() {
    // Antigravity's command line tool is installed and was never started:
    // `~/.gemini` is not there. `init` does not make a tool's folder for
    // it.
    let sandbox = Sandbox::new();
    sandbox.command("agy", |_| ok(""));
    assert!(Antigravity.detect(sandbox.env()).is_present());
    let launch = sandbox.launch();
    assert!(matches!(
        Antigravity.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));

    let change = Antigravity.register(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert!(manual.reason.contains(".gemini"), "{manual:?}");
    assert!(!manual.reason.contains('\n'), "one line: {manual:?}");
    let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
    assert_eq!(
        pasted,
        serde_json::json!({ "mcpServers": { "handoff": entry_of(&launch) } })
    );
    assert!(
        sandbox.files().is_empty() && !sandbox.path(".gemini").exists(),
        "no file and no folder is made"
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert!(sandbox.all_runs().is_empty(), "and `agy` is not started");

    // Once the folder is there, whoever made it, the file is created in it.
    sandbox.folder(".gemini");
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
}

#[cfg(unix)]
#[test]
fn a_file_that_is_created_is_closed_to_other_users_and_one_that_was_there_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;

    let sandbox = Sandbox::new();
    sandbox.folder(".gemini/config");
    Antigravity
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    assert_eq!(mode(&sandbox.path(FILE)), 0o600);

    let sandbox = Sandbox::new();
    let file = sandbox.place(FILE, OTHER_SERVERS);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    Antigravity
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    assert_eq!(mode(&file), 0o644);
    assert_eq!(mode(&sandbox.path(BACKUP)), 0o644);
}

// ----- A file that cannot be parsed -----

#[test]
fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_entry_is_given_to_paste() {
    for broken in [
        // Cut off in the middle.
        "{\n  \"mcpServers\": {\n    \"sqlite-explorer\": {\n",
        // A comma is missing.
        "{\"mcpServers\": {\"a\": {\"command\": \"a\"} \"b\": {\"command\": \"b\"}}}",
        // Not an object where the servers should be.
        "{\"mcpServers\": []}",
        "[]",
        // The servers are there twice: which does Antigravity read?
        "{\"mcpServers\": {}, \"mcpServers\": {}}",
        // Comments and no document.
        "// nothing yet\n",
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, broken);
        let launch = sandbox.launch();
        assert!(
            matches!(
                Antigravity.verify(sandbox.env(), &launch),
                Verification::Unknown(_) | Verification::NotRegistered(_)
            ),
            "{broken:?}"
        );

        let change = Antigravity.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{broken:?} should be left to the person: {change:?}");
        };
        assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
        assert!(!manual.reason.is_empty(), "{broken:?}");
        // What is given to paste is a whole file with just the entry.
        let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(
            pasted,
            serde_json::json!({ "mcpServers": { "handoff": entry_of(&launch) } })
        );

        assert_eq!(sandbox.read(FILE).as_deref(), Some(broken), "untouched");
        assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
        assert!(
            sandbox.env().record().tools().unwrap().is_empty(),
            "nothing was registered, so nothing is recorded"
        );
    }
}

#[test]
fn a_file_that_cannot_be_parsed_says_so_to_doctor() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, "{\n  \"mcpServers\": {\n");
    let verified = Antigravity.verify(sandbox.env(), &sandbox.launch());
    let Verification::Unknown(detail) = verified else {
        panic!("{verified:?}");
    };
    assert!(
        detail.contains("mcp_config.json cannot be read"),
        "{detail}"
    );
    assert!(detail.contains("line 3"), "{detail}");
    assert!(!detail.contains('\n'), "one line: {detail:?}");
}

// ----- An entry that is there already -----

#[test]
fn an_entry_that_is_right_is_left_alone_byte_for_byte() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    // Written by hand: on one line, in another order.
    let by_hand = format!(
        "{{\"mcpServers\": {{\"handoff\": {{\"args\": [\"mcp\"], \"command\": {}}}, \
         \"sqlite-explorer\": {{\"command\": \"node\"}}}}}}",
        quoted(&launch.command)
    );
    sandbox.place(FILE, &by_hand);
    assert!(Antigravity.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), by_hand);
    assert_eq!(sandbox.read(BACKUP), None, "nothing was written");
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "an entry `init` did not add is not recorded as its own"
    );
}

#[test]
fn settings_the_person_gave_the_server_do_not_make_it_another_entry() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    // Antigravity's own settings of a server, which say nothing about what
    // is started: the server switched off, a longer timeout, tools chosen,
    // and an `env` that is there and empty.
    let tuned = format!(
        "{{\n  \"mcpServers\": {{\n    \"handoff\": {{\n      \"command\": {},\n      \"args\": \
         [\"mcp\"],\n      \"env\": {{}},\n      \"disabled\": true,\n      \"timeoutSeconds\": \
         600,\n      \"disabledTools\": [\"handoff_release\"],\n      \"tools\": {{ \
         \"handoff_inbox\": {{ \"eager\": true }} }}\n    }}\n  }}\n}}\n",
        quoted(&launch.command)
    );
    sandbox.place(FILE, &tuned);
    let verified = Antigravity.verify(sandbox.env(), &launch);
    assert!(verified.is_registered(), "{verified:?}");
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        tuned,
        "a later `init` does not switch the server on again, or take a setting away"
    );
    assert_eq!(sandbox.read(BACKUP), None, "nothing was written");
    assert!(sandbox.env().record().tools().unwrap().is_empty());

    // `init --remove` takes the whole entry out all the same.
    assert_eq!(
        Antigravity.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(parsed(&sandbox), serde_json::json!({ "mcpServers": {} }));
}

#[test]
fn an_entry_is_another_one_when_what_it_starts_differs() {
    let launch = Sandbox::new().launch();
    let command = quoted(&launch.command);
    for (found, says) in [
        // Other arguments, or none.
        (
            format!(r#"{{"command": {command}, "args": ["mcp", "--verbose"]}}"#),
            "mcp --verbose",
        ),
        (format!(r#"{{"command": {command}}}"#), "bin/handoff"),
        // The right command with a variable `init` does not set, or with
        // another folder.
        (
            format!(
                r#"{{"command": {command}, "args": ["mcp"], "env": {{"HANDOFF_HUB": "https://hub.example"}}}}"#
            ),
            "it starts the same command with other environment variables",
        ),
        (
            format!(
                r#"{{"command": {command}, "args": ["mcp"], "env": {{"HANDOFF_HOME": "/other"}}}}"#
            ),
            "it starts the same command with other environment variables",
        ),
        // The right command beside a URL: the documentation asks for one
        // of the two, and does not say which Antigravity takes.
        (
            format!(
                r#"{{"command": {command}, "args": ["mcp"], "serverUrl": "https://example.com/mcp/"}}"#
            ),
            "it names a URL as well, and Antigravity's documentation does not say which of the two is used",
        ),
        (
            format!(
                r#"{{"command": {command}, "args": ["mcp"], "url": "https://example.com/mcp/"}}"#
            ),
            "it names a URL as well, and Antigravity's documentation does not say which of the two is used",
        ),
    ] {
        // A home of its own for each: the entry is a person's, and so is
        // the backup that holds it afterwards.
        let sandbox = Sandbox::new();
        let command = quoted(&sandbox.launch().command);
        let found = found.replace(&quoted(&launch.command), &command);
        let launch = sandbox.launch();
        let own = format!("{{\n  \"mcpServers\": {{\n    \"handoff\": {found}\n  }}\n}}\n");
        sandbox.place(FILE, &own);
        let verified = Antigravity.verify(sandbox.env(), &launch);
        let Verification::Different(detail) = &verified else {
            panic!("{found}: {verified:?}");
        };
        assert!(detail.ends_with(says), "{found}: {detail}");
        assert!(!detail.contains('\n'), "one line: {detail:?}");
        assert!(
            !detail.contains("hub.example") && !detail.contains("/other"),
            "the value of a variable someone else wrote is not shown: {detail}"
        );

        assert_eq!(
            Antigravity.register(sandbox.env(), &launch).unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
            "{found}"
        );
        assert_eq!(
            parsed(&sandbox)["mcpServers"]["handoff"],
            entry_of(&launch),
            "{found}"
        );
        assert_eq!(
            sandbox.read(BACKUP).as_deref(),
            Some(own.as_str()),
            "{found}: the backup holds what the person had"
        );
        // `init --remove` puts what the person had back, byte for byte.
        assert_eq!(
            Antigravity.unregister(sandbox.env()).unwrap(),
            Change::PutBack,
            "{found}"
        );
        assert_eq!(sandbox.read(FILE).as_deref(), Some(own.as_str()), "{found}");
        assert_eq!(sandbox.read(BACKUP), None, "{found}");
    }
}

#[test]
fn an_entry_with_another_path_is_replaced_and_nothing_else_changes() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let stale = OTHER_SERVERS.replace(
        "    \"my-remote-server\": {",
        "    \"handoff\": {\n      \"command\": \"/old/place/handoff\",\n      \"args\": \
         [\"mcp\"]\n    },\n    \"my-remote-server\": {",
    );
    assert_ne!(stale, OTHER_SERVERS);
    sandbox.place(FILE, &stale);

    let verified = Antigravity.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.ends_with("it starts /old/place/handoff mcp")),
        "{verified:?}"
    );

    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
        "`init` did not write that entry, so the answer names the backup that holds it"
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        stale.replace("\"/old/place/handoff\"", &quoted(&launch.command)),
        "only the value of the entry changed"
    );
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(stale.as_str()));
    assert!(Antigravity.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Antigravity.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );

    // Removing puts back what the entry was before `init`, byte for byte
    // (section 9: "`init --remove` puts it back in the place of what `init`
    // wrote"), and the backup goes with the file being what it holds.
    assert_eq!(
        Antigravity.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(stale.as_str()));
    assert_eq!(sandbox.read(BACKUP), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// An entry that `init` wrote in an earlier run, for another handoff folder
/// or another path of the binary, is `init`'s own. It is replaced, no
/// backup is written for it, and `init --remove` still gives the file as it
/// was before `init`.
#[test]
fn an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let earlier = sandbox.launch_elsewhere();
    assert_eq!(
        Antigravity.register(sandbox.env(), &earlier).unwrap(),
        Change::Added
    );
    let launch = sandbox.launch();
    assert_eq!(
        Antigravity.register(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(OTHER_SERVERS),
        "the backup holds the file as it was before `init` first changed it"
    );

    assert_eq!(
        Antigravity.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.read(BACKUP), None);
}

#[test]
fn an_entry_of_another_shape_or_that_is_no_entry_at_all_is_replaced() {
    for (found, starts) in [
        (
            r#"{"command": "npx", "args": ["-y", "@handoffmd/cli", "mcp"]}"#,
            "npx -y @handoffmd/cli mcp",
        ),
        // The entry as Cursor's file has it is not the one this file gets.
        (
            r#"{"type": "stdio", "command": "/somewhere/handoff", "args": ["mcp"]}"#,
            "/somewhere/handoff mcp",
        ),
        (
            r#"{"serverUrl": "https://example.com/mcp/"}"#,
            "nothing this program can read",
        ),
        (r#""handoff mcp""#, "nothing this program can read"),
        ("null", "nothing this program can read"),
    ] {
        let sandbox = Sandbox::new();
        let launch = sandbox.launch();
        sandbox.place(
            FILE,
            format!("{{\n  \"mcpServers\": {{\n    \"handoff\": {found}\n  }}\n}}\n"),
        );
        let verified = Antigravity.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Different(detail)
                if detail.ends_with(&format!("it starts {starts}"))),
            "{verified:?}"
        );
        assert_eq!(
            Antigravity.register(sandbox.env(), &launch).unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
            "{found}"
        );
        assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    }
}

// ----- Removing -----

#[test]
fn what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    Antigravity
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    // The person changes a server, and adds one after the entry.
    let changed = sandbox
        .read(FILE)
        .unwrap()
        .replace("sample_api_token", "another_api_token")
        .replace(
            "\"args\": [\"mcp\"]\n    }\n",
            "\"args\": [\"mcp\"]\n    },\n    \"mine\": { \"command\": \"mine\" }\n",
        );
    sandbox.place(FILE, &changed);

    // A later run of `init --remove`.
    let later = sandbox.later();
    assert_eq!(Antigravity.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        OTHER_SERVERS
            .replace("sample_api_token", "another_api_token")
            .replace(
                "another_api_token\"\n      }\n    }\n",
                "another_api_token\"\n      }\n    },\n    \"mine\": { \"command\": \"mine\" }\n"
            )
    );
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(OTHER_SERVERS),
        "the backup is never replaced, and it stays: the file is not what it holds"
    );
}

/// After a registration that failed, the record is what it was before. A
/// record that named Antigravity for an entry that was never written would
/// have a later `init --remove` take out an entry the person wrote by hand
/// in the meantime.
#[test]
fn a_registration_that_fails_leaves_nothing_in_the_record() {
    // The file is there and cannot be backed up: a folder has the name.
    let sandbox = Sandbox::new();
    let others = "{\n  \"mcpServers\": {\n    \"other\": { \"command\": \"other\" }\n  }\n}\n";
    sandbox.place(FILE, others);
    sandbox.folder(BACKUP);
    let error = Antigravity
        .register(sandbox.env(), &sandbox.launch())
        .unwrap_err();
    assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(others));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "nothing was written, so nothing is recorded"
    );
}

#[test]
fn an_entry_a_person_wrote_is_removed_also_without_a_record_and_other_names_stay() {
    let sandbox = Sandbox::new();
    let by_hand = "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\": \"/somewhere/handoff\", \
                   \"args\": [\"mcp\"] },\n    \"handoff-dev\": { \"command\": \"cargo\" }\n  }\n}\n";
    sandbox.place(FILE, by_hand);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_eq!(
        Antigravity.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        "{\n  \"mcpServers\": {\n    \"handoff-dev\": { \"command\": \"cargo\" }\n  }\n}\n",
        "only the entry named handoff goes"
    );
}

#[test]
fn where_there_is_nothing_to_remove_nothing_is_written() {
    let sandbox = Sandbox::new();
    assert_eq!(
        Antigravity.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty(), "no file and no folder is made");

    sandbox.place(FILE, OTHER_SERVERS);
    assert_eq!(
        Antigravity.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.files().len(), 1, "no backup of a file left alone");
}

#[test]
fn a_file_that_cannot_be_parsed_is_not_removed_from() {
    let sandbox = Sandbox::new();
    let broken = "{\n  \"mcpServers\": {\n    \"handoff\": {\n";
    sandbox.place(FILE, broken);
    let change = Antigravity.unregister(sandbox.env()).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert_eq!(manual.entry, "the member mcpServers > handoff");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(broken));
    assert_eq!(sandbox.files().len(), 1);
}

// ----- Verifying -----

#[test]
fn verify_says_where_it_looked_and_changes_nothing() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    assert!(matches!(
        Antigravity.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));
    assert!(sandbox.files().is_empty());

    // An entry in Gemini CLI's file is not an entry of Antigravity.
    sandbox.place(
        GEMINI_FILE,
        format!(
            "{{\"mcpServers\": {{\"handoff\": {{\"command\": {}, \"args\": [\"mcp\"]}}}}}}",
            quoted(&launch.command)
        ),
    );
    assert!(matches!(
        Antigravity.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));

    sandbox.place(FILE, OTHER_SERVERS);
    let verified = Antigravity.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::NotRegistered(detail)
            if detail.ends_with("mcp_config.json has no server named handoff")),
        "{verified:?}"
    );

    Antigravity.register(sandbox.env(), &launch).unwrap();
    let verified = Antigravity.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with(&format!("mcp_config.json starts {}", launch.command_line()))),
        "{verified:?}"
    );
    let files = sandbox.files();
    Antigravity.verify(sandbox.env(), &launch);
    assert_eq!(sandbox.files(), files);
}

// ----- The Antigravity app -----

#[test]
fn for_the_app_the_entry_to_paste_is_given_and_nothing_is_changed() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    for launch in [sandbox.launch(), sandbox.launch_elsewhere()] {
        let files = sandbox.files();
        let manual = Antigravity
            .by_hand(sandbox.env(), &launch)
            .expect("section 9: for the app, `init` prints the entry to paste");
        // The documentation names no file for the app: it names the page
        // of the app, and the button there that gives the file's path.
        assert!(manual.place.contains("Antigravity app"), "{manual:?}");
        assert!(manual.place.contains("MCP Servers"), "{manual:?}");
        assert!(manual.place.contains("Copy Config File Path"), "{manual:?}");
        assert!(
            !manual.place.contains("mcp_config.json") && !manual.place.contains(".gemini"),
            "no file is promised for the app: {manual:?}"
        );
        assert!(manual.reason.contains("documentation"), "{manual:?}");
        for line in [&manual.place, &manual.reason] {
            assert!(!line.contains('\n'), "one line: {line:?}");
        }
        // What is given to paste is a whole file with just the entry, and
        // it carries the handoff folder when that is not the default one.
        let pasted: serde_json::Value = serde_json::from_str(&manual.entry).unwrap();
        assert_eq!(
            pasted,
            serde_json::json!({ "mcpServers": { "handoff": entry_of(&launch) } })
        );
        assert_eq!(sandbox.files(), files, "asking changes nothing");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
    assert!(sandbox.all_runs().is_empty());
}
