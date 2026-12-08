//! The checks the adapters of Codex and Grok Build share (section 9, Agent
//! tool adapters; section 12, acceptance test 17).
//!
//! Both tools keep their servers in a `config.toml`, one table
//! `[mcp_servers.<name>]` each, and `init` edits that file itself: section
//! 9, "Codex, Grok Build and Gemini CLI. Each has an `mcp add` command, and
//! `init` does not use it." Each check here takes a [`Tool`], and each
//! adapter's test file has a test for each check, named as the acceptance
//! test or the rule it proves.
//!
//! A test file includes this file by its path, after the sandbox:
//!
//! ```ignore
//! #[path = "support/adapters.rs"]
//! mod support;
//! #[path = "support/toml_tool.rs"]
//! mod toml_tool;
//! #[path = "support/toml_adapter.rs"]
//! mod toml_adapter;
//! ```
//!
//! No check runs a real tool. The tool's command is put on the sandbox's
//! `PATH` as a stand-in that only counts its runs, and every check that
//! changes a file asserts that it was never run.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use handoff_cli::adapters::toml_file::{self, Form};
use handoff_cli::adapters::{Adapter, AdapterError, Change, Detection, Launch, Verification};

use crate::support::{
    Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own, fail,
};

/// What is added to a file's name to name its backup.
const BACKUP_SUFFIX: &str = ".handoff-backup";

/// One of the two tools.
pub struct Tool {
    /// Its adapter.
    pub adapter: &'static dyn Adapter,
    /// The adapter's name: the tool's name in section 9's table.
    pub name: &'static str,
    /// Its command, which `init` looks for and never runs.
    pub command: &'static str,
    /// Its folder in the home directory.
    pub folder: &'static str,
    /// Its file, inside the home directory.
    pub file: &'static str,
    /// The variable that names another folder.
    pub folder_variable: &'static str,
    /// How its documentation writes a server's variables.
    pub form: Form,
    /// A file with settings, other servers and comments in every place a
    /// comment can be.
    pub sample: &'static str,
    /// What must be in the sample as often after a change as before it.
    pub kept: &'static [&'static str],
    /// The header of the last table of the sample, with its line feed: a
    /// table of the person's own is put before it.
    pub last_table: &'static str,
}

impl Tool {
    /// Its backup, inside the home directory.
    pub fn backup(&self) -> String {
        format!("{}{BACKUP_SUFFIX}", self.file)
    }

    /// A sandbox with this file in it, and the tool's command on the
    /// `PATH` as a stand-in that fails if it is ever run.
    pub fn sandbox_with(&self, sample: &str) -> Sandbox {
        let sandbox = Sandbox::new();
        sandbox.place(self.file, sample);
        self.install(&sandbox);
        sandbox
    }

    /// Puts the tool's command on the `PATH`. It is never to be run, and
    /// fails when it is.
    pub fn install(&self, sandbox: &Sandbox) {
        sandbox.command(self.command, |_| {
            fail(1, "this stand-in is never to be run")
        });
    }

    /// The table `init` writes for `launch`, as the tool's documentation
    /// writes one, with a line feed at the end of each line.
    pub fn table(&self, launch: &Launch) -> String {
        toml_file::document(&["mcp_servers", "handoff"], launch, self.form)
    }

    /// The entry of the sandbox's file, as the tool would read it.
    pub fn entry(&self, sandbox: &Sandbox) -> Option<serde_json::Value> {
        let text = sandbox.read(self.file)?;
        let value = crate::toml_tool::read(&text);
        let entry = value.get("mcp_servers")?.get("handoff")?;
        Some(entry.clone())
    }

    /// The sample with a table of the person's own named `handoff` before
    /// its last table.
    pub fn with_own(&self) -> String {
        let own = self.sample.replace(
            self.last_table,
            &format!(
                "[mcp_servers.handoff]\n# mine\nurl = \"https://mine.example/mcp\"\n\
                 bearer_token_env_var = \"MY_OWN_TOKEN\"\n\n{}",
                self.last_table
            ),
        );
        assert_ne!(own, self.sample, "the sample has its last table");
        own
    }

    /// [`Tool::with_own`] after that table was taken out by its lines, with
    /// the blank line that set it apart: the sample.
    pub fn without_own(&self) -> String {
        self.sample.to_owned()
    }
}

