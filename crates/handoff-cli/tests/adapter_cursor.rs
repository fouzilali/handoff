//! The Cursor adapter on sample configuration files (section 9, Agent tool
//! adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.cursor/mcp.json` in it. No real Cursor is run and no
//! real configuration is read.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::cursor::Cursor;
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Launch, Verification};
use support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, ok,
};

/// Cursor's file, inside the home directory.
const FILE: &str = ".cursor/mcp.json";

/// Its backup.
const BACKUP: &str = ".cursor/mcp.json.handoff-backup";

/// A file with two other servers, one of them with a token.
const OTHER_SERVERS: &str = r#"{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_sample_token"
      }
    },
    "linear": {
      "url": "https://mcp.linear.app/mcp",
      "headers": { "Authorization": "Bearer ${env:LINEAR_KEY}" }
    }
  }
}
"#;

/// The same servers, written by hand: tabs, comments, and commas after
/// last members.
const COMMENTED: &str = "// Servers for every project.\n{\n\t\"mcpServers\": {\n\t\t/* The token \
is read from the environment. */\n\t\t\"github\": {\n\t\t\t\"command\": \"npx\",\n\t\t\t\"args\": \
[\"-y\", \"@modelcontextprotocol/server-github\"], // pinned\n\t\t},\n\t\t\"linear\": { \"url\": \
\"https://mcp.linear.app/mcp\" }, // remote\n\t},\n}\n";

/// A string as JSON writes it.
fn quoted(text: &str) -> String {
    serde_json::Value::String(text.to_owned()).to_string()
}

/// What Cursor would read from its file.
fn parsed(sandbox: &Sandbox) -> serde_json::Value {
    serde_json::from_str(&sandbox.read(FILE).unwrap()).unwrap()
}

