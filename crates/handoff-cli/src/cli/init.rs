//! `handoff init`: set this device up (sections 4 and 9).
//!
//! First device: choose a handle, create the account, show the account key
//! once, create the device's keys. Later device: ask for the account key
//! and add this device to the account. Then install the `handoff` command
//! at a fixed path, start the daemon, and wait until others can send to
//! this device.
//!
//! The part that needs no terminal is in [`crate::setup`]. What is here is
//! the asking, the showing and the installing.
//!
//! # Only at a terminal
//!
//! `init` runs only in an interactive terminal, as `accept` does (section 9,
//! `init`): it refuses unless standard input and standard output are a
//! terminal, before it looks at the folder, creates anything or asks the hub
//! for anything. Sign-in happens only in a terminal, so that the account key
//! never enters a model's context (section 9, Rules; section 11, requirement
//! 2). An agent that runs `init` through its shell tool gets an error, no
//! account is made, and no key is shown.
//!
//! `--handle`, `--device-name` and `--yes` answer questions at the terminal.
//! They do not stand for one. `--yes` does not answer the question that
//! comes before a device is added to an account that exists: see "A later
//! device" below. There is no option, no environment variable
//! and no other way around the check. Do not add one.
//!
//! `--print` is no way around it: it only prints the launch command and a
//! generic `mcpServers` block (section 9, Agent tool adapters). It sets
//! nothing up and shows no key, so it runs without a terminal.
//!
//! `--remove` needs the terminal as every other run does. It needs no
//! account and no account key: it only takes out what an earlier run put
//! into the configuration of agent tools.
//!
//! # The account key
//!
//! `init` is the one command that prints the account key, once, when it
//! creates an account (section 4). It prints it to standard output and
//! nowhere else. It never takes the key as an argument: for a later device
//! it reads it from `HANDOFF_ACCOUNT_KEY` or from a hidden prompt (section
//! 11, requirement 2).
//!
//! # A later device
//!
//! A device that joins an account holds no earlier device list of it. It has
//! nothing to link the hub's list to, and takes the list the hub gives it
//! when the account key's signature verifies (section 4). A hub could give
//! it an older list, from before a revocation, and the next list would then
//! be signed from that one, with the revoked device on it again. The person
//! is the only check that the hub gave the current one.
//!
//! So before `init` adds a device, it lists the devices of the list the hub
//! gave, each with its name, its id and the day it was added, and asks
//! `These devices stay on the account. Add this one? [y/N]` (section 9,
//! `init`). Only `y` or `yes` goes on. Anything else publishes nothing and
//! adds no device, and `init` says that a device that should not be there
//! is revoked from a device the person trusts. `--yes` does not answer this
//! question, and nothing else does: do not add a way around it.
//!
//! After it has added the device, `init` lists the devices the account now
//! has.
//!
//! # Agent tools
//!
//! Once the account and the installed command are in place, `init` sets up
//! the agent tools of this machine (section 9, Agent tool adapters):
//!
//! 1. It lists the supported tools that are present, each with what showed
//!    it: its command on the `PATH` or its folder.
//! 2. It asks once whether to register handoff with them. Yes is the
//!    default, and `--yes` takes it. Nothing is registered without that
//!    answer (section 9, Rules). An input that ends before a line was given
//!    is no answer, and counts as a no, here and at the question about the
//!    hooks.
//! 3. It registers each and prints one line for each with what happened.
//!    When a tool could not be registered by `init` itself, the line is
//!    followed by the entry to paste or the command to run. A tool that
//!    fails does not stop the others.
//! 4. When Claude Code is present, it offers the two hooks that run
//!    `handoff notify` (section 10, Notices, item 2), again with yes as the
//!    default.
//! 5. When it registered with Codex in this run, it offers the two hooks
//!    that run `handoff notify --for codex` (section 9: "after it registered
//!    with Codex"; section 10, Notices, item 4), with yes as the default.
//!    After it wrote them it says that Codex runs them only after the
//!    person trusts them, with `/hooks` in Codex.
//! 6. When it registered with Antigravity in this run, it offers the hook
//!    that runs `handoff notify --for antigravity` at `SessionStart` and
//!    `PreInvocation` (section 9; section 10, Notices, item 5), in the same
//!    way.
//! 7. When Pi is present, it offers the extension that puts notices into an
//!    open Pi session (section 10, Notices, item 6; section 9: "as it asks
//!    about Claude Code's hooks"), again with yes as the default.
//! 8. When OpenCode is present, it offers the plugin that puts the notices
//!    into an open session (section 10, Notices, item 7), in the same way.
//! 9. When Hermes Agent is present, it offers the plugin that tells a
//!    session of Hermes about a new message (section 10, Notices, item 8),
//!    with yes as the default (section 9), and says that Hermes loads it
//!    when it starts next.
//! 10. When Kimi Code is present, it offers the hook that runs `handoff
//!     notify --for kimi` (section 10, Notices, item 9), in the same way.
//!
//! When no supported tool is present, this step says and asks nothing.
//!
//! Running `init` again does the same: a tool installed since is
//! registered, and a tool that is registered already is left as it is, byte
//! for byte. Whatever goes wrong in this step is said and passed over: the
//! device is set up all the same.
//!
//! `handoff init --remove` takes out every entry, hook, extension and
//! plugin that `init` added, and nothing else. Which those are is in the
//! record the adapters keep ([`crate::adapters::record`]): an entry a
//! person wrote by hand, which `init` found right and left alone, is not in
//! it and stays. Where `init` sets a tool up in parts, the record is kept
//! for each part: each of the two hooks, Pi's server apart from its skill,
//! the one of Amp's two files that was written, Kimi Code's hook apart from
//! its server, OpenCode's server apart from its plugin, and Hermes Agent's
//! plugin apart from its server. This command asks an adapter only when
//! the record names its tool, and the adapter then takes out the parts its
//! note names. The hooks of Claude Code, Codex, Antigravity and Kimi Code,
//! Pi's extension and the plugins of OpenCode and Hermes Agent are parts of
//! their own, in the record under names of their own.
//!
//! What a tool's own command said, and what a tool's file holds, is someone
//! else's text. Every line printed here goes through [`one_line`].

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use handoff_core::devicelist::{DeviceList, MAX_DEVICE_NAME_CHARS};
use handoff_core::encoding::hex_encode;
use handoff_core::header::is_direction_control;
use handoff_core::ids::{Address, Handle};
use handoff_core::keys::AccountKey;
use handoff_core::sodium;

use crate::adapters::antigravity::Antigravity;
use crate::adapters::claude_code::ClaudeCode;
use crate::adapters::codex::Codex;
use crate::adapters::hermes::Hermes;
use crate::adapters::kimi_code::KimiCode;
use crate::adapters::opencode::OpenCode;
use crate::adapters::pi::Pi;
use crate::adapters::{
    self, Adapter, AdapterError, Change, Detection, Env, Launch, Manual, antigravity_hooks,
    claude_hooks, codex_hooks, hermes_push, kimi_hooks, opencode_plugin, pi_extension,
};
use crate::client::{ClientError, DaemonClient};
use crate::config::{Config, is_device_name};
use crate::daemon::core::CoreError;
use crate::daemon::protocol::{Call, DeviceInfo, StatusInfo};
use crate::hub_url::{HUB_VAR, HubUrl, HubUrlError};
use crate::paths::{Home, create_private_dir};
use crate::setup::{self, NewDevice, SetupError};
use crate::storage_key::StorageKey;
use crate::terminal;

use super::{Failure, complain, devices, hub_url, one_line, plain, print, refused_hub, set_up};

/// How long `init` waits for the daemon to put this device's pre-keys on
/// the hub, so that others can send to it.
const REACHABLE_WAIT: Duration = Duration::from_secs(30);

/// The pause between two looks at the daemon's status.
const STATUS_EVERY: Duration = Duration::from_millis(250);

/// How often a question is asked again after an answer that cannot be used.
const TRIES: usize = 3;

/// The name of the installed binary in `bin/`.
const BINARY: &str = if cfg!(windows) {
    "handoff.exe"
} else {
    "handoff"
};

/// The rule for a handle, for a person (section 4).
const HANDLE_RULE: &str =
    "A handle is 3 to 32 characters from a-z, 0-9 and -, and starts with a letter or a digit.";

/// The rule for a device name, for a person (section 4).
const DEVICE_NAME_RULE: &str = "A device name is 1 to 64 characters, with no control characters, \
no line separators and no direction controls.";

/// The question before a device is added to an account (section 9, `init`).
/// `terminal::confirm` writes ` [y/N] ` after it.
const ADD_QUESTION: &str = "These devices stay on the account. Add this one?";

/// What is said after any answer but `y` or `yes` to [`ADD_QUESTION`]
/// (section 9, `init`).
const NOT_ADDED: &str = "Nothing was published, and this device was not added.\n\
A device that should not be on the account is revoked from a device you trust, with \
`handoff devices revoke <id>`.\n";

/// What is said when `HANDOFF_HUB` is not set (section 9, Hub).
const NO_HUB: &str = "HANDOFF_HUB is not set. It must name the hub, for example \
HANDOFF_HUB=https://hub.example. There is no built-in default";

/// The two sentences that go with the account key (section 4).
const KEY_SENTENCES: &str = "The account key is shown only this once and is stored nowhere.\n\
You need it to add a device to this account or to revoke one.";

/// What the command says when there is no person at a terminal.
const NOT_INTERACTIVE: &str = "`handoff init` must be run by a person in an interactive \
terminal. Nothing was set up";

/// The line above the list of the agent tools that were found.
const TOOLS_FOUND: &str = "Agent tools found on this machine:";

/// What is said when the person does not want handoff registered.
const NOTHING_REGISTERED: &str = "Nothing was registered. `handoff init` asks again, and `handoff \
init --print` prints the entry to add by hand.";

/// The line above the generic entry, which is printed when a tool failed.
const FOR_WHAT_FAILED: &str = "For a tool that could not be registered:";

/// What `init --remove` says when the record names nothing.
const NOTHING_TO_REMOVE: &str = "`handoff init` registered handoff with no agent tool from this \
folder. There is nothing to remove.";

/// The arguments of `handoff init`.
#[derive(Debug, clap::Args)]
pub struct Args {
    /// The handle of the account to create, or of the account to join
    #[arg(long)]
    handle: Option<Handle>,
    /// The name of this device. The default is the host name
    #[arg(long, value_name = "NAME")]
    device_name: Option<String>,
    /// Answer every yes-or-no question with its default
    #[arg(long)]
    yes: bool,
    /// Only print a generic `mcpServers` block and the launch command, for a tool `init` does not know
    #[arg(long, conflicts_with_all = ["handle", "device_name", "yes", "remove"])]
    print: bool,
    /// Take every entry, hook, extension and plugin that `init` added out of the agent tools again
    #[arg(long, conflicts_with_all = ["handle", "device_name"])]
    remove: bool,
}

