//! `handoff doctor`: check hub reachability, clock skew, file permissions
//! and each agent tool's registration (section 9).
//!
//! Each check is one line that starts with `ok` or `FAIL` and says what was
//! found, and what to do about it when it is not fine. The exit status is 1
//! when any check failed.
//!
//! The command runs also for a folder that is not set up: it says so and
//! checks what it can. It then creates nothing and starts no daemon.
//!
//! The checks, in order:
//!
//! 1. The folder is set up.
//! 2. The folder and the files in it are closed to other users (section 9,
//!    Local files).
//! 3. The hub answers. No device is needed for this: any answer in the
//!    hub's own form counts, also an error.
//! 4. The daemon runs. It is started when it does not, as by every command.
//! 5. What only the daemon can tell, because it needs the device's key: the
//!    stream to the hub, the clock against the hub's, the device list and
//!    the pre-keys.
//! 6. The registration with each agent tool that is present on this
//!    machine, one line for each, from the tool's adapter (section 9, Agent
//!    tool adapters: "`handoff doctor` runs `verify` for each"). A tool that
//!    `init` registered, by the record, and that has no entry that starts
//!    this handoff fails the check, and the line says to run `handoff init`.
//!    A tool that `init` did not register is listed, and is no failure:
//!    "the person may have answered no".
//! 7. The Claude Code hooks that run `handoff notify`, when Claude Code is
//!    present (section 10, Notices, item 2). `init` only offers them, so
//!    hooks it did not add are fine. Hooks that the record says `init`
//!    added fail the check when they are gone or are not the ones `init`
//!    writes.
//! 8. The Codex hooks that run `handoff notify --for codex`, when Codex is
//!    present (section 10, Notices, item 4), as for Claude Code's. Whether
//!    the person has trusted them in Codex cannot be seen in a file, and is
//!    not said.
//! 9. The Antigravity hook that runs `handoff notify --for antigravity`,
//!    when Antigravity is present (section 10, Notices, item 5), in the
//!    same way.
//! 10. Pi's extension, when Pi is present (section 10, Notices, item 6;
//!     section 9: "`doctor` checks the extension when Pi is present, as it
//!     checks the hooks"). An extension the record does not name is no
//!     failure. One it names fails the check when its file is gone or holds
//!     another text.
//! 11. The OpenCode plugin that puts the notices into a session, when
//!     OpenCode is present (section 10, Notices, item 7), held to the same
//!     rule as the hooks.
//! 12. The plugin that tells a session of Hermes Agent about new messages,
//!     when Hermes is present (section 10, Notices, item 8), as for the
//!     hooks: `init` only offers it, and a plugin that the record says
//!     `init` installed fails the check when its files or its switches in
//!     `config.yaml` are gone or are not the ones `init` writes.
//! 13. The Kimi Code hook that runs `handoff notify --for kimi`, when Kimi
//!     Code is present (section 10, Notices, item 9), as for Claude Code's.
//!
//! The last eight read the tools' files. They run no command of any tool,
//! and so start no server.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use handoff_core::invite::InviteSecret;

use crate::adapters::antigravity::Antigravity;
use crate::adapters::claude_code::ClaudeCode;
use crate::adapters::codex::Codex;
use crate::adapters::hermes::Hermes;
use crate::adapters::kimi_code::KimiCode;
use crate::adapters::opencode::OpenCode;
use crate::adapters::pi::Pi;
use crate::adapters::{
    self, Adapter, Env, Launch, Verification, antigravity_hooks, claude_hooks, codex_hooks,
    hermes_push, kimi_hooks, opencode_plugin, pi_extension,
};
use crate::client::DaemonClient;
use crate::config::Config;
use crate::daemon::protocol::{Call, DoctorReport};
use crate::hub::{HubClient, HubError, Timeouts};
use crate::hub_url::{HUB_VAR, HubUrl};
use crate::paths::{self, Home};

use super::{Failure, INIT_HINT, hub_url, one_line, plain, print};

/// How long the hub is given to answer.
const HUB_WAIT: Duration = Duration::from_secs(10);

/// One line of the report.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Finding {
    ok: bool,
    name: String,
    detail: String,
}

impl Finding {
    fn ok(name: &str, detail: impl Into<String>) -> Self {
        Self {
            ok: true,
            name: name.to_owned(),
            detail: detail.into(),
        }
    }

    fn fail(name: &str, detail: impl Into<String>) -> Self {
        Self {
            ok: false,
            name: name.to_owned(),
            detail: detail.into(),
        }
    }

