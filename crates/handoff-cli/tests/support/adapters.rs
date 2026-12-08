//! A sandbox for the tests of the agent tool adapters (section 9, Agent
//! tool adapters; section 12, acceptance test 17).
//!
//! A test file includes this file by its path:
//!
//! ```ignore
//! #[path = "support/adapters.rs"]
//! mod support;
//! ```
//!
//! A [`Sandbox`] is a temporary folder that stands for a person's machine:
//!
//! - `user/` is the person's home directory. A test puts sample
//!   configuration files in it with [`Sandbox::place`], and nothing else is
//!   there.
//! - `user/.handoff/` is the handoff folder, where the record of what was
//!   registered is kept. It is the default folder of that home, so
//!   [`Sandbox::launch`] carries no `HANDOFF_HOME`.
//! - The `PATH` is a table of stand-in commands that a test fills with
//!   [`Sandbox::command`]. A stand-in is a closure: it gets the arguments
//!   and the home directory, does to the sandbox's files what the real tool
//!   would do, and answers with what the real tool would print and its exit
//!   status. Every run is recorded: [`Sandbox::runs`].
//!
//! No test here runs a real agent tool or reads a real tool's
//! configuration: the [`Env`] of a sandbox knows no other home, no other
//! command and no variable a test did not set.
//!
//! [`acceptance_17`] is the one check every adapter's tests call. It is one
//! run of `init`. [`acceptance_17_in_later_runs`] is the same with a run for
//! each step, and [`acceptance_17_over_the_persons_own`] starts from
//! something of the person's own under the name `handoff`, which `init`
//! replaces and `init --remove` puts back.
//! [`acceptance_17_over_what_is_left_in_the_backup`] is for the Claude Code
//! hooks alone, which are neither an entry nor a skill named `handoff`:
//! hooks of the person's own that they replace stay in the backup.
//!
//! The checks hold an adapter to section 9 as it stands since the rules
//! about backups and about what `init` created were written:
//!
//! - registering twice is registering once, and every other entry and
//!   comment is unchanged;
//! - after `init --remove` every file is byte for byte what it was, and no
//!   backup is left beside it: "`init --remove` deletes the backup when the
//!   file is again what the backup holds";
//! - "a file that did not exist does not exist": where no command of the
//!   tool was run, so that `init` itself created whatever is new, nothing
//!   new is left. What a tool's own command created and left is the tool's:
//!   the check returns it, and the adapter's test says what it is;
//! - what the person had under the name `handoff` is in the backup that
//!   `register` names, which is "never replaced";
//! - "The record keeps what was replaced, and `init --remove` puts it back
//!   in the place of what `init` wrote": after `init --remove` in a later
//!   run every file is byte for byte what it was with the person's own in
//!   it, and the backup is gone. "So acceptance test 17 of section 12 also
//!   holds for a person's own entry."

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use handoff_cli::adapters::{Adapter, AdapterError, Change, Commands, Env, Launch, Output, Record};
use handoff_cli::paths::{HOME_VAR, Home};
use tempfile::TempDir;

/// What is added to a file's name to name its backup
/// (`handoff_cli::adapters::env`).
pub const BACKUP_SUFFIX: &str = ".handoff-backup";

/// One run of a stand-in command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// The command's name.
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// The person's home directory in the sandbox, for a stand-in that
    /// changes the tool's files.
    pub home: PathBuf,
}

type StandIn = Arc<dyn Fn(&Run) -> Output + Send + Sync>;

/// What the sandbox and its [`Env`] share.
#[derive(Default)]
struct Shared {
    variables: Mutex<BTreeMap<String, OsString>>,
    commands: Mutex<BTreeMap<String, StandIn>>,
    runs: Mutex<Vec<Run>>,
}

/// The stand-in commands, as the [`Env`] sees them.
struct StandIns {
    home: PathBuf,
    bin: PathBuf,
    shared: Arc<Shared>,
}

impl Commands for StandIns {
    fn find(&self, name: &str) -> Option<PathBuf> {
        self.shared
            .commands
            .lock()
            .unwrap()
            .contains_key(name)
            .then(|| self.bin.join(name))
    }