/// Sets this device up, or says who it is set up as. Only at an interactive
/// terminal: see the module's documentation.
pub(crate) async fn run(home: &Home, args: Args) -> Result<(), Failure> {
    // Section 9, Agent tool adapters: `--print` only prints. It sets nothing
    // up, shows no key and asks nothing, so it needs no terminal and no
    // account, and it comes before both checks.
    if args.print {
        return print(&crate::adapters::printed(home));
    }

    // Section 9, `init` and Rules; section 11, requirement 2. This comes
    // first: before the folder is looked at or created, and before the hub
    // is asked for anything. Nothing lifts it.
    if !terminal::is_interactive() {
        return Err(Failure::new(NOT_INTERACTIVE));
    }

    // Section 9, Agent tool adapters: `--remove` takes out what `init`
    // added to agent tools. It needs no account and no account key, and it
    // touches nothing of the folder but the record of what was added.
    if args.remove {
        return remove_from_agent_tools(home);
    }

    // A folder that is set up is never set up again: no second account and
    // no second key.
    if let Some(config) = configuration(home)? {
        return again(home, &config, args.yes);
    }

    let hub = hub_from_environment()?;
    // The flags answer these two questions. Without one, the person is
    // asked: there is a terminal to ask at.
    let handle = match args.handle {
        Some(handle) => handle,
        None => ask_handle(&mut io::stdin().lock(), &mut io::stdout())?,
    };
    let device_name = match args.device_name {
        Some(name) if is_device_name(&name) => name,
        Some(_) => return Err(Failure::new(DEVICE_NAME_RULE)),
        None => ask_device_name(
            &default_device_name(),
            &mut io::stdin().lock(),
            &mut io::stdout(),
        )?,
    };
    let address = hub.address(&handle);
    let new = NewDevice {
        hub: &hub,
        handle: &handle,
        device_name: &device_name,
    };

    // Said before anything is created. If standard output cannot be written
    // to, this fails here, and no account is made whose key could then not
    // be shown.
    print(&format!("Setting up {address} on {hub}\n"))?;

    match setup::create_account(home, &new).await {
        Ok(account_key) => {
            // Nothing that can fail comes between the account and its key.
            show_account_key(&address, account_key)?;
            print(&device_line(&set_up(home)?))?;
        }
        Err(SetupError::AccountNotSaved {
            account_key,
            source,
        }) => {
            // The account exists and nobody else has its key. It is shown
            // exactly as after a success, whatever went wrong afterwards.
            show_account_key(&address, account_key)?;
            return Err(Failure::new(format!(
                "the account was created, but this folder could not be finished ({source}). \
                 Run `handoff init --handle {handle}` again and give it this account key: that \
                 finishes this device"
            )));
        }
        Err(SetupError::HandleTaken) => {
            let Some(devices) = join(home, &new).await? else {
                // Section 9: nothing was published and no device was added.
                // The folder is not set up, so nothing is installed and no
                // daemon is started.
                return print(NOT_ADDED);
            };
            // The entry this device has on the account's list may be one an
            // earlier attempt made, with the name given then.
            let config = set_up(home)?;
            print(&format!("Account: {address}\n"))?;
            print(&device_line(&config))?;
            print("This device was added to the account.\n")?;
            // Section 9: the person sees a device that should not be there.
            print(&devices_now(&devices, &config))?;
        }
        // Someone else set the folder up in the meantime.
        Err(SetupError::AlreadySetUp) => return again(home, &set_up(home)?, args.yes),
        Err(other) => return Err(Failure::new(other.to_string())),
    }

    install_and_report(home)?;
    // The daemon is started whatever became of the agent tools: the device
    // is set up, and its last line says whether it can receive.
    let tools = set_up_agent_tools(home, args.yes);
    let daemon = start_daemon(home).await;
    tools.and(daemon)
}

/// `config.json`, when the folder is set up. Reading creates nothing.
///
/// Section 9, Rules: a folder with `config.json` whose `store.db` or storage
/// key is missing is an error; nothing is created in place of what is missing.
fn configuration(home: &Home) -> Result<Option<Config>, Failure> {
    let Some(config) = Config::load(home).map_err(|error| Failure::new(error.to_string()))? else {
        return Ok(None);
    };
    let check_storage_key =
        !home.is_default() || cfg!(not(any(target_os = "macos", target_os = "windows")));
    if check_storage_key {
        StorageKey::load(home)
            .map_err(|error| Failure::new(error.to_string()))?
            .ok_or_else(|| {
                Failure::new(
                    CoreError::Incomplete {
                        missing: "the storage key",
                    }
                    .to_string(),
                )
            })?;
    }
    if !home.store_db().exists() {
        return Err(Failure::new(
            CoreError::Incomplete {
                missing: "store.db",
            }
            .to_string(),
        ));
    }
    Ok(Some(config))
}

/// A folder that is set up already: say who it is set up as, install the
/// command again, and register with the agent tools that are present, which
/// picks up the ones installed since (section 9, Agent tool adapters).
/// Nothing else is touched.
fn again(home: &Home, config: &Config, yes: bool) -> Result<(), Failure> {
    let hub = hub_url(config)?;
    print(&format!(
        "Already set up as {}, device {} ({}).\n",
        hub.address(&config.handle),
        plain(&config.device_name),
        config.device_id
    ))?;
    install_and_report(home)?;
    set_up_agent_tools(home, yes)
}

/// The hub's URL, from `HANDOFF_HUB` (section 9, Hub). The client refuses a
/// URL that is not `https`, except `localhost` (section 11, requirement
/// 11).
fn hub_from_environment() -> Result<HubUrl, Failure> {
    let Some(value) = std::env::var_os(HUB_VAR) else {
        return Err(Failure::new(NO_HUB));
    };
    let text = value
        .into_string()
        .map_err(|_| refused_hub(HUB_VAR, HubUrlError::Malformed("it is not Unicode text")))?;
    HubUrl::parse(&text).map_err(|source| refused_hub(HUB_VAR, source))
}

/// The line that says which device of the account this one is.
fn device_line(config: &Config) -> String {
    format!(
        "Device: {} ({})\n",
        plain(&config.device_name),
        config.device_id
    )
}

/// Shows the address of a new account and then its key, on a line of its
/// own, with the two sentences of section 4. This is the only place the key
/// is ever written to, and the key is wiped when this returns.
fn show_account_key(address: &Address, account_key: AccountKey) -> Result<(), Failure> {
    let shown = account_key.to_display_string();
    let mut out = io::stdout().lock();
    let written = writeln!(
        out,
        "Account: {address}\nAccount key:\n{}\n{KEY_SENTENCES}",
        shown.as_str()
    )
    .and_then(|()| out.flush());
    drop(shown);
    drop(account_key);
    written.map_err(|error| {
        Failure::new(format!(
            "the account key could not be written to standard output ({error}). The account \
             exists, and without its key no device can be added to it or revoked"
        ))
    })
}

/// The devices the account has now that this one was added, one line each
/// as `handoff devices` prints them, under a line that says what they are
/// (section 9, `init`).
///
/// A device that joins has no earlier list to hold the hub's answer
/// against. A hub that serves the list from before a revocation gets the
/// revoked device signed back onto the account's list, here, with the
/// account key the person typed. Nothing in this folder can tell. The person
/// can: the device they revoked is in these lines.
fn devices_now(list: &DeviceList, config: &Config) -> String {
    let devices: Vec<DeviceInfo> = list
        .devices
        .iter()
        .map(|device| DeviceInfo {
            id: device.id.clone(),
            name: device.name.clone(),
            added_at: device.added_at,
            this_device: device.id == config.device_id,
        })
        .collect();
    format!(
        "The account now has these devices:\n{}",
        devices::render(&devices)
    )
}

/// The devices of the list the hub gave for the account, one line each with
/// the name, the id and the day the device was added, under a line that says
/// what they are (section 9, `init`). `No devices.` for a list that names
/// none.
///
/// A name is someone else's text, and is printed through [`plain`].
fn devices_before(list: &DeviceList) -> String {
    let mut text = String::from("Devices on the account, as the hub gave them:\n");
    for device in &list.devices {
        // A time is written `2026-11-23T10:00:00Z`, in UTC: its first ten
        // characters are the day.
        let added_at = device.added_at.to_string();
        let day = added_at.get(..10).unwrap_or(&added_at);
        text.push_str(&format!(
            "{}  {}  added {day}\n",
            plain(&device.name),
            device.id
        ));
    }
    if list.devices.is_empty() {
        text.push_str("No devices.\n");
    }
    text
}

/// Shows the devices of the list the hub gave and asks whether to add this
/// one (section 9, `init`). Only `y` or `yes` is a yes. Anything else is a
/// no, and so is an input that ends: a device is never added by accident.
///
/// No flag answers this question, `--yes` included, so this function takes
/// none.
fn ask_to_add(
    list: &DeviceList,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> io::Result<bool> {
    output.write_all(devices_before(list).as_bytes())?;
    terminal::confirm(ADD_QUESTION, input, output)
}

/// Later device: the handle is taken, so this device joins that account,
/// with the account key the person gives (section 9, `init`). Returns the
/// account's device list as it now stands, or `None` when the person was
/// shown the account's devices and did not agree to add this one.
async fn join(home: &Home, new: &NewDevice<'_>) -> Result<Option<DeviceList>, Failure> {
    // Said before the key is asked for, so that a person at a terminal
    // knows what the prompt that follows is for.
    print(&format!(
        "The handle {} is taken. Adding this device to that account needs its account key.\n",
        new.handle
    ))?;
    // From `HANDOFF_ACCOUNT_KEY`, or typed at a hidden prompt: `init` runs
    // only where there is a terminal to type it at.
    let account_key =
        terminal::read_account_key().map_err(|error| Failure::new(error.to_string()))?;
    // Section 9: asked at the terminal, before anything is signed. `--yes`
    // is not passed down to here.
    let mut unasked = None;
    let mut approve = |list: &DeviceList| {
        match ask_to_add(list, &mut io::stdin().lock(), &mut io::stdout()) {
            Ok(answer) => answer,
            Err(error) => {
                // A question that could not be asked was not answered.
                unasked = Some(error);
                false
            }
        }
    };
    // No error of setup repeats the key.
    match setup::add_device(home, new, &account_key, &mut approve).await {
        Ok(devices) => Ok(Some(devices)),
        Err(SetupError::NotAdded) => match unasked {
            Some(error) => Err(unreadable(error)),
            None => Ok(None),
        },
        Err(error) => Err(Failure::new(error.to_string())),
    }
}

/// Asks for the handle until the answer is one, a few times.
fn ask_handle(input: &mut dyn BufRead, output: &mut dyn Write) -> Result<Handle, Failure> {
    for _ in 0..TRIES {
        let answer = terminal::ask("Handle", None, input, output).map_err(unreadable)?;
        match Handle::parse(&answer) {
            Ok(handle) => return Ok(handle),
            Err(_) => writeln!(output, "{HANDLE_RULE}").map_err(unreadable)?,
        }
    }
    Err(Failure::new(format!("no handle was given. {HANDLE_RULE}")))
}

/// Asks for the device name, with the host name as the default answer.
fn ask_device_name(
    default: &str,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<String, Failure> {
    for _ in 0..TRIES {
        let answer =
            terminal::ask("Device name", Some(default), input, output).map_err(unreadable)?;
        if is_device_name(&answer) {
            return Ok(answer);
        }
        writeln!(output, "{DEVICE_NAME_RULE}").map_err(unreadable)?;
    }
    Err(Failure::new(format!(
        "no device name was given. {DEVICE_NAME_RULE}"
    )))
}

fn unreadable(error: io::Error) -> Failure {
    Failure::new(format!("could not ask at the terminal: {error}"))
}

/// The machine's host name as the `hostname` command reports it, made a
/// device name of section 4. `device` when there is none.
fn default_device_name() -> String {
    let reported = Command::new("hostname")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    device_name_from(&reported)
}

/// Any text made a device name: no control characters, no line separators,
/// no direction controls, at most 64 characters, and never empty.
fn device_name_from(text: &str) -> String {
    let name: String = plain(text)
        .chars()
        .filter(|ch| !is_direction_control(*ch))
        .take(MAX_DEVICE_NAME_CHARS)
        .collect();
    let name = name.trim_end();
    if name.is_empty() {
        "device".to_owned()
    } else {
        name.to_owned()
    }
}

// ----- Installing the command (section 9, Agent tool adapters) -----

/// What installing the command did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Installation {
    /// What to tell the person, one line each.
    pub(crate) lines: Vec<String>,
    /// What went wrong and was passed over, one line each.
    pub(crate) warnings: Vec<String>,
}

/// Installs the running executable and says what happened. A failure here
/// is said and passed over: the device is set up all the same.
fn install_and_report(home: &Home) -> Result<(), Failure> {
    let installation = match std::env::current_exe() {
        Ok(executable) => install(home, &executable, std::env::var_os("PATH").as_deref()),
        Err(error) => Installation {
            lines: Vec::new(),
            warnings: vec![format!(
                "could not install the handoff command: this program cannot find its own \
                 executable ({error})"
            )],
        },
    };
    for warning in &installation.warnings {
        complain(warning);
    }
    for line in &installation.lines {
        print(&format!("{}\n", one_line(line)))?;
    }
    Ok(())
}

/// Places `executable` at the fixed path `bin/handoff` in the folder, so
/// that every agent tool starts the same file.
///
/// With the default folder it also links that file from `~/.local/bin` when
/// that directory is on the `PATH`, and otherwise gives the line that adds
/// `~/.handoff/bin` to the `PATH`. With `HANDOFF_HOME` set, nothing outside
/// the folder is touched.
pub(crate) fn install(
    home: &Home,
    executable: &Path,
    path_variable: Option<&OsStr>,
) -> Installation {
    let mut report = Installation::default();
    let target = installed_binary(home);
    match place(executable, &target) {
        Ok(Placed::AlreadyThere) => report
            .lines
            .push(format!("handoff is installed at {}", target.display())),
        Ok(Placed::Copied) => report
            .lines
            .push(format!("Installed handoff at {}", target.display())),
        Err(error) => {
            report.warnings.push(format!(
                "could not install handoff at {}: {error}",
                target.display()
            ));
            return report;
        }
    }
    if home.is_default() {
        reach_from_path(home, &target, path_variable, &mut report);
    }
    report
}

/// What [`place`] did.
enum Placed {
    /// The executable that runs is the installed one.
    AlreadyThere,
    /// A copy was put in place.
    Copied,
}

/// Copies `executable` to `target` with mode 0755: to a temporary file in
/// the same folder first, which is then renamed, so that `target` is never
/// half a binary.
fn place(executable: &Path, target: &Path) -> io::Result<Placed> {
    let folder = target
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    create_private_dir(folder)?;
    if is_same_file(executable, target) {
        return Ok(Placed::AlreadyThere);
    }
    let random: [u8; 16] = sodium::random_array();
    let temporary = folder.join(format!(".tmp-{}", hex_encode(&random)));
    let placed =
        copy_executable(executable, &temporary).and_then(|()| fs::rename(&temporary, target));
    if placed.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    placed.map(|()| Placed::Copied)
}

/// Copies a file to a new file that everyone may run and only its owner
/// may change, and flushes it to disk.
fn copy_executable(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o755);
    }
    let mut copy = options.open(to)?;
    io::copy(&mut source, &mut copy)?;
    #[cfg(unix)]
    {
        // The mode asked for at creation is cut down by the process's
        // umask. This sets it whatever the umask is.
        use std::os::unix::fs::PermissionsExt;
        copy.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    copy.sync_all()
}

