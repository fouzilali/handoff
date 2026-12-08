//! What an adapter may touch (section 9, Agent tool adapters).
//!
//! Everything an adapter does to the outside goes through an [`Env`]: the
//! person's home directory, the environment variables it reads, whether a
//! command is on the `PATH`, running a tool's own command, and reading and
//! writing a tool's files. No adapter reads the process environment, the
//! file system or the `PATH` in any other way.
//!
//! [`Env::real`] is the person's real home, `PATH` and environment. A test
//! makes an [`Env`] of a temporary folder and a table of stand-in commands
//! with [`Env::new`], so no test touches a real tool's configuration or
//! runs a real tool.
//!
//! # Writing a tool's file
//!
//! [`Env::write_over`] and [`Env::remove_over`] are the ways a file of a
//! tool is changed (section 9: back it up, write atomically). [`Env::write`]
//! is the first of them for a caller that did not read the file.
//!
//! - **Backup.** Before `init` first changes a file that exists, the file
//!   is copied to a file beside it, named as the file with `.handoff-backup`
//!   added: `mcp.json.handoff-backup`. It has the mode of the file. It is
//!   never replaced: a backup that is there is left as it is, by this run
//!   and by every later one, so it holds what the file was before `init`
//!   touched it. A file that `init` created has no backup, in the run that
//!   created it and in every later one: there was nothing before `init`.
//!   Something under the backup's name that is not a file, such as a folder
//!   or a link, is an error, and the tool's file is left as it was.
//! - **The record.** That `init` has changed a file, whether it created it,
//!   and which folders it made for it, is kept in the record
//!   ([`Record::touched`]), so that a later run knows it. It is written
//!   before the file is changed, and taken back when the change fails.
//! - **Still what was read.** The new content goes to a temporary file
//!   first. Then the file is read again, and when it is no longer what the
//!   caller read, nothing is changed and the caller is told: a tool that
//!   saved its settings in that moment keeps what it saved. The caller
//!   starts over from the new content, [`ATTEMPTS`] times at most.
//! - **Atomic.** The temporary file is in the same folder, named
//!   `.handoff-tmp-` and 32 hex characters. It is flushed and then renamed
//!   over the file. A reader sees the old file or the new one. The
//!   temporary file is removed when anything fails.
//! - **Mode.** A file that exists keeps its mode. A new file gets mode 0600:
//!   a tool's configuration often holds other servers' tokens.
//! - **Links.** A file that is a symbolic link is followed: the file it
//!   names is replaced and the link stays, so a configuration kept in a
//!   dotfiles folder stays there. A file with a second hard link is
//!   replaced under this name only: the other name keeps the old content.
//! - **Folders.** Missing folders above a new file are created, and
//!   recorded.
//!
//! # Taking it back
//!
//! Section 9: "A file or a container that `init` created and that holds
//! nothing else afterwards goes with them", and "`init --remove` deletes
//! the backup when the file is again what the backup holds, and leaves it
//! otherwise."
//!
//! - [`Env::remove_over`] deletes a file. For one that `init` created, the
//!   folders `init` made for it go too, each when it is empty, the
//!   innermost first. A file `init` is not known to have changed is backed
//!   up before it is deleted, as before any other change.
//! - [`Env::done_with`] is called when everything of `init`'s is out of a
//!   file. It deletes the backup when the file holds exactly what the
//!   backup holds, and takes the file out of the record.
//!
//! # What `init` did not write
//!
//! Section 9: "An entry or a skill named `handoff` that `init` did not
//! write is replaced. `init` says so and names the backup that holds it."
//! [`Env::keeps`] says whether the backup holds, or will hold once the file
//! is changed, exactly what the file holds now. Where it would not, because
//! an older backup is there and is never replaced, an adapter does not
//! replace what the person had: nothing would hold it. [`Env::keep`] writes
//! the backup at once, for a file that a tool's own command is about to
//! change.
//!
//! # Running a tool's command
//!
//! [`Env::run`] runs a command that is on the `PATH`, with nothing on its
//! standard input, and gives back its exit status and what it printed. The
//! real one ends a command that takes longer than [`COMMAND_WAIT`]. The
//! command never gets `HANDOFF_ACCOUNT_KEY` in its environment (section 11,
//! requirement 2).

#![warn(missing_docs)]

use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use handoff_core::encoding::hex_encode;
use handoff_core::sodium;

use super::AdapterError;
use super::record::{Record, Touched};
use crate::paths::Home;
use crate::terminal::ACCOUNT_KEY_VARIABLE;

/// How long a tool's command may take before it is ended.
pub const COMMAND_WAIT: Duration = Duration::from_secs(60);

/// The pause between two looks at a command that is still running.
const COMMAND_POLL: Duration = Duration::from_millis(20);

/// How long the output of a command that has ended is waited for. It is
/// there at once, unless the command left a child behind that still holds
/// the pipe.
const OUTPUT_WAIT: Duration = Duration::from_secs(2);

/// The most that is kept of what a command prints on one stream.
const OUTPUT_LIMIT: usize = 1024 * 1024;

/// What is added to a file's name to name its backup.
pub const BACKUP_SUFFIX: &str = ".handoff-backup";

/// How often a change to a file is tried before it is left to the person:
/// once, and again each time the file was found to be no longer what was
/// read.
pub const ATTEMPTS: usize = 3;

/// What is said of a file that was no longer what was read, each of
/// [`ATTEMPTS`] times.
pub const KEEPS_CHANGING: &str = "something else kept changing the file while it was being edited";

/// How the name of a temporary file starts.
const TEMPORARY_PREFIX: &str = ".handoff-tmp-";

/// The environment variable that names the person's home directory.
#[cfg(not(windows))]
const USER_HOME_VAR: &str = "HOME";
/// The environment variable that names the person's home directory.
#[cfg(windows)]
const USER_HOME_VAR: &str = "USERPROFILE";

/// What a command left behind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// The exit status. `None` when a signal ended the command.
    pub status: Option<i32>,
    /// What it wrote to standard output.
    pub stdout: String,
    /// What it wrote to standard error.
    pub stderr: String,
}

impl Output {
    /// True when the command ended with status 0.
    pub fn succeeded(&self) -> bool {
        self.status == Some(0)
    }
}

/// The commands an [`Env`] can find and run. The real one is
/// [`SystemCommands`]. A test gives a table of stand-ins.
pub trait Commands: Send + Sync {
    /// Where the command `name` is, when it is on the `PATH`.
    fn find(&self, name: &str) -> Option<PathBuf>;

    /// Runs the command `name` with these arguments to its end, with nothing
    /// on its standard input. An error means it could not be run at all, or
    /// did not end. A command that ran and failed is an [`Output`] whose
    /// status is not 0.
    fn run(&self, name: &str, args: &[String]) -> io::Result<Output>;
}

/// The commands on a `PATH`, run as processes.
#[derive(Clone, Debug)]
pub struct SystemCommands {
    path: Option<OsString>,
    wait: Duration,
}

impl SystemCommands {
    /// The commands in the folders that `path` lists, as the `PATH` variable
    /// does. A command that runs longer than `wait` is ended.
    ///
    /// Only folders given as absolute paths are searched. An empty or
    /// relative entry of a `PATH` means a folder that depends on where the
    /// command happens to run, and a tool is never taken from there.
    pub fn new(path: Option<OsString>, wait: Duration) -> Self {
        Self { path, wait }
    }

    /// The command line for `program`: nothing on standard input, both
    /// outputs kept, and no account key in its environment.
    fn command(program: &Path, args: &[String]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            // Section 11, requirement 2: the account key is never passed to
            // a tool, and that includes the environment it is started with.
            .env_remove(ACCOUNT_KEY_VARIABLE)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }
}

