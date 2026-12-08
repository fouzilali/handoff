//! The test support of the agent tool adapters, proved on an adapter for a
//! tool that does not exist (section 9, Agent tool adapters; section 12,
//! acceptance test 17).
//!
//! `tests/support/adapters.rs` gives every adapter's tests a sandbox and
//! the check of acceptance test 17. This file shows that the sandbox does
//! what it says, that the check passes for an adapter that keeps the rules,
//! and that it fails for one that breaks any of them.
//!
//! The tool here is `example`. It keeps its servers in `~/.example/servers`,
//! one `name = command` to a line, with `#` comments, and it has `example
//! mcp add`, `get` and `remove`. Its adapter registers through those
//! commands, as section 9 prefers, and reads the file for `verify`.
//!
//! A second adapter, [`Edited`], is for a tool without commands: it edits
//! the same kind of file itself, through the `Env`.

#[path = "support/adapters.rs"]
mod support;

use std::path::Path;

use handoff_cli::adapters::{
    Adapter, AdapterError, Change, Detection, Env, Launch, Manual, Note, Output, Verification,
};
use support::{
    Run, Sandbox, acceptance_17, acceptance_17_in_later_runs, acceptance_17_over_the_persons_own,
    acceptance_17_over_what_is_left_in_the_backup, fail, ok,
};

/// The file the tool keeps its servers in, inside the home directory.
const FILE: &str = ".example/servers";

/// A file of the tool with two other servers and two comments.
const SAMPLE: &str = "# my servers\ngithub = npx -y server-github\n\n# the slow one\ndocs = \
                      /opt/docs/serve --port 1\n";

/// What the stand-in of the `example` command does wrong, to show that the
/// check notices.
#[derive(Clone, Copy, PartialEq)]
enum Flaw {
    None,
    /// `add` drops the comments of the file, as a tool that rewrites its
    /// file from what it parsed does.
    DropsComments,
    /// `remove` leaves an empty line where the server was.
    LeavesALine,
}

/// The `example` command: what the real tool would do to its file.
fn example_tool(flaw: Flaw) -> impl Fn(&Run) -> Output + Send + Sync + 'static {
    move |run: &Run| {
        let file = run.home.join(FILE);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let args: Vec<&str> = run.args.iter().map(String::as_str).collect();
        let line_of = |name: &str| {
            text.lines()
                .find(|line| line.starts_with(&format!("{name} = ")))
                .map(str::to_owned)
        };
        match args.as_slice() {
            ["mcp", "get", name] => match line_of(name) {
                Some(line) => ok(&format!("{line}\n")),
                None => fail(1, &format!("error: no server named {name}\n")),
            },
            ["mcp", "add", name, "--", command @ ..] => {
                if line_of(name).is_some() {
                    return fail(1, &format!("error: {name} already exists\n"));
                }
                let mut new = if flaw == Flaw::DropsComments {
                    text.lines()
                        .filter(|line| !line.starts_with('#'))
                        .map(|line| format!("{line}\n"))
                        .collect()
                } else {
                    text.clone()
                };
                new.push_str(&format!("{name} = {}\n", command.join(" ")));
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(&file, new).unwrap();
                ok(&format!("Added {name}\n"))
            }
            ["mcp", "remove", name] => {
                let Some(line) = line_of(name) else {
                    return fail(1, &format!("error: no server named {name}\n"));
                };
                let put_back = if flaw == Flaw::LeavesALine { "\n" } else { "" };
                std::fs::write(&file, text.replace(&format!("{line}\n"), put_back)).unwrap();
                ok(&format!("Removed {name}\n"))
            }
            _ => fail(2, "usage: example mcp <add|get|remove>\n"),
        }
    }
}

/// The adapter for the `example` tool.
struct Example {
    /// True for an adapter that does not look before it adds, so that a
    /// second `register` adds a second time.
    adds_blindly: bool,
    /// True for an adapter that backs the file up before every change and
    /// never deletes the backup.
    leaves_backups: bool,
    /// True for an adapter that replaces what a person had under the name
    /// and names no backup that holds it.
    names_no_backup: bool,
    /// What `unregister` does with a server of the person's own that
    /// `register` replaced.
    own: Own,
}

/// What an adapter does, at `init --remove`, with what it replaced.
#[derive(Clone, Copy, PartialEq)]
enum Own {
    /// It puts it back, as section 9 has it.
    PutBack,
    /// It leaves it in the backup, as section 9 had it before `init
    /// --remove` put a person's own entry back, and says it only removed.
    Left,
    /// It leaves it in the backup and says it put it back.
    SaidToBePutBack,
    /// It puts back a server that starts the same command without its
    /// arguments.
    PutBackWithoutItsArguments,
}

/// The name, in the adapter's note, of the server of the person's own that
/// `register` replaced: its line in the tool's file.
const REPLACED: &str = "replaced";

impl Example {
    const RIGHT: Self = Self {
        adds_blindly: false,
        leaves_backups: false,
        names_no_backup: false,
        own: Own::PutBack,
    };