    /// `ok <name>: <detail>` or `FAIL <name>: <detail>`.
    fn line(&self) -> String {
        format!(
            "{} {}: {}\n",
            if self.ok { "ok" } else { "FAIL" },
            plain(&self.name),
            one_line(&self.detail)
        )
    }
}

/// Runs every check, printing each line as its check ends.
pub(crate) async fn run(home: &Home) -> Result<(), Failure> {
    let mut failed = false;
    let mut report = |finding: Finding| -> Result<(), Failure> {
        failed |= !finding.ok;
        print(&finding.line())
    };

    let config = match Config::load(home) {
        Ok(Some(config)) => {
            report(Finding::ok(
                "setup",
                format!(
                    "this folder is set up as {}, device {} ({})",
                    config.handle,
                    plain(&config.device_name),
                    config.device_id
                ),
            ))?;
            Some(config)
        }
        Ok(None) => {
            report(Finding::fail(
                "setup",
                format!("this folder is not set up. {INIT_HINT}"),
            ))?;
            None
        }
        Err(error) => {
            report(Finding::fail("setup", error.to_string()))?;
            None
        }
    };

    for finding in modes(home) {
        report(finding)?;
    }

    let hub = match &config {
        Some(config) => hub_url(config).map_err(|refused| refused.message().to_owned()),
        None => hub_before_setup(),
    };
    match hub {
        Ok(hub) => report(hub_answers(&hub).await)?,
        Err(reason) => report(Finding::fail("hub", reason))?,
    }

    // Without a configuration there is no daemon to run: one that is
    // started for such a folder exits at once. Still check the socket path
    // length here when unconfigured (`DaemonClient::connect` checks it when
    // configured).
    if config.is_some() {
        match DaemonClient::connect(home).await {
            Ok(mut daemon) => {
                report(Finding::ok("daemon", "it runs"))?;
                match daemon.call::<DoctorReport>(Call::Doctor).await {
                    Ok(answer) => {
                        for check in answer.checks {
                            report(Finding {
                                ok: check.ok,
                                name: check.name,
                                detail: check.detail,
                            })?;
                        }
                    }
                    Err(error) => report(Finding::fail("daemon", error.to_string()))?,
                }
            }
            Err(error) => report(Finding::fail("daemon", error.to_string()))?,
        }
    } else if let Err(too_long) = crate::daemon::platform::check_socket_path(home) {
        report(Finding::fail("daemon", too_long.to_string()))?;
    }

    // Section 9: each agent tool's registration. This needs no account:
    // it reads what the tools' own files hold.
    for finding in agent_tools(home) {
        report(finding)?;
    }

    if failed {
        Err(Failure::already_said())
    } else {
        Ok(())
    }
}

/// One line for each agent tool that is present, one for the hooks of
/// Claude Code, Codex, Antigravity and Kimi Code when each is present, and
/// one for Pi's extension and the plugins of OpenCode and Hermes Agent when
/// Pi, OpenCode and Hermes are present, for the person's real home
/// directory and `PATH`.
fn agent_tools(home: &Home) -> Vec<Finding> {
    match Env::real(home) {
        Ok(env) => registrations(
            &env,
            &Launch::of(home),
            &adapters::all(),
            &crate::daemon::notices::notices_dir(home),
        ),
        Err(error) => vec![Finding::fail("agent tools", error.to_string())],
    }
}