/// The entry `init` writes for `launch`, as Cursor's documentation shapes
/// one.
fn entry_of(launch: &Launch) -> serde_json::Value {
    let mut entry = serde_json::json!({
        "type": "stdio",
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
fn cursor_is_found_by_its_folder() {
    let sandbox = Sandbox::new();
    assert_eq!(Cursor.name(), "Cursor");
    assert_eq!(Cursor.detect(sandbox.env()), Detection::Absent);

    // A file of that name is not Cursor's folder.
    let file = sandbox.place(".cursor", "not a folder");
    assert_eq!(Cursor.detect(sandbox.env()), Detection::Absent);
    std::fs::remove_file(file).unwrap();

    let folder = sandbox.folder(".cursor");
    assert_eq!(Cursor.detect(sandbox.env()), Detection::Folder(folder));
    assert!(sandbox.files().is_empty(), "detecting creates nothing");
    // Everything of Cursor is reached through its one file.
    assert_eq!(Cursor.by_hand(sandbox.env(), &sandbox.launch()), None);
}

#[test]
fn a_command_on_the_path_does_not_make_cursor_present_and_none_is_ever_run() {
    let sandbox = Sandbox::new();
    // The documentation names the command line tool `agent`, a name any
    // program could have.
    for name in ["agent", "cursor", "cursor-agent"] {
        sandbox.command(name, |_| ok(""));
    }
    assert_eq!(Cursor.detect(sandbox.env()), Detection::Absent);

    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert!(Cursor.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(Cursor.unregister(sandbox.env()).unwrap(), Change::Removed);
    assert!(
        sandbox.all_runs().is_empty(),
        "the file is edited, and nothing is started: {:?}",
        sandbox.all_runs()
    );
}

// ----- Acceptance test 17 -----

#[test]
fn e2e_17_cursor_a_file_with_other_servers() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let created = acceptance_17(
        &sandbox,
        &Cursor,
        &[
            "\"github\": {",
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"ghp_sample_token\"",
            "\"linear\": {",
            "\"headers\": { \"Authorization\": \"Bearer ${env:LINEAR_KEY}\" }",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(
        sandbox.read(BACKUP),
        None,
        "the file is again what the backup held, so the backup is gone"
    );
    assert_eq!(sandbox.files().len(), 1);
}

/// Acceptance test 17 as a person lives it: `init`, `init` again and `init
/// --remove` are runs of their own.
#[test]
fn e2e_17_cursor_in_later_runs() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let created = acceptance_17_in_later_runs(
        &sandbox,
        &Cursor,
        &[
            "\"github\": {",
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"ghp_sample_token\"",
            "\"linear\": {",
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
fn e2e_17_cursor_over_a_server_of_the_persons_own_named_handoff() {
    let sandbox = Sandbox::new();
    let own = OTHER_SERVERS.replace(
        "    \"linear\": {",
        "    \"handoff\": {\n      \"command\": \"/opt/other/handoff-notes\",\n      \"env\": { \
         \"TOKEN\": \"sample_token_of_mine\" }\n    },\n    \"linear\": {",
    );
    assert_ne!(own, OTHER_SERVERS);
    sandbox.place(FILE, &own);
    let seen = acceptance_17_over_the_persons_own(
        &sandbox,
        &Cursor,
        &[
            "\"github\": {",
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"ghp_sample_token\"",
            "\"linear\": {",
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
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let expected = OTHER_SERVERS.replace(
        "      \"headers\": { \"Authorization\": \"Bearer ${env:LINEAR_KEY}\" }\n    }\n",
        &format!(
            "      \"headers\": {{ \"Authorization\": \"Bearer ${{env:LINEAR_KEY}}\" }}\n    \
             }},\n    \"handoff\": {{\n      \"type\": \"stdio\",\n      \"command\": {},\n      \
             \"args\": [\"mcp\"]\n    }}\n",
            quoted(&launch.command)
        ),
    );
    assert_ne!(expected, OTHER_SERVERS);
    assert_eq!(sandbox.read(FILE).unwrap(), expected);
}

#[test]
fn the_entry_has_the_type_the_command_and_mcp_and_nothing_else() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    Cursor.register(sandbox.env(), &launch).unwrap();
    let file = parsed(&sandbox);
    assert_eq!(
        file["mcpServers"]["handoff"],
        serde_json::json!({
            "type": "stdio",
            "command": sandbox.path(".handoff/bin/handoff"),
            "args": ["mcp"],
        }),
        "a path and `mcp`: no key, no hub and no variable"
    );
    assert!(Path::new(&launch.command).is_absolute());
    // The other servers are what they were.
    let original: serde_json::Value = serde_json::from_str(OTHER_SERVERS).unwrap();
    for other in ["github", "linear"] {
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
    Cursor.register(sandbox.env(), &launch).unwrap();
    let file = parsed(&sandbox);
    assert_eq!(file["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(
        file["mcpServers"]["handoff"]["env"],
        serde_json::json!({ "HANDOFF_HOME": launch.env[0].1 }),
        "HANDOFF_HOME and nothing else"
    );
    assert!(Cursor.verify(sandbox.env(), &launch).is_registered());
    // The entry for the default folder is another entry.
    assert!(matches!(
        Cursor.verify(sandbox.env(), &sandbox.launch()),
        Verification::Different(_)
    ));
}

#[test]
fn e2e_17_cursor_a_file_with_comments_tabs_and_commas_after_last_members() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, COMMENTED);
    let created = acceptance_17(
        &sandbox,
        &Cursor,
        &[
            "// Servers for every project.",
            "/* The token is read from the environment. */",
            "// pinned",
            "// remote",
            "\"github\": {",
            "\"linear\": { \"url\": \"https://mcp.linear.app/mcp\" },",
        ],
    );
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn in_a_file_written_by_hand_the_entry_takes_the_files_tabs_and_commas() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, COMMENTED);
    let launch = sandbox.launch();
    Cursor.register(sandbox.env(), &launch).unwrap();
    let expected = COMMENTED.replace(
        "}, // remote\n",
        &format!(
            "}}, // remote\n\t\t\"handoff\": {{\n\t\t\t\"type\": \"stdio\",\n\t\t\t\"command\": \
             {},\n\t\t\t\"args\": [\"mcp\"]\n\t\t}},\n",
            quoted(&launch.command)
        ),
    );
    assert_eq!(sandbox.read(FILE).unwrap(), expected);
}

#[test]
fn e2e_17_cursor_a_file_with_windows_line_endings_and_no_final_line_feed() {
    let sandbox = Sandbox::new();
    let windows = OTHER_SERVERS.trim_end().replace('\n', "\r\n");
    sandbox.place(FILE, &windows);
    let launch = sandbox.launch();
    Cursor.register(sandbox.env(), &launch).unwrap();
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
    Cursor.unregister(sandbox.env()).unwrap();
    assert_eq!(sandbox.read(FILE).unwrap(), windows);

    let created = acceptance_17(&sandbox, &Cursor, &["\"github\": {", "\"linear\": {"]);
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn e2e_17_cursor_a_file_on_one_line() {
    let sandbox = Sandbox::new();
    let one_line = r#"{"mcpServers":{"github":{"command":"npx","args":["-y","server-github"]}},"other":[1,2]}"#;
    sandbox.place(FILE, one_line);
    let created = acceptance_17(
        &sandbox,
        &Cursor,
        &[
            r#""github":{"command":"npx","args":["-y","server-github"]}"#,
            r#""other":[1,2]"#,
        ],
    );
    assert!(created.is_empty(), "{created:?}");
}

#[test]
fn e2e_17_cursor_a_file_without_servers() {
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
        let created = acceptance_17(&sandbox, &Cursor, &[]);
        assert!(created.is_empty(), "{empty:?}: {created:?}");
        assert_eq!(sandbox.read(FILE).as_deref(), Some(empty));
    }
}

#[test]
fn e2e_17_cursor_an_empty_file() {
    for blank in ["", "\n", "  \r\n"] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, blank);
        let launch = sandbox.launch();
        assert!(matches!(
            Cursor.verify(sandbox.env(), &launch),
            Verification::NotRegistered(_)
        ));
        let created = acceptance_17(&sandbox, &Cursor, &[]);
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
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!(
            "{{\n  \"mcpServers\": {{\n    \"handoff\": {{\n      \"type\": \"stdio\",\n      \
             \"command\": {},\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}\n",
            quoted(&launch.command)
        )
    );
}

/// Section 9: "a file that did not exist does not exist."
#[test]
fn e2e_17_cursor_a_missing_file_is_created_and_does_not_exist_afterwards() {
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = Sandbox::new();
        sandbox.folder(".cursor");
        let launch = sandbox.launch();
        assert!(matches!(
            Cursor.verify(sandbox.env(), &launch),
            Verification::NotRegistered(detail) if detail.ends_with("mcp.json is not there")
        ));

        let created = check(&sandbox, &Cursor, &[]);
        assert!(created.is_empty(), "{created:?}");
        assert!(sandbox.files().is_empty(), "no file and no backup");
        assert!(
            sandbox.path(".cursor").is_dir(),
            "Cursor's folder was there before, and stays"
        );
        assert!(!sandbox.env().record().file().exists(), "no record is left");

        // Registering again creates the file again.
        assert_eq!(
            Cursor.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
        assert_eq!(sandbox.read(BACKUP), None, "there was nothing to back up");
    }
}

/// A file `init` created goes when it holds nothing else afterwards, and
/// stays with what the person put into it.
#[test]
fn a_file_init_created_stays_with_what_the_person_put_into_it() {
    let sandbox = Sandbox::new();
    sandbox.folder(".cursor");
    let launch = sandbox.launch();
    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let with_mine = sandbox.read(FILE).unwrap().replace(
        "\"args\": [\"mcp\"]\n    }\n",
        "\"args\": [\"mcp\"]\n    },\n    \"mine\": { \"command\": \"mine\" }\n",
    );
    sandbox.place(FILE, &with_mine);
    assert_eq!(
        Cursor.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        "{\n  \"mcpServers\": {\n    \"mine\": { \"command\": \"mine\" }\n  }\n}\n"
    );
    assert_eq!(sandbox.files().len(), 1, "no backup: there was no file");
}

/// What Cursor does when a setting is saved: it writes its file again, in
/// its own layout. The bytes `init` put in are then not found, and the
/// entry goes by its structure.
fn written_anew(sandbox: &Sandbox) {
    let text = serde_json::to_string_pretty(&parsed(sandbox)).unwrap();
    sandbox.place(FILE, text);
}

/// Section 9: "A file or a container that `init` created and that holds
/// nothing else afterwards goes with them", and a container the person had
/// stays, also an empty one.
#[test]
fn after_cursor_wrote_its_file_anew_what_init_created_goes_and_what_was_there_stays() {
    for (before, after) in [
        // `mcpServers` was created for the entry.
        ("{\n  \"other\": true\n}\n", Some("{\n  \"other\": true\n}")),
        ("{}\n", Some("{}")),
        // It was there, with nothing in it.
        ("{\"mcpServers\": {}}\n", Some("{\n  \"mcpServers\": {}\n}")),
        // The file held no document.
        ("\n", Some("\n")),
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, before);
        let launch = sandbox.launch();
        assert_eq!(
            Cursor.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        written_anew(&sandbox);
        assert_eq!(
            Cursor.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{before:?}"
        );
        assert_eq!(sandbox.read(FILE).as_deref(), after, "{before:?}");
    }

    // A file that `init` created.
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    written_anew(&sandbox);
    assert_eq!(
        Cursor.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert!(sandbox.files().is_empty());
    assert!(
        !sandbox.path(".cursor").exists(),
        "the folder `init` made for the file goes with it"
    );
}

/// Before the file is replaced it is read again. What Cursor saved in that
/// moment is kept: the entry is put into the file as it is then.
#[test]
fn what_cursor_saves_while_init_edits_the_file_is_kept() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    let saved = OTHER_SERVERS.replace("ghp_sample_token", "ghp_token_saved_just_now");
    let once = std::sync::atomic::AtomicBool::new(false);
    let env = {
        let saved = saved.clone();
        sandbox.pausing(move |path| {
            if !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                std::fs::write(path, &saved).unwrap();
            }
        })
    };
    assert_eq!(Cursor.register(&env, &launch).unwrap(), Change::Added);
    let registered = sandbox.read(FILE).unwrap();
    assert!(
        registered.contains("ghp_token_saved_just_now"),
        "{registered}"
    );
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(saved.as_str()));

    assert_eq!(
        Cursor.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(saved.as_str()));
    assert_eq!(sandbox.read(BACKUP), None);
}

/// A file that is changed every time is left to the person, with the entry
/// to paste.
#[test]
fn a_file_that_keeps_changing_under_init_is_left_to_the_person() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    let saves = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let env = {
        let saves = std::sync::Arc::clone(&saves);
        sandbox.pausing(move |path| {
            let number = saves.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::write(
                path,
                OTHER_SERVERS.replace("ghp_sample_token", &format!("ghp_{number}")),
            )
            .unwrap();
        })
    };
    let change = Cursor.register(&env, &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert_eq!(manual.place, sandbox.path(FILE).display().to_string());
    assert!(manual.reason.contains("kept changing"), "{}", manual.reason);
    assert!(manual.entry.contains(&quoted(&launch.command)));
    assert_eq!(saves.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        OTHER_SERVERS.replace("ghp_sample_token", "ghp_2"),
        "the file is what Cursor saved last"
    );
    assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_file_that_is_created_is_closed_to_other_users_and_one_that_was_there_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;

    let sandbox = Sandbox::new();
    sandbox.folder(".cursor");
    Cursor.register(sandbox.env(), &sandbox.launch()).unwrap();
    assert_eq!(mode(&sandbox.path(FILE)), 0o600);

    let sandbox = Sandbox::new();
    let file = sandbox.place(FILE, OTHER_SERVERS);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    Cursor.register(sandbox.env(), &sandbox.launch()).unwrap();
    assert_eq!(mode(&file), 0o644);
    assert_eq!(mode(&sandbox.path(BACKUP)), 0o644);
}

// ----- A file that cannot be parsed -----

#[test]
fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_entry_is_given_to_paste() {
    for broken in [
        // Cut off in the middle.
        "{\n  \"mcpServers\": {\n    \"github\": {\n",
        // A comma is missing.
        "{\"mcpServers\": {\"a\": {\"command\": \"a\"} \"b\": {\"command\": \"b\"}}}",
        // Not an object where the servers should be.
        "{\"mcpServers\": []}",
        "[]",
        // The servers are there twice: which does Cursor read?
        "{\"mcpServers\": {}, \"mcpServers\": {}}",
        // Comments and no document.
        "// nothing yet\n",
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(FILE, broken);
        let launch = sandbox.launch();
        assert!(
            matches!(
                Cursor.verify(sandbox.env(), &launch),
                Verification::Unknown(_) | Verification::NotRegistered(_)
            ),
            "{broken:?}"
        );

        let change = Cursor.register(sandbox.env(), &launch).unwrap();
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
    let verified = Cursor.verify(sandbox.env(), &sandbox.launch());
    let Verification::Unknown(detail) = verified else {
        panic!("{verified:?}");
    };
    assert!(detail.contains("mcp.json cannot be read"), "{detail}");
    assert!(detail.contains("line 3"), "{detail}");
    assert!(!detail.contains('\n'), "one line: {detail:?}");
}

// ----- A registration that fails -----

/// After a registration that failed, the record is what it was before. A
/// record that named Cursor for an entry that was never written would have
/// a later `init --remove` take out an entry the person wrote by hand in
/// the meantime.
#[test]
fn a_registration_that_fails_leaves_nothing_in_the_record() {
    // The file is there and cannot be backed up: a folder has the name.
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    sandbox.folder(BACKUP);
    let launch = sandbox.launch();
    let error = Cursor.register(sandbox.env(), &launch).unwrap_err();
    assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "nothing was written, so nothing is recorded"
    );

    // The same when an entry that starts something else was to be replaced.
    let sandbox = Sandbox::new();
    let stale =
        "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\": \"/old/handoff\" }\n  }\n}\n";
    sandbox.place(FILE, stale);
    sandbox.folder(BACKUP);
    assert!(Cursor.register(sandbox.env(), &launch).is_err());
    assert_eq!(sandbox.read(FILE).as_deref(), Some(stale));
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- An entry that is there already -----

#[test]
fn an_entry_that_is_right_is_left_alone_byte_for_byte() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    // Written by hand: on one line, in another order.
    let by_hand = format!(
        "{{\"mcpServers\": {{\"handoff\": {{\"args\": [\"mcp\"], \"command\": {}, \"type\": \
         \"stdio\"}}, \"github\": {{\"command\": \"npx\"}}}}}}",
        quoted(&launch.command)
    );
    sandbox.place(FILE, &by_hand);
    assert!(Cursor.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), by_hand);
    assert_eq!(sandbox.read(BACKUP), None, "nothing was written");
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "an entry `init` did not add is not recorded as its own"
    );
}

/// An entry that starts the launch command is the entry, whatever else a
/// person put into it: a later `init` leaves it byte for byte, and `doctor`
/// calls it registered. `envFile` is a member Cursor's documentation gives a
/// local server ("Path to an environment file to load more variables").
#[test]
fn what_else_the_person_put_into_the_entry_does_not_make_it_another_entry() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, OTHER_SERVERS);
    let launch = sandbox.launch();
    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    // The person adds two members to the entry `init` wrote, and an empty
    // list of variables.
    let registered = sandbox.read(FILE).unwrap();
    let edited = registered.replace(
        "\"args\": [\"mcp\"]\n",
        "\"args\": [\"mcp\"],\n      \"env\": {},\n      \"envFile\": \".env\", // mine\n      \"x-note\": { \"why\": \"kept\" }\n",
    );
    assert_ne!(edited, registered);
    sandbox.place(FILE, &edited);

    // A later run of `init`, and of `doctor`.
    let later = sandbox.later();
    let verified = Cursor.verify(&later, &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with(&format!("mcp.json starts {}", launch.command_line()))),
        "{verified:?}"
    );
    assert_eq!(
        Cursor.register(&later, &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(FILE).unwrap(), edited, "byte for byte");
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(OTHER_SERVERS),
        "the later run wrote nothing, so it backed nothing up"
    );

    // `init --remove` still takes the whole entry out.
    assert_eq!(Cursor.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
}