    fn run(env: &Env, args: &[&str]) -> Result<Output, AdapterError> {
        let output = env.run("example", args)?;
        if output.succeeded() {
            Ok(output)
        } else {
            Err(AdapterError::failed("example", args, &output))
        }
    }

    /// What `example mcp get handoff` shows, when there is such a server.
    fn registered(env: &Env) -> Result<Option<String>, AdapterError> {
        let output = env.run("example", &["mcp", "get", "handoff"])?;
        Ok(output
            .succeeded()
            .then(|| output.stdout.trim_end().to_owned()))
    }

    fn line(launch: &Launch) -> String {
        format!("handoff = {}", launch.words().join(" "))
    }
}

impl Adapter for Example {
    fn name(&self) -> &'static str {
        "Example"
    }

    fn detect(&self, env: &Env) -> Detection {
        if let Some(command) = env.find_command("example") {
            return Detection::Command(command);
        }
        let folder = env.home().join(".example");
        if env.is_dir(&folder) {
            Detection::Folder(folder)
        } else {
            Detection::Absent
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let mut add = vec!["mcp", "add", "handoff", "--"];
        add.extend(launch.words());
        if self.adds_blindly {
            // The tool refuses the second time. This adapter adds the line
            // itself then, which is what the check must catch.
            if env.run("example", &add)?.succeeded() {
                return Ok(Change::Added);
            }
            let file = env.home().join(FILE);
            let mut text = env.read(&file)?.unwrap_or_default();
            text.extend_from_slice(format!("{}\n", Self::line(launch)).as_bytes());
            env.write(&file, &text)?;
            return Ok(Change::AlreadyRight);
        }
        let file = env.home().join(FILE);
        let before = env.record().get(self.name())?;
        let inits = before.is_some();
        // The record keeps what was replaced (section 9). What `init` wrote
        // itself is not kept: the note goes on keeping what the first of
        // `init`'s took the place of.
        let mut note = before.unwrap_or_default();
        let change = match Self::registered(env)? {
            Some(line) if line == Self::line(launch) => return Ok(Change::AlreadyRight),
            // What `init` added in an earlier run, by the record.
            Some(_) if inits || self.names_no_backup => {
                Self::run(env, &["mcp", "remove", "handoff"])?;
                Change::Replaced
            }
            // The person's own: the tool's command is about to take it out
            // of the file, so the backup has to hold it first (section 9).
            Some(line) => {
                let Some(backup) = env.keep(&file)? else {
                    return Ok(Change::Manual(Manual {
                        place: file.display().to_string(),
                        reason: "no backup can hold the server that is there".to_owned(),
                        entry: Self::line(launch),
                    }));
                };
                Self::run(env, &["mcp", "remove", "handoff"])?;
                note.set(REPLACED, line);
                Change::ReplacedAfterBackup(vec![backup])
            }
            None => {
                note.remove(REPLACED);
                Change::Added
            }
        };
        if self.leaves_backups {
            env.keep(&file)?;
        }
        // The record first, so that what is added is always known.
        env.record().put(self.name(), &note)?;
        Self::run(env, &add)?;
        Ok(change)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        let replaced = env
            .record()
            .get(self.name())?
            .and_then(|note| note.get(REPLACED).map(str::to_owned));
        let change = if Self::registered(env)?.is_some() {
            Self::run(env, &["mcp", "remove", "handoff"])?;
            // Section 9: what `init` replaced is put back in the place of
            // what `init` wrote. The tool adds a server at the end of its
            // file, where `init`'s stood.
            match (replaced, self.own) {
                (None, _) | (Some(_), Own::Left) => Change::Removed,
                (Some(_), Own::SaidToBePutBack) => Change::PutBack,
                (Some(line), own) => {
                    let command = line.strip_prefix("handoff = ").unwrap_or(&line);
                    let mut words: Vec<&str> = command.split(' ').collect();
                    if own == Own::PutBackWithoutItsArguments {
                        words.truncate(1);
                    }
                    let mut add = vec!["mcp", "add", "handoff", "--"];
                    add.extend(words);
                    Self::run(env, &add)?;
                    Change::PutBack
                }
            }
        } else {
            Change::NothingToRemove
        };
        if self.leaves_backups {
            // The record is cleaned, and the backup is left.
            env.record().untouch(&env.home().join(FILE))?;
        } else {
            // The backup goes when the file is again what it holds.
            env.done_with(&env.home().join(FILE))?;
        }
        env.record().forget(self.name())?;
        Ok(change)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        // The file, not the command: `verify` must not start anything.
        let file = env.home().join(FILE);
        let text = match env.read(&file) {
            Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
            Ok(None) => {
                return Verification::NotRegistered(format!("{} is not there", file.display()));
            }
            Err(error) => return Verification::Unknown(error.to_string()),
        };
        match text.lines().find(|line| line.starts_with("handoff = ")) {
            Some(line) if line == Self::line(launch) => {
                Verification::Registered(file.display().to_string())
            }
            Some(line) => Verification::Different(line.to_owned()),
            None => Verification::NotRegistered(file.display().to_string()),
        }
    }
}