    fn run(&self, name: &str, args: &[String]) -> io::Result<Output> {
        let stand_in = self
            .shared
            .commands
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "it is not on the PATH"))?;
        let run = Run {
            program: name.to_owned(),
            args: args.to_vec(),
            home: self.home.clone(),
        };
        self.shared.runs.lock().unwrap().push(run.clone());
        Ok(stand_in(&run))
    }
}

/// A temporary machine for one test. See the module's documentation.
pub struct Sandbox {
    dir: TempDir,
    handoff: Home,
    shared: Arc<Shared>,
    env: Env,
}

impl Sandbox {
    /// A sandbox with an empty home directory, no command on the `PATH`
    /// and no variable set.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let user = dir.path().join("user");
        std::fs::create_dir(&user).unwrap();
        let handoff = {
            let user = user.clone();
            Home::resolve(move |name| {
                matches!(name, "HOME" | "USERPROFILE").then(|| OsString::from(user.as_os_str()))
            })
            .unwrap()
        };
        let shared = Arc::new(Shared::default());
        let env = Self::env_for(&dir, &handoff, &shared);
        Self {
            dir,
            handoff,
            shared,
            env,
        }
    }

    fn env_for(dir: &TempDir, handoff: &Home, shared: &Arc<Shared>) -> Env {
        let user = dir.path().join("user");
        let variables = Arc::clone(shared);
        Env::new(
            user.clone(),
            Record::of(handoff),
            Box::new(move |name: &str| variables.variables.lock().unwrap().get(name).cloned()),
            Box::new(StandIns {
                home: user,
                bin: dir.path().join("bin"),
                shared: Arc::clone(shared),
            }),
        )
    }

    /// What an adapter is given.
    pub fn env(&self) -> &Env {
        &self.env
    }

    /// A new [`Env`] of the same sandbox, as a later run of `init` has: it
    /// knows what the files and the record say, and nothing else.
    pub fn later(&self) -> Env {
        Self::env_for(&self.dir, &self.handoff, &self.shared)
    }

    /// A new [`Env`] of the same sandbox in which `pause` is called, with
    /// the file's path, each time a file is about to be replaced or deleted
    /// ([`Env::pausing`]). A test changes the file there, as a tool that
    /// saves its settings in that moment would.
    pub fn pausing(&self, pause: impl Fn(&Path) + Send + Sync + 'static) -> Env {
        self.later().pausing(pause)
    }

    /// The person's home directory.
    pub fn home(&self) -> &Path {
        self.env.home()
    }

    /// The handoff folder: `.handoff` in the home directory. It does not
    /// exist until something is recorded.
    pub fn handoff(&self) -> &Home {
        &self.handoff
    }

    /// The launch `init` registers for this sandbox's handoff folder: the
    /// installed binary and `mcp`, with nothing in `env`.
    pub fn launch(&self) -> Launch {
        Launch::installed(&self.handoff)
    }

    /// The launch for a handoff folder that is not the default one. Its
    /// `env` holds `HANDOFF_HOME`, which the entry must carry.
    pub fn launch_elsewhere(&self) -> Launch {
        let folder = self.dir.path().join("elsewhere");
        let home = Home::resolve(move |name| {
            (name == HOME_VAR).then(|| OsString::from(folder.as_os_str()))
        })
        .unwrap();
        Launch::installed(&home)
    }

    /// The path of something in the home directory: `path(".cursor/mcp.json")`.
    pub fn path(&self, relative: &str) -> PathBuf {
        self.home().join(relative)
    }

    /// Creates a folder in the home directory, with the folders above it.
    pub fn folder(&self, relative: &str) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// Puts a sample file in the home directory, with the folders above it.
    pub fn place(&self, relative: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    /// The content of a file in the home directory. `None` when it is not
    /// there.
    pub fn read(&self, relative: &str) -> Option<String> {
        match std::fs::read(self.path(relative)) {
            Ok(bytes) => Some(String::from_utf8(bytes).unwrap()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => panic!("{relative}: {error}"),
        }
    }

    /// Sets an environment variable an adapter may read.
    pub fn set_var(&self, name: &str, value: impl Into<OsString>) {
        self.shared
            .variables
            .lock()
            .unwrap()
            .insert(name.to_owned(), value.into());
    }

    /// Puts a stand-in command on the `PATH`. `stand_in` is called for
    /// every run, with the arguments and the home directory. See [`ok`] and
    /// [`fail`] for what it answers.
    pub fn command(&self, name: &str, stand_in: impl Fn(&Run) -> Output + Send + Sync + 'static) {
        self.shared
            .commands
            .lock()
            .unwrap()
            .insert(name.to_owned(), Arc::new(stand_in));
    }

    /// Every run of a stand-in so far, in order.
    pub fn all_runs(&self) -> Vec<Run> {
        self.shared.runs.lock().unwrap().clone()
    }

    /// The arguments of every run of `program` so far, in order.
    pub fn runs(&self, program: &str) -> Vec<Vec<String>> {
        self.all_runs()
            .into_iter()
            .filter(|run| run.program == program)
            .map(|run| run.args)
            .collect()
    }

    /// Every file in the home directory with its content, by its path
    /// inside it. The handoff folder is left out: it is not a tool's.
    pub fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(root: &Path, folder: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let inside = path.strip_prefix(root).unwrap().to_path_buf();
                if inside == Path::new(".handoff") {
                    continue;
                }
                let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
                if kind.is_dir() {
                    walk(root, &path, files);
                } else {
                    files.insert(inside, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        walk(self.home(), self.home(), &mut files);
        files
    }

    /// The files in the home directory that hold `text`, by their path
    /// inside it. The handoff folder is left out: what a person wrote is
    /// to be found in a tool's file or in a backup beside it.
    pub fn holding(&self, text: &str) -> Vec<PathBuf> {
        self.files()
            .into_iter()
            .filter(|(_, bytes)| occurrences(bytes, text) > 0)
            .map(|(path, _)| path)
            .collect()
    }

    /// Every folder in the home directory, by its path inside it. The
    /// handoff folder is left out.
    pub fn folders(&self) -> Vec<PathBuf> {
        fn walk(root: &Path, folder: &Path, folders: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let inside = path.strip_prefix(root).unwrap().to_path_buf();
                if inside == Path::new(".handoff") {
                    continue;
                }
                if std::fs::symlink_metadata(&path).unwrap().is_dir() {
                    folders.push(inside);
                    walk(root, &path, folders);
                }
            }
        }
        let mut folders = Vec::new();
        if self.home().is_dir() {
            walk(self.home(), self.home(), &mut folders);
        }
        folders.sort();
        folders
    }
}

/// What a stand-in answers when the tool succeeds and prints `stdout`.
pub fn ok(stdout: &str) -> Output {
    Output {
        status: Some(0),
        stdout: stdout.to_owned(),
        stderr: String::new(),
    }
}

/// What a stand-in answers when the tool fails with `status` and prints
/// `stderr`.
pub fn fail(status: i32, stderr: &str) -> Output {
    Output {
        status: Some(status),
        stdout: String::new(),
        stderr: stderr.to_owned(),
    }
}

fn is_backup(path: &Path) -> bool {
    path.to_string_lossy().ends_with(BACKUP_SUFFIX)
}

fn shown(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn occurrences(bytes: &[u8], text: &str) -> usize {
    String::from_utf8_lossy(bytes).matches(text).count()
}

/// One step of a check, in the run of `init` it happens in.
enum Step<'s> {
    /// The run the sandbox was made with.
    First(&'s Env),
    /// A run of its own, as a later `init` or `init --remove` is: it knows
    /// nothing of what an earlier run backed up.
    Later(Env),
}

impl Step<'_> {
    fn env(&self) -> &Env {
        match self {
            Self::First(env) => env,
            Self::Later(env) => env,
        }
    }
}

/// Whether the steps of a check are one run of `init`, or a run each.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Runs {
    One,
    Each,
}

impl Runs {
    /// The run of the next step.
    fn next<'s>(self, sandbox: &'s Sandbox) -> Step<'s> {
        match self {
            Self::One => Step::First(sandbox.env()),
            Self::Each => Step::Later(sandbox.later()),
        }
    }
}