/// What is started is the command, its arguments and its variables. An
/// entry for another handoff folder is another entry, also when it holds
/// more than `init` writes.
#[test]
fn an_entry_for_another_folder_is_another_entry_whatever_else_it_holds() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let elsewhere = format!(
        "{{\n  \"mcpServers\": {{\n    \"handoff\": {{ \"type\": \"stdio\", \"command\": {}, \"args\": [\"mcp\"], \"env\": {{ \"HANDOFF_HOME\": \"/elsewhere\" }}, \"envFile\": \".env\" }}\n  }}\n}}\n",
        quoted(&launch.command)
    );
    sandbox.place(FILE, &elsewhere);
    assert!(matches!(
        Cursor.verify(sandbox.env(), &launch),
        Verification::Different(_)
    ));
    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
    );
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(elsewhere.as_str()));

    // And the other way round: the folder that is not the default one must
    // be in the entry.
    let sandbox = Sandbox::new();
    let moved = sandbox.launch_elsewhere();
    let without = format!(
        "{{\n  \"mcpServers\": {{\n    \"handoff\": {{ \"type\": \"stdio\", \"command\": {}, \"args\": [\"mcp\"], \"envFile\": \".env\" }}\n  }}\n}}\n",
        quoted(&moved.command)
    );
    sandbox.place(FILE, &without);
    assert!(matches!(
        Cursor.verify(sandbox.env(), &moved),
        Verification::Different(_)
    ));
    assert_eq!(
        Cursor.register(sandbox.env(), &moved).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
    );
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&moved));
}