// ----- The sandbox -----

#[test]
fn the_sandbox_is_an_empty_home_with_no_commands_and_no_variables() {
    let sandbox = Sandbox::new();
    let env = sandbox.env();
    assert!(env.home().is_dir());
    assert_eq!(env.home(), sandbox.home());
    assert!(sandbox.files().is_empty());
    assert_eq!(env.find_command("example"), None);
    assert_eq!(
        env.var("HOME"),
        None,
        "nothing of the test's own environment"
    );
    assert_eq!(env.var("PATH"), None);
    assert!(matches!(
        env.run("example", &["mcp", "get", "handoff"]),
        Err(AdapterError::NotRun { .. })
    ));
    assert!(sandbox.all_runs().is_empty(), "nothing was run");

    // The handoff folder is the default one of that home, and the record
    // is in it.
    assert_eq!(sandbox.handoff().root(), sandbox.path(".handoff"));
    assert!(sandbox.handoff().is_default());
    assert_eq!(
        env.record().file(),
        sandbox.path(".handoff/state/adapters.json")
    );
    assert!(!sandbox.handoff().root().exists());
}

#[test]
fn the_launch_of_a_sandbox_is_the_installed_binary_in_its_handoff_folder() {
    let sandbox = Sandbox::new();
    let launch = sandbox.launch();
    assert_eq!(
        Path::new(&launch.command),
        sandbox.path(".handoff/bin/handoff")
    );
    assert_eq!(launch.args, ["mcp"]);
    assert!(launch.env.is_empty());

    let elsewhere = sandbox.launch_elsewhere();
    assert_eq!(elsewhere.env.len(), 1);
    assert_eq!(elsewhere.env[0].0, "HANDOFF_HOME");
    assert!(
        !elsewhere.env[0]
            .1
            .starts_with(sandbox.home().to_str().unwrap())
    );
    assert!(elsewhere.command.starts_with(&elsewhere.env[0].1));
}

#[test]
fn sample_files_are_placed_and_read_back_and_the_handoff_folder_is_not_a_tools() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.read(FILE), None);
    let file = sandbox.place(FILE, SAMPLE);
    assert_eq!(file, sandbox.path(FILE));
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
    assert!(sandbox.folder(".other/deep").is_dir());
    sandbox.place(".handoff/state/adapters.json", "{}");
    let files = sandbox.files();
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        [Path::new(FILE)],
        "only what a tool could own"
    );
    assert_eq!(files[Path::new(FILE)], SAMPLE.as_bytes());
}

#[test]
fn a_stand_in_command_is_found_run_and_recorded_and_changes_the_sandbox_files() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let env = sandbox.env();
    assert!(env.find_command("example").is_some());
    assert_eq!(env.find_command("other"), None);

    let shown = env.run("example", &["mcp", "get", "github"]).unwrap();
    assert_eq!(shown, ok("github = npx -y server-github\n"));
    let missing = env.run("example", &["mcp", "get", "handoff"]).unwrap();
    assert_eq!(missing, fail(1, "error: no server named handoff\n"));
    assert!(!missing.succeeded());
    let added = env
        .run("example", &["mcp", "add", "x", "--", "/bin/x", "serve"])
        .unwrap();
    assert!(added.succeeded());
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!("{SAMPLE}x = /bin/x serve\n"),
        "the stand-in changed the file as the tool would"
    );

    assert_eq!(
        sandbox.runs("example"),
        [
            vec!["mcp", "get", "github"],
            vec!["mcp", "get", "handoff"],
            vec!["mcp", "add", "x", "--", "/bin/x", "serve"],
        ]
    );
    assert!(sandbox.runs("other").is_empty());
    assert_eq!(sandbox.all_runs().len(), 3);
    assert_eq!(sandbox.all_runs()[0].home, sandbox.home());
}

#[test]
fn a_variable_a_test_sets_is_the_only_one_an_adapter_sees() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.env().var("EXAMPLE_HOME"), None);
    sandbox.set_var("EXAMPLE_HOME", sandbox.path("moved"));
    assert_eq!(
        sandbox.env().var("EXAMPLE_HOME"),
        Some(sandbox.path("moved").into_os_string())
    );
    assert_eq!(
        sandbox.later().var("EXAMPLE_HOME"),
        Some(sandbox.path("moved").into_os_string()),
        "a later run of the same sandbox sees it too"
    );
}

// ----- The check of acceptance test 17 -----

#[test]
fn the_example_tool_is_detected_by_its_command_or_by_its_folder() {
    let sandbox = Sandbox::new();
    assert_eq!(Example::RIGHT.detect(sandbox.env()), Detection::Absent);
    let folder = sandbox.folder(".example");
    assert_eq!(
        Example::RIGHT.detect(sandbox.env()),
        Detection::Folder(folder)
    );
    sandbox.command("example", example_tool(Flaw::None));
    assert!(matches!(
        Example::RIGHT.detect(sandbox.env()),
        Detection::Command(_)
    ));
    assert!(sandbox.all_runs().is_empty(), "detecting runs nothing");
}