/// The texts of `kept` are in the sample, so that a check proves something
/// about them.
fn assert_witnesses(name: &str, before: &BTreeMap<PathBuf, Vec<u8>>, kept: &[&str]) {
    for text in kept {
        assert!(
            before.values().any(|bytes| occurrences(bytes, text) > 0),
            "{name}: the sample holds no {text:?}, so the test proves nothing about it"
        );
    }
}

/// What must hold after the first `register`, whatever it found: no file
/// that was there is gone, every text of `kept` is there as often as
/// before, no temporary file is left, and each backup is the file as it was.
fn assert_registered_once(
    name: &str,
    before: &BTreeMap<PathBuf, Vec<u8>>,
    once: &BTreeMap<PathBuf, Vec<u8>>,
    kept: &[&str],
) {
    for (path, bytes) in before {
        let now = once
            .get(path)
            .unwrap_or_else(|| panic!("{name}: registering deleted {}", path.display()));
        for text in kept {
            assert_eq!(
                occurrences(now, text),
                occurrences(bytes, text),
                "{name}: {text:?} is not unchanged in {} after registering:\n{}",
                path.display(),
                shown(now)
            );
        }
    }
    for (path, bytes) in once {
        assert_no_temporary_file(name, path);
        if is_backup(path) {
            let original = PathBuf::from(
                path.to_string_lossy()
                    .strip_suffix(BACKUP_SUFFIX)
                    .unwrap()
                    .to_owned(),
            );
            assert_eq!(
                Some(bytes),
                before.get(&original),
                "{name}: {} is not the file as it was before",
                path.display()
            );
        }
    }
}