/// The entry `init` writes for `launch`, as a tool reads it.
pub fn entry_of(launch: &Launch) -> serde_json::Value {
    let mut entry = serde_json::json!({ "command": launch.command, "args": launch.args });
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

/// A string as TOML writes it.
pub fn quoted(text: &str) -> String {
    toml_edit::Value::from(text).to_string()
}

fn assert_nothing_run(tool: &Tool, sandbox: &Sandbox) {
    assert!(
        sandbox.all_runs().is_empty(),
        "{}: the file is edited, and no command is run: {:?}",
        tool.name,
        sandbox.all_runs()
    );
}

// ----- Detecting -----

/// By its command on the `PATH` or by its folder, and running nothing.
pub fn found_by_its_command_or_by_its_folder(tool: &Tool) {
    let sandbox = Sandbox::new();
    assert_eq!(tool.adapter.name(), tool.name);
    assert_eq!(tool.adapter.detect(sandbox.env()), Detection::Absent);

    // A file of that name is not the folder.
    let file = sandbox.place(tool.folder, "not a folder");
    assert_eq!(tool.adapter.detect(sandbox.env()), Detection::Absent);
    std::fs::remove_file(file).unwrap();

    let folder = sandbox.folder(tool.folder);
    assert_eq!(
        tool.adapter.detect(sandbox.env()),
        Detection::Folder(folder.clone())
    );
    tool.install(&sandbox);
    let Detection::Command(found) = tool.adapter.detect(sandbox.env()) else {
        panic!("the command is on the PATH");
    };
    assert_eq!(found.file_name().unwrap(), tool.command);
    std::fs::remove_dir(&folder).unwrap();
    assert!(matches!(
        tool.adapter.detect(sandbox.env()),
        Detection::Command(_)
    ));
    assert_nothing_run(tool, &sandbox);
    assert!(sandbox.files().is_empty(), "detecting creates nothing");
    assert_eq!(tool.adapter.by_hand(sandbox.env(), &sandbox.launch()), None);

    // Other commands, and another tool's folder, do not show it.
    let sandbox = Sandbox::new();
    for other in [
        format!("{}-cli", tool.command),
        format!("x{}", tool.command),
    ] {
        sandbox.command(&other, |_| fail(1, "never run"));
    }
    sandbox.folder(".cursor");
    sandbox.folder(".config");
    assert_eq!(tool.adapter.detect(sandbox.env()), Detection::Absent);
    assert_nothing_run(tool, &sandbox);
}

/// No program of the tool's name is started, even where one is on the
/// `PATH`: not to register, not to verify and not to remove.
pub fn no_program_of_that_name_is_started(tool: &Tool) {
    let sandbox = tool.sandbox_with(tool.sample);
    let launch = sandbox.launch();
    assert!(!tool.adapter.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        tool.adapter.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        tool.adapter.register(sandbox.env(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert!(tool.adapter.verify(sandbox.env(), &launch).is_registered());
    assert_eq!(
        tool.adapter.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(tool.sample));
    assert_nothing_run(tool, &sandbox);
}

/// The variable that names another folder: that folder's file is the one
/// read and changed, and one that is not an absolute path is not followed.
pub fn the_folder_the_variable_names(tool: &Tool) {
    let sandbox = Sandbox::new();
    let moved = sandbox.path("work/tool-home");
    sandbox.set_var(tool.folder_variable, moved.clone());

    // The folder in the home directory is not the tool's any more.
    sandbox.place(tool.file, tool.sample);
    assert_eq!(tool.adapter.detect(sandbox.env()), Detection::Absent);
    sandbox.place("work/tool-home/config.toml", tool.sample);
    assert_eq!(
        tool.adapter.detect(sandbox.env()),
        Detection::Folder(moved.clone())
    );
    let created = acceptance_17(&sandbox, tool.adapter, tool.kept);
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(tool.sample));
    assert_eq!(
        sandbox.read("work/tool-home/config.toml").as_deref(),
        Some(tool.sample)
    );
    assert_eq!(sandbox.files().len(), 2, "no backup is left");

    // An empty value is no value.
    sandbox.set_var(tool.folder_variable, "");
    assert!(matches!(
        tool.adapter.verify(sandbox.env(), &sandbox.launch()),
        Verification::NotRegistered(line) if line.contains(tool.folder)
    ));
}

/// A folder variable that is not an absolute path names a folder that
/// depends on where a command runs. It is not followed: nothing is read or
/// written, the folder shows no tool, and the person gets the table.
pub fn a_folder_variable_that_is_not_absolute_is_left_to_the_person(tool: &Tool) {
    let sandbox = Sandbox::new();
    sandbox.place(tool.file, tool.sample);
    sandbox.folder("relative");
    sandbox.set_var(tool.folder_variable, "relative");
    let launch = sandbox.launch();
    let before = sandbox.files();
    assert_eq!(tool.adapter.detect(sandbox.env()), Detection::Absent);

    let change = tool.adapter.register(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(
        manual.reason.contains(tool.folder_variable),
        "{}",
        manual.reason
    );
    assert_eq!(manual.entry, tool.table(&launch));
    assert!(matches!(
        tool.adapter.unregister(sandbox.env()).unwrap(),
        Change::Manual(_)
    ));
    assert!(matches!(
        tool.adapter.verify(sandbox.env(), &launch),
        Verification::Unknown(line) if line.contains(tool.folder_variable)
    ));
    assert_eq!(sandbox.files(), before);
    assert!(sandbox.env().record().tools().unwrap().is_empty());

    // The command still shows the tool, and the same is answered.
    tool.install(&sandbox);
    assert!(matches!(
        tool.adapter.detect(sandbox.env()),
        Detection::Command(_)
    ));
    assert!(matches!(
        tool.adapter.register(sandbox.env(), &launch).unwrap(),
        Change::Manual(_)
    ));
    assert_eq!(sandbox.files(), before);
    assert_nothing_run(tool, &sandbox);
}

// ----- Acceptance test 17 -----

/// The sample, in one run and in later runs: the original file byte for
/// byte afterwards, and no backup left.
pub fn a_file_with_other_servers_other_tables_and_comments(tool: &Tool) {
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = tool.sandbox_with(tool.sample);
        let created = check(&sandbox, tool.adapter, tool.kept);
        assert!(created.is_empty(), "{created:?}");
        assert_eq!(sandbox.read(tool.file).as_deref(), Some(tool.sample));
        assert_eq!(sandbox.files().len(), 1, "no backup is left");
        assert_nothing_run(tool, &sandbox);
    }
}

/// Over a table of the person's own named `handoff`. Section 9: it "is
/// replaced. `init` says so and names the backup that holds it. The record
/// keeps what was replaced, and `init --remove` puts it back in the place
/// of what `init` wrote: the same bytes in a file `init` edits."
///
/// `init`'s table goes at the end of the file (section 9), and the person's
/// stood before the sample's last table. So the file is byte for byte what
/// it was only because the person's lines go back where they were cut.
pub fn over_a_server_of_the_persons_own_named_handoff(tool: &Tool) {
    let own = tool.with_own();
    let sandbox = tool.sandbox_with(&own);
    let seen = acceptance_17_over_the_persons_own(&sandbox, tool.adapter, tool.kept);
    assert_eq!(seen.backups, [Path::new(&tool.backup())]);
    assert_eq!(
        seen.registered[Path::new(&tool.backup())],
        own.as_bytes(),
        "the backup held the person's own"
    );
    assert_eq!(
        seen.registered[Path::new(tool.file)],
        format!("{}\n{}", tool.without_own(), tool.table(&sandbox.launch())).as_bytes(),
        "the person's table was out, and `init`'s at the end"
    );
    assert_eq!(
        sandbox.read(tool.file).as_deref(),
        Some(own.as_str()),
        "the person's table is back where it stood, and every byte is what it was"
    );
    assert_eq!(
        sandbox.read(&tool.backup()),
        None,
        "the file is again what the backup held, so the backup is gone"
    );
    assert_nothing_run(tool, &sandbox);
}

/// Registering twice does not lose what the first one replaced, also when
/// the second writes another table over the one `init` wrote: the record
/// goes on keeping the person's own lines.
pub fn the_persons_own_table_is_put_back_also_after_init_replaced_its_own_table(tool: &Tool) {
    let own = tool.with_own();
    let sandbox = tool.sandbox_with(&own);
    assert_eq!(
        tool.adapter
            .register(sandbox.env(), &sandbox.launch_elsewhere())
            .unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(&tool.backup())])
    );
    let launch = sandbox.launch();
    for expected in [Change::Replaced, Change::AlreadyRight] {
        assert_eq!(
            tool.adapter.register(&sandbox.later(), &launch).unwrap(),
            expected
        );
    }
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        format!("{}\n{}", tool.without_own(), tool.table(&launch))
    );
    assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(own.as_str()));
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(own.as_str()));
    assert_eq!(sandbox.read(&tool.backup()), None);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_nothing_run(tool, &sandbox);
}

