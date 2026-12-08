//! Running a command in a pseudo-terminal, for the tests of what a person
//! does at a terminal: approving a message, typing the account key and
//! answering the questions of `init` (sections 9 and 10).
//!
//! A test file includes this file by its path:
//!
//! ```ignore
//! #[path = "support/pty.rs"]
//! mod pty;
//! ```
//!
//! [`Terminal::run`] starts a program whose standard input, output and
//! error are a terminal the test holds the other end of. The test waits for
//! a prompt with [`Terminal::wait_for`], types with [`Terminal::type_line`],
//! and reads the exit status with [`Terminal::finish`].
//!
//! This is how a test approves a message through the binary, and how it runs
//! `handoff init`, which runs only in an interactive terminal (section 9).
//! There is no other way, and none may be added (section 11, requirements 2
//! and 5).
//!
//! A terminal shows what a program prints and what it complains about in one
//! stream. [`Terminal::run_with_stderr_apart`] keeps the program's standard
//! error out of the terminal, in a file, so that a test can still tell the
//! two apart. [`run_to_the_end`] runs a command that way with nobody typing,
//! and gives what a run on pipes would give.

#![allow(dead_code)]

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

/// How long a test waits for a prompt or for the end of a command. The
/// machine may be busy with other builds.
pub const WAIT: Duration = Duration::from_secs(60);

/// A program running in a pseudo-terminal.
pub struct Terminal {
    child: Box<dyn Child + Send + Sync>,
    /// The test's end of the terminal, kept open for as long as this lives.
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    /// Everything the program has written so far.
    shown: Arc<Mutex<Vec<u8>>>,
    /// The thread that reads what the program writes.
    reader: std::thread::JoinHandle<()>,
    /// Where the program's standard error goes when it is kept out of the
    /// terminal, in a folder that lives as long as this does.
    stderr_apart: Option<(tempfile::TempDir, PathBuf)>,
}

/// What a program left behind that ran to its end at a terminal, with its
/// standard error kept apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    /// The exit status. -1 when a signal ended the program.
    pub status: i32,
    /// Everything the terminal showed: what the program wrote to standard
    /// output, without the carriage returns a terminal adds to every line.
    pub shown: String,
    /// Everything the program wrote to standard error.
    pub stderr: String,
}

/// Runs `command` to its end in a pseudo-terminal that nobody types at, with
/// its standard error kept apart: what a run on pipes gives, for a program
/// that wants a terminal.
///
/// The program, its arguments and its working directory are those of
/// `command`. Its environment holds the variables that were set on `command`
/// and nothing else.
pub fn run_to_the_end(command: &std::process::Command) -> Ran {
    run_answering(command, &[])
}

/// [`run_to_the_end`] with a person at the terminal who answers what the
/// program asks: for each pair in turn, the person waits until the program
/// has shown the first text, and then types the second and presses Enter.
/// An answer of `None` ends the input instead, as Ctrl-D does.
pub fn run_answering(command: &std::process::Command, answers: &[(&str, Option<&str>)]) -> Ran {
    let program = command.get_program().to_string_lossy().into_owned();
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let env: Vec<(String, std::ffi::OsString)> = command
        .get_envs()
        .filter_map(|(name, value)| {
            value.map(|value| (name.to_string_lossy().into_owned(), value.to_owned()))
        })
        .collect();
    let env: Vec<(&str, &OsStr)> = env
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_os_str()))
        .collect();
    let cwd = command
        .get_current_dir()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap());
    let mut terminal = Terminal::run_with_stderr_apart(&program, &args, &env, &cwd);
    for (question, answer) in answers {
        terminal.wait_for(question);
        match answer {
            Some(answer) => terminal.type_line(answer),
            None => terminal.end_input(),
        }
    }
    let (status, shown) = terminal.finish();
    Ran {
        status,
        shown,
        stderr: terminal.stderr(),
    }
}

impl Terminal {
    /// [`Terminal::run`], but only the program's standard input and standard
    /// output are the terminal. Its standard error is written to a file,
    /// and [`Terminal::stderr`] returns what the file holds.
    ///
    /// A shell starts the program, with that one redirection, and is
    /// replaced by it: the arguments reach the program as they are given
    /// here, and the exit status is the program's. Every test file that
    /// uses this is for Unix only.
    pub fn run_with_stderr_apart(
        program: &str,
        args: &[&str],
        env: &[(&str, &OsStr)],
        cwd: &Path,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stderr");
        let file_text = file.to_str().expect("a temporary path is text").to_owned();
        let mut through_a_shell = vec![
            "-c",
            "err=$1; shift; exec \"$@\" 2>\"$err\"",
            "sh",
            file_text.as_str(),
            program,
        ];
        through_a_shell.extend_from_slice(args);
        let mut terminal = Self::run("/bin/sh", &through_a_shell, env, cwd);
        terminal.stderr_apart = Some((dir, file));
        terminal
    }