fn assert_no_temporary_file(name: &str, path: &Path) {
    let file_name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        !file_name.contains("-tmp-") && !file_name.ends_with(".tmp"),
        "{name}: a temporary file was left behind: {}",
        path.display()
    );
}

/// The second `register` found the entry right and changed no byte.
fn assert_twice_is_once(
    name: &str,
    second: &Result<Change, AdapterError>,
    once: &BTreeMap<PathBuf, Vec<u8>>,
    twice: &BTreeMap<PathBuf, Vec<u8>>,
) {
    assert!(
        matches!(second, Ok(Change::AlreadyRight)),
        "{name}: the second register should find the entry right: {second:?}"
    );
    for (path, bytes) in twice {
        assert_eq!(
            Some(bytes),
            once.get(path),
            "{name}: registering twice left {} different from registering once:\n{}",
            path.display(),
            shown(bytes)
        );
    }
    assert_eq!(
        twice.len(),
        once.len(),
        "{name}: registering twice left other files than registering once"
    );
}

/// Section 12, acceptance test 17, for one adapter and the sandbox as the
/// test has prepared it:
///
/// > For each adapter, registering twice leaves the tool's config identical
/// > to registering once, with every other entry and comment unchanged.
/// > `init --remove` restores the original file.
///
/// The sandbox must hold no `handoff` entry yet. The check then:
///
/// 1. registers, and expects [`Change::Added`], at least one changed file,
///    and `verify` to say the tool is registered, where it said it was not
///    before;
/// 2. expects every text of `kept` (other entries, comments: the test
///    names them) in the changed files exactly as often as before, every
///    other file untouched, no temporary file, and each backup equal to
///    the file as it was;
/// 3. registers again, and expects [`Change::AlreadyRight`] and every file
///    byte for byte as after the first time;
/// 4. expects the adapter's name in the record;
/// 5. unregisters, and expects [`Change::Removed`], every file that was
///    there before byte for byte as before, no backup left beside it, the
///    name gone from the record, and `verify` to say the tool is not
///    registered;
/// 6. expects no file and no folder that was not there before, where no
///    command of the tool was run during the check: `init` itself created
///    whatever is new, and "a file that did not exist does not exist"
///    (section 9); and nothing in the record about any of the files;
/// 7. unregisters again, and expects [`Change::NothingToRemove`] and no
///    change.
///
/// All of it is one run of `init`: every step gets the sandbox's own
/// [`Env`]. [`acceptance_17_in_later_runs`] is the same with a run for each
/// step.
///
/// It returns the files that were not there before and are there now: what
/// the tool's own command created when it registered and left when it
/// unregistered. The test asserts what they hold. It is empty when every
/// file existed, and for every adapter that runs no command.
#[must_use = "what a tool's own command left behind is for the test to assert"]
pub fn acceptance_17(
    sandbox: &Sandbox,
    adapter: &dyn Adapter,
    kept: &[&str],
) -> BTreeMap<PathBuf, String> {
    check_17(sandbox, adapter, kept, Runs::One)
}