/// What each adapter's `verify` found, for the tools that are present, in
/// the order of section 9's table, and then the hooks of Claude Code, Codex
/// and Antigravity, Pi's extension, the plugins of OpenCode and of Hermes
/// Agent, whose folder of notices is `notices`, and the hook of Kimi Code,
/// in the order of section 10's items. Nothing is changed and no command is
/// run.
///
/// Section 9: `doctor` "fails for a tool that `init` registered and whose
/// entry is missing or starts something else. A tool that is present and
/// not registered is listed, and is no failure: the person may have
/// answered no." What `init` registered is what the record names
/// (`state/adapters.json`). A record that cannot be read is a failure of
/// its own, and every tool is then held to what `init` registers.
fn registrations(
    env: &Env,
    launch: &Launch,
    adapters: &[Box<dyn Adapter>],
    notices: &std::path::Path,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let recorded = match env.record().tools() {
        Ok(tools) => Some(tools),
        Err(error) => {
            findings.push(Finding::fail("agent tools", error.to_string()));
            None
        }
    };
    let registered = |name: &str| {
        recorded
            .as_ref()
            .is_none_or(|tools| tools.iter().any(|tool| tool == name))
    };
    for adapter in adapters
        .iter()
        .filter(|adapter| adapter.detect(env).is_present())
    {
        let name = adapter.name();
        let verified = adapter.verify(env, launch);
        findings.push(match verified {
            Verification::Registered(detail) => Finding::ok(name, detail),
            // Not registered by `init`: listed, and no failure.
            Verification::NotRegistered(detail)
            | Verification::Different(detail)
            | Verification::Unknown(detail)
                if !registered(name) =>
            {
                Finding::ok(
                    name,
                    format!("not registered: {detail}. `handoff init` registers it"),
                )
            }
            Verification::NotRegistered(detail) => Finding::fail(
                name,
                format!("handoff is not registered: {detail}. Run `handoff init`"),
            ),
            Verification::Different(detail) => {
                Finding::fail(name, format!("{detail}. Run `handoff init` to replace it"))
            }
            Verification::Unknown(detail) => Finding::fail(
                name,
                format!("cannot tell whether handoff is registered: {detail}"),
            ),
        });
    }
    if ClaudeCode.detect(env).is_present() {
        let name = claude_hooks::NAME;
        let verified = claude_hooks::verify(env, launch);
        findings.push(hooks_finding(name, verified, registered(name)));
    }
    if Codex.detect(env).is_present() {
        let name = codex_hooks::NAME;
        let verified = codex_hooks::verify(env, launch);
        findings.push(hooks_finding(name, verified, registered(name)));
    }
    if Antigravity.detect(env).is_present() {
        let name = antigravity_hooks::NAME;
        let verified = antigravity_hooks::verify(env, launch);
        findings.push(hooks_finding(name, verified, registered(name)));
    }
    if Pi.detect(env).is_present() {
        let name = pi_extension::NAME;
        findings.push(match pi_extension::verify(env, launch) {
            Verification::Registered(detail) => Finding::ok(name, detail),
            // `init` offers the extension, and a person may say no.
            Verification::NotRegistered(detail)
            | Verification::Different(detail)
            | Verification::Unknown(detail)
                if !registered(name) =>
            {
                Finding::ok(
                    name,
                    format!("not added: {detail}. `handoff init` offers it"),
                )
            }
            Verification::NotRegistered(detail) => Finding::fail(
                name,
                format!("{detail}. Run `handoff init` to add it again"),
            ),
            Verification::Different(detail) => {
                Finding::fail(name, format!("{detail}. Run `handoff init` to replace it"))
            }
            Verification::Unknown(detail) => {
                Finding::fail(name, format!("cannot tell whether it is there: {detail}"))
            }
        });
    }
    if OpenCode.detect(env).is_present() {
        let name = opencode_plugin::NAME;
        findings.push(match opencode_plugin::verify(env, launch) {
            Verification::Registered(detail) => Finding::ok(name, detail),
            // `init` offers the plugin, and a person may say no.
            Verification::NotRegistered(detail)
            | Verification::Different(detail)
            | Verification::Unknown(detail)
                if !registered(name) =>
            {
                Finding::ok(
                    name,
                    format!("not added: {detail}. `handoff init` offers it"),
                )
            }
            Verification::NotRegistered(detail) => Finding::fail(
                name,
                format!("{detail}. Run `handoff init` to add it again"),
            ),
            Verification::Different(detail) => {
                Finding::fail(name, format!("{detail}. Run `handoff init` to replace it"))
            }
            Verification::Unknown(detail) => {
                Finding::fail(name, format!("cannot tell whether it is there: {detail}"))
            }
        });
    }
    if Hermes.detect(env).is_present() {
        let name = hermes_push::NAME;
        findings.push(match hermes_push::verify(env, launch, notices) {
            Verification::Registered(detail) => Finding::ok(name, detail),
            // `init` offers the plugin, and a person may say no.
            Verification::NotRegistered(detail)
            | Verification::Different(detail)
            | Verification::Unknown(detail)
                if !registered(name) =>
            {
                Finding::ok(
                    name,
                    format!("not added: {detail}. `handoff init` offers it"),
                )
            }
            Verification::NotRegistered(detail) => Finding::fail(
                name,
                format!("{detail}. Run `handoff init` to add it again"),
            ),
            Verification::Different(detail) => {
                Finding::fail(name, format!("{detail}. Run `handoff init` to replace it"))
            }
            Verification::Unknown(detail) => {
                Finding::fail(name, format!("cannot tell whether it is there: {detail}"))
            }
        });
    }
    if KimiCode.detect(env).is_present() {
        let name = kimi_hooks::NAME;
        findings.push(match kimi_hooks::verify(env, launch) {
            Verification::Registered(detail) => Finding::ok(name, detail),
            // `init` offers the hook, and a person may say no.
            Verification::NotRegistered(detail)
            | Verification::Different(detail)
            | Verification::Unknown(detail)
                if !registered(name) =>
            {
                Finding::ok(
                    name,
                    format!("not added: {detail}. `handoff init` offers it"),
                )
            }
            Verification::NotRegistered(detail) => Finding::fail(
                name,
                format!("{detail}. Run `handoff init` to add it again"),
            ),
            Verification::Different(detail) => {
                Finding::fail(name, format!("{detail}. Run `handoff init` to replace it"))
            }
            Verification::Unknown(detail) => {
                Finding::fail(name, format!("cannot tell whether it is there: {detail}"))
            }
        });
    }
    findings
}