/// What the person changed elsewhere in the file since stays, and the
/// person's own table still goes back where it stood. Where the tool wrote
/// its file anew, so that the place is no longer found, the table goes to
/// the end of the file, where `init`'s stood, and the file reads as it did
/// with the person's own server back.
pub fn the_persons_own_table_is_put_back_into_a_file_that_was_changed_since(tool: &Tool) {
    let own = tool.with_own();
    let own_entry = crate::toml_tool::read(&own)["mcp_servers"]["handoff"].clone();

    // A line added at the top: the place is found counted from the end.
    let sandbox = tool.sandbox_with(&own);
    let launch = sandbox.launch();
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    let registered = sandbox.read(tool.file).unwrap();
    sandbox.place(tool.file, format!("# added since\n{registered}"));
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        format!("# added since\n{own}")
    );
    assert_eq!(
        sandbox.read(&tool.backup()).as_deref(),
        Some(own.as_str()),
        "the file is not what the backup holds, so the backup stays"
    );

    // The file written anew, without its comments and blank lines.
    let sandbox = tool.sandbox_with(&own);
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    let anew: String = sandbox
        .read(tool.file)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .map(|line| format!("{line}\n"))
        .collect();
    sandbox.place(tool.file, &anew);
    let anew_without = anew
        .split("[mcp_servers.handoff]\n")
        .next()
        .unwrap()
        .to_owned();
    assert!(anew.starts_with(&anew_without) && anew_without.len() < anew.len());
    let others = {
        let mut value = crate::toml_tool::read(&anew);
        value["mcp_servers"]
            .as_object_mut()
            .unwrap()
            .remove("handoff");
        value
    };
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    let after = sandbox.read(tool.file).unwrap();
    assert_eq!(tool.entry(&sandbox), Some(own_entry));
    // The lines that were cut, with the blank line that set them apart.
    assert_eq!(
        after,
        format!(
            "{anew_without}\n[mcp_servers.handoff]\n# mine\nurl = \"https://mine.example/mcp\"\n\
             bearer_token_env_var = \"MY_OWN_TOKEN\"\n"
        ),
        "the same bytes, at the end"
    );
    let mut said = crate::toml_tool::read(&after);
    said["mcp_servers"]
        .as_object_mut()
        .unwrap()
        .remove("handoff");
    assert_eq!(said, others, "nothing else changed");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_nothing_run(tool, &sandbox);
}

/// Section 9: "A part the person has changed otherwise is theirs", and
/// "`init --remove` leaves it, says so, and forgets it". The table the
/// person had before `init` is not put back over it, or beside it.
pub fn the_persons_own_table_is_not_put_back_over_a_table_the_person_changed_since(tool: &Tool) {
    let own = tool.with_own();
    let sandbox = tool.sandbox_with(&own);
    let launch = sandbox.launch();
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    let theirs = sandbox
        .read(tool.file)
        .unwrap()
        .replace(&quoted(&launch.command), "\"/opt/newer/notes\"");
    sandbox.place(tool.file, &theirs);

    let answer = tool.adapter.unregister(&sandbox.later()).unwrap();
    let Change::Manual(manual) = &answer else {
        panic!("{answer:?}");
    };
    assert!(
        manual.reason.contains("was changed since"),
        "{}",
        manual.reason
    );
    assert_eq!(sandbox.read(tool.file).unwrap(), theirs);
    assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(own.as_str()));
    assert!(
        sandbox.env().record().tools().unwrap().is_empty(),
        "the record forgets the table, and what it replaced with it"
    );

    // Where the person took `init`'s table out, nothing is put back either.
    let sandbox = tool.sandbox_with(&own);
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    sandbox.place(tool.file, tool.without_own());
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(tool.file).unwrap(), tool.without_own());
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_nothing_run(tool, &sandbox);
}