#[test]
fn an_entry_with_another_path_is_replaced_and_nothing_else_changes() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    let stale = OTHER_SERVERS.replace(
        "    \"linear\": {",
        "    \"handoff\": {\n      \"type\": \"stdio\",\n      \"command\": \
         \"/old/place/handoff\",\n      \"args\": [\"mcp\"]\n    },\n    \"linear\": {",
    );
    assert_ne!(stale, OTHER_SERVERS);
    sandbox.place(FILE, &stale);

    let verified = Cursor.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(detail)
            if detail.ends_with("it starts /old/place/handoff mcp")),
        "{verified:?}"
    );

    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)]),
        "`init` did not write that entry, so the answer names the backup that holds it"
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        stale.replace("\"/old/place/handoff\"", &quoted(&launch.command)),
        "only the value of the entry changed"
    );
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(stale.as_str()));
    assert!(Cursor.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        Cursor.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );

    // Removing puts back what the entry was before `init`, byte for byte
    // (section 9: "`init --remove` puts it back in the place of what `init`
    // wrote"), and the backup goes with the file being what it holds.
    assert_eq!(
        Cursor.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(stale.as_str()));
    assert_eq!(sandbox.read(BACKUP), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// A file of the person's with a server of their own under the name.
fn with_a_server_of_the_persons_own() -> String {
    let own = OTHER_SERVERS.replace(
        "    \"linear\": {",
        "    \"handoff\": {\n      \"command\": \"/opt/other/handoff-notes\",\n      \"env\": { \
         \"TOKEN\": \"sample_token_of_mine\" }\n    },\n    \"linear\": {",
    );
    assert_ne!(own, OTHER_SERVERS);
    own
}

/// Registering twice does not lose what the first one replaced, also when
/// the second writes another entry over the one `init` wrote: the person's
/// own server survives two runs of `init` and comes back with one `init
/// --remove`, byte for byte.
#[test]
fn a_server_of_the_persons_own_is_put_back_also_after_init_replaced_its_own_entry() {
    let sandbox = Sandbox::new();
    let own = with_a_server_of_the_persons_own();
    sandbox.place(FILE, &own);
    assert_eq!(
        Cursor
            .register(sandbox.env(), &sandbox.launch_elsewhere())
            .unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(BACKUP)])
    );
    let launch = sandbox.launch();
    for expected in [Change::Replaced, Change::AlreadyRight] {
        assert_eq!(
            Cursor.register(&sandbox.later(), &launch).unwrap(),
            expected
        );
    }
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(sandbox.read(BACKUP).as_deref(), Some(own.as_str()));

    assert_eq!(
        Cursor.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(own.as_str()));
    assert_eq!(sandbox.read(BACKUP), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// Section 9: "A part the person has changed otherwise is theirs", and
/// "`init --remove` leaves it, says so, and forgets it". The server the
/// person had before `init` is not put back over it.
#[test]
fn a_server_of_the_persons_own_is_not_put_back_over_an_entry_the_person_changed_since() {
    let sandbox = Sandbox::new();
    let own = with_a_server_of_the_persons_own();
    sandbox.place(FILE, &own);
    let launch = sandbox.launch();
    Cursor.register(sandbox.env(), &launch).unwrap();
    let theirs = sandbox
        .read(FILE)
        .unwrap()
        .replace(&quoted(&launch.command), "\"/opt/newer/notes\"");
    sandbox.place(FILE, &theirs);

    let answer = Cursor.unregister(&sandbox.later()).unwrap();
    let Change::Manual(manual) = &answer else {
        panic!("{answer:?}");
    };
    assert!(
        manual.reason.contains("was changed since"),
        "{}",
        manual.reason
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(theirs.as_str()));
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(own.as_str()),
        "what the person had before `init` is still in the backup"
    );
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "the record forgets the entry, and what it replaced with it"
    );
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
        Cursor.register(sandbox.env(), &earlier).unwrap(),
        Change::Added
    );
    let launch = sandbox.launch();
    assert!(matches!(
        Cursor.verify(sandbox.env(), &launch),
        Verification::Different(_)
    ));
    assert_eq!(
        Cursor.register(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(parsed(&sandbox)["mcpServers"]["handoff"], entry_of(&launch));
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(OTHER_SERVERS),
        "the backup holds the file as it was before `init` first changed it"
    );

    assert_eq!(
        Cursor.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(OTHER_SERVERS));
    assert_eq!(sandbox.read(BACKUP), None);
}