/// The line of a tool's hooks. `added` says that the record names them:
/// `init` offers the hooks, and a person may say no, so hooks it did not
/// add are fine.
fn hooks_finding(name: &str, verified: Verification, added: bool) -> Finding {
    match verified {
        Verification::Registered(detail) => Finding::ok(name, detail),
        Verification::NotRegistered(detail)
        | Verification::Different(detail)
        | Verification::Unknown(detail)
            if !added =>
        {
            Finding::ok(
                name,
                format!("not added: {detail}. `handoff init` offers them"),
            )
        }
        Verification::NotRegistered(detail) => Finding::fail(
            name,
            format!("{detail}. Run `handoff init` to add them again"),
        ),
        Verification::Different(detail) => Finding::fail(
            name,
            format!("{detail}. Run `handoff init` to replace them"),
        ),
        Verification::Unknown(detail) => Finding::fail(
            name,
            format!("cannot tell whether they are there: {detail}"),
        ),
    }
}

/// The hub a folder that is not set up would use: the one `HANDOFF_HUB`
/// names, which is where `init` takes it from (section 9, Hub).
fn hub_before_setup() -> Result<HubUrl, String> {
    let Some(value) = std::env::var_os(HUB_VAR) else {
        return Err(format!(
            "{HUB_VAR} is not set, so there is no hub to check. `init` needs it to name the hub"
        ));
    };
    HubUrl::parse(&value.to_string_lossy())
        .map_err(|error| format!("the hub URL in {HUB_VAR} is not accepted: {error}"))
}

/// Asks the hub for an invite that does not exist. Whatever the hub says in
/// its own form, also `not_found`, shows that it is a hub and that it
/// answers.
async fn hub_answers(hub: &HubUrl) -> Finding {
    let timeouts = Timeouts {
        connect: HUB_WAIT,
        request: HUB_WAIT,
        ..Timeouts::default()
    };
    let client = match HubClient::with_timeouts(hub.clone(), timeouts) {
        Ok(client) => client,
        Err(error) => return Finding::fail("hub", error.to_string()),
    };
    // An id made up on the spot, from 32 random bytes of libsodium.
    let made_up = InviteSecret::generate().invite_id();
    match client.invite(&made_up).await {
        Ok(_) | Err(HubError::Api { .. }) => Finding::ok("hub", format!("{hub} answers")),
        Err(HubError::Unreachable { reason, .. }) => Finding::fail(
            "hub",
            format!("{hub} could not be reached: {reason}. Check the network and the hub's URL"),
        ),
        Err(_) => Finding::fail(
            "hub",
            format!("something answers at {hub}, but it is not a handoff hub. Check the hub's URL"),
        ),
    }
}

/// Section 9, Local files: the folder has mode 0700 and the files in it
/// 0600. Group and others must have no access to any of them.
fn modes(home: &Home) -> Vec<Finding> {
    if !home.root().exists() {
        // Nothing to check, and the first line already said why.
        return Vec::new();
    }
    if cfg!(not(unix)) {
        return vec![Finding::ok(
            "files",
            "not checked: this system has no file modes",
        )];
    }
    let folders = [
        home.root().to_path_buf(),
        home.bin_dir(),
        home.inbox_dir(),
        home.outbox_dir(),
        home.state_dir(),
    ];
    let files = [
        home.config_file(),
        home.device_key_file(),
        home.store_db(),
        // The store keeps a rollback journal beside it while a transaction
        // is open, and never a write-ahead log.
        with_suffix(home.store_db(), "-journal"),
        home.daemon_socket(),
        home.daemon_lock(),
        home.daemon_log(),
        // The log before this one: `daemon.log` becomes `daemon.log.1` when
        // it passes 1 MiB (section 9, Daemon).
        with_suffix(home.daemon_log(), ".1"),
        home.invites_file(),
        home.root().join(crate::web::db::FILE_NAME),
        home.state_dir().join("adapters.json"),
        crate::daemon::named::state_file(home),
    ];
    let mut findings = Vec::new();
    let listed = folders
        .iter()
        .map(|folder| (folder, "700"))
        .chain(files.iter().map(|file| (file, "600")));
    for (path, mode) in listed {
        match paths::is_private(path) {
            Ok(true) => {}
            Ok(false) => findings.push(Finding::fail(
                "files",
                format!("{path:?} is open to other users. To fix it, run: chmod {mode} {path:?}"),
            )),
            // Not every file is there at every moment.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                findings.push(Finding::fail("files", format!("{path:?}: {error}")));
            }
        }
    }
    if findings.is_empty() {
        findings.push(Finding::ok(
            "files",
            "the handoff folder and its files are closed to other users",
        ));
    }
    findings
}