/// Keys of the table of all servers are the keys of whatever table stands
/// above them. Where the person has since taken that table away, the keys
/// cannot be put back without changing what the file says, so the file is
/// left as it is, with `init`'s table in it, and the answer says so and
/// names the backup.
pub fn the_persons_own_keys_are_not_put_back_where_they_would_say_something_else(tool: &Tool) {
    let own = "[mcp_servers]\nhandoff.command = \"/opt/mine\"\nhandoff.args = [\"x\"]\n\n[tui]\n";
    let sandbox = tool.sandbox_with(own);
    let launch = sandbox.launch();
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    let changed = sandbox
        .read(tool.file)
        .unwrap()
        .replace("[mcp_servers]\n\n[tui]\n", "[tui]\ntheme = \"dark\"\n");
    assert!(!changed.starts_with("[mcp_servers]\n"), "{changed}");
    sandbox.place(tool.file, &changed);

    let answer = tool.adapter.unregister(&sandbox.later()).unwrap();
    let Change::Manual(manual) = &answer else {
        panic!("{answer:?}");
    };
    assert!(
        manual.reason.contains("cannot be put back")
            && manual
                .reason
                .contains(&sandbox.path(&tool.backup()).display().to_string()),
        "{}",
        manual.reason
    );
    assert_eq!(sandbox.read(tool.file).unwrap(), changed, "left as it is");
    assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(own));
    assert_eq!(
        sandbox.env().record().tools().unwrap(),
        [tool.name],
        "nothing was taken out, so the record keeps the tool"
    );
    assert_nothing_run(tool, &sandbox);
}

/// Files without servers.
pub fn a_file_with_settings_and_no_servers(tool: &Tool) {
    for sample in [
        "model = \"gpt-5.2\"\n",
        "# Nothing but a comment.\n",
        "# No line feed at the end.",
        "model = \"gpt-5.2\"\n\n[tui]\ntheme = \"dark\"\n\n# The end.\n",
        "[mcp_servers]\n",
        "[mcp_servers] # the servers\n# none yet\n",
    ] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = tool.sandbox_with(sample);
            let created = check(&sandbox, tool.adapter, &[]);
            assert!(created.is_empty(), "{sample:?}: {created:?}");
            assert_eq!(sandbox.read(tool.file).as_deref(), Some(sample));
            assert_eq!(sandbox.files().len(), 1, "{sample:?}");
        }
    }
}

/// Files that hold nothing.
pub fn an_empty_file(tool: &Tool) {
    for blank in ["", "\n", "\r\n"] {
        let sandbox = tool.sandbox_with(blank);
        let created = acceptance_17(&sandbox, tool.adapter, &[]);
        assert!(created.is_empty(), "{blank:?}: {created:?}");
        assert_eq!(sandbox.read(tool.file).as_deref(), Some(blank));
        assert_eq!(sandbox.files().len(), 1);
    }
    let sandbox = tool.sandbox_with("");
    let launch = sandbox.launch();
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        tool.table(&launch),
        "an empty file gets just the table"
    );
}

/// Section 9: "a file that did not exist does not exist", and the folder
/// `init` made for it goes too.
pub fn a_missing_file_is_created_and_does_not_exist_afterwards(tool: &Tool) {
    for with_folder in [true, false] {
        for check in [acceptance_17, acceptance_17_in_later_runs] {
            let sandbox = Sandbox::new();
            if with_folder {
                sandbox.folder(tool.folder);
            }
            tool.install(&sandbox);
            let launch = sandbox.launch();
            assert!(matches!(
                tool.adapter.verify(sandbox.env(), &launch),
                Verification::NotRegistered(line) if line.contains("config.toml is not there")
            ));
            let created = check(&sandbox, tool.adapter, &[]);
            assert!(created.is_empty(), "{created:?}");
            assert!(sandbox.files().is_empty(), "no file and no backup");
            assert_eq!(
                sandbox.path(tool.folder).is_dir(),
                with_folder,
                "a folder that was there stays, and one `init` made goes"
            );
            assert!(!sandbox.env().record().file().exists(), "no record is left");
            assert_nothing_run(tool, &sandbox);
        }
    }

    // What `init` writes into a new file: the table and nothing else, and
    // a file closed to other users.
    let sandbox = Sandbox::new();
    let launch = sandbox.launch_elsewhere();
    assert_eq!(
        tool.adapter.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(sandbox.read(tool.file).unwrap(), tool.table(&launch));
    assert_eq!(
        sandbox.read(&tool.backup()),
        None,
        "there was nothing to back up"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(sandbox.path(tool.file))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o600);
    }
}

/// Windows line endings and no line feed at the end.
pub fn a_file_with_windows_line_endings_and_no_final_line_feed(tool: &Tool) {
    let windows = tool.sample.replace('\n', "\r\n");
    let windows = windows.trim_end_matches("\r\n");
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = tool.sandbox_with(windows);
        let created = check(&sandbox, tool.adapter, tool.kept);
        assert!(created.is_empty(), "{created:?}");
        assert_eq!(sandbox.read(tool.file).as_deref(), Some(windows));
    }
    let sandbox = tool.sandbox_with(windows);
    let launch = sandbox.launch_elsewhere();
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    let registered = sandbox.read(tool.file).unwrap();
    assert_eq!(
        registered,
        format!(
            "{windows}\r\n\r\n{}",
            tool.table(&launch).replace('\n', "\r\n")
        )
    );
    assert_eq!(tool.entry(&sandbox), Some(entry_of(&launch)));
}