/// [`acceptance_17`] as a person lives it: `init`, `init` again, `init
/// --remove` and `init --remove` again are four runs, each with an [`Env`]
/// of its own ([`Sandbox::later`]). A later run knows only what the files
/// and the record say: it has nothing of an earlier run in memory.
#[must_use = "what a tool's own command left behind is for the test to assert"]
pub fn acceptance_17_in_later_runs(
    sandbox: &Sandbox,
    adapter: &dyn Adapter,
    kept: &[&str],
) -> BTreeMap<PathBuf, String> {
    check_17(sandbox, adapter, kept, Runs::Each)
}

fn check_17(
    sandbox: &Sandbox,
    adapter: &dyn Adapter,
    kept: &[&str],
    runs: Runs,
) -> BTreeMap<PathBuf, String> {
    let name = adapter.name();
    let env = sandbox.env();
    let launch = sandbox.launch();
    let before = sandbox.files();
    let folders_before = sandbox.folders();
    let commands_before = sandbox.all_runs().len();
    assert_witnesses(name, &before, kept);
    assert!(
        !adapter.verify(env, &launch).is_registered(),
        "{name}: verify says it is registered before anything was registered"
    );

    // Once.
    let first = adapter.register(env, &launch);
    assert!(
        matches!(first, Ok(Change::Added)),
        "{name}: the first register should add the entry: {first:?}"
    );
    let once = sandbox.files();
    let changed = once
        .iter()
        .any(|(path, bytes)| !is_backup(path) && before.get(path) != Some(bytes));
    assert!(
        changed,
        "{name}: register said it added the entry and changed no file"
    );
    assert_registered_once(name, &before, &once, kept);
    let verified = adapter.verify(env, &launch);
    assert!(
        verified.is_registered(),
        "{name}: verify does not find what register added: {verified:?}"
    );

    // Twice is once.
    let again = runs.next(sandbox);
    let second = adapter.register(again.env(), &launch);
    assert_twice_is_once(name, &second, &once, &sandbox.files());
    let recorded = again.env().record().tools().unwrap();
    assert!(
        recorded.iter().any(|tool| tool == name),
        "{name}: it is not in the record after registering: {recorded:?}"
    );

    // Removing restores the original.
    let removal = runs.next(sandbox);
    let removed = adapter.unregister(removal.env());
    assert!(
        matches!(removed, Ok(Change::Removed)),
        "{name}: unregister should remove the entry: {removed:?}"
    );
    let after = sandbox.files();
    for (path, bytes) in &before {
        let now = after.get(path).map(Vec::as_slice);
        assert!(
            now == Some(bytes.as_slice()),
            "{name}: unregistering did not restore {} byte for byte.\nBefore:\n{}\nAfter:\n{}",
            path.display(),
            shown(bytes),
            now.map_or_else(|| "(no file)".to_owned(), shown)
        );
    }
    // The record keeps nothing of a file of this tool once its parts are
    // out again.
    for path in before.keys().chain(after.keys()) {
        let touched = removal
            .env()
            .record()
            .touched(&sandbox.home().join(path))
            .unwrap();
        assert!(
            touched.is_none(),
            "{name}: the record still holds {} after unregistering: {touched:?}",
            path.display()
        );
    }
    for path in after.keys() {
        assert_no_temporary_file(name, path);
        // Section 9: "`init --remove` deletes the backup when the file is
        // again what the backup holds".
        assert!(
            !(is_backup(path) && !before.contains_key(path)),
            "{name}: every file is what it was before, and the backup {} is left",
            path.display()
        );
    }
    let recorded = removal.env().record().tools().unwrap();
    assert!(
        !recorded.iter().any(|tool| tool == name),
        "{name}: it is still in the record after unregistering"
    );
    let verified = adapter.verify(removal.env(), &launch);
    assert!(
        !verified.is_registered(),
        "{name}: verify still finds the entry after unregistering: {verified:?}"
    );
    let left: BTreeMap<PathBuf, String> = after
        .iter()
        .filter(|(path, _)| !before.contains_key(*path) && !is_backup(path))
        .map(|(path, bytes)| (path.clone(), shown(bytes)))
        .collect();
    // Section 9: "a file that did not exist does not exist". A file that a
    // command of the tool created is the tool's. With no command run,
    // `init` itself created whatever is new.
    assert!(
        sandbox.all_runs().len() > commands_before || left.is_empty(),
        "{name}: no command of the tool was run, and files that were not there before `init` \
         are left after `init --remove`: {left:?}"
    );
    // The same for folders: "A file or a container that `init` created and
    // that holds nothing else afterwards goes with them."
    let new_folders: Vec<PathBuf> = sandbox
        .folders()
        .into_iter()
        .filter(|folder| !folders_before.contains(folder))
        .collect();
    assert!(
        sandbox.all_runs().len() > commands_before || new_folders.is_empty(),
        "{name}: no command of the tool was run, and folders that were not there before `init` \
         are left after `init --remove`: {new_folders:?}"
    );

    // And there is nothing more to remove.
    let last = runs.next(sandbox);
    let again = adapter.unregister(last.env());
    assert!(
        matches!(again, Ok(Change::NothingToRemove)),
        "{name}: a second unregister should find nothing: {again:?}"
    );
    assert_eq!(
        sandbox.files(),
        after,
        "{name}: a second unregister changed something"
    );

    left
}