#[test]
fn e2e_17_an_adapter_that_keeps_the_rules_passes_the_check() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let created = acceptance_17(
        &sandbox,
        &Example::RIGHT,
        &["# my servers", "# the slow one", "github = ", "docs = "],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));

    // The adapter went through the tool's own commands.
    let launch = sandbox.launch();
    let adds: Vec<Vec<String>> = sandbox
        .runs("example")
        .into_iter()
        .filter(|args| args[1] == "add")
        .collect();
    assert_eq!(
        adds,
        [vec![
            "mcp",
            "add",
            "handoff",
            "--",
            launch.command.as_str(),
            "mcp"
        ]],
        "added once, however often it was registered"
    );
}

#[test]
fn e2e_17_the_check_returns_what_registering_created_where_there_was_no_file() {
    let sandbox = Sandbox::new();
    sandbox.command("example", example_tool(Flaw::None));
    let created = acceptance_17(&sandbox, &Example::RIGHT, &[]);
    assert_eq!(
        created.into_iter().collect::<Vec<_>>(),
        [(Path::new(FILE).to_path_buf(), String::new())],
        "the tool's file is left empty, and the test says so"
    );
}

#[test]
fn an_entry_that_starts_something_else_is_replaced_through_the_tool() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /old/handoff mcp\n"));
    sandbox.command("example", example_tool(Flaw::None));
    let launch = sandbox.launch();
    assert!(matches!(
        Example::RIGHT.verify(sandbox.env(), &launch),
        Verification::Different(line) if line == "handoff = /old/handoff mcp"
    ));
    let backup = sandbox.path(".example/servers.handoff-backup");
    assert_eq!(
        Example::RIGHT.register(sandbox.env(), &launch).unwrap(),
        Change::ReplacedAfterBackup(vec![backup.clone()]),
        "the person's own server is replaced, and the answer names the backup"
    );
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        format!("{SAMPLE}handoff = /old/handoff mcp\n")
    );
    assert!(
        Example::RIGHT
            .verify(sandbox.env(), &launch)
            .is_registered()
    );
    assert_eq!(
        sandbox.read(FILE).unwrap(),
        format!("{SAMPLE}handoff = {} mcp\n", launch.command)
    );

    // What `init` itself added earlier is replaced without another backup.
    let other = sandbox.launch_elsewhere();
    assert_eq!(
        Example::RIGHT.register(&sandbox.later(), &other).unwrap(),
        Change::Replaced
    );
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        format!("{SAMPLE}handoff = /old/handoff mcp\n"),
        "the backup is never replaced"
    );
}

#[test]
fn a_tool_that_fails_is_an_error_with_the_tools_own_words() {
    let sandbox = Sandbox::new();
    sandbox.command("example", |run: &Run| {
        if run.args[1] == "get" {
            fail(1, "error: no server named handoff\n")
        } else {
            fail(
                3,
                "error: the configuration is locked\nrun example unlock\n",
            )
        }
    });
    let error = Example::RIGHT
        .register(sandbox.env(), &sandbox.launch())
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "`example mcp add handoff -- {} mcp` failed: error: the configuration is locked",
            sandbox.launch().command
        )
    );
}

#[test]
#[should_panic(expected = "different from registering once")]
fn the_check_fails_for_an_adapter_whose_second_register_adds_again() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let flawed = Example {
        adds_blindly: true,
        ..Example::RIGHT
    };
    let _ = acceptance_17(&sandbox, &flawed, &["# my servers"]);
}

#[test]
#[should_panic(expected = "\"# the slow one\" is not unchanged in")]
fn the_check_fails_when_registering_loses_a_comment() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::DropsComments));
    let _ = acceptance_17(&sandbox, &Example::RIGHT, &["github = ", "# the slow one"]);
}

#[test]
#[should_panic(expected = "unregistering did not restore")]
fn the_check_fails_when_unregistering_does_not_restore_the_bytes() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::LeavesALine));
    let _ = acceptance_17(&sandbox, &Example::RIGHT, &["# my servers"]);
}

#[test]
#[should_panic(expected = "the sample holds no \"# not there\"")]
fn the_check_fails_for_a_witness_that_the_sample_does_not_hold() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let _ = acceptance_17(&sandbox, &Example::RIGHT, &["# not there"]);
}

#[test]
#[should_panic(expected = "the first register should add the entry")]
fn the_check_fails_when_the_entry_is_there_before_it_starts() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /old/handoff mcp\n"));
    sandbox.command("example", example_tool(Flaw::None));
    let _ = acceptance_17(&sandbox, &Example::RIGHT, &[]);
}

