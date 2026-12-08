//! Talking to the person at the terminal (sections 4, 9 and 10).
//!
//! Two things happen only here: a person approves an incoming message, and a
//! person types the account key. Both need an interactive terminal, so an
//! agent whose shell tool has no terminal can do neither through it.
//!
//! For the approval, that guards against an overeager agent, not a hostile
//! one (section 10, Accept gate; section 11, "Not covered in v1"): an agent
//! tool that gives its shell a terminal is shown the question, and a
//! process of the same user can speak to the daemon.

use std::io::{self, BufRead, IsTerminal, Write};
#[cfg(unix)]
use std::{fs::File, io::Read, path::Path};

use handoff_core::keys::AccountKey;
#[cfg(unix)]
use rustix::termios::{
    LocalModes, OptionalActions, SpecialCodeIndex, Termios, tcgetattr, tcsetattr,
};
use zeroize::Zeroizing;

/// The environment variable the account key may come from (section 4).
pub const ACCOUNT_KEY_VARIABLE: &str = "HANDOFF_ACCOUNT_KEY";

/// True when both standard input and standard output are a terminal: a
/// person is there to read a question and answer it.
pub fn is_interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// Asks a yes-or-no question and reads one line. Only `y` or `yes`, in any
/// letter case, is yes. Anything else, and the end of input, is no, so an
/// approval can never happen by accident.
pub fn confirm(
    question: &str,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> io::Result<bool> {
    write!(output, "{question} [y/N] ")?;
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

/// Asks a question whose default answer is yes: an empty line is yes, and so
/// are `y` and `yes`. Used by `init`, never for approving a message.
///
/// Only an answer is a yes. When the input ends before a line was given, as
/// after Ctrl-D or when the terminal went away, nobody took the default,
/// and the answer is no (section 9, Rules: `init` registers "only after
/// asking").
pub fn confirm_default_yes(
    question: &str,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> io::Result<bool> {
    write!(output, "{question} [Y/n] ")?;
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    // A line that was given ends with a line feed. Without one, the input
    // ended: what was typed before that still counts, but nothing typed is
    // not an empty line.
    let given = line.ends_with('\n');
    let answer = line.trim().to_ascii_lowercase();
    Ok(match answer.as_str() {
        "y" | "yes" => true,
        "" => given,
        _ => false,
    })
}

/// Asks a question that only `n` or `no`, in any letter case, answers with
/// no. Every other answer is yes, and so is the end of input.
///
/// `devices revoke` asks it about the contacts a revoked device had added
/// (section 9): "With `n` or `no` they are removed ... and with any other
/// answer ... they are kept". So nothing is removed by an answer that was
/// not meant as one.
pub fn confirm_unless_no(
    question: &str,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> io::Result<bool> {
    write!(output, "{question} [Y/n] ")?;
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer != "n" && answer != "no")
}

/// Asks for a line of text. An empty answer gives the default, when there is one.
pub fn ask(
    question: &str,
    default: Option<&str>,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> io::Result<String> {
    match default {
        Some(default) => write!(output, "{question} [{default}]: ")?,
        None => write!(output, "{question}: ")?,
    }
    output.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    let answer = line.trim();
    Ok(match (answer.is_empty(), default) {
        (true, Some(default)) => default.to_owned(),
        _ => answer.to_owned(),
    })
}

/// Why the account key could not be read.
#[derive(Debug, thiserror::Error)]
pub enum AccountKeyError {
    /// There is no terminal to ask at and the variable is not set.
    #[error(
        "the account key is needed. Run this in a terminal, or set HANDOFF_ACCOUNT_KEY for this one command"
    )]
    NoTerminal,
    /// What was given is not an account key.
    #[error("that is not a valid account key (it starts with hkey_)")]
    Invalid,
    /// The prompt could not be shown or read.
    #[error("could not read from the terminal: {0}")]
    Io(#[from] io::Error),
}

/// Reads the account key from `HANDOFF_ACCOUNT_KEY`, or from a hidden prompt
/// when the variable is not set. It is never taken from a command-line
/// argument, never stored, and every copy made here is wiped (section 4;
/// section 11, requirement 2).
///
/// `variable` is the value of the environment variable, and `prompt` reads a
/// hidden line from the terminal, or is `None` when there is no terminal.
pub fn account_key_from(
    variable: Option<String>,
    prompt: Option<&mut dyn FnMut() -> io::Result<String>>,
) -> Result<AccountKey, AccountKeyError> {
    let typed = match (variable, prompt) {
        (Some(value), _) => Zeroizing::new(value),
        (None, Some(prompt)) => Zeroizing::new(prompt()?),
        (None, None) => return Err(AccountKeyError::NoTerminal),
    };
    AccountKey::parse(typed.trim()).map_err(|_| AccountKeyError::Invalid)
}

/// [`account_key_from`] with the real environment and the real terminal.
pub fn read_account_key() -> Result<AccountKey, AccountKeyError> {
    let variable = std::env::var(ACCOUNT_KEY_VARIABLE).ok();
    let mut hidden = || prompt_hidden("Account key (hkey_...): ");
    let prompt: Option<&mut dyn FnMut() -> io::Result<String>> = if io::stdin().is_terminal() {
        Some(&mut hidden)
    } else {
        None
    };
    account_key_from(variable, prompt)
}

/// Shows `prompt` at the terminal and reads the line that is typed there,
/// without showing it.
#[cfg(unix)]
fn prompt_hidden(prompt: &str) -> io::Result<String> {
    SilentTerminal::new(Path::new("/dev/tty"))?.ask(prompt)
}

/// [`prompt_hidden`] for a console that is not a Unix terminal.
#[cfg(not(unix))]
fn prompt_hidden(prompt: &str) -> io::Result<String> {
    rpassword::prompt_password(prompt)
}

/// A terminal that shows nothing of what is typed, until this is dropped.
///
/// `rpassword` shows its prompt first and silences the terminal after it.
/// What is typed in between, as when a key is pasted the moment the prompt
/// appears, is then shown. Here a prompt can be shown only by a terminal
/// that is silent already.
///
/// `rpassword` still reads the line, with its editing keys. It is given no
/// terminal to set up, so it puts none back either: that is done here.
#[cfg(unix)]
struct SilentTerminal {
    terminal: File,
    /// How the terminal was. `None` once it is put back.
    before: Option<Termios>,
}

#[cfg(unix)]
impl SilentTerminal {
    /// Silences the terminal at `path`. From here on, every key reaches the
    /// reader as it is pressed, and none does anything else, Ctrl-C included.
    fn new(path: &Path) -> io::Result<Self> {
        let terminal = File::options().read(true).write(true).open(path)?;
        let before = tcgetattr(&terminal)?;
        let mut silent = before.clone();
        silent.local_modes -=
            LocalModes::ECHO | LocalModes::ECHONL | LocalModes::ICANON | LocalModes::ISIG;
        silent.special_codes[SpecialCodeIndex::VMIN] = 1;
        silent.special_codes[SpecialCodeIndex::VTIME] = 0;
        tcsetattr(&terminal, OptionalActions::Now, &silent)?;
        Ok(Self {
            terminal,
            before: Some(before),
        })
    }

    /// Shows `prompt` and reads a line.
    fn ask(self, prompt: &str) -> io::Result<String> {
        let output = self.terminal.try_clone()?;
        let config = rpassword::ConfigBuilder::new()
            .input_reader(self)
            .output_writer(output)
            .build();
        rpassword::prompt_password_with_config(prompt, config)
    }

    /// Makes the terminal what it was before, on a new line: the Enter that
    /// ended the typing was not shown either.
    fn put_back(&mut self) {
        if let Some(before) = self.before.take() {
            let _ = tcsetattr(&self.terminal, OptionalActions::Now, &before);
            let _ = self.terminal.write_all(b"\n");
        }
    }
}

#[cfg(unix)]
impl Read for SilentTerminal {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        const CTRL_C: u8 = 0x03;
        let read = self.terminal.read(buffer)?;
        // At Ctrl-C `rpassword` ends the process with the signal, and
        // nothing is dropped. So the terminal is put back before it knows.
        if buffer[..read].contains(&CTRL_C) {
            self.put_back();
        }
        Ok(read)
    }
}

#[cfg(unix)]
impl Drop for SilentTerminal {
    fn drop(&mut self) {
        self.put_back();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(
        text: &str,
        question: fn(&str, &mut dyn BufRead, &mut dyn Write) -> io::Result<bool>,
    ) -> bool {
        let mut output = Vec::new();
        question("Accept?", &mut text.as_bytes(), &mut output).unwrap()
    }

    #[test]
    fn req_05_only_an_explicit_yes_approves() {
        for yes in ["y\n", "Y\n", "yes\n", "YES\n", "  yes  \n"] {
            assert!(answer(yes, confirm), "{yes:?}");
        }
        for no in [
            "", "\n", "n\n", "no\n", "yep\n", "ok\n", "accept\n", "1\n", "true\n", "y e s\n",
        ] {
            assert!(!answer(no, confirm), "{no:?}");
        }
    }

    #[test]
    fn confirm_shows_the_question_with_no_as_the_default() {
        let mut output = Vec::new();
        confirm("Accept?", &mut "n\n".as_bytes(), &mut output).unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "Accept? [y/N] ");
    }

    #[test]
    fn a_default_yes_question_takes_an_empty_line_as_yes() {
        assert!(answer("\n", confirm_default_yes));
        assert!(answer("y\n", confirm_default_yes));
        assert!(!answer("n\n", confirm_default_yes));
        assert!(!answer("whatever\n", confirm_default_yes));
    }

    /// Section 9, Rules: `init` registers with agent tools "only after
    /// asking". The end of input is no answer, so it is never a yes.
    #[test]
    fn a_default_yes_question_takes_the_end_of_input_as_no() {
        assert!(
            !answer("", confirm_default_yes),
            "nothing was typed: the input ended"
        );
        // Spaces and then the end of input are no empty line either.
        assert!(!answer("  ", confirm_default_yes));
        // A last line that was cut before its line feed is still what the
        // person typed.
        assert!(answer("y", confirm_default_yes));
        assert!(answer("YES", confirm_default_yes));
        assert!(!answer("n", confirm_default_yes));
        // The default is taken by a line, whatever ends it.
        assert!(answer("\r\n", confirm_default_yes));
        assert!(answer("  \n", confirm_default_yes));
    }

    /// Section 9, `devices revoke`: "With `n` or `no` they are removed ...
    /// and with any other answer ... they are kept."
    #[test]
    fn only_n_or_no_answers_a_keep_question_with_no() {
        for no in ["n\n", "N\n", "no\n", "NO\n", "  no  \n", "n", "no\r\n"] {
            assert!(!answer(no, confirm_unless_no), "{no:?}");
        }
        for yes in [
            "", "\n", "y\n", "yes\n", "Y\n", "nope\n", "nn\n", "n o\n", "0\n", "false\n",
            "remove\n", "  ",
        ] {
            assert!(answer(yes, confirm_unless_no), "{yes:?}");
        }
        let mut output = Vec::new();
        confirm_unless_no("Keep these contacts?", &mut "\n".as_bytes(), &mut output).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "Keep these contacts? [Y/n] "
        );
    }

    #[test]
    fn ask_returns_the_answer_or_the_default() {
        let mut output = Vec::new();
        let name = ask(
            "Device name",
            Some("macbook"),
            &mut "\n".as_bytes(),
            &mut output,
        )
        .unwrap();
        assert_eq!(name, "macbook");
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "Device name [macbook]: "
        );
        let mut output = Vec::new();
        let name = ask("Handle", None, &mut " finley \n".as_bytes(), &mut output).unwrap();
        assert_eq!(name, "finley");
        let name = ask("Handle", None, &mut "".as_bytes(), &mut Vec::new()).unwrap();
        assert_eq!(name, "");
    }

    fn key_text() -> String {
        AccountKey::from_seed([7u8; 32])
            .to_display_string()
            .to_string()
    }

    #[test]
    fn req_02_account_key_comes_from_the_variable_or_a_hidden_prompt() {
        let expected = AccountKey::from_seed([7u8; 32]).verifying_key();

        let from_variable = account_key_from(Some(key_text()), None).unwrap();
        assert_eq!(from_variable.verifying_key(), expected);

        let mut typed = || Ok(format!("  {}\n", key_text()));
        let from_prompt = account_key_from(None, Some(&mut typed)).unwrap();
        assert_eq!(from_prompt.verifying_key(), expected);

        // The variable wins, and the prompt is not shown.
        let mut never = || -> io::Result<String> { panic!("the prompt must not be shown") };
        assert!(account_key_from(Some(key_text()), Some(&mut never)).is_ok());
    }

    #[test]
    fn without_a_terminal_or_the_variable_the_key_cannot_be_read() {
        assert!(matches!(
            account_key_from(None, None),
            Err(AccountKeyError::NoTerminal)
        ));
    }

    #[test]
    fn a_wrong_key_is_refused_without_repeating_it() {
        let mut wrong = key_text();
        wrong.pop();
        let error = account_key_from(Some(wrong.clone()), None).unwrap_err();
        assert!(matches!(error, AccountKeyError::Invalid));
        assert!(!error.to_string().contains(&wrong[5..20]));
    }

    /// A pseudo-terminal a test types at and looks at.
    #[cfg(unix)]
    struct TestTerminal {
        master: Box<dyn portable_pty::MasterPty + Send>,
        typist: Box<dyn Write + Send>,
        /// The program's end, kept open so that the terminal stays.
        program: File,
        path: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl TestTerminal {
        fn open() -> Self {
            let pair = portable_pty::native_pty_system()
                .openpty(portable_pty::PtySize::default())
                .unwrap();
            let path = pair.master.tty_name().unwrap();
            let program = File::options().read(true).write(true).open(&path).unwrap();
            let typist = pair.master.take_writer().unwrap();
            Self {
                master: pair.master,
                typist,
                program,
                path,
            }
        }

        fn type_text(&mut self, text: &str) {
            self.typist.write_all(text.as_bytes()).unwrap();
            self.typist.flush().unwrap();
        }

        /// Everything the terminal has shown since it was opened.
        fn shown(&mut self) -> String {
            const END: &str = "<end of what was shown>";
            self.program.write_all(END.as_bytes()).unwrap();
            let mut reader = self.master.try_clone_reader().unwrap();
            let mut shown = Vec::new();
            let mut buffer = [0u8; 256];
            while !shown.ends_with(END.as_bytes()) {
                let read = reader.read(&mut buffer).unwrap();
                assert_ne!(read, 0, "the terminal is gone");
                shown.extend_from_slice(&buffer[..read]);
            }
            shown.truncate(shown.len() - END.len());
            String::from_utf8(shown).unwrap()
        }

        /// How the terminal treats what is typed and written. `PENDIN` is
        /// left out: it is no setting but a state. macOS sets it when a
        /// terminal goes back to whole lines, and clears it at the next read.
        fn settings(&self) -> String {
            let mut settings = tcgetattr(&self.program).unwrap();
            settings.local_modes -= LocalModes::PENDIN;
            format!("{settings:?}")
        }
    }

    /// Section 4: the key is read "from a hidden prompt". A person may paste
    /// it the moment the prompt is there, or sooner, so the terminal is
    /// silent before the prompt is shown and not after it.
    #[cfg(unix)]
    #[test]
    fn req_02_a_key_typed_before_the_prompt_is_there_is_not_shown() {
        let mut terminal = TestTerminal::open();
        let before = terminal.settings();
        let silent = SilentTerminal::new(&terminal.path).unwrap();
        terminal.type_text("hkey_typed at once\n");
        assert_eq!(silent.ask("Account key: ").unwrap(), "hkey_typed at once");
        assert_eq!(terminal.shown(), "Account key: \r\n");
        assert_eq!(terminal.settings(), before, "the terminal is as it was");
    }

    /// At Ctrl-C `rpassword` ends the process with the signal, and nothing
    /// is dropped. A terminal left silent would show the person nothing of
    /// what they type next.
    #[cfg(unix)]
    #[test]
    fn the_terminal_is_put_back_before_ctrl_c_ends_the_process() {
        let mut terminal = TestTerminal::open();
        let before = terminal.settings();
        let mut silent = SilentTerminal::new(&terminal.path).unwrap();
        assert_ne!(terminal.settings(), before);
        terminal.type_text("hkey_\x03");
        let mut typed = [0u8; 1];
        while typed != [0x03] {
            assert_ne!(
                terminal.settings(),
                before,
                "silent until Ctrl-C was read, after {typed:?}"
            );
            silent.read_exact(&mut typed).unwrap();
        }
        assert_eq!(terminal.settings(), before);
        assert_eq!(terminal.shown(), "\r\n");
    }
}