/// `store.db` and `-journal` give `store.db-journal`.
fn with_suffix(path: PathBuf, suffix: &str) -> PathBuf {
    let mut name = path.into_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testing::home_in;

    #[test]
    fn a_line_starts_with_ok_or_fail() {
        assert_eq!(
            Finding::ok("hub", "https://hub.example answers").line(),
            "ok hub: https://hub.example answers\n"
        );
        assert_eq!(
            Finding::fail("clock", "this machine is 5 minutes behind the hub").line(),
            "FAIL clock: this machine is 5 minutes behind the hub\n"
        );
    }

    #[test]
    fn a_line_stays_one_line_whatever_the_daemon_reports() {
        let line = Finding::fail("stream\nok files", "closed\r\nok everything\u{1b}[1A").line();
        assert_eq!(line, "FAIL stream ok files: closed  ok everything [1A\n");
    }

    #[test]
    fn a_folder_that_does_not_exist_has_no_modes_to_check() {
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        assert_eq!(modes(&home), []);
        assert!(!home.root().exists(), "checking creates nothing");
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_folder_is_fine_and_each_open_path_is_named_with_its_remedy() {
        use crate::paths::testing::set_mode;

        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        paths::write_private(&home.config_file(), b"{}").unwrap();
        paths::write_private(&home.daemon_log(), b"").unwrap();
        // The two files that are there only at times: the store's rollback
        // journal while a transaction is open, and the log before this one.
        let journal = with_suffix(home.store_db(), "-journal");
        let old_log = with_suffix(home.daemon_log(), ".1");
        assert!(journal.ends_with("store.db-journal") && old_log.ends_with("daemon.log.1"));
        paths::write_private(&journal, b"").unwrap();
        paths::write_private(&old_log, b"").unwrap();

        let findings = modes(&home);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(findings[0].ok, "{findings:?}");

        set_mode(&home.config_file(), 0o644);
        set_mode(&home.inbox_dir(), 0o750);
        set_mode(&journal, 0o604);
        set_mode(&old_log, 0o640);
        let findings = modes(&home);
        assert_eq!(findings.len(), 4, "{findings:?}");
        assert!(findings.iter().all(|finding| !finding.ok));
        let text: String = findings.iter().map(Finding::line).collect();
        assert!(
            text.contains(&format!("chmod 600 {:?}", home.config_file())),
            "{text}"
        );
        assert!(
            text.contains(&format!("chmod 700 {:?}", home.inbox_dir())),
            "{text}"
        );
        assert!(text.contains(&format!("chmod 600 {journal:?}")), "{text}");
        assert!(text.contains(&format!("chmod 600 {old_log:?}")), "{text}");

        // The folder itself.
        set_mode(&home.config_file(), 0o600);
        set_mode(&home.inbox_dir(), 0o700);
        set_mode(&journal, 0o600);
        set_mode(&old_log, 0o600);
        set_mode(home.root(), 0o755);
        let findings = modes(&home);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            findings[0]
                .line()
                .contains(&format!("chmod 700 {:?}", home.root())),
            "{findings:?}"
        );
    }

    #[test]
    fn the_installed_binary_is_not_expected_to_be_private() {
        // `bin/handoff` has mode 0755 so that agent tools can start it. Only
        // its folder is checked.
        let dir = tempfile::tempdir().unwrap();
        let home = home_in(dir.path());
        home.ensure().unwrap();
        std::fs::write(home.bin_dir().join("handoff"), b"binary").unwrap();
        #[cfg(unix)]
        crate::paths::testing::set_mode(&home.bin_dir().join("handoff"), 0o755);
        let findings = modes(&home);
        assert!(findings.iter().all(|finding| finding.ok), "{findings:?}");
    }
}
