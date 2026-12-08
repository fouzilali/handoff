//! `handoff init --print` (section 9, Agent tool adapters): a generic
//! `mcpServers` block and the launch command, for any MCP tool without an
//! adapter.
//!
//! Every test runs the real `handoff` binary without a terminal, on pipes,
//! as an agent's shell tool runs it, in a sandbox with no hub named: the
//! option only prints.

#![cfg(unix)]

#[path = "support/cli.rs"]
mod cli;

use cli::{Outcome, Sandbox};

/// The JSON block of what was printed: from the line that is `{` to the
/// line that is `}`.
fn block_of(outcome: &Outcome) -> serde_json::Value {
    let start = outcome.stdout.find("\n{\n").expect("a block is printed") + 1;
    let end = outcome.stdout.find("\n}\n").expect("the block ends") + 2;
    serde_json::from_str(&outcome.stdout[start..end]).unwrap()
}

/// The line after "The command that starts the server:".
fn command_of(outcome: &Outcome) -> &str {
    let mut lines = outcome
        .stdout
        .lines()
        .skip_while(|line| *line != "The command that starts the server:")
        .skip(1)
        .filter(|line| !line.is_empty());
    lines.next().expect("the launch command is printed")
}

#[test]
fn init_print_needs_no_terminal_no_account_and_no_hub_and_creates_nothing() {
    let sandbox = Sandbox::new();
    let before = sandbox.tree();
    let outcome = sandbox.run(&["init", "--print"]);
    assert_eq!(outcome.status, 0, "{outcome:?}");
    assert_eq!(outcome.stderr, "", "{outcome:?}");
    assert_eq!(sandbox.tree(), before, "nothing was created");
    assert!(!sandbox.home.root().exists());

    // The binary is not installed in this folder, so the launch goes
    // through npm, as a registration would.
    let folder = sandbox.home.root().to_str().unwrap();
    assert_eq!(
        block_of(&outcome),
        serde_json::json!({
            "mcpServers": {
                "handoff": {
                    "command": "npx",
                    "args": ["-y", "@handoffmd/cli", "mcp"],
                    "env": { "HANDOFF_HOME": folder },
                }
            }
        })
    );
    assert_eq!(command_of(&outcome), "npx -y @handoffmd/cli mcp");
    assert!(
        outcome.stdout.ends_with(&format!(
            "The server needs this in its environment: HANDOFF_HOME={folder}\n"
        )),
        "{outcome:?}"
    );
    assert!(
        outcome
            .stdout
            .starts_with("Add this to the tool's MCP configuration:\n\n{\n"),
        "{outcome:?}"
    );
}

#[test]
fn init_print_names_the_installed_binary_of_the_default_folder_and_no_variable() {
    let sandbox = Sandbox::new();
    // The default folder of the sandbox's home directory, with a file
    // where `init` installs the binary.
    let binary = sandbox
        .user_home()
        .join(".handoff")
        .join("bin")
        .join("handoff");
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, "stand-in").unwrap();
    let before = sandbox.tree();

    let mut command = sandbox.command(&["init", "--print"]);
    command.env_remove("HANDOFF_HOME");
    let outcome = cli::run(&mut command, None);
    assert_eq!(outcome.status, 0, "{outcome:?}");
    assert_eq!(outcome.stderr, "", "{outcome:?}");
    assert_eq!(sandbox.tree(), before);

    assert_eq!(
        block_of(&outcome),
        serde_json::json!({
            "mcpServers": {
                "handoff": {
                    "command": binary,
                    "args": ["mcp"],
                }
            }
        }),
        "a path and `mcp`, and nothing else"
    );
    assert_eq!(command_of(&outcome), format!("{} mcp", binary.display()));
    assert!(!outcome.stdout.contains("HANDOFF_HOME"), "{outcome:?}");
    assert!(
        outcome
            .stdout
            .ends_with(&format!("\n{} mcp\n", binary.display())),
        "{outcome:?}"
    );
}

#[test]
fn init_print_on_a_folder_that_is_set_up_prints_the_same_and_touches_nothing() {
    let sandbox = Sandbox::set_up();
    let before = sandbox.tree();
    let files = cli::files_in(sandbox.path());
    let outcome = sandbox.run(&["init", "--print"]);
    assert_eq!(outcome.status, 0, "{outcome:?}");
    assert_eq!(outcome.stderr, "", "{outcome:?}");
    assert!(!outcome.stdout.contains("Already set up"), "{outcome:?}");
    assert_eq!(command_of(&outcome), "npx -y @handoffmd/cli mcp");
    assert_eq!(sandbox.tree(), before, "no daemon, no socket, no binary");
    assert_eq!(cli::files_in(sandbox.path()), files);
}

#[test]
fn init_print_goes_with_no_option_that_answers_a_question_of_init() {
    let sandbox = Sandbox::new();
    for args in [
        &["init", "--print", "--handle", "finley"][..],
        &["init", "--print", "--device-name", "macbook"],
        &["init", "--print", "--yes"],
        &["init", "--print=yes"],
    ] {
        let outcome = sandbox.run(args);
        assert_eq!(outcome.status, 2, "{args:?}: {outcome:?}");
        assert_eq!(outcome.stdout, "", "{args:?}");
        assert!(!sandbox.home.root().exists(), "{args:?}");
    }
}

/// Section 11, requirement 2, and section 9, `init`: the new option is no
/// way around the terminal. Without it, `init` on pipes still refuses.
#[test]
fn req_02_init_without_print_still_refuses_to_run_without_a_terminal() {
    let sandbox = Sandbox::new();
    let outcome = sandbox.run(&["init", "--handle", "finley", "--yes"]);
    assert_eq!(outcome.status, 1, "{outcome:?}");
    assert_eq!(outcome.stdout, "");
    assert!(
        outcome.stderr.contains("interactive terminal"),
        "{outcome:?}"
    );
    assert!(!sandbox.home.root().exists());
}