#[test]
#[should_panic(expected = "it is not in the record after registering")]
fn the_check_fails_for_an_adapter_that_does_not_record_what_it_added() {
    /// An adapter that registers as `Example` does and forgets the record.
    struct Forgetful;
    impl Adapter for Forgetful {
        fn name(&self) -> &'static str {
            "Forgetful"
        }
        fn detect(&self, env: &Env) -> Detection {
            Example::RIGHT.detect(env)
        }
        fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
            Example::RIGHT.register(env, launch)
        }
        fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
            Example::RIGHT.unregister(env)
        }
        fn verify(&self, env: &Env, launch: &Launch) -> Verification {
            Example::RIGHT.verify(env, launch)
        }
    }
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let _ = acceptance_17(&sandbox, &Forgetful, &[]);
}

// ----- The check in later runs, and over an entry of the person's own -----

#[test]
fn e2e_17_an_adapter_that_keeps_the_rules_passes_the_check_in_later_runs() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let created = acceptance_17_in_later_runs(
        &sandbox,
        &Example::RIGHT,
        &["# my servers", "# the slow one", "github = ", "docs = "],
    );
    assert!(created.is_empty(), "{created:?}");
    assert_eq!(sandbox.read(FILE).as_deref(), Some(SAMPLE));
}

/// An adapter that knows what it added only in the run that added it: it
/// keeps that in memory, where the record should hold it. One run of `init`
/// cannot show the fault.
struct OneRunOnly {
    /// The `Env` of the run that registered.
    registered_in: std::sync::Mutex<Option<usize>>,
}

impl OneRunOnly {
    fn new() -> Self {
        Self {
            registered_in: std::sync::Mutex::new(None),
        }
    }

    /// What tells one run from another: where its `Env` is.
    fn run_of(env: &Env) -> usize {
        std::ptr::from_ref(env) as usize
    }
}

impl Adapter for OneRunOnly {
    fn name(&self) -> &'static str {
        "Example"
    }
    fn detect(&self, env: &Env) -> Detection {
        Example::RIGHT.detect(env)
    }
    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let change = Example::RIGHT.register(env, launch)?;
        if change == Change::Added {
            *self.registered_in.lock().unwrap() = Some(Self::run_of(env));
        }
        Ok(change)
    }
    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        if *self.registered_in.lock().unwrap() == Some(Self::run_of(env)) {
            Example::RIGHT.unregister(env)
        } else {
            Ok(Change::NothingToRemove)
        }
    }
    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        Example::RIGHT.verify(env, launch)
    }
}

#[test]
fn an_adapter_that_forgets_between_runs_passes_the_check_of_one_run() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    // The second unregister of the one run finds nothing either way.
    let left = acceptance_17(&sandbox, &OneRunOnly::new(), &["# my servers"]);
    assert!(left.is_empty(), "{left:?}");
}

#[test]
#[should_panic(expected = "unregister should remove the entry")]
fn the_check_in_later_runs_fails_for_an_adapter_that_forgets_between_runs() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let _ = acceptance_17_in_later_runs(&sandbox, &OneRunOnly::new(), &["# my servers"]);
}

#[test]
fn e2e_17_an_adapter_that_keeps_the_rules_passes_the_check_over_the_persons_own() {
    let sandbox = Sandbox::new();
    let own = format!("{SAMPLE}handoff = /opt/mine/notes --serve\n");
    sandbox.place(FILE, &own);
    sandbox.command("example", example_tool(Flaw::None));
    let seen = acceptance_17_over_the_persons_own(
        &sandbox,
        &Example::RIGHT,
        &["# my servers", "# the slow one", "github = ", "docs = "],
    );
    let file = Path::new(FILE);
    assert_eq!(seen.before[file], own.as_bytes());
    assert_eq!(
        seen.registered[file],
        format!("{SAMPLE}handoff = {} mcp\n", sandbox.launch().command).as_bytes()
    );
    // What the person had was in the backup while `init`'s entry stood.
    let backup = Path::new(".example/servers.handoff-backup");
    assert_eq!(seen.backups, [backup]);
    assert_eq!(seen.registered[backup], own.as_bytes());
    // `init --remove` put it back, and the backup went.
    assert_eq!(seen.removed[file], own.as_bytes());
    assert_eq!(seen.removed.keys().collect::<Vec<_>>(), [file]);
    assert!(sandbox.env().record().tools().unwrap().is_empty());
}

/// The person's own server survives `init`, `init` for another folder, and
/// `init` again: the record goes on keeping what the first one replaced.
#[test]
fn what_init_replaced_is_put_back_also_after_init_replaced_its_own_entry() {
    let sandbox = Sandbox::new();
    let own = format!("{SAMPLE}handoff = /opt/mine/notes --serve\n");
    sandbox.place(FILE, &own);
    sandbox.command("example", example_tool(Flaw::None));
    let backup = sandbox.path(".example/servers.handoff-backup");
    assert_eq!(
        Example::RIGHT
            .register(sandbox.env(), &sandbox.launch_elsewhere())
            .unwrap(),
        Change::ReplacedAfterBackup(vec![backup.clone()])
    );
    for expected in [Change::Replaced, Change::AlreadyRight] {
        assert_eq!(
            Example::RIGHT
                .register(&sandbox.later(), &sandbox.launch())
                .unwrap(),
            expected
        );
    }
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), own);
    assert_eq!(
        Example::RIGHT.unregister(&sandbox.later()).unwrap(),
        Change::PutBack
    );
    assert_eq!(sandbox.read(FILE).as_deref(), Some(own.as_str()));
    assert!(!backup.exists(), "the file is what the backup held");
}