/// True when two paths name one file.
fn is_same_file(one: &Path, other: &Path) -> bool {
    match (fs::canonicalize(one), fs::canonicalize(other)) {
        (Ok(one), Ok(other)) => one == other,
        _ => false,
    }
}

/// True when `folder` is one of the folders of the `PATH`.
fn is_on_path(folder: &Path, path_variable: Option<&OsStr>) -> bool {
    let Some(value) = path_variable else {
        return false;
    };
    std::env::split_paths(value).any(|entry| entry == folder || is_same_file(&entry, folder))
}

/// Makes the installed command reachable by its name, for the default
/// folder: a link from `~/.local/bin` when that directory is on the `PATH`,
/// and otherwise the line that adds `~/.handoff/bin` to the `PATH`.
fn reach_from_path(
    home: &Home,
    target: &Path,
    path_variable: Option<&OsStr>,
    report: &mut Installation,
) {
    #[cfg(not(unix))]
    let _ = target;
    #[cfg(unix)]
    if let Some(user_home) = home.root().parent() {
        let local_bin = user_home.join(".local").join("bin");
        if local_bin.is_dir() && is_on_path(&local_bin, path_variable) {
            let link = local_bin.join(BINARY);
            match link_to(&link, target) {
                Ok(Linked::Made) => report
                    .lines
                    .push(format!("Linked {} to it", link.display())),
                Ok(Linked::AlreadyThere) => {}
                Ok(Linked::Occupied) => report.lines.push(format!(
                    "{} is there already and is not a link. It was left as it is",
                    link.display()
                )),
                Err(error) => report
                    .warnings
                    .push(format!("could not link {}: {error}", link.display())),
            }
            return;
        }
    }
    if is_on_path(&home.bin_dir(), path_variable) {
        return;
    }
    report.lines.push(path_line(home));
}

/// The one line that adds `~/.handoff/bin` to the `PATH`.
fn path_line(home: &Home) -> String {
    if cfg!(windows) {
        format!(
            "To run handoff from anywhere, add {} to your PATH",
            home.bin_dir().display()
        )
    } else {
        "To run handoff from anywhere, add this line to your shell profile: \
         export PATH=\"$HOME/.handoff/bin:$PATH\""
            .to_owned()
    }
}

/// What [`link_to`] did.
#[cfg(unix)]
enum Linked {
    /// The link was made, or made to point here.
    Made,
    /// The link was there and pointed here.
    AlreadyThere,
    /// Something that is not a link has that name. It was not touched.
    Occupied,
}

/// Makes `link` a symbolic link to `target`. A link that is there is
/// replaced. Anything else with that name is left alone: it is somebody's
/// file.
#[cfg(unix)]
fn link_to(link: &Path, target: &Path) -> io::Result<Linked> {
    use std::os::unix::fs::symlink;

    match fs::symlink_metadata(link) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            symlink(target, link)?;
            Ok(Linked::Made)
        }
        Err(error) => Err(error),
        Ok(found) if found.file_type().is_symlink() => {
            if fs::read_link(link)? == target {
                return Ok(Linked::AlreadyThere);
            }
            // A new link under another name, renamed over the old one, so
            // that the name is never without a link.
            let folder = link
                .parent()
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
            let random: [u8; 16] = sodium::random_array();
            let temporary = folder.join(format!(".tmp-{}", hex_encode(&random)));
            symlink(target, &temporary)?;
            if let Err(error) = fs::rename(&temporary, link) {
                let _ = fs::remove_file(&temporary);
                return Err(error);
            }
            Ok(Linked::Made)
        }
        Ok(_) => Ok(Linked::Occupied),
    }
}

// ----- Agent tools (section 9, Agent tool adapters; section 10, Notices) -----

/// Registers handoff with the agent tools of this machine, after asking,
/// and offers the hooks of Claude Code, Codex, Antigravity and Kimi Code,
/// Pi's extension and the plugins of OpenCode and Hermes Agent. See the
/// module's documentation.
///
/// What goes wrong with a tool is said and passed over. The error this
/// returns is only that the terminal could not be written to or read from.
fn set_up_agent_tools(home: &Home, yes: bool) -> Result<(), Failure> {
    let env = match Env::real(home) {
        Ok(env) => env,
        Err(error) => {
            complain(&format!("could not look for agent tools: {error}"));
            return Ok(());
        }
    };
    // Section 9: the installed binary when it is in its place, and `npx -y
    // @handoffmd/cli mcp` when placing it failed.
    let launch = Launch::of(home);
    let notices = crate::daemon::notices::notices_dir(home);
    let mut tools = AgentTools {
        env: &env,
        launch: &launch,
        notices: &notices,
        input: &mut io::stdin().lock(),
        out: &mut io::stdout().lock(),
        err: &mut io::stderr().lock(),
    };
    at_the_terminal(
        tools
            .register(&adapters::all(), yes)
            .and_then(|registered| {
                tools.offer_hooks(yes, &registered)?;
                tools.offer_codex_hooks(yes, &registered)?;
                tools.offer_antigravity_hooks(yes, &registered)?;
                tools.offer_pi_extension(yes, &registered)?;
                tools.offer_opencode_plugin(yes, &registered)?;
                tools.offer_hermes_plugin(yes, &registered)?;
                tools.offer_kimi_hook(yes, &registered)
            }),
    )
}

/// `handoff init --remove`: takes every entry, hook, extension and plugin
/// that `init` added out of the agent tools again, and says what happened to
/// each. The status is 1 when one of them could not be taken out.
fn remove_from_agent_tools(home: &Home) -> Result<(), Failure> {
    let env = Env::real(home).map_err(|error| Failure::new(error.to_string()))?;
    let launch = Launch::of(home);
    let notices = crate::daemon::notices::notices_dir(home);
    let mut tools = AgentTools {
        env: &env,
        launch: &launch,
        notices: &notices,
        input: &mut io::stdin().lock(),
        out: &mut io::stdout().lock(),
        err: &mut io::stderr().lock(),
    };
    if at_the_terminal(tools.remove(&adapters::all()))? {
        Ok(())
    } else {
        Err(Failure::already_said())
    }
}

/// What became of talking to the person, as the failure of a command.
fn at_the_terminal<T>(result: io::Result<T>) -> Result<T, Failure> {
    result.map_err(|error| {
        if error.kind() == io::ErrorKind::BrokenPipe {
            Failure::reader_gone()
        } else {
            unreadable(error)
        }
    })
}

/// One run of the step that deals with agent tools: what it may touch, the
/// command an entry starts, and where it asks and answers.
struct AgentTools<'a> {
    /// The person's home directory, `PATH` and environment.
    env: &'a Env,
    /// What an entry starts.
    launch: &'a Launch,
    /// The handoff folder's `state/notices/`, which the plugin of Hermes
    /// Agent looks at.
    notices: &'a Path,
    /// Where the person's answers come from.
    input: &'a mut dyn BufRead,
    /// Where the questions and the results go.
    out: &'a mut dyn Write,
    /// Where what went wrong goes.
    err: &'a mut dyn Write,
}