impl Commands for SystemCommands {
    fn find(&self, name: &str) -> Option<PathBuf> {
        // A name with a separator in it is a path, not a command.
        if name.is_empty() || name.contains(['/', '\\']) {
            return None;
        }
        searched(self.path.as_ref()?)
            .iter()
            .flat_map(|folder| candidates(folder, name))
            .find(|candidate| is_executable(candidate))
    }

    fn run(&self, name: &str, args: &[String]) -> io::Result<Output> {
        let program = self
            .find(name)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "it is not on the PATH"))?;
        let mut child = Self::command(&program, args).spawn()?;
        let stdout = collect(child.stdout.take());
        let stderr = collect(child.stderr.take());
        let deadline = Instant::now() + self.wait;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(COMMAND_POLL),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("it did not end within {} seconds", self.wait.as_secs()),
                    ));
                }
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            }
        };
        Ok(Output {
            status: status.code(),
            stdout: stdout.recv_timeout(OUTPUT_WAIT).unwrap_or_default(),
            stderr: stderr.recv_timeout(OUTPUT_WAIT).unwrap_or_default(),
        })
    }
}

/// The folders of a `PATH` that are searched: those given as absolute
/// paths, in their order.
fn searched(path: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .collect()
}

/// Reads a stream to its end on a thread of its own, and sends what it
/// held, as text, up to [`OUTPUT_LIMIT`] bytes. What comes after the limit
/// is read and dropped, so that the command is never stopped by a full pipe.
fn collect(stream: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        if let Some(mut stream) = stream {
            let mut chunk = [0u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(read) => {
                        let room = OUTPUT_LIMIT.saturating_sub(kept.len()).min(read);
                        kept.extend_from_slice(&chunk[..room]);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        }
        // The receiver is gone when the command was given up on.
        let _ = sender.send(String::from_utf8_lossy(&kept).into_owned());
    });
    receiver
}

/// The files a command of this name could be in `folder`.
#[cfg(not(windows))]
fn candidates(folder: &Path, name: &str) -> Vec<PathBuf> {
    vec![folder.join(name)]
}

/// The files a command of this name could be in `folder`: the name itself
/// when it has an extension, and the name with each extension Windows runs.
#[cfg(windows)]
fn candidates(folder: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if Path::new(name).extension().is_some() {
        found.push(folder.join(name));
    }
    for extension in ["exe", "cmd", "bat", "com"] {
        found.push(folder.join(format!("{name}.{extension}")));
    }
    found
}

/// True for a file that can be run.
#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// True for a file that can be run.
#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// What answers for an environment variable: its value by its name, and
/// `None` when it is not set.
pub type Variables = Box<dyn Fn(&str) -> Option<OsString> + Send + Sync>;

/// What a test has happen at the moment a file is about to be replaced:
/// see [`Env::pausing`].
type Pause = Box<dyn Fn(&Path) + Send + Sync>;

/// What an adapter may touch. See the module's documentation.
pub struct Env {
    home: PathBuf,
    variables: Variables,
    commands: Box<dyn Commands>,
    record: Record,
    /// Called at the moment a file is about to be replaced or deleted.
    pause: Option<Pause>,
}

impl std::fmt::Debug for Env {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Env")
            .field("home", &self.home)
            .field("record", &self.record)
            .finish_non_exhaustive()
    }
}

impl Env {
    /// The person's real home directory, `PATH` and environment, with the
    /// record of the handoff folder `handoff`.
    pub fn real(handoff: &Home) -> Result<Self, AdapterError> {
        let home = std::env::var_os(USER_HOME_VAR)
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or(AdapterError::NoUserHome {
                variable: USER_HOME_VAR,
            })?;
        Ok(Self::new(
            home,
            Record::of(handoff),
            Box::new(|name: &str| std::env::var_os(name)),
            Box::new(SystemCommands::new(std::env::var_os("PATH"), COMMAND_WAIT)),
        ))
    }

    /// An `Env` made of its parts: the folder that is the person's home
    /// directory, the record, what answers for an environment variable
    /// (`None` when it is not set), and the commands. Tests use this.
    pub fn new(
        home: PathBuf,
        record: Record,
        variables: Variables,
        commands: Box<dyn Commands>,
    ) -> Self {
        Self {
            home,
            variables,
            commands,
            record,
            pause: None,
        }
    }

    /// This `Env`, with `pause` called each time a file is about to be
    /// replaced or deleted: after its new content was written beside it, and
    /// before the file is read again to see that it is still what was read.
    /// It is given the file's path.
    ///
    /// Tests use this, to change a file in that moment as a tool that saves
    /// its settings would. The real `Env` has none.
    #[must_use]
    pub fn pausing(mut self, pause: impl Fn(&Path) + Send + Sync + 'static) -> Self {
        self.pause = Some(Box::new(pause));
        self
    }

    /// The person's home directory, which a tool's documentation writes as
    /// `~`.
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The value of an environment variable, when it is set and not empty.
    pub fn var(&self, name: &str) -> Option<OsString> {
        (self.variables)(name).filter(|value| !value.is_empty())
    }

    /// The record of what `init` registered.
    pub fn record(&self) -> &Record {
        &self.record
    }

    /// Where the command `name` is, when it is on the `PATH`.
    pub fn find_command(&self, name: &str) -> Option<PathBuf> {
        self.commands.find(name)
    }