/// Servers written as dotted keys get the table below them.
pub fn servers_written_as_dotted_keys(tool: &Tool) {
    for sample in [
        "# Mine.\nmcp_servers.github.command = \"npx\" # dotted\n",
        "[mcp_servers]\ngithub.command = \"npx\"\ngithub.args = [\"-y\", \"gh\"]\n",
    ] {
        let sandbox = tool.sandbox_with(sample);
        let created = acceptance_17_in_later_runs(&sandbox, tool.adapter, &["github.command"]);
        assert!(created.is_empty(), "{created:?}");
        assert_eq!(sandbox.read(tool.file).as_deref(), Some(sample));
    }
}

/// All servers written as one inline table: no table can be added below
/// it. The file is left as it is and the person gets the table to paste.
pub fn servers_written_as_one_inline_table_are_left_to_the_person(tool: &Tool) {
    for sample in [
        "mcp_servers = { github = { command = \"npx\" } }\n",
        "mcp_servers = {}\n",
    ] {
        let sandbox = tool.sandbox_with(sample);
        let launch = sandbox.launch();
        let change = tool.adapter.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{sample:?}: {change:?}");
        };
        assert_eq!(manual.place, sandbox.path(tool.file).display().to_string());
        assert!(manual.reason.contains("inline table"), "{}", manual.reason);
        assert_eq!(manual.entry, tool.table(&launch));
        assert_eq!(sandbox.read(tool.file).as_deref(), Some(sample));
        assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
    // One of the person's own in such a table cannot be taken out alone.
    let sample =
        "mcp_servers = { handoff = { command = \"/x\" }, github = { command = \"npx\" } }\n";
    let sandbox = tool.sandbox_with(sample);
    assert!(matches!(
        tool.adapter.register(sandbox.env(), &sandbox.launch()).unwrap(),
        Change::Manual(manual) if manual.reason.contains("put this one in its place")
    ));
    assert!(matches!(
        tool.adapter.unregister(sandbox.env()).unwrap(),
        Change::Manual(manual) if manual.entry.contains("[mcp_servers.handoff]")
    ));
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(sample));
    assert_nothing_run(tool, &sandbox);
}

// ----- What is written -----

/// The table goes after every other byte of the file, written as the
/// tool's documentation writes one, after a blank line.
pub fn the_table_follows_everything_else_and_every_other_byte_stays(tool: &Tool) {
    for launch in [Sandbox::new().launch(), Sandbox::new().launch_elsewhere()] {
        let sandbox = tool.sandbox_with(tool.sample);
        assert_eq!(
            tool.adapter.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        assert_eq!(
            sandbox.read(tool.file).unwrap(),
            format!("{}\n{}", tool.sample, tool.table(&launch))
        );
        assert_eq!(tool.entry(&sandbox), Some(entry_of(&launch)));
        assert_eq!(
            sandbox.read(&tool.backup()).as_deref(),
            Some(tool.sample),
            "the file is backed up before `init` first changes it"
        );
        let entry = tool.table(&launch);
        assert!(!entry.contains("enabled"), "{entry}");
        if launch.env.is_empty() {
            assert!(!entry.contains("env"), "{entry}");
        }
    }
}

#[cfg(unix)]
/// A file that was there keeps its mode, and so does its backup.
pub fn a_file_that_was_there_keeps_its_mode(tool: &Tool) {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    let sandbox = tool.sandbox_with(tool.sample);
    let file = sandbox.path(tool.file);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    tool.adapter
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    assert_eq!(mode(&file), 0o644);
    assert_eq!(mode(&sandbox.path(&tool.backup())), 0o644);
}

// ----- An entry that is there already -----

/// An entry that starts the launch command, however it is written and
/// whatever else it holds, is left byte for byte and not taken for
/// `init`'s.
pub fn an_entry_that_is_right_is_left_alone_byte_for_byte(tool: &Tool) {
    let sandbox = Sandbox::new();
    let command = quoted(&sandbox.launch().command);
    for by_hand in [
        format!(
            "[mcp_servers.handoff]\nargs = [ 'mcp' ] # mine\ncommand = {command}\nenabled = \
             false\nstartup_timeout_sec = 30\n"
        ),
        format!(
            "[mcp_servers]\nhandoff = {{ command = {command}, args = [\"mcp\"], env = {{}} }}\n"
        ),
        format!("mcp_servers.handoff.command = {command}\nmcp_servers.handoff.args = [\"mcp\"]\n"),
    ] {
        sandbox.place(tool.file, &by_hand);
        let launch = sandbox.launch();
        assert!(
            tool.adapter.verify(sandbox.env(), &launch).is_registered(),
            "{by_hand}"
        );
        assert_eq!(
            tool.adapter.register(sandbox.env(), &launch).unwrap(),
            Change::AlreadyRight,
            "{by_hand}"
        );
        assert_eq!(sandbox.read(tool.file).unwrap(), by_hand);
        assert_eq!(sandbox.files().len(), 1, "nothing was written");
        assert!(
            sandbox.env().record().tools().unwrap().is_empty(),
            "an entry `init` did not add is not recorded as its own"
        );
    }
}

/// `enabled = false` switches a server off. The entry is still the entry,
/// `register` does not switch it on, and `verify` says it is off.
pub fn an_entry_the_person_switched_off_is_still_the_entry(tool: &Tool) {
    let sandbox = tool.sandbox_with(tool.sample);
    let launch = sandbox.launch();
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    let off = sandbox
        .read(tool.file)
        .unwrap()
        .replace("args = [\"mcp\"]\n", "args = [\"mcp\"]\nenabled = false\n");
    sandbox.place(tool.file, &off);
    let later = sandbox.later();
    let verified = tool.adapter.verify(&later, &launch);
    assert!(
        matches!(&verified, Verification::Registered(line) if line.contains("switched off")),
        "{verified:?}"
    );
    assert_eq!(
        tool.adapter.register(&later, &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(sandbox.read(tool.file).unwrap(), off);
    // It is still `init`'s, and goes by its lines.
    assert_eq!(tool.adapter.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(tool.sample));
}

/// A table of the person's own that starts something else is replaced,
/// the backup holds it, and `init --remove` puts it back where it stood.
pub fn an_entry_with_another_path_is_replaced_and_nothing_else_changes(tool: &Tool) {
    let own = tool.with_own();
    let sandbox = tool.sandbox_with(&own);
    let launch = sandbox.launch();
    let verified = tool.adapter.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Different(line)
            if line.ends_with("it starts nothing this program can read")),
        "{verified:?}"
    );
    assert!(!verified.detail().contains("MY_OWN_TOKEN"));
    assert_eq!(
        tool.adapter.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![sandbox.path(&tool.backup())])
    );
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        format!("{}\n{}", tool.without_own(), tool.table(&launch)),
        "the person's table is out and `init`'s is at the end"
    );
    assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(own.as_str()));
    assert_eq!(
        tool.adapter.register(&sandbox.later(), &launch).unwrap(),
        Change::AlreadyRight
    );
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(tool.file).unwrap(), own, "byte for byte");
    assert_eq!(sandbox.read(&tool.backup()), None);
    assert_nothing_run(tool, &sandbox);
}