/// Section 9 before the owner's decision of 30 November 2026: "`init
/// --remove` does not put it back." The check must catch an adapter that
/// still does that.
#[test]
#[should_panic(expected = "unregister should put back what `init` replaced")]
fn the_check_over_the_persons_own_fails_for_an_adapter_that_does_not_put_it_back() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes --serve\n"));
    sandbox.command("example", example_tool(Flaw::None));
    let flawed = Example {
        own: Own::Left,
        ..Example::RIGHT
    };
    acceptance_17_over_the_persons_own(&sandbox, &flawed, &["github = "]);
}

/// Saying so is not enough: the file must hold the person's own again.
#[test]
#[should_panic(expected = "unregistering did not restore .example/servers byte for byte")]
fn the_check_over_the_persons_own_fails_when_nothing_is_put_back_in_the_file() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes --serve\n"));
    sandbox.command("example", example_tool(Flaw::None));
    let flawed = Example {
        own: Own::SaidToBePutBack,
        ..Example::RIGHT
    };
    acceptance_17_over_the_persons_own(&sandbox, &flawed, &["github = "]);
}

/// And it must hold the same bytes, not something like them.
#[test]
#[should_panic(expected = "unregistering did not restore .example/servers byte for byte")]
fn the_check_over_the_persons_own_fails_when_what_is_put_back_is_not_the_same_bytes() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes --serve\n"));
    sandbox.command("example", example_tool(Flaw::None));
    let flawed = Example {
        own: Own::PutBackWithoutItsArguments,
        ..Example::RIGHT
    };
    acceptance_17_over_the_persons_own(&sandbox, &flawed, &["github = "]);
}

/// The file is what it was, so its backup goes (section 9: "`init --remove`
/// deletes the backup when the file is again what the backup holds").
#[test]
#[should_panic(expected = "every file is what it was before, and the backup")]
fn the_check_over_the_persons_own_fails_when_the_backup_is_left_beside_the_restored_file() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes --serve\n"));
    sandbox.command("example", example_tool(Flaw::None));
    let flawed = Example {
        leaves_backups: true,
        ..Example::RIGHT
    };
    acceptance_17_over_the_persons_own(&sandbox, &flawed, &["github = "]);
}

/// The Claude Code hooks are no entry and no skill named `handoff`, and
/// what they replace stays in the backup. Their check passes for an adapter
/// that does that, and holds it to the backup.
#[test]
fn e2e_17_an_adapter_that_leaves_the_persons_own_in_the_backup_passes_the_check_for_that() {
    let sandbox = Sandbox::new();
    let own = format!("{SAMPLE}handoff = /opt/mine/notes --serve\n");
    sandbox.place(FILE, &own);
    sandbox.command("example", example_tool(Flaw::None));
    let leaves = Example {
        own: Own::Left,
        ..Example::RIGHT
    };
    let seen = acceptance_17_over_what_is_left_in_the_backup(
        &sandbox,
        &leaves,
        &["# my servers", "# the slow one", "github = ", "docs = "],
    );
    let file = Path::new(FILE);
    assert_eq!(seen.removed[file], SAMPLE.as_bytes());
    // What the person had is in the backup, also after the later runs.
    let backup = Path::new(".example/servers.handoff-backup");
    assert_eq!(seen.backups, [backup]);
    assert_eq!(seen.removed[backup], own.as_bytes());
}

#[test]
#[should_panic(expected = "unregister should remove the entry")]
fn the_check_for_what_is_left_in_the_backup_fails_for_an_adapter_that_puts_it_back() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes --serve\n"));
    sandbox.command("example", example_tool(Flaw::None));
    acceptance_17_over_what_is_left_in_the_backup(&sandbox, &Example::RIGHT, &["github = "]);
}

#[test]
#[should_panic(expected = "the first register should replace what is there under the name")]
fn the_check_over_the_persons_own_fails_when_nothing_is_there_under_the_name() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    acceptance_17_over_the_persons_own(&sandbox, &Example::RIGHT, &[]);
}

#[test]
#[should_panic(expected = "\"# the slow one\" is not unchanged in")]
fn the_check_over_the_persons_own_fails_when_replacing_loses_a_comment() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes\n"));
    sandbox.command("example", example_tool(Flaw::DropsComments));
    acceptance_17_over_the_persons_own(&sandbox, &Example::RIGHT, &["# the slow one"]);
}