    /// Runs the command `name`, which is looked up on the `PATH`, with
    /// these arguments, to its end.
    ///
    /// An error means the command could not be run at all, or did not end.
    /// A command that ran and reported a failure is an [`Output`] whose
    /// status is not 0: see [`AdapterError::failed`].
    pub fn run(&self, name: &str, args: &[&str]) -> Result<Output, AdapterError> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        self.commands
            .run(name, &args)
            .map_err(|source| AdapterError::NotRun {
                program: name.to_owned(),
                source,
            })
    }

    /// True when `path` is a folder.
    pub fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    /// True when `path` is a file.
    pub fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    /// The content of a file. `None` when there is no such file.
    pub fn read(&self, path: &Path) -> Result<Option<Vec<u8>>, AdapterError> {
        match fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(io_error(path, source)),
        }
    }

    /// Makes `bytes` the content of the file `path`, whatever it holds now:
    /// backed up before `init` first changes it, written atomically, with
    /// its mode kept. See the module's documentation.
    pub fn write(&self, path: &Path, bytes: &[u8]) -> Result<(), AdapterError> {
        self.put(path, None, bytes).map(|_| ())
    }

    /// Makes `bytes` the content of the file `path`, when the file is still
    /// what the caller read: `read` is its content then, and `None` when
    /// there was no such file.
    ///
    /// Answers false, with nothing changed, when the file is no longer what
    /// was read. The caller then starts over from what the file holds now,
    /// [`ATTEMPTS`] times at most. Otherwise this is [`Env::write`].
    pub fn write_over(
        &self,
        path: &Path,
        read: Option<&[u8]>,
        bytes: &[u8],
    ) -> Result<bool, AdapterError> {
        self.put(path, Some(read), bytes)
    }

    /// Deletes the file `path`, when it is still what the caller read.
    /// Answers false, with nothing changed, when it is not, and when it is
    /// gone already.
    ///
    /// For a file that `init` created, the folders `init` made for it go
    /// too, each when it is empty. A file `init` is not known to have
    /// changed is backed up first. The file goes out of the record. A link
    /// is deleted itself, not the file it names.
    pub fn remove_over(&self, path: &Path, read: &[u8]) -> Result<bool, AdapterError> {
        let failed = |source: io::Error| io_error(path, source);
        self.paused(path);
        let metadata = match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => {
                return Err(failed(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "it is not a file",
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(failed(error)),
        };
        if fs::read(path).map_err(failed)? != read {
            return Ok(false);
        }
        let recorded = self.record.touched(path)?;
        if recorded.is_none() {
            // `init` is not known to have changed this file, so deleting it
            // is its first change.
            self.back_up(path, read, &metadata)?;
        }
        fs::remove_file(path).map_err(failed)?;
        if let Some(touched) = &recorded
            && touched.created
        {
            remove_empty(&touched.folders);
        }
        self.record.untouch(path)?;
        Ok(true)
    }

    /// True when the record says that there was no file `path` before
    /// `init` wrote it.
    pub fn created(&self, path: &Path) -> Result<bool, AdapterError> {
        Ok(self
            .record
            .touched(path)?
            .is_some_and(|touched| touched.created))
    }

    /// The backup of `path`, when it holds exactly `read`, or will hold it
    /// once this `Env` changes the file from `read` to something else.
    ///
    /// `None` when nothing would hold `read` then: a backup with another
    /// content is there, which is never replaced, or the record says that
    /// `init` has changed the file before, or created it, and so writes no
    /// backup of it now. Something under the backup's name that is not a
    /// file is an error, as it is when the file is changed.
    pub fn keeps(&self, path: &Path, read: &[u8]) -> Result<Option<PathBuf>, AdapterError> {
        let backup = backup_of(path);
        let failed = |source: io::Error| io_error(&backup, source);
        let holds = match fs::symlink_metadata(&backup) {
            Ok(metadata) if metadata.is_file() => fs::read(&backup).map_err(failed)? == read,
            Ok(_) => return Err(failed(not_a_file())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.record.touched(path)?.is_none()
            }
            Err(error) => return Err(failed(error)),
        };
        Ok(holds.then_some(backup))
    }

    /// Has the backup of `path` hold the file as it is now, before a tool's
    /// own command replaces something of the person's in it. Answers the
    /// backup, or `None` when nothing can hold the file as it is now: see
    /// [`Env::keeps`]. The record then says that `init` changed the file.
    pub fn keep(&self, path: &Path) -> Result<Option<PathBuf>, AdapterError> {
        let failed = |source: io::Error| io_error(path, source);
        let Some(current) = self.read(path)? else {
            return Ok(None);
        };
        let Some(backup) = self.keeps(path, &current)? else {
            return Ok(None);
        };
        if self.record.touched(path)?.is_none() {
            let metadata = fs::metadata(path).map_err(failed)?;
            let written = self.back_up(path, &current, &metadata)?;
            if let Err(error) = self.record.touch(path, &Touched::default()) {
                if let Some(written) = written {
                    let _ = fs::remove_file(written);
                }
                return Err(error.into());
            }
        }
        Ok(Some(backup))
    }

    /// Says that everything of `init`'s is out of the file `path` again
    /// (section 9, `init --remove`): the backup is deleted when the file
    /// holds exactly what the backup holds, and is left otherwise, and the
    /// file goes out of the record.
    pub fn done_with(&self, path: &Path) -> Result<(), AdapterError> {
        self.record.untouch(path)?;
        let backup = backup_of(path);
        if !fs::symlink_metadata(&backup).is_ok_and(|metadata| metadata.is_file()) {
            return Ok(());
        }
        // A file or a backup that cannot be read is not shown to be the
        // same, so the backup stays.
        let (Ok(file), Ok(kept)) = (fs::read(path), fs::read(&backup)) else {
            return Ok(());
        };
        if file == kept {
            fs::remove_file(&backup).map_err(|source| io_error(&backup, source))?;
        }
        Ok(())
    }

    /// Deletes what Python made of the file `source`, which `init` wrote: in
    /// the folder `__pycache__` beside it, each file whose name is the
    /// source's stem, a dot, and anything that ends with `.pyc`, such as
    /// `__init__.cpython-311.pyc`, and then that folder when it holds
    /// nothing else. A tool that imports a file `init` wrote leaves this
    /// behind, and `init --remove` takes it with the file (section 10,
    /// Notices, item 8).
    ///
    /// Nothing is backed up: such a file is a cache that Python makes again
    /// from the source when it needs it, and holds nothing of a person's.
    /// Nothing else is touched. A `__pycache__` that is a link is not
    /// followed and stays, and so does anything in it that is not a file.
    pub fn remove_python_cache(&self, source: &Path) -> Result<(), AdapterError> {
        let (Some(folder), Some(stem)) = (source.parent(), source.file_stem()) else {
            return Ok(());
        };
        let cache = folder.join("__pycache__");
        match fs::symlink_metadata(&cache) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error(&cache, error)),
        }
        let entries = fs::read_dir(&cache).map_err(|error| io_error(&cache, error))?;
        let mut prefix = stem.to_os_string();
        prefix.push(".");
        for entry in entries.flatten() {
            let name = entry.file_name();
            let named_so = name
                .as_encoded_bytes()
                .starts_with(prefix.as_encoded_bytes())
                && name.as_encoded_bytes().ends_with(b".pyc");
            if named_so && entry.file_type().is_ok_and(|kind| kind.is_file()) {
                fs::remove_file(entry.path()).map_err(|error| io_error(&entry.path(), error))?;
            }
        }
        // A folder that still holds something stays.
        let _ = fs::remove_dir(&cache);
        Ok(())
    }

    /// [`Env::write`] and [`Env::write_over`]: `read` is `None` when the
    /// caller did not read the file, and what it read otherwise.
    fn put(
        &self,
        path: &Path,
        read: Option<Option<&[u8]>>,
        bytes: &[u8],
    ) -> Result<bool, AdapterError> {
        let failed = |source: io::Error| io_error(path, source);
        let target = real_file(path).map_err(failed)?;
        let metadata = match fs::metadata(&target) {
            Ok(metadata) if metadata.is_dir() => {
                return Err(failed(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "it is a folder",
                )));
            }
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(failed(error)),
        };
        let recorded = self.record.touched(path)?;
        match metadata {
            Some(metadata) => self.put_over(path, &target, &metadata, recorded, read, bytes),
            None => self.put_new(path, &target, recorded, read, bytes),
        }
    }

    /// [`Env::put`] for a file that is there.
    fn put_over(
        &self,
        path: &Path,
        target: &Path,
        metadata: &fs::Metadata,
        recorded: Option<Touched>,
        read: Option<Option<&[u8]>>,
        bytes: &[u8],
    ) -> Result<bool, AdapterError> {
        let failed = |source: io::Error| io_error(path, source);
        let temporary =
            Temporary::write(target, bytes, Some(metadata.permissions())).map_err(failed)?;
        self.paused(path);
        // The file as it is at this moment: what the backup has to hold, and
        // what the caller must have read.
        let current = match fs::read(target) {
            Ok(current) => current,
            Err(error) if error.kind() == io::ErrorKind::NotFound && read.is_some() => {
                return Ok(false);
            }
            Err(error) => return Err(failed(error)),
        };
        if let Some(read) = read
            && read != Some(current.as_slice())
        {
            return Ok(false);
        }
        // The backup, and then the record, before the file is changed: what
        // is changed is then always known.
        let mut backed_up = None;
        if recorded.is_none() {
            backed_up = self.back_up(path, &current, metadata)?;
            if let Err(error) = self.record.touch(path, &Touched::default()) {
                if let Some(backup) = &backed_up {
                    let _ = fs::remove_file(backup);
                }
                return Err(error.into());
            }
        }
        if let Err(error) = temporary.put_in_place() {
            // The rename may have been done, and what failed came after it.
            if !fs::read(target).is_ok_and(|now| now == bytes) {
                let _ = self.record.restore_file(path, recorded.as_ref());
                if let Some(backup) = &backed_up {
                    let _ = fs::remove_file(backup);
                }
            }
            return Err(failed(error));
        }
        Ok(true)
    }

    /// [`Env::put`] for a file that is not there: it is created, with the
    /// folders that are missing above it.
    fn put_new(
        &self,
        path: &Path,
        target: &Path,
        recorded: Option<Touched>,
        read: Option<Option<&[u8]>>,
        bytes: &[u8],
    ) -> Result<bool, AdapterError> {
        let failed = |source: io::Error| io_error(path, source);
        if matches!(read, Some(Some(_))) {
            // The caller read a file, and it is gone.
            return Ok(false);
        }
        // The record first: that `init` creates the file, and the folders
        // it makes for it.
        let missing = missing_folders(target);
        let mut touched = recorded.clone().unwrap_or_default();
        touched.created = true;
        for folder in &missing {
            let folder = folder.to_string_lossy().into_owned();
            if !touched.folders.contains(&folder) {
                touched.folders.push(folder);
            }
        }
        self.record.touch(path, &touched)?;
        let take_back = |error: AdapterError| {
            // Nothing was created, so the record and the folders are made
            // what they were. What went wrong is what is reported.
            let _ = self.record.restore_file(path, recorded.as_ref());
            remove_empty(&missing);
            error
        };
        if let Some(folder) = target.parent() {
            fs::create_dir_all(folder).map_err(|error| take_back(failed(error)))?;
        }
        let temporary =
            Temporary::write(target, bytes, None).map_err(|error| take_back(failed(error)))?;
        self.paused(path);
        if read.is_some() && fs::symlink_metadata(target).is_ok() {
            // The caller saw no file, and now one is there.
            drop(temporary);
            let _ = self.record.restore_file(path, recorded.as_ref());
            return Ok(false);
        }
        if let Err(error) = temporary.put_in_place() {
            if fs::read(target).is_ok_and(|now| now == bytes) {
                return Err(failed(error));
            }
            return Err(take_back(failed(error)));
        }
        Ok(true)
    }

    /// Copies a file to its backup, unless a backup is there already: it is
    /// never replaced. `current` is what the file holds, and the backup
    /// gets the file's mode. Answers the backup when this call wrote it.
    ///
    /// Something under the backup's name that is not a file is an error.
    fn back_up(
        &self,
        path: &Path,
        current: &[u8],
        metadata: &fs::Metadata,
    ) -> Result<Option<PathBuf>, AdapterError> {
        let backup = backup_of(path);
        let failed = |source: io::Error| io_error(&backup, source);
        match fs::symlink_metadata(&backup) {
            Ok(found) if found.is_file() => return Ok(None),
            Ok(_) => return Err(failed(not_a_file())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(error)),
        }
        let temporary =
            Temporary::write(&backup, current, Some(metadata.permissions())).map_err(failed)?;
        match temporary.put_where_nothing_is() {
            Ok(()) => Ok(Some(backup)),
            // Another backup took the name in this moment. It stays.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(failed(error)),
        }
    }

    /// Has the test's pause happen, when there is one.
    fn paused(&self, path: &Path) {
        if let Some(pause) = &self.pause {
            pause(path);
        }
    }
}