/// What [`acceptance_17_over_the_persons_own`] saw: every file of the home
/// directory at three moments.
pub struct Replaced {
    /// As the test prepared the sandbox.
    pub before: BTreeMap<PathBuf, Vec<u8>>,
    /// After `init` and `init` again.
    pub registered: BTreeMap<PathBuf, Vec<u8>>,
    /// After `init --remove`.
    pub removed: BTreeMap<PathBuf, Vec<u8>>,
    /// The backups `register` named, by their paths inside the home
    /// directory.
    pub backups: Vec<PathBuf>,
}

/// What `init --remove` does with what `init` replaced.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Own {
    /// It is put back in the place of what `init` wrote.
    PutBack,
    /// It stays in the backup.
    LeftInTheBackup,
}

/// Acceptance test 17 for a sandbox that already holds something of the
/// person's own under the name `handoff`, which is not what `init`
/// registers: an entry that starts something else, or a skill with another
/// text. Section 9: it "is replaced. `init` says so and names the backup
/// that holds it. The record keeps what was replaced, and `init --remove`
/// puts it back in the place of what `init` wrote: the same bytes in a file
/// `init` edits, and for Claude Code the same member with `claude mcp
/// add-json`. So acceptance test 17 of section 12 also holds for a person's
/// own entry." Each step is a run of its own, as in
/// [`acceptance_17_in_later_runs`]. The check:
///
/// 1. expects `verify` to say the tool is not registered;
/// 2. registers, and expects [`Change::ReplacedAfterBackup`] with at least
///    one backup, each of them a file beside a file that was there, and
///    equal to that file as it was; no file that was there gone, every text
///    of `kept` as often as before, no temporary file, the adapter's name
///    in the record, and `verify` to say the tool is registered;
/// 3. registers again in a later run, and expects [`Change::AlreadyRight`]
///    and every file byte for byte as after the first time, the backups
///    among them;
/// 4. unregisters in a later run, and expects [`Change::PutBack`]; a backup
///    that is still there to hold the file as it was before `init`; every
///    text of `kept` as often as before; every file that was there before
///    `init` byte for byte as it was then, with the person's own in it; no
///    backup and no other new file left; no temporary file; the name gone
///    from the record, and nothing in the record about any of the files;
///    and `verify` to say the tool is not registered, because the person's
///    own is not what `init` registers.
///
/// The check does not unregister a second time. The record no longer names
/// the tool, so a later `init --remove` does not call the adapter, and what
/// is there under the name is the person's again.
///
/// The test gets the files at each moment and asserts what else its adapter
/// promises.
pub fn acceptance_17_over_the_persons_own(
    sandbox: &Sandbox,
    adapter: &dyn Adapter,
    kept: &[&str],
) -> Replaced {
    check_17_over_own(sandbox, adapter, kept, Own::PutBack)
}

