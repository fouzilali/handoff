//! Running the real `handoff` binary in a sandbox, for the tests of the
//! commands (section 9, Commands).
//!
//! A test file includes this file by its path:
//!
//! ```ignore
//! #[path = "support/cli.rs"]
//! mod cli;
//! ```
//!
//! A [`Sandbox`] is a temporary folder with two folders in it: `home`, the
//! handoff folder the command is given through `HANDOFF_HOME`, and `user`,
//! an empty folder that stands for the person's home directory. The command
//! gets no variable of the test's environment, and [`PATH`] as its `PATH`,
//! so no test can reach the real `~/.handoff`, the real `~/.local/bin`, a
//! hub a developer has named in `HANDOFF_HUB`, or an agent tool that is
//! installed on this machine: `init` and `doctor` look for agent tools on
//! the `PATH` and in the person's home directory (section 9, Agent tool
//! adapters).
//!
//! That holds only while no agent tool is among the system's own programs.
//! On a machine where one is, `init` would run the real tool's `mcp add`.
//! So a command that runs `init` is not built there: the test is stopped
//! first ([`refuse_a_real_agent_tool`]).

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

use handoff_cli::config::Config;
use handoff_cli::paths::{HOME_VAR, Home};
use handoff_core::ids::{DeviceId, Handle};
use tempfile::TempDir;

/// The handle of the account a sandbox is set up as.
pub const HANDLE: &str = "finley";
/// The device a sandbox is set up as.
pub const DEVICE: &str = "dev_7k2m9q4x1c8p";
/// The name of that device.
pub const DEVICE_NAME: &str = "macbook";
/// The hint every command gives when the folder is not set up (section 9,
/// Rules).
pub const INIT_HINT: &str = "Run `npx @handoffmd/cli init` in a terminal";

/// The `PATH` a command is given: the system's own programs, and nothing a
/// developer installed. No agent tool is found there, so `init` registers
/// nothing and asks nothing about agent tools, and `doctor` has no line for
/// one.
///
/// A test that gives this to a command that runs `init` takes it from
/// [`path_for_init`], which stops the test on a machine where an agent tool
/// is among these programs.
pub const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// The supported agent tool that is found among the programs of `path` on
/// this machine, by its name in section 9's table. `None` when there is
/// none. The home directory that is looked in does not exist, so no tool is
/// found by its folder. Nothing is run and nothing is changed.
pub fn agent_tool_among(path: &OsStr) -> Option<&'static str> {
    use handoff_cli::adapters::{self, Env, Record, SystemCommands};

    let nowhere =
        std::env::temp_dir().join(format!("handoff-tests-no-such-home-{}", std::process::id()));
    let env = Env::new(
        nowhere.clone(),
        Record::at(nowhere.join("no-record.json")),
        Box::new(|_| None),
        Box::new(SystemCommands::new(
            Some(path.to_os_string()),
            Duration::from_secs(1),
        )),
    );
    adapters::all()
        .into_iter()
        .find(|adapter| adapter.detect(&env).is_present())
        .map(|adapter| adapter.name())
}

/// Stops the test when a supported agent tool is among the programs of
/// `path`: `handoff init` with that `PATH` would register handoff with the
/// real tool, by running its `mcp add` with the sandbox as its home.
#[track_caller]
pub fn refuse_an_agent_tool_among(path: &OsStr) {
    refuse(agent_tool_among(path), path);
}

/// [`refuse_an_agent_tool_among`] for [`PATH`]. Every way these tests have
/// of running `init` comes through here before the command is built. The
/// machine is looked at once.
#[track_caller]
pub fn refuse_a_real_agent_tool() {
    static FOUND: OnceLock<Option<&'static str>> = OnceLock::new();
    let found = FOUND.get_or_init(|| agent_tool_among(OsStr::new(PATH)));
    refuse(*found, OsStr::new(PATH));
}

#[track_caller]
fn refuse(found: Option<&str>, path: &OsStr) {
    if let Some(name) = found {
        panic!(
            "{name} is found among the programs of {path:?} on this machine. `handoff init` with \
             that PATH would register handoff with the real tool, so this test does not run it"
        );
    }
}

/// [`PATH`] for a command that runs `init`. The test is stopped when an
/// agent tool is among those programs on this machine.
#[track_caller]
pub fn path_for_init() -> OsString {
    refuse_a_real_agent_tool();
    OsString::from(PATH)
}

/// What a command left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The exit status. -1 when a signal ended the command.
    pub status: i32,
    /// Everything it wrote to standard output.
    pub stdout: String,
    /// Everything it wrote to standard error.
    pub stderr: String,
}

/// A temporary place for one test.
pub struct Sandbox {
    dir: TempDir,
    /// The handoff folder: `<sandbox>/home`. It does not exist until a test
    /// or a command creates it.
    pub home: Home,
}