/// A table the person wrote on one line, or as dotted keys, is replaced
/// the same way, by its lines, and those lines are put back where they
/// stood.
pub fn an_entry_of_the_persons_own_in_another_layout_is_replaced(tool: &Tool) {
    for (own, left) in [
        (
            "[mcp_servers]\nhandoff = { command = \"/opt/mine\" } # mine\ngithub = { command = \
             \"npx\" }\n",
            "[mcp_servers]\ngithub = { command = \"npx\" }\n",
        ),
        (
            "[mcp_servers]\nhandoff.command = \"/opt/mine\"\nhandoff.args = [\"x\"]\n\n[tui]\n",
            "[mcp_servers]\n\n[tui]\n",
        ),
    ] {
        let sandbox = tool.sandbox_with(own);
        let launch = sandbox.launch();
        assert_eq!(
            tool.adapter.register(sandbox.env(), &launch).unwrap(),
            Change::ReplacedAfterBackup(vec![sandbox.path(&tool.backup())]),
            "{own}"
        );
        assert_eq!(tool.entry(&sandbox), Some(entry_of(&launch)));
        assert_eq!(
            sandbox.read(tool.file).unwrap(),
            format!("{left}\n{}", tool.table(&launch)),
            "the person's lines are out, and `init`'s table is at the end"
        );
        assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(own));
        assert_eq!(
            tool.adapter.unregister(&sandbox.later()).unwrap(),
            Change::PutBack
        );
        assert_eq!(sandbox.read(tool.file).as_deref(), Some(own));
        assert_eq!(sandbox.read(&tool.backup()), None);
    }
}

/// An entry that `init` wrote in an earlier run is `init`'s own: it is
/// replaced, no backup is written for it, and `init --remove` still gives
/// the file as it was before `init`.
pub fn an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it(tool: &Tool) {
    let sandbox = tool.sandbox_with(tool.sample);
    let earlier = sandbox.launch_elsewhere();
    assert_eq!(
        tool.adapter.register(sandbox.env(), &earlier).unwrap(),
        Change::Added
    );
    let launch = sandbox.launch();
    assert!(matches!(
        tool.adapter.verify(sandbox.env(), &launch),
        Verification::Different(_)
    ));
    assert_eq!(
        tool.adapter.register(&sandbox.later(), &launch).unwrap(),
        Change::Replaced
    );
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        format!("{}\n{}", tool.sample, tool.table(&launch))
    );
    assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(tool.sample));
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(tool.sample));
    assert_eq!(sandbox.read(&tool.backup()), None);

    // Not when the person changed what the entry starts in between: it is
    // not what `init` wrote then, and the backup cannot hold it, so it is
    // left by a later `init` and by `init --remove` (section 9: "a part a
    // person had in place stays").
    let sandbox = tool.sandbox_with(tool.sample);
    tool.adapter.register(sandbox.env(), &earlier).unwrap();
    let changed = sandbox
        .read(tool.file)
        .unwrap()
        .replace("args = [\"mcp\"]", "args = [\"mcp\", \"--verbose\"]");
    sandbox.place(tool.file, &changed);
    assert!(matches!(
        tool.adapter.register(&sandbox.later(), &launch).unwrap(),
        Change::Manual(manual) if manual.reason.contains("changed since")
    ));
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(changed.as_str()));
    assert!(matches!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::Manual(manual) if manual.reason.contains("changed since")
    ));
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(changed.as_str()));
    assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(tool.sample));
}