/// The backup of a file: beside it, named as the file with
/// [`BACKUP_SUFFIX`] added.
pub fn backup_of(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(OsStr::to_os_string)
        .unwrap_or_default();
    name.push(BACKUP_SUFFIX);
    path.with_file_name(name)
}

/// The error for a backup's name that something other than a file has.
fn not_a_file() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "something that is not a file has the name of the backup",
    )
}

fn io_error(path: &Path, source: io::Error) -> AdapterError {
    AdapterError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// The file that holds the content of `path`: the file a symbolic link
/// names, and `path` itself otherwise.
fn real_file(path: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => fs::canonicalize(path),
        _ => Ok(path.to_path_buf()),
    }
}

/// The folders above `file` that are not there, the outermost first.
fn missing_folders(file: &Path) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = file
        .ancestors()
        .skip(1)
        .take_while(|folder| !folder.as_os_str().is_empty() && !folder.exists())
        .map(Path::to_path_buf)
        .collect();
    missing.reverse();
    missing
}

/// Deletes each of these folders that is empty, the last first, and stops
/// at the first that is not: it holds something that is not `init`'s.
fn remove_empty<P: AsRef<Path>>(folders: &[P]) {
    for folder in folders.iter().rev() {
        match fs::remove_dir(folder.as_ref()) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => break,
        }
    }
}

/// The folder a file is in.
fn folder_of(file: &Path) -> &Path {
    match file.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    }
}

/// New content for a file, written and flushed beside it, and not yet in
/// its place. Dropping it removes the temporary file.
struct Temporary {
    /// The temporary file. `None` once it has its name.
    file: Option<PathBuf>,
    /// The name the content is to get.
    target: PathBuf,
}

impl Temporary {
    /// Writes `bytes` to a temporary file in the folder of `target`. The
    /// file has these permissions, or mode 0600 when none are given.
    fn write(
        target: &Path,
        bytes: &[u8],
        permissions: Option<fs::Permissions>,
    ) -> io::Result<Self> {
        let random: [u8; 16] = sodium::random_array();
        let file = folder_of(target).join(format!("{TEMPORARY_PREFIX}{}", hex_encode(&random)));
        let temporary = Self {
            file: Some(file.clone()),
            target: target.to_path_buf(),
        };
        // When this fails, dropping `temporary` removes what was written.
        write_new(&file, bytes, permissions)?;
        Ok(temporary)
    }

    /// Renames the temporary file over the target, so that a reader sees
    /// the old file or the new one, and flushes the folder.
    fn put_in_place(mut self) -> io::Result<()> {
        if let Some(file) = &self.file {
            fs::rename(file, &self.target)?;
            self.file = None;
        }
        sync_folder(folder_of(&self.target))
    }

    /// Gives the temporary file the target's name only when nothing has
    /// that name: the error is of kind [`io::ErrorKind::AlreadyExists`]
    /// otherwise, and what is there stays. A hard link is the one way the
    /// standard library has to do that with a finished file
    /// ([`crate::paths::write_private_new`]).
    fn put_where_nothing_is(self) -> io::Result<()> {
        if let Some(file) = &self.file {
            fs::hard_link(file, &self.target)?;
        }
        // Dropping `self` removes the temporary name.
        let folder = folder_of(&self.target).to_path_buf();
        drop(self);
        sync_folder(&folder)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = fs::remove_file(file);
        }
    }
}

/// Writes a file that must not exist yet, flushes it to disk and gives it
/// its permissions.
fn write_new(path: &Path, bytes: &[u8], permissions: Option<fs::Permissions>) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
    }
    file.sync_all()
}

/// Flushes a folder to disk, so that a file just renamed into it is still
/// there after a power cut.
#[cfg(unix)]
fn sync_folder(folder: &Path) -> io::Result<()> {
    fs::File::open(folder)?.sync_all()
}

/// The standard library cannot flush a folder on Windows.
#[cfg(not(unix))]
fn sync_folder(_folder: &Path) -> io::Result<()> {
    Ok(())
}