impl Sandbox {
    /// A sandbox whose handoff folder does not exist yet.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("home");
        std::fs::create_dir(dir.path().join("user")).unwrap();
        Self {
            home: home_at(&folder),
            dir,
        }
    }

    /// A sandbox whose handoff folder is set up as far as a command can
    /// tell: it has a `config.json`. It has no keys and no store, which only
    /// the daemon reads.
    pub fn set_up() -> Self {
        let sandbox = Self::new();
        sandbox.config().save(&sandbox.home).unwrap();
        sandbox
    }

    /// [`Sandbox::set_up`] with `hub` as the hub's URL in `config.json`,
    /// for a test of a command that talks to the hub itself.
    pub fn set_up_on(hub: &str) -> Self {
        let sandbox = Self::new();
        let mut config = sandbox.config();
        config.hub = hub.to_owned();
        config.save(&sandbox.home).unwrap();
        sandbox
    }

    /// The configuration [`Sandbox::set_up`] writes.
    pub fn config(&self) -> Config {
        Config {
            // Nothing listens there: a test that needs a hub starts one.
            hub: "http://localhost:9".to_owned(),
            handle: Handle::parse(HANDLE).unwrap(),
            device_id: DeviceId::parse(DEVICE).unwrap(),
            device_name: DEVICE_NAME.to_owned(),
        }
    }

    /// The sandbox itself, which holds `home` and `user`.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The folder that stands for the person's home directory.
    pub fn user_home(&self) -> PathBuf {
        self.dir.path().join("user")
    }

    /// `handoff <args>` for this sandbox, not yet started.
    pub fn command(&self, args: &[&str]) -> Command {
        command_for(&self.home, &self.user_home(), self.dir.path(), args)
    }

    /// `handoff <args>` for another handoff folder, such as one that test
    /// support set up as a real device, with this sandbox as everything
    /// else: the person's home directory and the working directory.
    pub fn command_in(&self, home: &Home, args: &[&str]) -> Command {
        command_for(home, &self.user_home(), self.dir.path(), args)
    }

    /// Runs `handoff <args>` without a terminal and with nothing on
    /// standard input.
    pub fn run(&self, args: &[&str]) -> Outcome {
        run(&mut self.command(args), None)
    }

    /// Runs `handoff <args>` without a terminal, with `input` on standard
    /// input.
    pub fn run_with_input(&self, args: &[&str], input: &[u8]) -> Outcome {
        run(&mut self.command(args), Some(input))
    }

    /// Every file and folder in the sandbox, by its path inside it.
    pub fn tree(&self) -> BTreeSet<PathBuf> {
        fn walk(root: &Path, folder: &Path, found: &mut BTreeSet<PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                found.insert(path.strip_prefix(root).unwrap().to_path_buf());
                if path.is_dir() && !path.is_symlink() {
                    walk(root, &path, found);
                }
            }
        }
        let mut found = BTreeSet::new();
        walk(self.dir.path(), self.dir.path(), &mut found);
        found
    }
}

/// `handoff <args>` with `home` as its handoff folder and `user_home` as
/// the person's home directory, started in `cwd`. It gets [`PATH`] as its
/// `PATH`, and nothing of the test's environment.
///
/// A command that runs `init` is not built on a machine where an agent
/// tool is among the programs of [`PATH`]: the test is stopped instead.
#[track_caller]
pub fn command_for(home: &Home, user_home: &Path, cwd: &Path, args: &[&str]) -> Command {
    if args.first() == Some(&"init") {
        refuse_a_real_agent_tool();
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_handoff"));
    command
        .args(args)
        .env_clear()
        .env("PATH", PATH)
        .env("HOME", user_home)
        .env(HOME_VAR, home.root())
        .current_dir(cwd);
    command
}

/// The handoff folder at `folder`, named the way `HANDOFF_HOME` names one.
pub fn home_at(folder: &Path) -> Home {
    let folder = folder.to_path_buf();
    Home::resolve(move |name| (name == HOME_VAR).then(|| OsString::from(folder.as_os_str())))
        .unwrap()
}

/// Runs a command to its end without a terminal: its three standard streams
/// are pipes, and standard input holds `input` or nothing.
pub fn run(command: &mut Command, input: Option<&[u8]>) -> Outcome {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    if let Some(input) = input {
        // A command that does not read its input closes it early.
        let _ = stdin.write_all(input);
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    Outcome {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Every regular file under `folder` with its content, by its path inside
/// it. Sockets and links are left out: they have no content of their own.
pub fn files_in(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, folder: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_dir() {
                walk(root, &path, files);
            } else if kind.is_file() {
                files.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    std::fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(folder, folder, &mut files);
    files
}