#[test]
#[should_panic(expected = "\"docs = \" is not unchanged after unregistering")]
fn the_check_over_the_persons_own_fails_when_removing_takes_another_entry_along() {
    /// An adapter whose `unregister` takes out a server that is not its
    /// own as well.
    struct Greedy;
    impl Adapter for Greedy {
        fn name(&self) -> &'static str {
            "Example"
        }
        fn detect(&self, env: &Env) -> Detection {
            Example::RIGHT.detect(env)
        }
        fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
            Example::RIGHT.register(env, launch)
        }
        fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
            let change = Example::RIGHT.unregister(env)?;
            if change != Change::NothingToRemove {
                Example::run(env, &["mcp", "remove", "docs"])?;
            }
            Ok(change)
        }
        fn verify(&self, env: &Env, launch: &Launch) -> Verification {
            Example::RIGHT.verify(env, launch)
        }
    }
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes\n"));
    sandbox.command("example", example_tool(Flaw::None));
    acceptance_17_over_the_persons_own(&sandbox, &Greedy, &["github = ", "docs = "]);
}

// ----- The rules about backups and about what `init` created -----

#[test]
#[should_panic(expected = "every file is what it was before, and the backup")]
fn the_check_fails_when_a_backup_is_left_beside_a_file_that_is_what_it_was() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, SAMPLE);
    sandbox.command("example", example_tool(Flaw::None));
    let flawed = Example {
        leaves_backups: true,
        ..Example::RIGHT
    };
    let _ = acceptance_17(&sandbox, &flawed, &["# my servers"]);
}

#[test]
#[should_panic(expected = "name the backup that holds it")]
fn the_check_over_the_persons_own_fails_for_an_adapter_that_names_no_backup() {
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes\n"));
    sandbox.command("example", example_tool(Flaw::None));
    let flawed = Example {
        names_no_backup: true,
        ..Example::RIGHT
    };
    acceptance_17_over_the_persons_own(&sandbox, &flawed, &[]);
}

/// Finding 1 of the review of stage 5: a later run wrote its own backup
/// over the one that held what the person had.
#[test]
#[should_panic(expected = "does not hold the file as it was before `init`")]
fn the_check_over_the_persons_own_fails_when_a_later_run_replaces_the_backup() {
    /// An adapter whose `unregister` backs up what it finds, in the place
    /// of the backup that is there.
    struct BacksUpAgain;
    impl Adapter for BacksUpAgain {
        fn name(&self) -> &'static str {
            "Example"
        }
        fn detect(&self, env: &Env) -> Detection {
            Example::RIGHT.detect(env)
        }
        fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
            Example::RIGHT.register(env, launch)
        }
        fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
            let file = env.home().join(FILE);
            let found = std::fs::read(&file).unwrap();
            std::fs::write(env.home().join(".example/servers.handoff-backup"), found).unwrap();
            Example::RIGHT.unregister(env)
        }
        fn verify(&self, env: &Env, launch: &Launch) -> Verification {
            Example::RIGHT.verify(env, launch)
        }
    }
    let sandbox = Sandbox::new();
    sandbox.place(FILE, format!("{SAMPLE}handoff = /opt/mine/notes\n"));
    sandbox.command("example", example_tool(Flaw::None));
    acceptance_17_over_the_persons_own(&sandbox, &BacksUpAgain, &["github = "]);
}

/// The file a tool without commands keeps its servers in.
const EDITED_FILE: &str = ".edited/servers";

/// The adapter for a tool that has no command: it edits the file itself,
/// through the `Env`, as section 9 has it do then.
struct Edited {
    /// True for an adapter that leaves a file it created, empty, where
    /// section 9 has the file go: "a file that did not exist does not
    /// exist".
    leaves_the_file: bool,
    /// True for an adapter that deletes a file it created by itself, past
    /// the `Env`, so that the folder made for it is left.
    leaves_the_folder: bool,
    /// True for an adapter that never says it is done with the file, so
    /// that the record keeps it.
    keeps_the_file_in_the_record: bool,
}

impl Edited {
    const RIGHT: Self = Self {
        leaves_the_file: false,
        leaves_the_folder: false,
        keeps_the_file_in_the_record: false,
    };
}

impl Edited {
    fn line(launch: &Launch) -> String {
        format!("handoff = {}\n", launch.words().join(" "))
    }
}