/// An [`Env`] for the tests of this crate: a temporary folder as the home
/// directory, no variables and no commands.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Commands of which there are none.
    pub(crate) struct NoCommands;

    impl Commands for NoCommands {
        fn find(&self, _name: &str) -> Option<PathBuf> {
            None
        }

        fn run(&self, _name: &str, _args: &[String]) -> io::Result<Output> {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }

    /// An `Env` whose home directory is `<dir>/user` and whose record is in
    /// the handoff folder `<dir>/handoff`. Neither folder is created.
    pub(crate) fn env_in(dir: &Path) -> Env {
        Env::new(
            dir.join("user"),
            Record::at(dir.join("handoff").join("state").join("adapters.json")),
            Box::new(|_: &str| None),
            Box::new(NoCommands),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::testing::env_in;
    use super::*;
    use crate::paths::testing::names_in;

    /// Section 10, Notices, item 8: what Python made of a plugin's source
    /// goes with it, and nothing else does.
    #[test]
    fn the_cache_python_made_of_a_file_goes_and_nothing_else_does() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let plugin = dir.path().join("user/.hermes/plugins/handoff");
        let cache = plugin.join("__pycache__");
        fs::create_dir_all(&cache).unwrap();
        let source = plugin.join("__init__.py");
        fs::write(&source, b"# the plugin\n").unwrap();
        for name in ["__init__.cpython-311.pyc", "__init__.cpython-313.opt-1.pyc"] {
            fs::write(cache.join(name), b"bytecode").unwrap();
        }
        env.remove_python_cache(&source).unwrap();
        assert!(!cache.exists(), "the cache and its folder are gone");
        assert!(source.is_file(), "the source is not touched");

        // What is not the cache of that file stays, and so does the folder
        // that holds it.
        fs::create_dir_all(&cache).unwrap();
        for name in [
            "__init__.cpython-311.pyc",
            "other.cpython-311.pyc",
            "__init__.py",
            "__init__x.pyc",
        ] {
            fs::write(cache.join(name), b"x").unwrap();
        }
        fs::create_dir(cache.join("__init__.folder.pyc")).unwrap();
        env.remove_python_cache(&source).unwrap();
        assert_eq!(
            names_in(&cache),
            [
                "__init__.folder.pyc",
                "__init__.py",
                "__init__x.pyc",
                "other.cpython-311.pyc"
            ]
        );

        // No cache at all is nothing to do.
        let elsewhere = dir.path().join("user/nothing/__init__.py");
        env.remove_python_cache(&elsewhere).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_cache_folder_that_is_a_link_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let plugin = dir.path().join("user/plugin");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&plugin).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("__init__.cpython-311.pyc"), b"kept").unwrap();
        std::os::unix::fs::symlink(&outside, plugin.join("__pycache__")).unwrap();
        env.remove_python_cache(&plugin.join("__init__.py"))
            .unwrap();
        assert_eq!(
            fs::read(outside.join("__init__.cpython-311.pyc")).unwrap(),
            b"kept"
        );
        assert!(plugin.join("__pycache__").is_symlink());
    }

    #[test]
    fn a_file_that_is_not_there_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        assert_eq!(env.read(&dir.path().join("user/mcp.json")).unwrap(), None);
        assert!(!env.is_file(&dir.path().join("user/mcp.json")));
        assert!(!env.is_dir(&dir.path().join("user")));
    }

    #[test]
    fn a_new_file_is_written_with_its_folders_and_without_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();
        let file = env.home().join(".tool").join("config").join("mcp.json");
        assert!(!env.created(&file).unwrap());
        env.write(&file, b"{}\n").unwrap();
        assert_eq!(env.read(&file).unwrap().unwrap(), b"{}\n");
        assert!(env.is_file(&file));
        assert!(env.is_dir(file.parent().unwrap()));
        assert_eq!(names_in(file.parent().unwrap()), ["mcp.json"]);

        // The record says that `init` created the file, and which folders
        // it made for it, the outermost first.
        assert!(env.created(&file).unwrap());
        let folder = |path: &Path| path.to_string_lossy().into_owned();
        assert_eq!(
            env.record().touched(&file).unwrap(),
            Some(Touched {
                created: true,
                folders: vec![
                    folder(&env.home().join(".tool")),
                    folder(&env.home().join(".tool").join("config")),
                ],
            })
        );

        // A file `init` created is not backed up when `init` changes it
        // again: there was nothing before `init`.
        env.write(&file, b"{\"more\": 1}\n").unwrap();
        assert_eq!(names_in(file.parent().unwrap()), ["mcp.json"]);
        assert!(env.created(&file).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_new_file_is_closed_to_other_users_and_an_old_one_keeps_its_mode_as_does_its_backup() {
        use crate::paths::testing::{mode_of, set_mode};
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let created = env.home().join("new.json");
        env.write(&created, b"one").unwrap();
        assert_eq!(mode_of(&created), 0o600);

        for mode in [0o644, 0o640, 0o400] {
            // A file of the person's own, with the mode they gave it. A file
            // its owner made read-only is replaced all the same.
            let file = env.home().join(format!("mcp-{mode:o}.json"));
            fs::write(&file, "before").unwrap();
            set_mode(&file, mode);
            // A new `Env` each time, as a new run of `init` is.
            let env = env_in(dir.path());
            env.write(&file, format!("mode {mode:o}").as_bytes())
                .unwrap();
            assert_eq!(mode_of(&file), mode, "{mode:o}");
            assert_eq!(mode_of(&backup_of(&file)), mode, "the backup, {mode:o}");
            assert_eq!(fs::read_to_string(backup_of(&file)).unwrap(), "before");
            assert_eq!(fs::read_to_string(&file).unwrap(), format!("mode {mode:o}"));
        }
    }

    /// Section 9: the backup "is written before `init` first changes the
    /// file and is never replaced, so it holds what the file was before
    /// `init` touched it".
    #[test]
    fn the_backup_is_written_before_the_first_change_and_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let file = env.home().join("settings.json");
        fs::create_dir_all(env.home()).unwrap();
        fs::write(&file, "original").unwrap();
        let backup = backup_of(&file);
        assert_eq!(backup, env.home().join("settings.json.handoff-backup"));

        env.write(&file, b"first change").unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "original");
        env.write(&file, b"second change").unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), "original");
        assert_eq!(fs::read_to_string(&file).unwrap(), "second change");
        assert_eq!(
            names_in(env.home()),
            ["settings.json", "settings.json.handoff-backup"],
            "no temporary file is left"
        );

        // A later run of `init` is another `Env`. It knows what the record
        // and the files say, and the backup stays what it was.
        let later = env_in(dir.path());
        later.write(&file, b"third change").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "third change");
        assert_eq!(
            fs::read_to_string(&backup).unwrap(),
            "original",
            "the backup holds the file as it was before `init` first changed it"
        );
    }

    /// Section 9: "a file that did not exist does not exist", and so has no
    /// backup, in the run that created it and in every later one.
    #[test]
    fn a_file_that_did_not_exist_has_no_backup_in_a_later_run_either() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let file = env.home().join(".tool").join("mcp.json");
        env.write(&file, b"{}\n").unwrap();
        let later = env_in(dir.path());
        later.write(&file, b"{\"more\": 1}\n").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"more\": 1}\n");
        assert_eq!(
            names_in(file.parent().unwrap()),
            ["mcp.json"],
            "what `init` wrote itself is not what the file was before `init`"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_replaced_by_a_rename_and_never_written_in_place() {
        use crate::paths::testing::inode_of;
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let file = env.home().join("mcp.json");
        env.write(&file, b"old").unwrap();
        let before = inode_of(&file);
        env.write(&file, b"new").unwrap();
        assert_ne!(inode_of(&file), before, "another file took the name");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_stays_a_link_and_the_file_it_names_is_changed() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let dotfiles = dir.path().join("dotfiles");
        fs::create_dir_all(&dotfiles).unwrap();
        fs::create_dir_all(env.home()).unwrap();
        let real = dotfiles.join("cursor-mcp.json");
        fs::write(&real, "kept elsewhere").unwrap();
        let link = env.home().join("mcp.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        env.write(&link, b"changed").unwrap();
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&real).unwrap(), "changed");
        assert_eq!(fs::read_to_string(&link).unwrap(), "changed");
        // The backup lies beside the name the tool reads.
        assert_eq!(
            fs::read_to_string(backup_of(&link)).unwrap(),
            "kept elsewhere"
        );
        assert_eq!(names_in(&dotfiles), ["cursor-mcp.json"]);
    }

    #[test]
    fn a_folder_where_the_file_should_be_is_an_error_and_nothing_changes() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let file = env.home().join("mcp.json");
        fs::create_dir_all(&file).unwrap();
        let error = env.write(&file, b"{}").unwrap_err();
        assert!(matches!(error, AdapterError::Io { .. }), "{error:?}");
        assert!(file.is_dir());
        assert_eq!(names_in(env.home()), ["mcp.json"]);
    }

    /// Section 9: "A file or a container that `init` created and that holds
    /// nothing else afterwards goes with them."
    #[test]
    fn a_file_init_created_goes_with_the_folders_init_made_for_it_and_no_others() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        // The folder `.tool` is the person's, also when it is empty.
        let tool = env.home().join(".tool");
        fs::create_dir_all(&tool).unwrap();
        let file = tool.join("config").join("deep").join("mcp.json");
        env.write(&file, b"{}\n").unwrap();

        // A later run, as `init --remove` is.
        let later = env_in(dir.path());
        assert!(later.created(&file).unwrap());
        assert!(
            !later.remove_over(&file, b"something else").unwrap(),
            "the file is not what was read"
        );
        assert!(file.is_file());
        assert!(later.remove_over(&file, b"{}\n").unwrap());
        assert!(!file.exists());
        assert!(!tool.join("config").exists(), "the folders `init` made");
        assert!(tool.is_dir(), "a folder that was there stays");
        assert_eq!(names_in(&tool), Vec::<String>::new());
        assert_eq!(later.record().touched(&file).unwrap(), None);
        assert!(!later.record().file().exists(), "no record is left");
        assert!(
            !later.remove_over(&file, b"{}\n").unwrap(),
            "it is gone already"
        );
    }

    #[test]
    fn a_folder_init_made_stays_while_something_else_is_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();
        let tool = env.home().join(".tool");
        let file = tool.join("config").join("mcp.json");
        env.write(&file, b"{}\n").unwrap();
        // The tool starts and keeps a file of its own beside the folder.
        fs::write(tool.join("state.json"), "the tool's").unwrap();

        assert!(env_in(dir.path()).remove_over(&file, b"{}\n").unwrap());
        assert!(!tool.join("config").exists());
        assert_eq!(names_in(&tool), ["state.json"]);
    }

    /// Section 9: the backup "is never replaced", also not when the file
    /// that took the place of the person's is deleted again.
    #[test]
    fn a_file_that_was_there_is_deleted_and_its_backup_still_holds_what_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let folder = env.home().join("skills").join("handoff");
        let file = folder.join("SKILL.md");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&file, "the person's own").unwrap();
        env.write(&file, b"init's").unwrap();
        assert!(!env.created(&file).unwrap());

        let later = env_in(dir.path());
        assert!(later.remove_over(&file, b"init's").unwrap());
        assert!(!file.exists());
        assert_eq!(
            fs::read_to_string(backup_of(&file)).unwrap(),
            "the person's own"
        );
        // The file is not what the backup holds, so the backup stays, and
        // so does the folder it is in.
        later.done_with(&file).unwrap();
        assert_eq!(names_in(&folder), ["SKILL.md.handoff-backup"]);
        assert!(!later.record().file().exists(), "no record is left");
    }

    #[test]
    fn a_file_init_is_not_known_to_have_changed_is_backed_up_before_it_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let folder = env.home().join("skills").join("handoff");
        let file = folder.join("SKILL.md");
        fs::create_dir_all(&folder).unwrap();
        fs::write(&file, "skill").unwrap();
        assert!(env.remove_over(&file, b"skill").unwrap());
        assert!(!file.exists());
        assert_eq!(fs::read_to_string(backup_of(&file)).unwrap(), "skill");
        assert!(folder.is_dir(), "the folder was there before");
    }

    /// Section 9: "`init --remove` deletes the backup when the file is again
    /// what the backup holds, and leaves it otherwise."
    #[test]
    fn the_backup_goes_when_the_file_is_again_what_it_holds_and_stays_otherwise() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();

        let restored = env.home().join("restored.json");
        fs::write(&restored, "original").unwrap();
        env.write(&restored, b"with the entry").unwrap();
        let later = env_in(dir.path());
        later.write(&restored, b"original").unwrap();
        assert!(backup_of(&restored).is_file());
        later.done_with(&restored).unwrap();
        assert!(!backup_of(&restored).exists());
        assert_eq!(fs::read_to_string(&restored).unwrap(), "original");
        assert!(!later.record().file().exists(), "no record is left");

        let changed = env.home().join("changed.json");
        fs::write(&changed, "original").unwrap();
        env.write(&changed, b"with the entry").unwrap();
        let later = env_in(dir.path());
        later
            .write(&changed, b"original, and what the person added")
            .unwrap();
        later.done_with(&changed).unwrap();
        assert_eq!(fs::read_to_string(backup_of(&changed)).unwrap(), "original");
        assert_eq!(later.record().touched(&changed).unwrap(), None);

        // The backup that was left is not replaced by the next `init`
        // either.
        let again = env_in(dir.path());
        again.write(&changed, b"with the entry again").unwrap();
        assert_eq!(fs::read_to_string(backup_of(&changed)).unwrap(), "original");

        // Without a backup, and without a file, there is nothing to do.
        again.done_with(&env.home().join("never.json")).unwrap();
        fs::remove_file(&changed).unwrap();
        again.done_with(&changed).unwrap();
        assert!(backup_of(&changed).is_file(), "the file is gone: it stays");
    }

    #[test]
    fn a_backup_that_is_there_is_kept_also_when_the_record_knows_nothing_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();
        let file = env.home().join("mcp.json");
        fs::write(&file, "as it is now").unwrap();
        fs::write(backup_of(&file), "from an earlier init").unwrap();
        env.write(&file, b"changed").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "changed");
        assert_eq!(
            fs::read_to_string(backup_of(&file)).unwrap(),
            "from an earlier init"
        );
        // Deleting is a change like any other.
        let other = env.home().join("SKILL.md");
        fs::write(&other, "skill").unwrap();
        fs::write(backup_of(&other), "from an earlier init").unwrap();
        assert!(env.remove_over(&other, b"skill").unwrap());
        assert_eq!(
            fs::read_to_string(backup_of(&other)).unwrap(),
            "from an earlier init"
        );
    }

    #[test]
    fn something_that_is_not_a_file_under_the_backups_name_is_an_error_and_nothing_changes() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();
        let mut taken = vec!["a folder"];
        if cfg!(unix) {
            taken.push("a link to a file");
            taken.push("a link to nothing");
        }
        for (number, what) in taken.into_iter().enumerate() {
            let file = env.home().join(format!("mcp-{number}.json"));
            fs::write(&file, "original").unwrap();
            let backup = backup_of(&file);
            match what {
                "a folder" => fs::create_dir(&backup).unwrap(),
                #[cfg(unix)]
                "a link to a file" => {
                    let elsewhere = dir.path().join(format!("elsewhere-{number}"));
                    fs::write(&elsewhere, "someone's file").unwrap();
                    std::os::unix::fs::symlink(&elsewhere, &backup).unwrap();
                }
                #[cfg(unix)]
                _ => std::os::unix::fs::symlink(dir.path().join("nothing"), &backup).unwrap(),
                #[cfg(not(unix))]
                _ => unreachable!(),
            }
            let names = names_in(env.home());

            let error = env.write(&file, b"changed").unwrap_err();
            assert!(
                matches!(&error, AdapterError::Io { path, .. } if *path == backup),
                "{what}: {error:?}"
            );
            let error = env.remove_over(&file, b"original").unwrap_err();
            assert!(
                matches!(&error, AdapterError::Io { path, .. } if *path == backup),
                "{what}: {error:?}"
            );
            assert_eq!(fs::read_to_string(&file).unwrap(), "original", "{what}");
            assert_eq!(names_in(env.home()), names, "{what}: no temporary file");
            assert_eq!(env.record().touched(&file).unwrap(), None, "{what}");
            assert!(!dir.path().join("nothing").exists());
            let error = env.keeps(&file, b"original").unwrap_err();
            assert!(
                matches!(&error, AdapterError::Io { path, .. } if *path == backup),
                "{what}: {error:?}"
            );
            let error = env.keep(&file).unwrap_err();
            assert!(
                matches!(&error, AdapterError::Io { path, .. } if *path == backup),
                "{what}: {error:?}"
            );
        }
        assert!(!env.record().file().exists(), "nothing was recorded");
    }

    /// Before the file is replaced it is read again. A tool that saved its
    /// settings since the file was read keeps what it saved.
    #[test]
    fn a_file_that_is_no_longer_what_was_read_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();
        let file = env.home().join("settings.json");
        fs::write(&file, "what the tool saved since").unwrap();

        assert!(
            !env.write_over(&file, Some(b"what was read"), b"new")
                .unwrap()
        );
        assert!(
            !env.write_over(&file, None, b"new").unwrap(),
            "no file was read, and one is there"
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "what the tool saved since"
        );
        let missing = env.home().join(".tool").join("mcp.json");
        assert!(
            !env.write_over(&missing, Some(b"what was read"), b"new")
                .unwrap(),
            "a file was read, and it is gone"
        );
        assert_eq!(
            names_in(env.home()),
            ["settings.json"],
            "no backup, no temporary file and no folder"
        );
        assert!(!env.record().file().exists(), "nothing was recorded");

        // The file as it was read is replaced, and one that was read as
        // missing is created.
        assert!(
            env.write_over(&file, Some(b"what the tool saved since"), b"new")
                .unwrap()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(backup_of(&file)).unwrap(),
            "what the tool saved since"
        );
        assert!(env.write_over(&missing, None, b"created").unwrap());
        assert_eq!(fs::read_to_string(&missing).unwrap(), "created");
    }

    #[test]
    fn a_file_that_changes_at_the_last_moment_is_not_replaced_or_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let home = env_in(dir.path()).home().to_path_buf();
        fs::create_dir_all(&home).unwrap();
        // The tool saves its settings at the moment the file is about to
        // be put in place.
        let saving =
            || env_in(dir.path()).pausing(|path| fs::write(path, "saved just now").unwrap());

        let file = home.join("settings.json");
        fs::write(&file, "original").unwrap();
        assert!(
            !saving()
                .write_over(&file, Some(b"original"), b"new")
                .unwrap()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "saved just now");

        fs::write(&file, "original").unwrap();
        assert!(!saving().remove_over(&file, b"original").unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "saved just now");

        // A file that was not there, and is created in that moment.
        let appearing = home.join("mcp.json");
        assert!(!saving().write_over(&appearing, None, b"new").unwrap());
        assert_eq!(fs::read_to_string(&appearing).unwrap(), "saved just now");

        assert_eq!(
            names_in(&home),
            ["mcp.json", "settings.json"],
            "no backup and no temporary file"
        );
        assert!(
            !env_in(dir.path()).record().file().exists(),
            "nothing was recorded"
        );

        // A write that does not ask what the file held replaces it.
        fs::write(&file, "original").unwrap();
        saving().write(&file, b"new").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(backup_of(&file)).unwrap(),
            "saved just now",
            "the backup holds the file as it was when it was replaced"
        );
    }

    /// Section 9: "An entry or a skill named `handoff` that `init` did not
    /// write is replaced. `init` says so and names the backup that holds
    /// it." This is how an adapter knows that a backup will hold it.
    #[test]
    fn keeps_says_whether_the_backup_holds_or_will_hold_what_the_file_holds_now() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();
        let file = env.home().join("mcp.json");
        fs::write(&file, "the person's own").unwrap();
        let backup = backup_of(&file);

        // No backup yet, and `init` has not changed the file: the next
        // change writes one.
        assert_eq!(
            env.keeps(&file, b"the person's own").unwrap(),
            Some(backup.clone())
        );
        assert!(!backup.exists(), "asking writes nothing");
        env.write(&file, b"init's").unwrap();

        // The backup that is there holds this, and not that.
        let later = env_in(dir.path());
        assert_eq!(
            later.keeps(&file, b"the person's own").unwrap(),
            Some(backup.clone())
        );
        assert_eq!(later.keeps(&file, b"init's").unwrap(), None);

        // The backup was deleted by the person, and the record says that
        // `init` changed the file: none is written again.
        fs::remove_file(&backup).unwrap();
        assert_eq!(later.keeps(&file, b"init's").unwrap(), None);

        // A file `init` created has no backup.
        let created = env.home().join("created.json");
        env.write(&created, b"init's").unwrap();
        assert_eq!(later.keeps(&created, b"init's").unwrap(), None);
    }

    #[test]
    fn keep_has_the_backup_hold_a_file_before_a_tools_own_command_changes_it() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(env.home()).unwrap();
        let file = env.home().join(".claude.json");
        assert_eq!(env.keep(&file).unwrap(), None, "there is no file");
        fs::write(&file, "with the person's own server").unwrap();
        #[cfg(unix)]
        crate::paths::testing::set_mode(&file, 0o640);

        let backup = backup_of(&file);
        assert_eq!(env.keep(&file).unwrap(), Some(backup.clone()));
        assert_eq!(
            fs::read_to_string(&backup).unwrap(),
            "with the person's own server"
        );
        #[cfg(unix)]
        assert_eq!(crate::paths::testing::mode_of(&backup), 0o640);
        assert_eq!(
            env.record().touched(&file).unwrap(),
            Some(Touched::default())
        );
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "with the person's own server",
            "the file itself is the tool's to change"
        );
        // Asked again while the file is the same, it is the same backup.
        assert_eq!(env.keep(&file).unwrap(), Some(backup.clone()));

        // The tool's command changed the file. Nothing can hold what it is
        // now: the backup is never replaced.
        fs::write(&file, "with init's server").unwrap();
        let later = env_in(dir.path());
        assert_eq!(later.keep(&file).unwrap(), None);
        assert_eq!(
            fs::read_to_string(&backup).unwrap(),
            "with the person's own server"
        );
        later.done_with(&file).unwrap();
        assert!(backup.is_file(), "the file is not what the backup holds");
        assert!(!later.record().file().exists());
    }

    /// The real `Env` is only looked at here: nothing is read from the
    /// person's home, and nothing is run.
    #[test]
    fn the_real_env_is_the_persons_home_and_path_and_the_record_of_the_handoff_folder() {
        let dir = tempfile::tempdir().unwrap();
        let handoff = crate::paths::testing::home_in(dir.path());
        let home = std::env::var_os(USER_HOME_VAR)
            .map(PathBuf::from)
            .filter(|home| home.is_absolute());
        let env = match (Env::real(&handoff), home) {
            (Ok(env), Some(home)) => {
                assert_eq!(env.home(), home);
                env
            }
            // A machine that runs the tests without a home directory.
            (Err(AdapterError::NoUserHome { variable }), None) => {
                assert_eq!(variable, USER_HOME_VAR);
                return;
            }
            (other, home) => panic!("{other:?} with the home directory {home:?}"),
        };
        assert_eq!(
            env.record().file(),
            handoff.state_dir().join("adapters.json")
        );
        assert_eq!(
            env.var("PATH"),
            std::env::var_os("PATH").filter(|path| !path.is_empty())
        );
        assert_eq!(env.var("HANDOFF_NO_SUCH_VARIABLE_OF_A_TEST"), None);
        assert_eq!(env.find_command("handoff-no-such-command-of-a-test"), None);
        assert!(!handoff.root().exists(), "making it creates nothing");
    }

    #[test]
    fn a_variable_that_is_empty_counts_as_not_set() {
        let dir = tempfile::tempdir().unwrap();
        let env = Env::new(
            dir.path().to_path_buf(),
            Record::at(dir.path().join("adapters.json")),
            Box::new(|name: &str| match name {
                "PI_CODING_AGENT_DIR" => Some(OsString::from("/elsewhere/pi")),
                "EMPTY" => Some(OsString::new()),
                _ => None,
            }),
            Box::new(testing::NoCommands),
        );
        assert_eq!(
            env.var("PI_CODING_AGENT_DIR"),
            Some(OsString::from("/elsewhere/pi"))
        );
        assert_eq!(env.var("EMPTY"), None);
        assert_eq!(env.var("OTHER"), None);
        assert_eq!(env.home(), dir.path());
        assert_eq!(env.record().file(), dir.path().join("adapters.json"));
    }

    #[test]
    fn a_command_that_is_not_there_is_not_found_and_cannot_be_run() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        assert_eq!(env.find_command("cursor"), None);
        let error = env.run("cursor", &["mcp", "list"]).unwrap_err();
        assert!(
            matches!(&error, AdapterError::NotRun { program, .. } if program == "cursor"),
            "{error:?}"
        );
    }

    /// Stand-in commands as files, for the tests of the real runner. They
    /// are shell scripts in a temporary folder: no real tool is ever run.
    #[cfg(unix)]
    mod system {
        use super::*;
        use crate::paths::testing::set_mode;

        /// A folder with one script in it for each `(name, body)`.
        fn scripts(dir: &Path, scripts: &[(&str, &str)]) -> PathBuf {
            let folder = dir.join("bin");
            fs::create_dir_all(&folder).unwrap();
            for (name, body) in scripts {
                let file = folder.join(name);
                fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
                set_mode(&file, 0o755);
            }
            folder
        }

        fn commands(folders: &[&Path], wait: Duration) -> SystemCommands {
            SystemCommands::new(Some(std::env::join_paths(folders).unwrap()), wait)
        }

        #[test]
        fn a_command_is_found_in_the_folders_of_the_path_in_their_order() {
            let dir = tempfile::tempdir().unwrap();
            let first = scripts(&dir.path().join("a"), &[("tool", "exit 0")]);
            let second = scripts(
                &dir.path().join("b"),
                &[("tool", "exit 0"), ("other", "exit 0")],
            );
            let found = commands(&[&first, &second], COMMAND_WAIT);
            assert_eq!(found.find("tool"), Some(first.join("tool")));
            assert_eq!(found.find("other"), Some(second.join("other")));
            assert_eq!(found.find("missing"), None);
            assert_eq!(found.find(""), None);
            // A path is not a command name.
            assert_eq!(found.find(first.join("tool").to_str().unwrap()), None);
            assert_eq!(found.find("../a/bin/tool"), None);
            // Without a PATH nothing is found.
            assert_eq!(SystemCommands::new(None, COMMAND_WAIT).find("tool"), None);
        }

        #[test]
        fn a_file_that_cannot_be_run_and_a_folder_are_not_commands() {
            let dir = tempfile::tempdir().unwrap();
            let folder = scripts(dir.path(), &[("tool", "exit 0")]);
            set_mode(&folder.join("tool"), 0o644);
            fs::create_dir(folder.join("folder")).unwrap();
            let found = commands(&[&folder], COMMAND_WAIT);
            assert_eq!(found.find("tool"), None);
            assert_eq!(found.find("folder"), None);
        }

        #[test]
        fn a_relative_folder_of_the_path_is_never_searched() {
            assert_eq!(
                searched(OsStr::new(".:/usr/bin:bin::../x:/opt/tools:")),
                [PathBuf::from("/usr/bin"), PathBuf::from("/opt/tools")]
            );
            assert_eq!(searched(OsStr::new("")), Vec::<PathBuf>::new());
            let found = SystemCommands::new(Some(OsString::from(".:bin:")), COMMAND_WAIT);
            assert_eq!(found.find("tool"), None);
            assert!(found.run("tool", &[]).is_err());
        }

        #[test]
        fn a_command_is_run_with_its_arguments_and_its_output_and_status_come_back() {
            let dir = tempfile::tempdir().unwrap();
            let folder = scripts(
                dir.path(),
                &[(
                    "tool",
                    "for arg in \"$@\"; do echo \"arg:$arg\"; done\necho problem >&2\nexit 3",
                )],
            );
            let output = commands(&[&folder], COMMAND_WAIT)
                .run(
                    "tool",
                    &[
                        "mcp".to_owned(),
                        "two words".to_owned(),
                        "--".to_owned(),
                        "$HOME".to_owned(),
                    ],
                )
                .unwrap();
            assert_eq!(output.status, Some(3));
            assert!(!output.succeeded());
            assert_eq!(
                output.stdout, "arg:mcp\narg:two words\narg:--\narg:$HOME\n",
                "no shell reads the arguments again"
            );
            assert_eq!(output.stderr, "problem\n");
        }

        #[test]
        fn a_command_gets_nothing_on_its_standard_input() {
            let dir = tempfile::tempdir().unwrap();
            // `cat` ends at once on an input that is closed.
            let folder = scripts(dir.path(), &[("tool", "cat\necho done")]);
            let output = commands(&[&folder], COMMAND_WAIT).run("tool", &[]).unwrap();
            assert!(output.succeeded());
            assert_eq!(output.stdout, "done\n");
        }

        #[test]
        fn a_command_that_does_not_end_is_ended_and_is_an_error() {
            let dir = tempfile::tempdir().unwrap();
            let folder = scripts(dir.path(), &[("tool", "exec sleep 600")]);
            let error = commands(&[&folder], Duration::from_millis(300))
                .run("tool", &[])
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        }

        #[test]
        fn a_command_that_prints_more_than_a_pipe_holds_still_ends() {
            let dir = tempfile::tempdir().unwrap();
            let folder = scripts(
                dir.path(),
                &[(
                    "tool",
                    "i=0\nwhile [ $i -lt 20000 ]; do echo \
                     0123456789012345678901234567890123456789012345678901234567890123456789; \
                     i=$((i+1)); done",
                )],
            );
            let output = commands(&[&folder], COMMAND_WAIT).run("tool", &[]).unwrap();
            assert!(output.succeeded());
            assert_eq!(output.stdout.len(), OUTPUT_LIMIT);
        }

        #[test]
        fn req_02_a_tool_is_never_started_with_the_account_key_in_its_environment() {
            let command = SystemCommands::command(Path::new("/bin/tool"), &["mcp".to_owned()]);
            let removed: Vec<_> = command
                .get_envs()
                .filter(|(_, value)| value.is_none())
                .map(|(name, _)| name.to_owned())
                .collect();
            assert_eq!(removed, [OsString::from("HANDOFF_ACCOUNT_KEY")]);
            // Nothing is added to what the tool inherits.
            assert_eq!(command.get_envs().count(), 1);
        }

        #[test]
        fn the_env_runs_what_the_commands_find() {
            let dir = tempfile::tempdir().unwrap();
            let folder = scripts(dir.path(), &[("tool", "echo \"$1 $2\"")]);
            let env = Env::new(
                dir.path().join("user"),
                Record::at(dir.path().join("adapters.json")),
                Box::new(|_: &str| None),
                Box::new(commands(&[&folder], COMMAND_WAIT)),
            );
            assert_eq!(env.find_command("tool"), Some(folder.join("tool")));
            let output = env.run("tool", &["mcp", "list"]).unwrap();
            assert_eq!(output.stdout, "mcp list\n");
        }
    }
}