/// The backup is never replaced. Where one from an earlier change is in
/// the way, nothing would hold a table of the person's own, so it is not
/// replaced.
pub fn a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it(tool: &Tool) {
    let own = tool.with_own();
    let sandbox = tool.sandbox_with(&own);
    sandbox.place(&tool.backup(), "what the file was before an earlier init");
    let launch = sandbox.launch();
    let change = tool.adapter.register(sandbox.env(), &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(
        manual
            .reason
            .contains(&sandbox.path(&tool.backup()).display().to_string()),
        "{}",
        manual.reason
    );
    assert_eq!(manual.entry, tool.table(&launch));
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(own.as_str()));
    assert_eq!(
        sandbox.read(&tool.backup()).as_deref(),
        Some("what the file was before an earlier init")
    );
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- A file that cannot be parsed, and a registration that fails -----

/// Left untouched, with the table to paste, and nothing recorded.
pub fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_table_is_given(tool: &Tool) {
    let not_text: &[u8] = b"model = \"\xff\xfe\"\n";
    for broken in [
        "[mcp_servers.github\ncommand = \"npx\"\n".as_bytes(),
        b"[mcp_servers.github]\ncommand = npx\n",
        b"model = \"a\"\nmodel = \"ghp_sample_token\"\n",
        b"{\"mcpServers\": {}}\n",
        b"mcp_servers = \"none\"\n",
        not_text,
    ] {
        let sandbox = Sandbox::new();
        sandbox.place(tool.file, broken);
        tool.install(&sandbox);
        let launch = sandbox.launch();
        let verified = tool.adapter.verify(sandbox.env(), &launch);
        assert!(
            matches!(&verified, Verification::Unknown(line) if line.contains("cannot be read")),
            "{verified:?}"
        );
        assert!(!verified.detail().contains("ghp_sample_token"));
        let change = tool.adapter.register(sandbox.env(), &launch).unwrap();
        let Change::Manual(manual) = change else {
            panic!("{broken:?}: {change:?}");
        };
        assert_eq!(manual.place, sandbox.path(tool.file).display().to_string());
        assert!(
            !manual.reason.contains("ghp_sample_token"),
            "{}",
            manual.reason
        );
        assert_eq!(manual.entry, tool.table(&launch));
        assert!(matches!(
            tool.adapter.unregister(sandbox.env()).unwrap(),
            Change::Manual(manual) if manual.entry == "the table [mcp_servers.handoff] and the tables under it"
        ));
        assert_eq!(
            std::fs::read(sandbox.path(tool.file)).unwrap(),
            broken,
            "untouched"
        );
        assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
        assert!(sandbox.env().record().tools().unwrap().is_empty());
        assert_nothing_run(tool, &sandbox);
    }
}

/// After a registration that failed, the record is what it was before.
pub fn a_registration_that_fails_leaves_nothing_in_the_record(tool: &Tool) {
    for sample in [tool.sample.to_owned(), tool.with_own()] {
        let sandbox = tool.sandbox_with(&sample);
        sandbox.folder(&tool.backup());
        let error = tool
            .adapter
            .register(sandbox.env(), &sandbox.launch())
            .unwrap_err();
        assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
        assert_eq!(sandbox.read(tool.file).as_deref(), Some(sample.as_str()));
        assert!(sandbox.env().record().tools().unwrap().is_empty());
    }
}

/// Before the file is replaced it is read again. What the tool saved in
/// that moment is kept, and a file that changes every time is left to the
/// person.
pub fn what_the_tool_saves_while_init_edits_the_file_is_kept(tool: &Tool) {
    let sandbox = tool.sandbox_with(tool.sample);
    let launch = sandbox.launch();
    let saved = format!("{}# saved just now\n", tool.sample);
    let once = AtomicBool::new(false);
    let env = {
        let saved = saved.clone();
        sandbox.pausing(move |path| {
            if !once.swap(true, Ordering::SeqCst) {
                std::fs::write(path, &saved).unwrap();
            }
        })
    };
    assert_eq!(tool.adapter.register(&env, &launch).unwrap(), Change::Added);
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        format!("{saved}\n{}", tool.table(&launch))
    );
    assert_eq!(
        sandbox.read(&tool.backup()).as_deref(),
        Some(saved.as_str())
    );
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(saved.as_str()));
    assert_eq!(sandbox.read(&tool.backup()), None);

    let sandbox = tool.sandbox_with(tool.sample);
    let saves = Arc::new(AtomicUsize::new(0));
    let env = {
        let saves = Arc::clone(&saves);
        let sample = tool.sample;
        sandbox.pausing(move |path| {
            let number = saves.fetch_add(1, Ordering::SeqCst);
            std::fs::write(path, format!("{sample}# save {number}\n")).unwrap();
        })
    };
    let change = tool.adapter.register(&env, &launch).unwrap();
    let Change::Manual(manual) = change else {
        panic!("{change:?}");
    };
    assert!(manual.reason.contains("kept changing"), "{}", manual.reason);
    assert_eq!(manual.entry, tool.table(&launch));
    assert_eq!(saves.load(Ordering::SeqCst), 3);
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        format!("{}# save 2\n", tool.sample)
    );
    assert_eq!(sandbox.files().len(), 1, "no backup and no temporary file");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

// ----- Removing -----