    /// What the program wrote to standard error so far, when it was started
    /// with [`Terminal::run_with_stderr_apart`]. Nothing otherwise: then its
    /// standard error is part of what the terminal shows.
    pub fn stderr(&self) -> String {
        self.stderr_apart
            .as_ref()
            .and_then(|(_, file)| std::fs::read(file).ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }

    /// Starts `program` with `args` in a new pseudo-terminal. Its
    /// environment holds `env` and nothing else, and it starts in `cwd`.
    pub fn run(program: &str, args: &[&str], env: &[(&str, &OsStr)], cwd: &Path) -> Self {
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 40,
                // Wide, so that the terminal wraps no line of a test.
                cols: 250,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new(program);
        command.args(args);
        command.env_clear();
        for (name, value) in env {
            command.env(name, value);
        }
        command.cwd(cwd);
        let child = pair.slave.spawn_command(command).unwrap();
        // Only the program holds the other end now: when it ends, reading
        // from this end does too.
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().unwrap();
        let writer = pair.master.take_writer().unwrap();
        let shown = Arc::new(Mutex::new(Vec::new()));
        let sink = shown.clone();
        let reader_thread = std::thread::spawn(move || {
            let mut buffer = [0u8; 4096];
            // Ends with an error or with nothing more to read, when the
            // program has gone or the terminal was closed.
            while let Ok(read) = reader.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                sink.lock().unwrap().extend_from_slice(&buffer[..read]);
            }
        });
        Self {
            child,
            master: pair.master,
            writer,
            shown,
            reader: reader_thread,
            stderr_apart: None,
        }
    }

    /// Everything the program has shown so far, as a terminal received it,
    /// without the carriage returns a terminal adds to every line.
    pub fn shown(&self) -> String {
        String::from_utf8_lossy(&self.shown.lock().unwrap()).replace('\r', "")
    }

    /// The bytes the program has shown so far, exactly as they arrived.
    pub fn shown_bytes(&self) -> Vec<u8> {
        self.shown.lock().unwrap().clone()
    }

    /// Waits until the program has shown `text`, and returns everything it
    /// has shown by then. Panics, with what was shown, when that does not
    /// happen in time.
    #[track_caller]
    pub fn wait_for(&self, text: &str) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let shown = self.shown();
            if shown.contains(text) {
                return shown;
            }
            assert!(
                Instant::now() < deadline,
                "the program never showed {text:?}. It showed: {shown:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Types `text` and presses Enter.
    pub fn type_line(&mut self, text: &str) {
        self.type_text(text);
        self.type_text("\n");
    }

    /// Types `text` as it is. `\x03` in it is Ctrl-C.
    pub fn type_text(&mut self, text: &str) {
        self.writer.write_all(text.as_bytes()).unwrap();
        self.writer.flush().unwrap();
    }

    /// True while the terminal shows what is typed, as every terminal does
    /// until a program silences it.
    pub fn shows_what_is_typed(&self) -> bool {
        let settings = self.master.get_termios().expect("the terminal is there");
        settings
            .local_flags
            .iter_names()
            .any(|(name, _)| name == "ECHO")
    }

    /// Ends the input, as Ctrl-D on an empty line does: the program reads
    /// the end of its standard input.
    pub fn end_input(&mut self) {
        self.writer.write_all(&[0x04]).unwrap();
        self.writer.flush().unwrap();
    }

    /// Hangs the terminal up, as closing its window does: the program is
    /// sent the hangup signal, and nothing else.
    pub fn hang_up(&mut self) {
        self.child.clone_killer().kill().unwrap();
    }

    /// Waits for the program to end and returns its exit status, with
    /// everything it showed. A program a signal ended has status -1.
    /// Panics, with what was shown, when it does not end in time.
    #[track_caller]
    pub fn finish(&mut self) -> (i32, String) {
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("the program did not end. It showed: {:?}", self.shown());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // What the program wrote last may still be on its way. The reading
        // thread ends when the terminal has nothing more to give.
        let settle = Instant::now() + Duration::from_secs(10);
        while !self.reader.is_finished() && Instant::now() < settle {
            std::thread::sleep(Duration::from_millis(10));
        }
        let shown = self.shown();
        let code = match status.signal() {
            Some(_) => -1,
            None => status.exit_code() as i32,
        };
        (code, shown)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // No program outlives its test.
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