/// The backup is never replaced. Where one from an earlier change is in
/// the way, nothing would hold a server of the person's own, so it is not
/// replaced: the person gets the entry to paste.
#[test]
fn a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    let sandbox = Sandbox::new();
    let own = "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\": \"/opt/mine\" }\n  }\n}\n";
    sandbox.place(FILE, own);
    sandbox.place(BACKUP, "what the file was before an earlier init");
    let launch = sandbox.launch();
    let change = Cursor.register(sandbox.env(), &launch).unwrap();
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
    assert!(manual.entry.contains(&quoted(&launch.command)));
    assert_eq!(sandbox.read(FILE).as_deref(), Some(own));
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some("what the file was before an earlier init")
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

#[test]
fn an_entry_without_the_type_or_that_is_no_entry_at_all_is_replaced() {
    for (found, starts) in [
        (
            r#"{"command": "npx", "args": ["-y", "@handoffmd/cli", "mcp"]}"#,
            "npx -y @handoffmd/cli mcp",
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
        let verified = Cursor.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Different(detail)
                if detail.ends_with(&format!("it starts {starts}"))),
            "{verified:?}"
        );
        assert_eq!(
            Cursor.register(sandbox.env(), &launch).unwrap(),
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
    Cursor.register(sandbox.env(), &sandbox.launch()).unwrap();
    // The person changes a server, and adds one after the entry.
    let changed = sandbox
        .read(FILE)
        .unwrap()
        .replace("ghp_sample_token", "ghp_another_token")
        .replace(
            "\"args\": [\"mcp\"]\n    }\n",
            "\"args\": [\"mcp\"]\n    },\n    \"mine\": { \"command\": \"mine\" }\n",
        );
    sandbox.place(FILE, &changed);

    // A later run of `init --remove`.
    let later = sandbox.later();
    assert_eq!(Cursor.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        OTHER_SERVERS
            .replace("ghp_sample_token", "ghp_another_token")
            .replace(
                "LINEAR_KEY}\" }\n    }\n",
                "LINEAR_KEY}\" }\n    },\n    \"mine\": { \"command\": \"mine\" }\n"
            )
    );
    assert_eq!(
        sandbox.read(BACKUP).as_deref(),
        Some(OTHER_SERVERS),
        "the backup is never replaced, and it stays: the file is not what it holds"
    );
}

/// Section 9: "An entry or a skill named `handoff` that `init` did not
/// write is replaced. `init` says so and names the backup that holds it",
/// and "a part a person had in place stays". An entry `init` wrote that the
/// person has since made start something else is no longer what `init`
/// wrote. The backup holds the file as it was before `init`, and is never
/// replaced, so nothing would hold the person's change: a later `init`
/// leaves it, and so does `init --remove`. Each says so.
#[test]
fn a_change_the_person_made_to_inits_entry_is_left_by_a_later_init_and_by_init_remove() {
    // The person gives the entry a variable of their own, or puts a server
    // of their own in its place.
    type Edit = dyn Fn(&str) -> String;
    let changes: [(&str, &Edit); 2] = [
        ("secret-p1", &|registered: &str| {
            registered.replace(
                "\"args\": [\"mcp\"]\n",
                "\"args\": [\"mcp\"],\n      \"env\": { \"PROXY_TOKEN\": \"secret-p1\" }\n",
            )
        }),
        ("secret-p2", &|registered: &str| {
            let start = registered.find("\"handoff\": {").unwrap();
            let end = start + registered[start..].find('}').unwrap() + 1;
            format!(
                "{}\"handoff\": {{ \"url\": \"https://mine.example/mcp\", \"headers\": {{ \
                 \"Authorization\": \"Bearer secret-p2\" }} }}{}",
                &registered[..start],
                &registered[end..]
            )
        }),
    ];
    for (secret, change) in changes {
        for later_step in ["register", "unregister"] {
            let sandbox = Sandbox::new();
            sandbox.place(FILE, OTHER_SERVERS);
            let launch = sandbox.launch();
            assert_eq!(
                Cursor.register(sandbox.env(), &launch).unwrap(),
                Change::Added
            );
            let changed = change(&sandbox.read(FILE).unwrap());
            assert!(changed.contains(secret));
            serde_json::from_str::<serde_json::Value>(&changed).unwrap();
            sandbox.place(FILE, &changed);

            let later = sandbox.later();
            let answer = match later_step {
                "register" => Cursor.register(&later, &launch).unwrap(),
                _ => Cursor.unregister(&later).unwrap(),
            };
            let Change::Manual(manual) = &answer else {
                panic!("{secret}, {later_step}: {answer:?}");
            };
            assert!(
                manual.reason.contains("changed"),
                "{secret}, {later_step}: {}",
                manual.reason
            );
            assert_eq!(
                sandbox.read(FILE).as_deref(),
                Some(changed.as_str()),
                "{secret}, {later_step}: the person's entry is left byte for byte"
            );
            assert_eq!(
                sandbox.holding(secret),
                [Path::new(FILE)],
                "{secret}, {later_step}"
            );
            assert_eq!(sandbox.read(BACKUP).as_deref(), Some(OTHER_SERVERS));
            if later_step == "unregister" {
                // It is the person's now: the record no longer names it,
                // so a later `init --remove` does not look at Cursor.
                assert!(sandbox.env().record().tools().unwrap().is_empty());
            }
        }
    }
}

#[test]
fn an_entry_a_person_wrote_is_removed_also_without_a_record_and_other_names_stay() {
    let sandbox = Sandbox::new();
    let by_hand = "{\n  \"mcpServers\": {\n    \"handoff\": { \"command\": \"/somewhere/handoff\", \
                   \"args\": [\"mcp\"] },\n    \"handoff-dev\": { \"command\": \"cargo\" }\n  }\n}\n";
    sandbox.place(FILE, by_hand);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_eq!(Cursor.unregister(sandbox.env()).unwrap(), Change::Removed);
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
        Cursor.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty(), "no file and no folder is made");

    sandbox.place(FILE, OTHER_SERVERS);
    assert_eq!(
        Cursor.unregister(sandbox.env()).unwrap(),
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
    let change = Cursor.unregister(sandbox.env()).unwrap();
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
        Cursor.verify(sandbox.env(), &launch),
        Verification::NotRegistered(_)
    ));
    assert!(sandbox.files().is_empty());

    sandbox.place(FILE, OTHER_SERVERS);
    let verified = Cursor.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::NotRegistered(detail)
            if detail.ends_with("mcp.json has no server named handoff")),
        "{verified:?}"
    );

    Cursor.register(sandbox.env(), &launch).unwrap();
    let verified = Cursor.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(detail)
            if detail.ends_with(&format!("mcp.json starts {}", launch.command_line()))),
        "{verified:?}"
    );
    let files = sandbox.files();
    Cursor.verify(sandbox.env(), &launch);
    assert_eq!(sandbox.files(), files);
}