impl Adapter for Edited {
    fn name(&self) -> &'static str {
        "Edited"
    }

    fn detect(&self, env: &Env) -> Detection {
        let folder = env.home().join(".edited");
        if env.is_dir(&folder) {
            Detection::Folder(folder)
        } else {
            Detection::Absent
        }
    }

    fn register(&self, env: &Env, launch: &Launch) -> Result<Change, AdapterError> {
        let file = env.home().join(EDITED_FILE);
        let read = env.read(&file)?;
        let text = String::from_utf8(read.clone().unwrap_or_default()).unwrap();
        if text.contains(&Self::line(launch)) {
            return Ok(Change::AlreadyRight);
        }
        env.record().put(self.name(), &Note::new())?;
        let new = format!("{text}{}", Self::line(launch));
        assert!(env.write_over(&file, read.as_deref(), new.as_bytes())?);
        Ok(Change::Added)
    }

    fn unregister(&self, env: &Env) -> Result<Change, AdapterError> {
        let file = env.home().join(EDITED_FILE);
        let read = env.read(&file)?.unwrap_or_default();
        let text = String::from_utf8(read.clone()).unwrap();
        let without: String = text
            .lines()
            .filter(|line| !line.starts_with("handoff = "))
            .map(|line| format!("{line}\n"))
            .collect();
        env.record().forget(self.name())?;
        if without == text {
            return Ok(Change::NothingToRemove);
        }
        if without.is_empty() && env.created(&file)? && self.leaves_the_folder {
            std::fs::remove_file(&file).unwrap();
        } else if without.is_empty() && env.created(&file)? && !self.leaves_the_file {
            assert!(env.remove_over(&file, &read)?);
        } else {
            assert!(env.write_over(&file, Some(&read), without.as_bytes())?);
        }
        if !self.keeps_the_file_in_the_record {
            env.done_with(&file)?;
        }
        Ok(Change::Removed)
    }

    fn verify(&self, env: &Env, launch: &Launch) -> Verification {
        let file = env.home().join(EDITED_FILE);
        match env.read(&file) {
            Ok(Some(bytes)) if String::from_utf8_lossy(&bytes).contains(&Self::line(launch)) => {
                Verification::Registered(file.display().to_string())
            }
            Ok(_) => Verification::NotRegistered(file.display().to_string()),
            Err(error) => Verification::Unknown(error.to_string()),
        }
    }
}

#[test]
fn e2e_17_an_adapter_that_edits_the_file_itself_passes_the_checks() {
    let right = Edited::RIGHT;
    // A file with other servers: byte for byte, and no backup is left.
    let sandbox = Sandbox::new();
    sandbox.place(EDITED_FILE, SAMPLE);
    let left = acceptance_17_in_later_runs(&sandbox, &right, &["# my servers", "docs = "]);
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(
        sandbox.files().keys().collect::<Vec<_>>(),
        [Path::new(EDITED_FILE)],
        "no backup beside the file"
    );

    // No file: none afterwards, and not the folder either.
    for check in [acceptance_17, acceptance_17_in_later_runs] {
        let sandbox = Sandbox::new();
        let left = check(&sandbox, &right, &[]);
        assert!(left.is_empty(), "{left:?}");
        assert!(sandbox.files().is_empty());
        assert!(!sandbox.path(".edited").exists(), "the folder `init` made");
    }
}

#[test]
#[should_panic(expected = "files that were not there before `init` are left after `init --remove`")]
fn the_check_fails_when_a_file_that_init_itself_created_is_left() {
    let sandbox = Sandbox::new();
    let flawed = Edited {
        leaves_the_file: true,
        ..Edited::RIGHT
    };
    let _ = acceptance_17(&sandbox, &flawed, &[]);
}

#[test]
#[should_panic(
    expected = "folders that were not there before `init` are left after `init --remove`"
)]
fn the_check_fails_when_a_folder_that_init_itself_created_is_left() {
    let sandbox = Sandbox::new();
    let flawed = Edited {
        leaves_the_folder: true,
        ..Edited::RIGHT
    };
    let _ = acceptance_17_in_later_runs(&sandbox, &flawed, &[]);
}

#[test]
#[should_panic(expected = "the record still holds .edited/servers after unregistering")]
fn the_check_fails_when_the_record_keeps_a_file_whose_parts_are_out() {
    let sandbox = Sandbox::new();
    sandbox.place(EDITED_FILE, SAMPLE);
    let flawed = Edited {
        keeps_the_file_in_the_record: true,
        ..Edited::RIGHT
    };
    let _ = acceptance_17(&sandbox, &flawed, &["# my servers"]);
}

/// A tool's own command may leave a file it created. That is the tool's,
/// and the check gives it to the test.
#[test]
fn what_a_tools_own_command_created_is_not_held_against_init() {
    let sandbox = Sandbox::new();
    sandbox.command("example", example_tool(Flaw::None));
    let left = acceptance_17_in_later_runs(&sandbox, &Example::RIGHT, &[]);
    assert_eq!(left.keys().collect::<Vec<_>>(), [Path::new(FILE)]);
}

#[test]
fn a_sandbox_gives_an_env_in_which_a_file_changes_at_the_last_moment() {
    let sandbox = Sandbox::new();
    let file = sandbox.place(EDITED_FILE, SAMPLE);
    let env = sandbox.pausing(|path| std::fs::write(path, "saved by the tool\n").unwrap());
    assert!(
        !env.write_over(&file, Some(SAMPLE.as_bytes()), b"new")
            .unwrap()
    );
    assert_eq!(
        sandbox.read(EDITED_FILE).as_deref(),
        Some("saved by the tool\n")
    );
}