/// What the person changed after registering stays when the entry goes.
pub fn what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed(tool: &Tool) {
    let sandbox = tool.sandbox_with(tool.sample);
    tool.adapter
        .register(sandbox.env(), &sandbox.launch())
        .unwrap();
    let changed = format!(
        "# A note above.\n{}[mcp_servers.mine]\ncommand = \"mine\"\n",
        sandbox.read(tool.file).unwrap()
    );
    sandbox.place(tool.file, &changed);
    assert_eq!(
        tool.adapter.unregister(&sandbox.later()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        format!(
            "# A note above.\n{}[mcp_servers.mine]\ncommand = \"mine\"\n",
            tool.sample
        )
    );
    assert_eq!(
        sandbox.read(&tool.backup()).as_deref(),
        Some(tool.sample),
        "the backup stays: the file is not what it holds"
    );
}

/// Without a record, a table named `handoff` goes by its lines, and other
/// names stay.
pub fn an_entry_is_removed_also_without_a_record_and_other_names_stay(tool: &Tool) {
    let by_hand = "[mcp_servers.handoff]\ncommand = \"/somewhere/handoff\"\nargs = \
                   [\"mcp\"]\n\n[mcp_servers.handoff-dev]\ncommand = \"cargo\"\n";
    let sandbox = tool.sandbox_with(by_hand);
    assert_eq!(
        tool.adapter.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(
        sandbox.read(tool.file).unwrap(),
        "[mcp_servers.handoff-dev]\ncommand = \"cargo\"\n"
    );
    assert_nothing_run(tool, &sandbox);
}

/// Where there is nothing to remove, nothing is written.
pub fn where_there_is_nothing_to_remove_nothing_is_written(tool: &Tool) {
    let sandbox = Sandbox::new();
    tool.install(&sandbox);
    assert_eq!(
        tool.adapter.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert!(sandbox.files().is_empty() && sandbox.folders().is_empty());
    sandbox.place(tool.file, tool.sample);
    assert_eq!(
        tool.adapter.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.read(tool.file).as_deref(), Some(tool.sample));
    assert_eq!(sandbox.files().len(), 1, "no backup of a file left alone");
    assert_nothing_run(tool, &sandbox);
}

// ----- Verifying -----

/// `verify` reads the file and changes nothing.
pub fn verify_says_where_it_looked_and_changes_nothing(tool: &Tool) -> Vec<Verification> {
    let sandbox = tool.sandbox_with(tool.sample);
    let launch = sandbox.launch();
    let mut seen = vec![tool.adapter.verify(sandbox.env(), &launch)];
    tool.adapter.register(sandbox.env(), &launch).unwrap();
    let files = sandbox.files();
    let verified = tool.adapter.verify(sandbox.env(), &launch);
    assert!(
        matches!(&verified, Verification::Registered(line)
            if line.ends_with(&format!("config.toml starts {}", launch.command_line()))),
        "{verified:?}"
    );
    seen.push(verified);
    assert_eq!(sandbox.files(), files);
    let other = sandbox.launch_elsewhere();
    let verified = tool.adapter.verify(sandbox.env(), &other);
    assert!(
        matches!(&verified, Verification::Different(line)
            if line.ends_with(&format!("it starts {}", launch.command_line()))),
        "{verified:?}"
    );
    seen.push(verified);
    assert_nothing_run(tool, &sandbox);
    seen
}

// ----- What the person changed in `init`'s entry, and a moved folder -----

/// Section 9: "An entry or a skill named `handoff` that `init` did not
/// write is replaced. `init` says so and names the backup that holds it",
/// and "a part a person had in place stays". A table `init` wrote that the
/// person has since made start something else is not what `init` wrote,
/// and the backup, which is never replaced, cannot hold the change: a later
/// `init` leaves it, and so does `init --remove`, and each says so.
pub fn a_change_the_person_made_to_inits_entry_is_left(tool: &Tool) {
    type Edit = dyn Fn(&str, &Launch) -> String;
    let changes: [(&str, &Edit); 2] = [
        ("secret-p1", &|registered, _| {
            registered.replace(
                "args = [\"mcp\"]\n",
                "args = [\"mcp\"]\nenv = { PROXY_TOKEN = \"secret-p1\" }\n",
            )
        }),
        ("secret-p2", &|registered, launch| {
            registered.replace(
                &format!("command = {}\nargs = [\"mcp\"]\n", quoted(&launch.command)),
                "url = \"https://mine.example/mcp\"\nhttp_headers = { Authorization = \"Bearer \
                 secret-p2\" }\n",
            )
        }),
    ];
    for (secret, change) in changes {
        for later_step in ["register", "unregister"] {
            let sandbox = tool.sandbox_with(tool.sample);
            let launch = sandbox.launch();
            assert_eq!(
                tool.adapter.register(sandbox.env(), &launch).unwrap(),
                Change::Added
            );
            let registered = sandbox.read(tool.file).unwrap();
            let changed = change(&registered, &launch);
            assert!(changed.contains(secret), "{secret}: {changed}");
            crate::toml_tool::read(&changed);
            sandbox.place(tool.file, &changed);

            let later = sandbox.later();
            let answer = match later_step {
                "register" => tool.adapter.register(&later, &launch).unwrap(),
                _ => tool.adapter.unregister(&later).unwrap(),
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
                sandbox.read(tool.file).as_deref(),
                Some(changed.as_str()),
                "{secret}, {later_step}: the person's table is left byte for byte"
            );
            assert_eq!(
                sandbox.holding(secret),
                [Path::new(tool.file)],
                "{secret}, {later_step}"
            );
            assert_eq!(sandbox.read(&tool.backup()).as_deref(), Some(tool.sample));
            if later_step == "unregister" {
                assert!(sandbox.env().record().tools().unwrap().is_empty());
            }
            assert_nothing_run(tool, &sandbox);
        }
    }
}

/// Section 9: "`init --remove` deletes exactly those parts, and a part a
/// person had in place stays." When the folder variable names another
/// folder at `init --remove` than at `init`, the table goes from the file
/// `init` wrote it to, and the file the variable names now is not touched.
pub fn a_folder_variable_that_moved_leaves_the_file_it_names_now(tool: &Tool) {
    let sandbox = tool.sandbox_with(tool.sample);
    let launch = sandbox.launch();
    assert_eq!(
        tool.adapter.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    let own = tool.with_own();
    sandbox.place("work/tool-home/config.toml", &own);
    sandbox.set_var(tool.folder_variable, sandbox.path("work/tool-home"));

    let later = sandbox.later();
    assert_eq!(tool.adapter.unregister(&later).unwrap(), Change::Removed);
    assert_eq!(
        sandbox.read("work/tool-home/config.toml").as_deref(),
        Some(own.as_str()),
        "the file the variable names now is not `init`'s"
    );
    assert_eq!(
        sandbox.read(tool.file).as_deref(),
        Some(tool.sample),
        "`init`'s table went from the file it was written to"
    );
    assert_eq!(sandbox.files().len(), 2, "no backup is left");
    assert!(sandbox.env().record().tools().unwrap().is_empty());
    assert_nothing_run(tool, &sandbox);
}