/// [`acceptance_17_over_the_persons_own`] for the Claude Code hooks, which
/// are no entry and no skill named `handoff`: hooks of the person's own
/// that run another handoff are replaced, the backup holds them, and they
/// are not put back. Steps 1 to 3 are the same. Then the check:
///
/// 4. unregisters in a later run, and expects [`Change::Removed`], every
///    text of `kept` as often as before in the files together, no
///    temporary file, the name gone from the record, `verify` to say the
///    tool is not registered, and each backup still equal to the file as it
///    was before `init`: the person's own is still in a file;
/// 5. unregisters again, and expects [`Change::NothingToRemove`] and no
///    change.
pub fn acceptance_17_over_what_is_left_in_the_backup(
    sandbox: &Sandbox,
    adapter: &dyn Adapter,
    kept: &[&str],
) -> Replaced {
    check_17_over_own(sandbox, adapter, kept, Own::LeftInTheBackup)
}

fn check_17_over_own(
    sandbox: &Sandbox,
    adapter: &dyn Adapter,
    kept: &[&str],
    own: Own,
) -> Replaced {
    let name = adapter.name();
    let env = sandbox.env();
    let launch = sandbox.launch();
    let before = sandbox.files();
    assert_witnesses(name, &before, kept);
    assert!(
        !adapter.verify(env, &launch).is_registered(),
        "{name}: verify says it is registered before anything was registered"
    );

    let first = adapter.register(env, &launch);
    let once = sandbox.files();
    let backups: Vec<PathBuf> = match &first {
        Ok(Change::ReplacedAfterBackup(backups)) => {
            assert!(
                !backups.is_empty(),
                "{name}: register replaced what was there and named no backup that holds it"
            );
            backups
                .iter()
                .map(|backup| {
                    assert!(
                        is_backup(backup),
                        "{name}: {} is not named as a backup is",
                        backup.display()
                    );
                    backup
                        .strip_prefix(sandbox.home())
                        .unwrap_or_else(|_| {
                            panic!("{name}: the backup {} is not in the home", backup.display())
                        })
                        .to_path_buf()
                })
                .collect()
        }
        other => panic!(
            "{name}: the first register should replace what is there under the name, and name \
             the backup that holds it: {other:?}"
        ),
    };
    // What each backup must hold, now and after every later run: the file
    // beside it, as it was before `init`.
    let held: Vec<(&PathBuf, &Vec<u8>)> = backups
        .iter()
        .map(|backup| {
            let original = PathBuf::from(
                backup
                    .to_string_lossy()
                    .strip_suffix(BACKUP_SUFFIX)
                    .unwrap()
                    .to_owned(),
            );
            let bytes = before.get(&original).unwrap_or_else(|| {
                panic!(
                    "{name}: the backup {} is beside no file that was there",
                    backup.display()
                )
            });
            (backup, bytes)
        })
        .collect();
    // `gone` says that a backup may be gone: it is deleted once the file
    // beside it is again what it holds.
    let assert_held = |files: &BTreeMap<PathBuf, Vec<u8>>, when: &str, gone: bool| {
        for (backup, bytes) in &held {
            let found = files.get(*backup);
            assert!(
                found == Some(*bytes) || (gone && found.is_none()),
                "{name}: {when}, the backup {} does not hold the file as it was before \
                 `init`:\n{}",
                backup.display(),
                found.map_or_else(|| "(no file)".to_owned(), |bytes| shown(bytes))
            );
        }
    };
    assert_held(&once, "after registering", false);
    assert_registered_once(name, &before, &once, kept);
    let verified = adapter.verify(env, &launch);
    assert!(
        verified.is_registered(),
        "{name}: verify does not find what register put in: {verified:?}"
    );
    let recorded = env.record().tools().unwrap();
    assert!(
        recorded.iter().any(|tool| tool == name),
        "{name}: it is not in the record after registering: {recorded:?}"
    );

    let again = sandbox.later();
    let second = adapter.register(&again, &launch);
    assert_twice_is_once(name, &second, &once, &sandbox.files());

    let removal = sandbox.later();
    let removed = adapter.unregister(&removal);
    match own {
        Own::PutBack => assert!(
            matches!(removed, Ok(Change::PutBack)),
            "{name}: unregister should put back what `init` replaced: {removed:?}"
        ),
        Own::LeftInTheBackup => assert!(
            matches!(removed, Ok(Change::Removed)),
            "{name}: unregister should remove the entry: {removed:?}"
        ),
    }
    let after = sandbox.files();
    // Section 9: the backup "is never replaced", and `init --remove` leaves
    // it when the file is not what it holds.
    assert_held(
        &after,
        "after unregistering in a later run",
        own == Own::PutBack,
    );
    let total = |files: &BTreeMap<PathBuf, Vec<u8>>, text: &str| -> usize {
        files
            .iter()
            .filter(|(path, _)| !is_backup(path))
            .map(|(_, bytes)| occurrences(bytes, text))
            .sum()
    };
    for text in kept {
        assert_eq!(
            total(&after, text),
            total(&before, text),
            "{name}: {text:?} is not unchanged after unregistering"
        );
    }
    for path in after.keys() {
        assert_no_temporary_file(name, path);
    }
    if own == Own::PutBack {
        // Section 9: "`init --remove` puts it back in the place of what
        // `init` wrote", so "acceptance test 17 of section 12 also holds
        // for a person's own entry": "`init --remove` restores the original
        // file".
        for (path, bytes) in &before {
            let now = after.get(path).map(Vec::as_slice);
            assert!(
                now == Some(bytes.as_slice()),
                "{name}: unregistering did not restore {} byte for byte, with what the person \
                 had under the name.\nBefore:\n{}\nAfter:\n{}",
                path.display(),
                shown(bytes),
                now.map_or_else(|| "(no file)".to_owned(), shown)
            );
        }
        for path in after.keys() {
            // Section 9: "`init --remove` deletes the backup when the file
            // is again what the backup holds".
            assert!(
                !(is_backup(path) && !before.contains_key(path)),
                "{name}: every file is what it was before, and the backup {} is left",
                path.display()
            );
            assert!(
                before.contains_key(path),
                "{name}: {} was not there before `init`, and is left after `init --remove`",
                path.display()
            );
        }
        for path in before.keys() {
            let touched = removal
                .record()
                .touched(&sandbox.home().join(path))
                .unwrap();
            assert!(
                touched.is_none(),
                "{name}: the record still holds {} after unregistering: {touched:?}",
                path.display()
            );
        }
    }
    let recorded = removal.record().tools().unwrap();
    assert!(
        !recorded.iter().any(|tool| tool == name),
        "{name}: it is still in the record after unregistering"
    );
    let verified = adapter.verify(&removal, &launch);
    assert!(
        !verified.is_registered(),
        "{name}: verify still finds the entry after unregistering: {verified:?}"
    );

    if own == Own::LeftInTheBackup {
        let last = sandbox.later();
        let nothing = adapter.unregister(&last);
        assert!(
            matches!(nothing, Ok(Change::NothingToRemove)),
            "{name}: a second unregister should find nothing: {nothing:?}"
        );
        assert_eq!(
            sandbox.files(),
            after,
            "{name}: a second unregister changed something"
        );
    }

    Replaced {
        before,
        registered: once,
        removed: after,
        backups,
    }
}