impl AgentTools<'_> {
    /// Lists the tools that are present, asks once whether to register
    /// handoff with them, registers each and says what happened to each.
    /// With no tool present it says and asks nothing.
    ///
    /// Answers the names of the tools that are registered now: the ones it
    /// registered, and the ones it found registered already.
    fn register(
        &mut self,
        adapters: &[Box<dyn Adapter>],
        yes: bool,
    ) -> io::Result<Vec<&'static str>> {
        let mut registered = Vec::new();
        // Section 9: "register only tools that are present".
        let present: Vec<(&dyn Adapter, Detection)> = adapters
            .iter()
            .map(|adapter| (adapter.as_ref(), adapter.detect(self.env)))
            .filter(|(_, detection)| detection.is_present())
            .collect();
        if present.is_empty() {
            return Ok(registered);
        }
        self.say(TOOLS_FOUND)?;
        for (adapter, detection) in &present {
            self.say(&format!("  {}{}", adapter.name(), found_by(detection)))?;
        }
        // Section 9: "It lists them, asks once, and registers each." And
        // Rules: "only after asking".
        let question = if present.len() == 1 {
            "Register handoff with it?"
        } else {
            "Register handoff with them?"
        };
        if !self.agrees(question, yes)? {
            self.say(NOTHING_REGISTERED)?;
            return Ok(registered);
        }
        let mut failed = false;
        for (adapter, _) in &present {
            let name = adapter.name();
            let outcome = adapter.register(self.env, self.launch);
            if matches!(
                outcome,
                Ok(Change::Added
                    | Change::AlreadyRight
                    | Change::Replaced
                    | Change::ReplacedAfterBackup(_))
            ) {
                registered.push(name);
            }
            match outcome {
                Ok(Change::Added) => self.say(&format!("{name}: registered"))?,
                Ok(Change::AlreadyRight) => self.say(&format!("{name}: already registered"))?,
                Ok(Change::Replaced) => self.say(&format!(
                    "{name}: registered, in the place of an entry named handoff that started \
                     something else"
                ))?,
                // Section 9: "`init` says so and names the backup that holds
                // it."
                Ok(Change::ReplacedAfterBackup(backups)) => self.say(&format!(
                    "{name}: registered, in the place of an entry or a skill named handoff that \
                     `handoff init` had not written. {}",
                    kept_in(&backups)
                ))?,
                Ok(Change::Manual(manual)) => {
                    self.say(&format!("{name}: not registered: {}", manual.reason))?;
                    self.by_hand(&manual)?;
                }
                Ok(Change::Removed | Change::PutBack | Change::NothingToRemove) => {
                    failed = true;
                    self.complain(&format!("{name}: could not be registered"))?;
                    continue;
                }
                Err(error) => {
                    failed = true;
                    self.complain(&format!("{name}: could not be registered: {error}"))?;
                    continue;
                }
            }
            // A part of the tool that no file and no command reaches
            // (section 9: the Antigravity app).
            if let Some(manual) = adapter.by_hand(self.env, self.launch) {
                self.say(&format!(
                    "{name}: one part is left to do by hand: {}",
                    manual.reason
                ))?;
                self.by_hand(&manual)?;
            }
        }
        if failed {
            // Section 9: the person gets the entry to paste. What failed
            // said why on standard error. This is the entry for any tool,
            // as `init --print` prints it.
            self.say(FOR_WHAT_FAILED)?;
            for line in adapters::printed_for(self.launch).lines() {
                self.say(line)?;
            }
        }
        Ok(registered)
    }

    /// Offers the two hooks that run `handoff notify`, when Claude Code was
    /// registered (section 9; section 10, Notices, item 2), and adds them when
    /// the person wants them. Yes is the default (section 13, Open decisions).
    fn offer_hooks(&mut self, yes: bool, registered: &[&str]) -> io::Result<()> {
        if !registered.contains(&ClaudeCode.name()) {
            return Ok(());
        }
        let name = claude_hooks::NAME;
        let file = claude_hooks::settings_file(self.env);
        let question = format!(
            "Add hooks to Claude Code that tell a session about new messages, in {}?",
            file.display()
        );
        if !self.agrees(&question, yes)? {
            return self.say(&format!("{name}: not added"));
        }
        self.hooks_added(name, &file, claude_hooks::add(self.env, self.launch))
            .map(|_| ())
    }

    /// Offers the two hooks that run `handoff notify --for codex`, when
    /// `registered` says that Codex is registered (section 9: "`init` asks
    /// about Codex's hooks as it asks about Claude Code's, after it
    /// registered with Codex"; section 10, Notices, item 4), and adds them
    /// when the person wants them. Yes is the default (section 13, Open
    /// decisions). After it wrote them, it says that Codex runs them only
    /// once the person trusts them.
    fn offer_codex_hooks(&mut self, yes: bool, registered: &[&str]) -> io::Result<()> {
        if !registered.contains(&Codex.name()) {
            return Ok(());
        }
        // Codex was registered, so its folder can be told.
        let Some(file) = codex_hooks::hooks_file(self.env) else {
            return Ok(());
        };
        let name = codex_hooks::NAME;
        let question = format!(
            "Add hooks to Codex that tell a session about new messages, in {}?",
            file.display()
        );
        if !self.agrees(&question, yes)? {
            return self.say(&format!("{name}: not added"));
        }
        // Section 10, item 4: "Codex runs a hook only after the person has
        // trusted it, with `/hooks` in Codex [...]. `init` says so after it
        // writes the hooks."
        if self.hooks_added(name, &file, codex_hooks::add(self.env, self.launch))? {
            self.say(&format!("{name}: {CODEX_TRUST}"))?;
        }
        Ok(())
    }

    /// Offers the hook that runs `handoff notify --for antigravity`, when
    /// `registered` says that Antigravity is registered (section 9: "It
    /// asks about Antigravity's hooks in the same way, after it registered
    /// with Antigravity"; section 10, Notices, item 5), and adds it when the
    /// person wants it. Yes is the default, as for Codex's.
    fn offer_antigravity_hooks(&mut self, yes: bool, registered: &[&str]) -> io::Result<()> {
        if !registered.contains(&Antigravity.name()) {
            return Ok(());
        }
        let name = antigravity_hooks::NAME;
        let file = antigravity_hooks::hooks_file(self.env);
        let question = format!(
            "Add hooks to Antigravity that tell a session about new messages, in {}?",
            file.display()
        );
        if !self.agrees(&question, yes)? {
            return self.say(&format!("{name}: not added"));
        }
        self.hooks_added(name, &file, antigravity_hooks::add(self.env, self.launch))
            .map(|_| ())
    }

    /// Says what became of adding hooks to `file`. Answers whether they were
    /// written.
    fn hooks_added(
        &mut self,
        name: &str,
        file: &Path,
        outcome: Result<Change, AdapterError>,
    ) -> io::Result<bool> {
        match outcome {
            Ok(Change::Added) => self.say(&format!("{name}: added to {}", file.display()))?,
            Ok(Change::Replaced) => self.say(&format!(
                "{name}: added to {}, in the place of hooks that ran another handoff",
                file.display()
            ))?,
            Ok(Change::ReplacedAfterBackup(backups)) => self.say(&format!(
                "{name}: added to {}, in the place of hooks that ran another handoff and that \
                 `handoff init` had not written. {}",
                file.display(),
                kept_in(&backups)
            ))?,
            Ok(Change::AlreadyRight) => {
                self.say(&format!("{name}: already there"))?;
                return Ok(false);
            }
            Ok(Change::Manual(manual)) => {
                self.say(&format!("{name}: not added: {}", manual.reason))?;
                self.by_hand(&manual)?;
                return Ok(false);
            }
            Ok(Change::Removed | Change::PutBack | Change::NothingToRemove) => {
                self.complain(&format!("{name}: could not be added"))?;
                return Ok(false);
            }
            Err(error) => {
                self.complain(&format!("{name}: could not be added: {error}"))?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Offers the extension that puts notices into an open Pi session, when
    /// Pi was registered (section 9; section 10, Notices, item 6), and installs
    /// it when the person wants it. Yes is the default, as for the hooks
    /// (section 9).
    fn offer_pi_extension(&mut self, yes: bool, registered: &[&str]) -> io::Result<()> {
        if !registered.contains(&Pi.name()) {
            return Ok(());
        }
        let name = pi_extension::NAME;
        // Pi is present, so its agent directory is known.
        let Some(file) = pi_extension::file(self.env) else {
            return Ok(());
        };
        let question = format!(
            "Add an extension to Pi that tells an open session about new messages, at {}?",
            file.display()
        );
        if !self.agrees(&question, yes)? {
            return self.say(&format!("{name}: not added"));
        }
        match pi_extension::add(self.env, self.launch) {
            Ok(Change::Added) => self.say(&format!("{name}: added at {}", file.display())),
            Ok(Change::AlreadyRight) => self.say(&format!("{name}: already there")),
            Ok(Change::Replaced) => self.say(&format!(
                "{name}: added at {}, in the place of one that another handoff had written",
                file.display()
            )),
            Ok(Change::ReplacedAfterBackup(backups)) => self.say(&format!(
                "{name}: added at {}, in the place of a file of that name that `handoff init` \
                 had not written. {}",
                file.display(),
                kept_in(&backups)
            )),
            Ok(Change::Manual(manual)) => {
                self.say(&format!("{name}: not added: {}", manual.reason))?;
                self.by_hand(&manual)
            }
            Ok(Change::Removed | Change::PutBack | Change::NothingToRemove) => {
                self.complain(&format!("{name}: could not be added"))
            }
            Err(error) => self.complain(&format!("{name}: could not be added: {error}")),
        }
    }

    /// Offers the plugin that puts the notices into an open OpenCode
    /// session, when OpenCode was registered (section 9; section 10, Notices,
    /// item 7), and installs it when the person wants it. Yes is the default, as
    /// for the hooks (section 9).
    fn offer_opencode_plugin(&mut self, yes: bool, registered: &[&str]) -> io::Result<()> {
        if !registered.contains(&OpenCode.name()) {
            return Ok(());
        }
        let name = opencode_plugin::NAME;
        let place = opencode_plugin::plugin_file(self.env).map_or_else(
            || "OpenCode's plugins folder".to_owned(),
            |file| file.display().to_string(),
        );
        let question = format!(
            "Add a plugin to OpenCode that tells the session you used last about new messages, \
             in {place}?"
        );
        if !self.agrees(&question, yes)? {
            return self.say(&format!("{name}: not added"));
        }
        match opencode_plugin::add(self.env, self.launch) {
            Ok(Change::Added) => self.say(&format!("{name}: added to {place}")),
            Ok(Change::AlreadyRight) => self.say(&format!("{name}: already there")),
            Ok(Change::Replaced) => self.say(&format!(
                "{name}: added to {place}, in the place of a plugin that ran another handoff"
            )),
            Ok(Change::ReplacedAfterBackup(backups)) => self.say(&format!(
                "{name}: added to {place}, in the place of a plugin named handoff.js that \
                 `handoff init` had not written. {}",
                kept_in(&backups)
            )),
            Ok(Change::Manual(manual)) => {
                self.say(&format!("{name}: not added: {}", manual.reason))?;
                if manual.entry.is_empty() {
                    Ok(())
                } else {
                    self.by_hand(&manual)
                }
            }
            Ok(Change::Removed | Change::PutBack | Change::NothingToRemove) => {
                self.complain(&format!("{name}: could not be added"))
            }
            Err(error) => self.complain(&format!("{name}: could not be added: {error}")),
        }
    }

    /// Offers the plugin that tells a session of Hermes Agent about new
    /// messages, when Hermes was registered (section 9; section 10, Notices,
    /// item 8), and installs it when the person wants it. Yes is the default
    /// (section 9).
    fn offer_hermes_plugin(&mut self, yes: bool, registered: &[&str]) -> io::Result<()> {
        if !registered.contains(&Hermes.name()) {
            return Ok(());
        }
        let name = hermes_push::NAME;
        let place = Hermes::folder(self.env).map_or_else(
            || "Hermes Agent's folder".to_owned(),
            |folder| hermes_push::plugin_folder(&folder).display().to_string(),
        );
        let question = format!(
            "Add a plugin to Hermes Agent that tells a session about new messages, in {place}?"
        );
        if !self.agrees(&question, yes)? {
            return self.say(&format!("{name}: not added"));
        }
        match hermes_push::add(self.env, self.launch, self.notices) {
            Ok(Change::Added) => self.say(&format!("{name}: added to {place}. {HERMES_LOADS}")),
            Ok(Change::AlreadyRight) => self.say(&format!("{name}: already there")),
            Ok(Change::Replaced) => self.say(&format!(
                "{name}: added to {place}, in the place of what an earlier `handoff init` wrote. \
                 {HERMES_LOADS}"
            )),
            Ok(Change::ReplacedAfterBackup(backups)) => self.say(&format!(
                "{name}: added to {place}, in the place of settings for a plugin named handoff \
                 that `handoff init` had not written. {}. {HERMES_LOADS}",
                kept_in(&backups)
            )),
            Ok(Change::Manual(manual)) => {
                self.say(&format!("{name}: not added: {}", manual.reason))?;
                self.by_hand(&manual)
            }
            Ok(Change::Removed | Change::PutBack | Change::NothingToRemove) => {
                self.complain(&format!("{name}: could not be added"))
            }
            Err(error) => self.complain(&format!("{name}: could not be added: {error}")),
        }
    }

    /// Offers the hook that runs `handoff notify --for kimi`, when Kimi
    /// Code was registered (section 9; section 10, Notices, item 9), and adds
    /// it when the person wants it. Yes is the default, as for Claude Code's
    /// (section 9: "It asks about Kimi Code's hook in the same way").
    fn offer_kimi_hook(&mut self, yes: bool, registered: &[&str]) -> io::Result<()> {
        if !registered.contains(&KimiCode.name()) {
            return Ok(());
        }
        let name = kimi_hooks::NAME;
        let file = kimi_hooks::config_file(self.env).map_or_else(
            || "config.toml in Kimi Code's folder".to_owned(),
            |file| file.display().to_string(),
        );
        let question =
            format!("Add a hook to Kimi Code that tells a session about new messages, in {file}?");
        if !self.agrees(&question, yes)? {
            return self.say(&format!("{name}: not added"));
        }
        match kimi_hooks::add(self.env, self.launch) {
            Ok(Change::Added) => self.say(&format!("{name}: added to {file}")),
            Ok(Change::AlreadyRight) => self.say(&format!("{name}: already there")),
            Ok(Change::Replaced) => self.say(&format!(
                "{name}: added to {file}, in the place of a hook that ran another handoff"
            )),
            Ok(Change::ReplacedAfterBackup(backups)) => self.say(&format!(
                "{name}: added to {file}, in the place of a hook that ran another handoff and \
                 that `handoff init` had not written. {}",
                kept_in(&backups)
            )),
            Ok(Change::Manual(manual)) => {
                self.say(&format!("{name}: not added: {}", manual.reason))?;
                self.by_hand(&manual)
            }
            Ok(Change::Removed | Change::PutBack | Change::NothingToRemove) => {
                self.complain(&format!("{name}: could not be added"))
            }
            Err(error) => self.complain(&format!("{name}: could not be added: {error}")),
        }
    }

    /// Takes out what the record says `init` added: each tool's entry, the
    /// hooks, Pi's extension, the plugins of OpenCode and Hermes Agent, and
    /// Kimi Code's hook. A tool the record does not name is not looked at,
    /// and of a tool it names, the adapter takes out the parts its note
    /// names. Answers whether everything went well.
    fn remove(&mut self, adapters: &[Box<dyn Adapter>]) -> io::Result<bool> {
        let recorded = match self.env.record().tools() {
            Ok(recorded) => recorded,
            Err(error) => {
                self.complain(&error.to_string())?;
                return Ok(false);
            }
        };
        if recorded.is_empty() {
            self.say(NOTHING_TO_REMOVE)?;
            return Ok(true);
        }
        let mut fine = true;
        let mut known = vec![
            claude_hooks::NAME,
            codex_hooks::NAME,
            antigravity_hooks::NAME,
            pi_extension::NAME,
            opencode_plugin::NAME,
            hermes_push::NAME,
            kimi_hooks::NAME,
        ];
        for adapter in adapters {
            let name = adapter.name();
            known.push(name);
            if recorded.iter().any(|tool| tool == name) {
                fine &= self.removed(name, adapter.unregister(self.env))?;
            }
        }
        if recorded.iter().any(|tool| tool == claude_hooks::NAME) {
            fine &= self.removed(claude_hooks::NAME, claude_hooks::remove(self.env))?;
        }
        if recorded.iter().any(|tool| tool == codex_hooks::NAME) {
            fine &= self.removed(codex_hooks::NAME, codex_hooks::remove(self.env))?;
        }
        if recorded.iter().any(|tool| tool == antigravity_hooks::NAME) {
            fine &= self.removed(antigravity_hooks::NAME, antigravity_hooks::remove(self.env))?;
        }
        if recorded.iter().any(|tool| tool == pi_extension::NAME) {
            fine &= self.removed(pi_extension::NAME, pi_extension::remove(self.env))?;
        }
        if recorded.iter().any(|tool| tool == opencode_plugin::NAME) {
            fine &= self.removed(opencode_plugin::NAME, opencode_plugin::remove(self.env))?;
        }
        if recorded.iter().any(|tool| tool == hermes_push::NAME) {
            fine &= self.removed(hermes_push::NAME, hermes_push::remove(self.env))?;
        }
        if recorded.iter().any(|tool| tool == kimi_hooks::NAME) {
            fine &= self.removed(kimi_hooks::NAME, kimi_hooks::remove(self.env))?;
        }
        // A name written by a handoff that knew a tool this one does not.
        for tool in recorded
            .iter()
            .filter(|tool| !known.contains(&tool.as_str()))
        {
            fine = false;
            self.complain(&format!(
                "{}: this handoff does not know the tool, and left what was added to it",
                plain(tool)
            ))?;
        }
        Ok(fine)
    }

    /// Says what became of taking one tool's entry out. Answers false when
    /// it failed.
    fn removed(&mut self, name: &str, outcome: Result<Change, AdapterError>) -> io::Result<bool> {
        match outcome {
            Ok(Change::Removed) => self.say(&format!("{name}: removed"))?,
            // Section 9: "`init --remove` puts it back in the place of what
            // `init` wrote".
            Ok(Change::PutBack) => self.say(&format!("{name}: removed. {PUT_BACK}"))?,
            Ok(Change::NothingToRemove) => {
                self.say(&format!("{name}: nothing to remove, it was gone already"))?;
            }
            Ok(Change::Manual(manual)) => {
                self.say(&format!("{name}: not removed: {}", manual.reason))?;
                self.by_hand(&manual)?;
            }
            Ok(
                Change::Added
                | Change::AlreadyRight
                | Change::Replaced
                | Change::ReplacedAfterBackup(_),
            ) => {
                self.complain(&format!("{name}: could not be removed"))?;
                return Ok(false);
            }
            Err(error) => {
                self.complain(&format!("{name}: could not be removed: {error}"))?;
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The answer to a question whose default is yes. `--yes` takes the
    /// default, and then nothing is asked. The end of the input is a no:
    /// only an answer is a yes (section 9, Rules: "only after asking").
    fn agrees(&mut self, question: &str, yes: bool) -> io::Result<bool> {
        if yes {
            return Ok(true);
        }
        terminal::confirm_default_yes(&one_line(question), self.input, self.out)
    }

    /// One line of a result.
    fn say(&mut self, line: &str) -> io::Result<()> {
        writeln!(self.out, "{}", one_line(line))?;
        self.out.flush()
    }

    /// One line about what went wrong, on standard error.
    fn complain(&mut self, line: &str) -> io::Result<()> {
        writeln!(self.err, "{}", one_line(line))?;
        self.err.flush()
    }

    /// What the person does by hand: where, and the entry to paste or the
    /// command to run, which may be several lines.
    fn by_hand(&mut self, manual: &Manual) -> io::Result<()> {
        self.say(&format!("  By hand, for {}:", manual.place))?;
        for line in manual.entry.lines() {
            self.say(&format!("    {line}"))?;
        }
        Ok(())
    }
}

/// What `init` says after it wrote Codex's hooks (section 10, Notices, item
/// 4: "Codex runs a hook only after the person has trusted it, with
/// `/hooks` in Codex").
const CODEX_TRUST: &str = "Codex runs them only after you trust them, with /hooks in Codex";

/// What `init` says after it installed Hermes Agent's plugin: Hermes loads
/// its plugins when it starts (section 10, Notices, item 8).
const HERMES_LOADS: &str = "Hermes Agent loads it the next time it starts";

/// What `init --remove` says of an entry or a skill of the person's own
/// that `init` had replaced (section 9, Agent tool adapters).
const PUT_BACK: &str = "What `handoff init` had replaced there is back in its place";

/// The sentence that names the backups which hold what was replaced.
fn kept_in(backups: &[PathBuf]) -> String {
    let names: Vec<String> = backups
        .iter()
        .map(|backup| backup.display().to_string())
        .collect();
    let word = if names.len() == 1 {
        "backup"
    } else {
        "backups"
    };
    format!(
        "What was there is kept in the {word} {}",
        names.join(" and ")
    )
}

/// What showed that a tool is present, for the list.
fn found_by(detection: &Detection) -> String {
    match detection {
        Detection::Command(path) => format!(", by its command {}", path.display()),
        Detection::Folder(path) => format!(", by its folder {}", path.display()),
        Detection::Absent => String::new(),
    }
}

// ----- The daemon -----

/// Starts the daemon and waits until others can send to this device. When
/// that does not happen in time, setup is complete all the same: the daemon
/// keeps trying, and any later command starts it again.
async fn start_daemon(home: &Home) -> Result<(), Failure> {
    let reachable = match DaemonClient::connect(home).await {
        Ok(mut daemon) => wait_until_reachable(&mut daemon, REACHABLE_WAIT).await,
        Err(error) => Err(error),
    };
    match reachable {
        Ok(true) => print("The daemon is running, and this device can receive messages.\n"),
        Ok(false) => print(
            "Setup is complete. The daemon has not put this device's keys on the hub yet, and \
             keeps trying.\n",
        ),
        Err(error) => {
            complain(&error.to_string());
            print("Setup is complete. The daemon is not running: any handoff command starts it.\n")
        }
    }
}

/// Asks the daemon for its status until it reports that this device's
/// pre-keys are on the hub (section 6, "Keeping pre-keys stocked"), or
/// until `limit` has passed. Answers whether it became reachable.
pub async fn wait_until_reachable(
    daemon: &mut DaemonClient,
    limit: Duration,
) -> Result<bool, ClientError> {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let status: StatusInfo = daemon.call(Call::Status).await?;
        if status.reachable {
            return Ok(true);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(STATUS_EVERY).await;
    }
}

/// The fixed path of the installed binary: `bin/handoff` in the folder.
fn installed_binary(home: &Home) -> PathBuf {
    home.bin_dir().join(BINARY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::{default_home_in, home_in, names_in};

    /// Section 9: "`init` says so and names the backup that holds it." Pi
    /// can name two: one for its servers and one for the skill.
    #[test]
    fn the_line_names_every_backup_that_holds_what_was_replaced() {
        assert_eq!(
            kept_in(&[PathBuf::from("/h/.cursor/mcp.json.handoff-backup")]),
            "What was there is kept in the backup /h/.cursor/mcp.json.handoff-backup"
        );
        assert_eq!(
            kept_in(&[
                PathBuf::from("/h/mcp.json.handoff-backup"),
                PathBuf::from("/h/SKILL.md.handoff-backup"),
            ]),
            "What was there is kept in the backups /h/mcp.json.handoff-backup and \
             /h/SKILL.md.handoff-backup"
        );
    }

    #[test]
    fn a_handle_is_asked_for_until_it_is_one() {
        let mut output = Vec::new();
        let handle = ask_handle(&mut "Finley\nab\nfinley\n".as_bytes(), &mut output).unwrap();
        assert_eq!(handle.as_str(), "finley");
        let shown = String::from_utf8(output).unwrap();
        assert_eq!(shown.matches("Handle: ").count(), 3, "{shown}");
        assert_eq!(shown.matches(HANDLE_RULE).count(), 2, "{shown}");
    }

    #[test]
    fn a_handle_that_never_comes_is_an_error_not_a_loop() {
        let mut output = Vec::new();
        // The end of input answers every question with nothing.
        let failure = ask_handle(&mut "".as_bytes(), &mut output).unwrap_err();
        assert!(
            failure.message().contains("3 to 32 characters"),
            "{failure:?}"
        );
        let shown = String::from_utf8(output).unwrap();
        assert_eq!(shown.matches("Handle: ").count(), TRIES, "{shown}");
    }

    #[test]
    fn the_device_name_defaults_to_the_host_name() {
        let mut output = Vec::new();
        let name = ask_device_name("macbook", &mut "\n".as_bytes(), &mut output).unwrap();
        assert_eq!(name, "macbook");
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "Device name [macbook]: "
        );

        let name =
            ask_device_name("macbook", &mut "build server\n".as_bytes(), &mut Vec::new()).unwrap();
        assert_eq!(name, "build server");

        let long = "x".repeat(65);
        let mut output = Vec::new();
        let name = ask_device_name(
            "macbook",
            &mut format!("{long}\nshort\n").as_bytes(),
            &mut output,
        )
        .unwrap();
        assert_eq!(name, "short");
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains(DEVICE_NAME_RULE)
        );
    }

    #[test]
    fn a_host_name_is_made_a_device_name() {
        assert_eq!(device_name_from("Mac-6573.local\n"), "Mac-6573.local");
        assert_eq!(device_name_from("  build\tserver \n"), "build server");
        assert_eq!(device_name_from("a\u{1b}[31mb\u{2028}c"), "a [31mb c");
        // Section 4: a device name holds no direction control.
        assert_eq!(device_name_from("mac\u{202E}koob"), "mackoob");
        assert_eq!(
            device_name_from("\u{2066}mac\u{2069}\u{202A}\u{202C}"),
            "mac"
        );
        assert_eq!(device_name_from("\u{2067}\u{2069}"), "device");
        assert_eq!(device_name_from(""), "device");
        assert_eq!(device_name_from("\n\u{7}  "), "device");
        let long = device_name_from(&"é".repeat(200));
        assert_eq!(long.chars().count(), 64);
        // A cut that would end in a space does not.
        let cut = device_name_from(&format!("{} tail", "x".repeat(63)));
        assert_eq!(cut, "x".repeat(63));
        for name in ["Mac-6573.local", &long, &cut, "device"] {
            assert!(is_device_name(name), "{name:?}");
        }
        // Whatever this machine reports gives a valid name.
        assert!(is_device_name(&default_device_name()));
    }

    #[test]
    fn a_handle_that_starts_with_a_hyphen_is_asked_for_again() {
        // Section 4: a handle starts with a letter or a digit.
        let mut output = Vec::new();
        let handle = ask_handle(&mut "-abc\n---\nabc-\n".as_bytes(), &mut output).unwrap();
        assert_eq!(handle.as_str(), "abc-");
        let shown = String::from_utf8(output).unwrap();
        assert_eq!(shown.matches(HANDLE_RULE).count(), 2, "{shown}");
        assert!(HANDLE_RULE.contains("starts with a letter or a digit"));
    }

    #[test]
    fn a_device_name_with_a_direction_control_is_asked_for_again() {
        let mut output = Vec::new();
        let name = ask_device_name(
            "macbook",
            &mut "mac\u{202E}book\n\u{2066}mac\u{2069}\nmac book\n".as_bytes(),
            &mut output,
        )
        .unwrap();
        assert_eq!(name, "mac book");
        let shown = String::from_utf8(output).unwrap();
        assert_eq!(shown.matches(DEVICE_NAME_RULE).count(), 2, "{shown}");
        assert!(DEVICE_NAME_RULE.contains("no direction controls"));
    }

    /// A list the hub could give for an account with two devices.
    fn two_devices() -> DeviceList {
        use handoff_core::devicelist::Device;
        use handoff_core::encoding::B64;
        use handoff_core::ids::DeviceId;
        use handoff_core::keys::SigningKey;
        use handoff_core::time::Timestamp;

        let device = |id: &str, name: &str, added_at: &str| Device {
            id: DeviceId::parse(id).unwrap(),
            name: name.to_owned(),
            sign_pk: SigningKey::generate().verifying_key(),
            box_pk: B64(vec![5; 33]),
            added_at: Timestamp::parse(added_at).unwrap(),
        };
        DeviceList::first(
            Handle::parse("finley").unwrap(),
            AccountKey::generate().verifying_key(),
            vec![
                device("dev_7k2m9q4x1c8p", "macbook", "2026-11-23T10:00:00Z"),
                device("dev_a1b2c3d4e5f6", "build server", "2026-11-30T23:59:59Z"),
            ],
            Timestamp::parse("2026-11-30T23:59:59Z").unwrap(),
        )
    }

    #[test]
    fn the_devices_are_listed_with_name_id_and_day_before_the_question() {
        let mut output = Vec::new();
        let answer = ask_to_add(&two_devices(), &mut "y\n".as_bytes(), &mut output).unwrap();
        assert!(answer);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "Devices on the account, as the hub gave them:\n\
             macbook  dev_7k2m9q4x1c8p  added 2026-11-23\n\
             build server  dev_a1b2c3d4e5f6  added 2026-11-30\n\
             These devices stay on the account. Add this one? [y/N] "
        );
    }

    #[test]
    fn only_y_or_yes_adds_the_device() {
        let list = two_devices();
        for yes in ["y\n", "Y\n", "yes\n", "YES\n", " yes \n"] {
            assert!(
                ask_to_add(&list, &mut yes.as_bytes(), &mut Vec::new()).unwrap(),
                "{yes:?}"
            );
        }
        // The default is no: an empty line, the end of the input, and
        // anything that is not a yes.
        for no in [
            "\n", "", "n\n", "no\n", "ok\n", "add\n", "yep\n", "1\n", "true\n",
        ] {
            assert!(
                !ask_to_add(&list, &mut no.as_bytes(), &mut Vec::new()).unwrap(),
                "{no:?}"
            );
        }
    }

    #[test]
    fn a_list_without_devices_says_so_and_a_name_cannot_change_the_listing() {
        let mut list = two_devices();
        list.devices.clear();
        assert_eq!(
            devices_before(&list),
            "Devices on the account, as the hub gave them:\nNo devices.\n"
        );

        // A name is the text of whoever signed the list. It stays on its
        // line and moves no cursor.
        let mut list = two_devices();
        list.devices[0].name = "x\u{1b}[2J\ny".to_owned();
        let shown = devices_before(&list);
        assert_eq!(shown.lines().count(), 3, "{shown:?}");
        assert!(
            !shown.chars().any(|ch| ch.is_control() && ch != '\n'),
            "{shown:?}"
        );
    }

    #[test]
    fn what_is_said_after_a_no_names_where_a_device_is_revoked_from() {
        // Section 9, `init`: nothing was published, no device was added, and
        // a device that should not be there is revoked from a device the
        // person trusts.
        assert!(NOT_ADDED.contains("Nothing was published"));
        assert!(NOT_ADDED.contains("not added"));
        assert!(NOT_ADDED.contains("revoked from a device you trust"));
        assert!(NOT_ADDED.contains("handoff devices revoke"));
        assert!(NOT_ADDED.ends_with('\n'));
        assert_eq!(
            format!("{ADD_QUESTION} [y/N]"),
            "These devices stay on the account. Add this one? [y/N]"
        );
    }

    #[test]
    fn the_sentences_with_the_key_say_what_section_4_says() {
        assert!(KEY_SENTENCES.contains("only this once"));
        assert!(KEY_SENTENCES.contains("stored nowhere"));
        assert!(KEY_SENTENCES.contains("add a device"));
        assert!(KEY_SENTENCES.contains("revoke"));
        assert_eq!(KEY_SENTENCES.lines().count(), 2);
    }

    /// A stand-in for the running executable.
    fn executable_in(dir: &Path, content: &[u8]) -> PathBuf {
        let path = dir.join("downloaded-handoff");
        fs::write(&path, content).unwrap();
        path
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn the_command_is_copied_to_the_fixed_path_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let executable = executable_in(dir.path(), b"the binary");
        let target = installed_binary(&home);

        let report = install(&home, &executable, None);
        assert_eq!(report.warnings, Vec::<String>::new());
        assert_eq!(
            report.lines,
            [format!("Installed handoff at {}", target.display())]
        );
        assert_eq!(fs::read(&target).unwrap(), b"the binary");
        assert_eq!(target, home.root().join("bin").join(BINARY));
        #[cfg(unix)]
        {
            assert_eq!(mode_of(&target), 0o755);
            assert_eq!(mode_of(&home.bin_dir()), 0o700);
        }
        assert_eq!(
            names_in(&home.bin_dir()),
            [BINARY],
            "no temporary file is left"
        );

        // A newer binary replaces it.
        fs::write(&executable, b"a newer binary").unwrap();
        let report = install(&home, &executable, None);
        assert_eq!(report.warnings, Vec::<String>::new());
        assert_eq!(fs::read(&target).unwrap(), b"a newer binary");
        assert_eq!(names_in(&home.bin_dir()), [BINARY]);
    }

    #[test]
    fn the_installed_binary_is_not_copied_onto_itself() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let executable = executable_in(dir.path(), b"the binary");
        install(&home, &executable, None);
        let target = installed_binary(&home);

        // `~/.handoff/bin/handoff init` runs the installed file itself.
        let report = install(&home, &target, None);
        assert_eq!(report.warnings, Vec::<String>::new());
        assert_eq!(
            report.lines,
            [format!("handoff is installed at {}", target.display())]
        );
        assert_eq!(fs::read(&target).unwrap(), b"the binary");
    }

    #[test]
    fn a_copy_that_fails_is_said_and_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let missing = dir.path().join("no-such-executable");

        let report = install(&home, &missing, None);
        assert_eq!(report.lines, Vec::<String>::new());
        assert_eq!(report.warnings.len(), 1, "{report:?}");
        assert!(report.warnings[0].contains("could not install handoff"));
        assert!(!installed_binary(&home).exists());
        assert_eq!(names_in(&home.bin_dir()), Vec::<String>::new());
    }

    #[test]
    fn with_handoff_home_set_nothing_outside_the_folder_is_touched() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        let executable = executable_in(dir.path(), b"the binary");
        // A `~/.local/bin` that is on the PATH, beside the folder.
        let local_bin = dir.path().join(".local").join("bin");
        fs::create_dir_all(&local_bin).unwrap();
        let path = std::env::join_paths([local_bin.as_path()]).unwrap();

        let report = install(&home, &executable, Some(&path));
        assert_eq!(report.lines.len(), 1, "{report:?}");
        assert_eq!(names_in(&local_bin), Vec::<String>::new());
        assert!(!report.lines.iter().any(|line| line.contains("PATH")));
    }

    #[cfg(unix)]
    #[test]
    fn the_default_folder_is_linked_from_local_bin_when_that_is_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        let executable = executable_in(dir.path(), b"the binary");
        let local_bin = dir.path().join(".local").join("bin");
        fs::create_dir_all(&local_bin).unwrap();
        let path = std::env::join_paths([Path::new("/usr/bin"), local_bin.as_path()]).unwrap();
        let target = installed_binary(&home);
        let link = local_bin.join("handoff");

        let report = install(&home, &executable, Some(&path));
        assert_eq!(report.warnings, Vec::<String>::new());
        assert_eq!(
            report.lines,
            [
                format!("Installed handoff at {}", target.display()),
                format!("Linked {} to it", link.display()),
            ]
        );
        assert_eq!(fs::read_link(&link).unwrap(), target);
        assert_eq!(fs::read(&link).unwrap(), b"the binary");

        // Again: the link is there, and nothing is said about it.
        let report = install(&home, &executable, Some(&path));
        assert_eq!(report.lines.len(), 1, "{report:?}");
        assert_eq!(fs::read_link(&link).unwrap(), target);
        assert_eq!(names_in(&local_bin), ["handoff"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_points_elsewhere_is_replaced_and_a_file_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        let executable = executable_in(dir.path(), b"the binary");
        let local_bin = dir.path().join(".local").join("bin");
        fs::create_dir_all(&local_bin).unwrap();
        let path = std::env::join_paths([local_bin.as_path()]).unwrap();
        let target = installed_binary(&home);
        let link = local_bin.join("handoff");

        std::os::unix::fs::symlink(dir.path().join("an-older-install"), &link).unwrap();
        let report = install(&home, &executable, Some(&path));
        assert_eq!(report.warnings, Vec::<String>::new());
        assert_eq!(fs::read_link(&link).unwrap(), target);
        assert_eq!(
            names_in(&local_bin),
            ["handoff"],
            "no temporary link is left"
        );

        // Somebody's own file with that name is not ours to replace.
        fs::remove_file(&link).unwrap();
        fs::write(&link, b"somebody's own handoff").unwrap();
        let report = install(&home, &executable, Some(&path));
        assert_eq!(report.warnings, Vec::<String>::new());
        assert_eq!(fs::read(&link).unwrap(), b"somebody's own handoff");
        assert!(
            report
                .lines
                .iter()
                .any(|line| line.contains("left as it is")),
            "{report:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn without_local_bin_on_the_path_the_line_for_the_path_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let home = default_home_in(dir.path());
        let executable = executable_in(dir.path(), b"the binary");
        let local_bin = dir.path().join(".local").join("bin");
        fs::create_dir_all(&local_bin).unwrap();

        // The directory exists and is not on the PATH.
        let path = std::env::join_paths([Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
        let report = install(&home, &executable, Some(&path));
        assert_eq!(report.warnings, Vec::<String>::new());
        assert_eq!(
            report.lines[1],
            "To run handoff from anywhere, add this line to your shell profile: \
             export PATH=\"$HOME/.handoff/bin:$PATH\""
        );
        assert_eq!(report.lines.len(), 2);
        assert_eq!(names_in(&local_bin), Vec::<String>::new());

        // It is on the PATH and does not exist: nothing is created there.
        fs::remove_dir(&local_bin).unwrap();
        let path = std::env::join_paths([local_bin.as_path()]).unwrap();
        let report = install(&home, &executable, Some(&path));
        assert!(report.lines[1].contains("export PATH="), "{report:?}");
        assert!(!local_bin.exists());

        // No PATH at all.
        let report = install(&home, &executable, None);
        assert!(report.lines[1].contains("export PATH="), "{report:?}");

        // The folder's own bin is on the PATH already: nothing to add.
        let path = std::env::join_paths([home.bin_dir()]).unwrap();
        let report = install(&home, &executable, Some(&path));
        assert_eq!(report.lines.len(), 1, "{report:?}");
    }

    // ----- Agent tools -----

    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::adapters::{Commands, Note, Output, Record, Verification};

    /// A machine without any command on its `PATH`.
    struct NoCommands;

    impl Commands for NoCommands {
        fn find(&self, _name: &str) -> Option<PathBuf> {
            None
        }

        fn run(&self, _name: &str, _args: &[String]) -> io::Result<Output> {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }

    /// An `Env` whose home directory is `dir`, with its record beside it.
    fn env_in(dir: &Path) -> Env {
        let home = dir.join("user");
        fs::create_dir_all(&home).unwrap();
        Env::new(
            home,
            Record::at(dir.join("adapters.json")),
            Box::new(|_| None),
            Box::new(NoCommands),
        )
    }

    fn launch() -> Launch {
        Launch {
            command: "/home/me/.handoff/bin/handoff".to_owned(),
            args: vec!["mcp".to_owned()],
            env: Vec::new(),
        }
    }

    type Answer = Box<dyn Fn() -> Result<Change, AdapterError> + Send + Sync>;

    /// A tool that answers what a test tells it to, and counts its calls.
    struct Tool {
        name: &'static str,
        present: bool,
        register: Answer,
        unregister: Answer,
        registered: AtomicUsize,
        unregistered: AtomicUsize,
    }

    impl Tool {
        fn answering(
            name: &'static str,
            register: impl Fn() -> Result<Change, AdapterError> + Send + Sync + 'static,
        ) -> Box<dyn Adapter> {
            Box::new(Self {
                name,
                present: true,
                register: Box::new(register),
                unregister: Box::new(|| Ok(Change::Removed)),
                registered: AtomicUsize::new(0),
                unregistered: AtomicUsize::new(0),
            })
        }
    }

    impl Adapter for Tool {
        fn name(&self) -> &'static str {
            self.name
        }

        fn detect(&self, _env: &Env) -> Detection {
            if self.present {
                // One text, so that it is shown the same on every system.
                Detection::Folder(PathBuf::from(format!("/home/me/{}", self.name)))
            } else {
                Detection::Absent
            }
        }

        fn register(&self, _env: &Env, _launch: &Launch) -> Result<Change, AdapterError> {
            self.registered.fetch_add(1, Ordering::SeqCst);
            (self.register)()
        }

        fn unregister(&self, _env: &Env) -> Result<Change, AdapterError> {
            self.unregistered.fetch_add(1, Ordering::SeqCst);
            (self.unregister)()
        }

        fn verify(&self, _env: &Env, _launch: &Launch) -> Verification {
            Verification::Unknown("the test does not ask".to_owned())
        }
    }

    /// Runs one step with these answers typed, and returns its result with
    /// what it wrote to standard output and to standard error.
    fn step<T>(
        env: &Env,
        typed: &str,
        run: impl FnOnce(&mut AgentTools<'_>) -> io::Result<T>,
    ) -> (T, String, String) {
        let launch = launch();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let notices = env
            .home()
            .join("no-handoff-folder")
            .join("state")
            .join("notices");
        let result = run(&mut AgentTools {
            env,
            launch: &launch,
            notices: &notices,
            input: &mut typed.as_bytes(),
            out: &mut out,
            err: &mut err,
        })
        .unwrap();
        (
            result,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    /// Section 9, Rules: `init` registers "only after asking". With a no,
    /// no adapter is asked to register anything.
    #[test]
    fn nothing_is_registered_before_the_answer_or_after_a_no() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let tools = vec![Tool::answering("Cursor", move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(Change::Added)
        })];

        let (registered, out, err) =
            step(&env, "n\n", |tools_step| tools_step.register(&tools, false));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(registered, Vec::<&str>::new());
        assert_eq!(
            out,
            format!(
                "{TOOLS_FOUND}\n  Cursor, by its folder /home/me/Cursor\nRegister handoff with \
                 it? [Y/n] {NOTHING_REGISTERED}\n"
            )
        );
        assert_eq!(err, "");

        // A yes, and the default.
        for typed in ["y\n", "\n"] {
            let before = calls.load(Ordering::SeqCst);
            let (registered, out, _) =
                step(&env, typed, |tools_step| tools_step.register(&tools, false));
            assert_eq!(calls.load(Ordering::SeqCst), before + 1, "{typed:?}");
            assert!(out.ends_with("[Y/n] Cursor: registered\n"), "{out:?}");
            assert_eq!(registered, ["Cursor"]);
        }
        // `--yes` takes the default without asking.
        let (registered, out, _) =
            step(&env, "n\n", |tools_step| tools_step.register(&tools, true));
        assert!(!out.contains("[Y/n]"), "{out:?}");
        assert_eq!(registered, ["Cursor"]);
        assert!(out.ends_with("Cursor: registered\n"), "{out:?}");
    }

    /// Section 9, Rules: "only after asking". An input that ended, as after
    /// Ctrl-D or when the terminal went away, gave no answer: nothing is
    /// registered and no hook is added.
    #[test]
    fn the_end_of_input_is_no_answer_to_either_question() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let tools = vec![Tool::answering("Cursor", move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(Change::Added)
        })];
        let (registered, out, err) =
            step(&env, "", |tools_step| tools_step.register(&tools, false));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no answer is not a yes");
        assert_eq!(registered, Vec::<&str>::new());
        assert!(
            out.ends_with(&format!("[Y/n] {NOTHING_REGISTERED}\n")),
            "{out:?}"
        );
        assert_eq!(err, "");

        // The hooks: offered only once Claude Code is registered.
        let claude = dir.path().join("user").join(".claude");
        fs::create_dir(&claude).unwrap();
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_hooks(false, &[Codex.name()])
        });
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        let claude_name = ClaudeCode.name();
        let ((), out, err) = step(&env, "", |tools_step| {
            tools_step.offer_hooks(false, &[claude_name])
        });
        assert!(
            out.ends_with(&format!("[Y/n] {}: not added\n", claude_hooks::NAME)),
            "{out:?}"
        );
        assert_eq!(err, "");
        assert_eq!(names_in(&claude), Vec::<String>::new(), "no settings");
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());

        // An empty line is the default, and the default is yes.
        let ((), out, _) = step(&env, "\n", |tools_step| {
            tools_step.offer_hooks(false, &[claude_name])
        });
        assert!(
            out.contains(&format!("[Y/n] {}: added to ", claude_hooks::NAME)),
            "{out:?}"
        );
        assert_eq!(names_in(&claude), ["settings.json"]);
    }

    /// Section 9: "`init` asks about Codex's hooks as it asks about Claude
    /// Code's, after it registered with Codex, and with yes as the default
    /// answer." Section 10, item 4: after it writes them, it says that Codex
    /// runs them only after the person trusts them.
    #[cfg(not(windows))]
    #[test]
    fn the_codex_hooks_are_offered_once_codex_is_registered() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let codex = Codex.name();
        let file = codex_hooks::hooks_file(&env).unwrap();
        let question = format!(
            "Add hooks to Codex that tell a session about new messages, in {}? [Y/n] ",
            file.display()
        );

        // Not registered with Codex in this run: no question, nothing done.
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_codex_hooks(false, &["Cursor"])
        });
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        let ((), out, _) = step(&env, "", |tools_step| {
            tools_step.offer_codex_hooks(true, &[])
        });
        assert_eq!(out, "");

        // A no, and an input that ended, add nothing.
        for typed in ["n\n", "no\n", ""] {
            let ((), out, err) = step(&env, typed, |tools_step| {
                tools_step.offer_codex_hooks(false, &[codex])
            });
            assert_eq!(out, format!("{question}{}: not added\n", codex_hooks::NAME));
            assert_eq!(err, "");
            assert!(!file.exists(), "{typed:?}");
        }
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());

        // The default is yes. The hooks are written, and the trust is said.
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_codex_hooks(false, &[codex])
        });
        assert_eq!(
            out,
            format!(
                "{question}Codex hooks: added to {}\nCodex hooks: Codex runs them only after you \
                 trust them, with /hooks in Codex\n",
                file.display()
            )
        );
        assert_eq!(err, "");
        let written = fs::read_to_string(&file).unwrap();
        assert_eq!(
            written
                .matches("\"/home/me/.handoff/bin/handoff notify --for codex\"")
                .count(),
            2,
            "{written}"
        );
        assert_eq!(env.record().tools().unwrap(), [codex_hooks::NAME]);

        // `--yes` takes the default without asking. Hooks that are there
        // already are not written again, and nothing is said of trust.
        let ((), out, _) = step(&env, "n\n", |tools_step| {
            tools_step.offer_codex_hooks(true, &[codex])
        });
        assert_eq!(out, "Codex hooks: already there\n");
        assert_eq!(fs::read_to_string(&file).unwrap(), written);
    }

    /// Section 9: "It asks about Antigravity's hooks in the same way, after
    /// it registered with Antigravity." Section 10, item 5, says nothing of
    /// trust, and nothing is said of it.
    #[cfg(not(windows))]
    #[test]
    fn the_antigravity_hook_is_offered_once_antigravity_is_registered() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        fs::create_dir_all(dir.path().join("user").join(".gemini")).unwrap();
        let antigravity = Antigravity.name();
        let file = antigravity_hooks::hooks_file(&env);
        let question = format!(
            "Add hooks to Antigravity that tell a session about new messages, in {}? [Y/n] ",
            file.display()
        );

        // Not registered with Antigravity in this run: no question.
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_antigravity_hooks(false, &[Codex.name()])
        });
        assert_eq!((out.as_str(), err.as_str()), ("", ""));

        // A no adds nothing.
        let ((), out, _) = step(&env, "n\n", |tools_step| {
            tools_step.offer_antigravity_hooks(false, &[antigravity])
        });
        assert_eq!(
            out,
            format!("{question}{}: not added\n", antigravity_hooks::NAME)
        );
        assert!(!file.exists());

        // The default is yes.
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_antigravity_hooks(false, &[antigravity])
        });
        assert_eq!(
            out,
            format!("{question}Antigravity hooks: added to {}\n", file.display())
        );
        assert_eq!(err, "");
        let written = fs::read_to_string(&file).unwrap();
        assert_eq!(
            written
                .matches("\"/home/me/.handoff/bin/handoff notify --for antigravity\"")
                .count(),
            2,
            "{written}"
        );
        assert_eq!(env.record().tools().unwrap(), [antigravity_hooks::NAME]);

        // `--yes` takes the default without asking.
        let ((), out, _) = step(&env, "n\n", |tools_step| {
            tools_step.offer_antigravity_hooks(true, &[antigravity])
        });
        assert_eq!(out, "Antigravity hooks: already there\n");
    }

    /// Section 9: "It asks about Kimi Code's hook in the same way": only
    /// when Kimi Code is present, with yes as the default, and an input that
    /// ended is no answer.
    #[cfg(unix)]
    #[test]
    fn kimi_codes_hook_is_offered_when_kimi_code_is_registered_and_added_after_a_yes() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let kimi_name = KimiCode.name();
        let ((), out, err) = step(&env, "", |tools_step| {
            tools_step.offer_kimi_hook(false, &[])
        });
        assert_eq!(
            (out.as_str(), err.as_str()),
            ("", ""),
            "Kimi Code is not registered"
        );

        let kimi = dir.path().join("user").join(".kimi-code");
        fs::create_dir(&kimi).unwrap();
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_kimi_hook(false, &[Codex.name()])
        });
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        let ((), out, err) = step(&env, "", |tools_step| {
            tools_step.offer_kimi_hook(false, &[kimi_name])
        });
        assert!(
            out.ends_with(&format!("[Y/n] {}: not added\n", kimi_hooks::NAME)),
            "{out:?}"
        );
        assert_eq!(err, "");
        assert_eq!(names_in(&kimi), Vec::<String>::new(), "no configuration");
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());

        let ((), out, _) = step(&env, "\n", |tools_step| {
            tools_step.offer_kimi_hook(false, &[kimi_name])
        });
        let file = kimi.join("config.toml");
        assert!(
            out.starts_with(&format!(
                "Add a hook to Kimi Code that tells a session about new messages, in {}? [Y/n] ",
                file.display()
            )),
            "{out:?}"
        );
        assert!(
            out.ends_with(&format!(
                "{}: added to {}\n",
                kimi_hooks::NAME,
                file.display()
            )),
            "{out:?}"
        );
        assert_eq!(names_in(&kimi), ["config.toml"]);
        assert_eq!(env.record().tools().unwrap(), [kimi_hooks::NAME]);

        // `--yes` takes the default, and a second time it is there already.
        let ((), out, _) = step(&env, "n\n", |tools_step| {
            tools_step.offer_kimi_hook(true, &[kimi_name])
        });
        assert_eq!(out, format!("{}: already there\n", kimi_hooks::NAME));

        // `init --remove` takes it out, and the file `init` created goes.
        let ((), out, err) = step(&env, "", |tools_step| {
            tools_step.remove(&[]).map(|fine| assert!(fine))
        });
        assert_eq!(out, format!("{}: removed\n", kimi_hooks::NAME));
        assert_eq!(err, "");
        assert_eq!(names_in(&kimi), Vec::<String>::new());
    }

    #[test]
    fn a_tool_that_is_not_present_is_neither_listed_nor_registered() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let absent = Box::new(Tool {
            name: "Amp",
            present: false,
            register: Box::new(|| panic!("a tool that is not there is not registered")),
            unregister: Box::new(|| Ok(Change::NothingToRemove)),
            registered: AtomicUsize::new(0),
            unregistered: AtomicUsize::new(0),
        });
        let tools: Vec<Box<dyn Adapter>> = vec![absent];
        // Nothing is said and nothing is asked: the input is not read.
        let (registered, out, err) =
            step(&env, "", |tools_step| tools_step.register(&tools, false));
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        assert_eq!(registered, Vec::<&str>::new());

        let tools: Vec<Box<dyn Adapter>> = vec![
            Tool::answering("Cursor", || Ok(Change::AlreadyRight)),
            Box::new(Tool {
                name: "Amp",
                present: false,
                register: Box::new(|| panic!("a tool that is not there is not registered")),
                unregister: Box::new(|| Ok(Change::NothingToRemove)),
                registered: AtomicUsize::new(0),
                unregistered: AtomicUsize::new(0),
            }),
        ];
        let (registered, out, _) = step(&env, "", |tools_step| tools_step.register(&tools, true));
        assert_eq!(
            out,
            format!(
                "{TOOLS_FOUND}\n  Cursor, by its folder /home/me/Cursor\nCursor: already \
                 registered\n"
            )
        );
        assert_eq!(registered, ["Cursor"], "registered already counts");
    }

    /// What a tool's command said, and what its file holds, is someone
    /// else's text. Nothing of it starts a line of its own or reaches the
    /// terminal as a control character.
    #[test]
    fn what_a_tool_says_stays_on_its_line_and_holds_no_control_characters() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let tools = vec![
            Tool::answering("Cursor", || {
                Ok(Change::Manual(Manual {
                    place: "a file\nPi: registered".to_owned(),
                    reason: "it is odd\r\nAmp: registered\u{1b}[2J".to_owned(),
                    entry: "first\u{7} line\nsecond\u{1b}[1A line".to_owned(),
                }))
            }),
            Tool::answering("Codex", || {
                Err(AdapterError::Failed {
                    command: "codex mcp add".to_owned(),
                    status: Some(1),
                    message: "no\nGrok Build: registered\u{1b}[2K".to_owned(),
                })
            }),
            // An answer `register` never gives is a failure, not a success.
            Tool::answering("Amp", || Ok(Change::Removed)),
        ];
        let (registered, out, err) = step(&env, "", |tools_step| tools_step.register(&tools, true));
        // A tool left to the person, or one that failed, is not registered.
        assert_eq!(registered, Vec::<&str>::new());
        for text in [&out, &err] {
            assert!(
                !text.chars().any(|ch| ch.is_control() && ch != '\n'),
                "{text:?}"
            );
            for line in text.lines() {
                assert!(!line.ends_with(": registered"), "{line:?} in {text:?}");
            }
        }
        assert!(
            out.contains(
                "Cursor: not registered: it is odd  Amp: registered [2J\n  By hand, for a file \
                 Pi: registered:\n    first  line\n    second [1A line\n"
            ),
            "{out:?}"
        );
        assert_eq!(
            err,
            "Codex: could not be registered: `codex mcp add` failed: no Grok Build: registered \
             [2K\nAmp: could not be registered\n"
        );
        // The person is left the entry to paste for what failed.
        assert!(
            out.ends_with(&format!(
                "{FOR_WHAT_FAILED}\n{}",
                adapters::printed_for(&launch())
            )),
            "{out:?}"
        );
    }

    /// `init --remove` takes out what the record names, in the order of the
    /// table, and leaves a tool the record does not name alone.
    #[test]
    fn only_what_the_record_names_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let tool = |name: &'static str, unregister: Answer| Tool {
            name,
            present: true,
            register: Box::new(|| Ok(Change::Added)),
            unregister,
            registered: AtomicUsize::new(0),
            unregistered: AtomicUsize::new(0),
        };
        let not_recorded = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = not_recorded.clone();
        let tools: Vec<Box<dyn Adapter>> = vec![
            Box::new(tool("Codex", Box::new(|| Ok(Change::Removed)))),
            Box::new(tool(
                "Cursor",
                Box::new(move || {
                    counted.fetch_add(1, Ordering::SeqCst);
                    Ok(Change::Removed)
                }),
            )),
            Box::new(tool("Amp", Box::new(|| Ok(Change::NothingToRemove)))),
            Box::new(tool(
                "Pi",
                Box::new(|| {
                    Err(AdapterError::NotRun {
                        program: "pi".to_owned(),
                        source: io::Error::new(io::ErrorKind::NotFound, "it is not on the PATH"),
                    })
                }),
            )),
        ];

        // An empty record: nothing is removed, and that is fine.
        let (fine, out, err) = step(&env, "", |tools_step| tools_step.remove(&tools));
        assert!(fine);
        assert_eq!(out, format!("{NOTHING_TO_REMOVE}\n"));
        assert_eq!(err, "");

        for name in ["Pi", "Amp", "Codex", "Zed"] {
            env.record().put(name, &Note::new()).unwrap();
        }
        let (fine, out, err) = step(&env, "", |tools_step| tools_step.remove(&tools));
        assert!(!fine, "one could not be removed");
        assert_eq!(
            out,
            "Codex: removed\nAmp: nothing to remove, it was gone already\n"
        );
        assert_eq!(
            err,
            "Pi: could not be removed: could not run `pi`: it is not on the PATH\nZed: this \
             handoff does not know the tool, and left what was added to it\n"
        );
        assert_eq!(
            not_recorded.load(Ordering::SeqCst),
            0,
            "Cursor is not in the record, so its entry is not `init`'s to remove"
        );
        // No hooks are in the record, so the settings were not looked at.
        assert!(!dir.path().join("user").join(".claude").exists());
    }

    /// Section 9: "The record keeps what was replaced, and `init --remove`
    /// puts it back in the place of what `init` wrote." `init --remove` says
    /// so, and it is no failure. An answer `unregister` never gives is one.
    #[test]
    fn init_remove_says_that_it_put_back_what_init_had_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let tool = |name: &'static str, unregister: Answer| Tool {
            name,
            present: true,
            register: Box::new(|| Ok(Change::Added)),
            unregister,
            registered: AtomicUsize::new(0),
            unregistered: AtomicUsize::new(0),
        };
        let tools: Vec<Box<dyn Adapter>> = vec![
            Box::new(tool("Codex", Box::new(|| Ok(Change::PutBack)))),
            Box::new(tool("Cursor", Box::new(|| Ok(Change::Removed)))),
        ];
        for name in ["Codex", "Cursor"] {
            env.record().put(name, &Note::new()).unwrap();
        }
        let (fine, out, err) = step(&env, "", |tools_step| tools_step.remove(&tools));
        assert!(fine);
        assert_eq!(
            out,
            "Codex: removed. What `handoff init` had replaced there is back in its \
             place\nCursor: removed\n"
        );
        assert_eq!(err, "");

        // `register` never answers that something was put back.
        let tools = vec![Tool::answering("Amp", || Ok(Change::PutBack))];
        let (registered, _, err) = step(&env, "", |tools_step| tools_step.register(&tools, true));
        assert_eq!(err, "Amp: could not be registered\n");
        assert_eq!(registered, Vec::<&str>::new());
    }

    /// Section 9: "`init` asks about Pi's extension as it asks about Claude
    /// Code's hooks, after it registered with Pi, and with yes as the
    /// default answer", and `init --remove` takes it out (section 10,
    /// Notices, item 6).
    #[test]
    fn the_extension_is_offered_when_pi_is_registered_with_yes_as_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let name = pi_extension::NAME;
        let pi_name = Pi.name();

        // Without Pi registered, nothing is asked and nothing is said.
        let ((), out, err) = step(&env, "", |tools_step| {
            tools_step.offer_pi_extension(false, &[])
        });
        assert_eq!((out.as_str(), err.as_str()), ("", ""));

        let agent = dir.path().join("user").join(".pi").join("agent");
        fs::create_dir_all(&agent).unwrap();
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_pi_extension(false, &[Codex.name()])
        });
        assert_eq!((out.as_str(), err.as_str()), ("", ""));
        let file = agent.join("extensions").join("handoff.js");
        let question = format!(
            "Add an extension to Pi that tells an open session about new messages, at {}? [Y/n] ",
            file.display()
        );
        // The end of the input is no answer, and a no is a no.
        for typed in ["", "n\n", "no\n"] {
            let ((), out, err) = step(&env, typed, |tools_step| {
                tools_step.offer_pi_extension(false, &[pi_name])
            });
            assert_eq!(out, format!("{question}{name}: not added\n"), "{typed:?}");
            assert_eq!(err, "");
            assert!(!file.exists(), "{typed:?}");
            assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());
        }

        // An empty line is the default, and the default is yes.
        let ((), out, err) = step(&env, "\n", |tools_step| {
            tools_step.offer_pi_extension(false, &[pi_name])
        });
        assert_eq!(
            out,
            format!("{question}{name}: added at {}\n", file.display())
        );
        assert_eq!(err, "");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            pi_extension::text(&launch()).unwrap()
        );
        assert_eq!(env.record().tools().unwrap(), [name]);

        // Again, with `--yes`: nothing is asked, and nothing changes.
        let ((), out, _) = step(&env, "n\n", |tools_step| {
            tools_step.offer_pi_extension(true, &[pi_name])
        });
        assert_eq!(out, format!("{name}: already there\n"));

        // `init --remove` takes it out, with the folder `init` made for it.
        let (fine, out, err) = step(&env, "", |tools_step| tools_step.remove(&[]));
        assert!(fine);
        assert_eq!(out, format!("{name}: removed\n"));
        assert_eq!(err, "");
        assert!(!agent.join("extensions").exists());
        assert!(agent.is_dir(), "Pi's agent directory stays");
        assert_eq!(env.record().tools().unwrap(), Vec::<String>::new());
    }

    /// An extension of the person's own under the name is replaced after a
    /// backup, `init` says so, and `init --remove` puts it back.
    #[test]
    fn an_extension_of_the_persons_own_is_named_in_its_backup_and_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let env = env_in(dir.path());
        let name = pi_extension::NAME;
        let folder = dir.path().join("user/.pi/agent/extensions");
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("handoff.js");
        fs::write(&file, "// mine\n").unwrap();

        let ((), out, _) = step(&env, "", |tools_step| {
            tools_step.offer_pi_extension(true, &[Pi.name()])
        });
        assert_eq!(
            out,
            format!(
                "{name}: added at {}, in the place of a file of that name that `handoff init` \
                 had not written. What was there is kept in the backup {}\n",
                file.display(),
                folder.join("handoff.js.handoff-backup").display()
            )
        );
        let (fine, out, _) = step(&env, "", |tools_step| tools_step.remove(&[]));
        assert!(fine);
        assert_eq!(out, format!("{name}: removed. {PUT_BACK}\n"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "// mine\n");
        assert_eq!(names_in(&folder), ["handoff.js"], "no backup is left");
    }

    #[test]
    fn the_list_says_what_showed_each_tool() {
        assert_eq!(
            found_by(&Detection::Command(PathBuf::from("/usr/local/bin/claude"))),
            ", by its command /usr/local/bin/claude"
        );
        assert_eq!(
            found_by(&Detection::Folder(PathBuf::from("/home/me/.cursor"))),
            ", by its folder /home/me/.cursor"
        );
    }
}
