//! The Codex adapter on sample configuration files (section 9, Agent tool
//! adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.codex/config.toml` in it. `init` edits that file and
//! runs no command of Codex (section 9: "Codex, Grok Build and Gemini CLI.
//! Each has an `mcp add` command, and `init` does not use it"), so the
//! stand-in for `codex` on the sandbox's `PATH` fails when it is run, and
//! each check asserts that it was not. No real Codex is run and no real
//! configuration is read.
//!
//! The checks are those of `support/toml_adapter.rs`, which Grok Build's
//! tests run too.

#[path = "support/adapters.rs"]
mod support;
#[path = "support/toml_adapter.rs"]
mod toml_adapter;
#[path = "support/toml_tool.rs"]
mod toml_tool;

use handoff_cli::adapters::codex::Codex;
use handoff_cli::adapters::toml_file::Form;
use handoff_cli::adapters::{Adapter, Change, Verification};
use toml_adapter::Tool;

/// A file with settings, two other servers, one of them with a token, and
/// comments in every place a comment can be.
const OTHER_SERVERS: &str = r#"# Codex settings.
model = "gpt-5.2-codex"
approval_policy = "on-request"   # ask first

[mcp_servers.context7]
command = "npx"
args = ["-y", "@upstash/context7-mcp"]
env_vars = ["LOCAL_TOKEN"]

# The token is a sample.
[mcp_servers.context7.env]
MY_ENV_VAR = "ghp_sample_token"

[mcp_servers.figma]
url = "https://mcp.figma.com/mcp"
bearer_token_env_var = "FIGMA_OAUTH_TOKEN"

[tui]
theme = "dark" # after the servers
"#;

/// What must be in the file as often after a change as before it.
const KEPT: [&str; 9] = [
    "# Codex settings.",
    "# ask first",
    "# The token is a sample.",
    "# after the servers",
    "[mcp_servers.context7]",
    "MY_ENV_VAR = \"ghp_sample_token\"",
    "[mcp_servers.figma]",
    "bearer_token_env_var = \"FIGMA_OAUTH_TOKEN\"",
    "[tui]",
];

/// Codex as the checks see it.
const CODEX: Tool = Tool {
    adapter: &Codex,
    name: "Codex CLI, IDE extension and ChatGPT desktop app",
    command: "codex",
    folder: ".codex",
    file: ".codex/config.toml",
    folder_variable: "CODEX_HOME",
    // "[mcp_servers.context7.env]" in the documentation's example.
    form: Form::EnvTable,
    sample: OTHER_SERVERS,
    kept: &KEPT,
    last_table: "[tui]\n",
};

#[test]
fn codex_is_found_by_its_command_or_by_its_folder() {
    toml_adapter::found_by_its_command_or_by_its_folder(&CODEX);
}

#[test]
fn no_program_named_codex_is_started_even_when_one_is_on_the_path() {
    toml_adapter::no_program_of_that_name_is_started(&CODEX);
}

#[test]
fn e2e_17_codex_the_folder_that_codex_home_names() {
    toml_adapter::the_folder_the_variable_names(&CODEX);
}

#[test]
fn a_codex_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    toml_adapter::a_folder_variable_that_is_not_absolute_is_left_to_the_person(&CODEX);
}

#[test]
fn e2e_17_codex_a_file_with_other_servers_other_tables_and_comments() {
    toml_adapter::a_file_with_other_servers_other_tables_and_comments(&CODEX);
}

#[test]
fn e2e_17_codex_over_a_server_of_the_persons_own_named_handoff() {
    toml_adapter::over_a_server_of_the_persons_own_named_handoff(&CODEX);
}

#[test]
fn e2e_17_codex_a_file_with_settings_and_no_servers() {
    toml_adapter::a_file_with_settings_and_no_servers(&CODEX);
}

#[test]
fn e2e_17_codex_an_empty_file() {
    toml_adapter::an_empty_file(&CODEX);
}

#[test]
fn e2e_17_codex_a_missing_file_is_created_and_does_not_exist_afterwards() {
    toml_adapter::a_missing_file_is_created_and_does_not_exist_afterwards(&CODEX);
}

#[test]
fn e2e_17_codex_a_file_with_windows_line_endings_and_no_final_line_feed() {
    toml_adapter::a_file_with_windows_line_endings_and_no_final_line_feed(&CODEX);
}

#[test]
fn e2e_17_codex_servers_written_as_dotted_keys() {
    toml_adapter::servers_written_as_dotted_keys(&CODEX);
}

#[test]
fn servers_written_as_one_inline_table_are_left_to_the_person() {
    toml_adapter::servers_written_as_one_inline_table_are_left_to_the_person(&CODEX);
}

#[test]
fn the_table_follows_everything_else_and_every_other_byte_stays() {
    toml_adapter::the_table_follows_everything_else_and_every_other_byte_stays(&CODEX);
}

#[test]
fn an_entry_that_is_right_is_left_alone_byte_for_byte() {
    toml_adapter::an_entry_that_is_right_is_left_alone_byte_for_byte(&CODEX);
}

#[test]
fn an_entry_the_person_switched_off_is_still_the_entry() {
    toml_adapter::an_entry_the_person_switched_off_is_still_the_entry(&CODEX);
}

#[test]
fn an_entry_with_another_path_is_replaced_and_nothing_else_changes() {
    toml_adapter::an_entry_with_another_path_is_replaced_and_nothing_else_changes(&CODEX);
}

#[test]
fn an_entry_of_the_persons_own_in_another_layout_is_replaced() {
    toml_adapter::an_entry_of_the_persons_own_in_another_layout_is_replaced(&CODEX);
}

#[test]
fn the_persons_own_table_is_put_back_also_after_init_replaced_its_own_table() {
    toml_adapter::the_persons_own_table_is_put_back_also_after_init_replaced_its_own_table(&CODEX);
}

#[test]
fn the_persons_own_table_is_put_back_into_a_file_that_was_changed_since() {
    toml_adapter::the_persons_own_table_is_put_back_into_a_file_that_was_changed_since(&CODEX);
}

#[test]
fn the_persons_own_table_is_not_put_back_over_a_table_the_person_changed_since() {
    toml_adapter::the_persons_own_table_is_not_put_back_over_a_table_the_person_changed_since(
        &CODEX,
    );
}

#[test]
fn the_persons_own_keys_are_not_put_back_where_they_would_say_something_else() {
    toml_adapter::the_persons_own_keys_are_not_put_back_where_they_would_say_something_else(&CODEX);
}

#[test]
fn an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it() {
    toml_adapter::an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it(&CODEX);
}

#[test]
fn a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    toml_adapter::a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it(&CODEX);
}

#[test]
fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_table_is_given() {
    toml_adapter::a_file_that_cannot_be_parsed_is_left_untouched_and_the_table_is_given(&CODEX);
}

#[test]
fn a_registration_that_fails_leaves_nothing_in_the_record() {
    toml_adapter::a_registration_that_fails_leaves_nothing_in_the_record(&CODEX);
}

#[test]
fn what_codex_saves_while_init_edits_the_file_is_kept() {
    toml_adapter::what_the_tool_saves_while_init_edits_the_file_is_kept(&CODEX);
}

#[test]
fn what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed() {
    toml_adapter::what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed(
        &CODEX,
    );
}

#[test]
fn an_entry_is_removed_also_without_a_record_and_other_names_stay() {
    toml_adapter::an_entry_is_removed_also_without_a_record_and_other_names_stay(&CODEX);
}

#[test]
fn where_there_is_nothing_to_remove_nothing_is_written() {
    toml_adapter::where_there_is_nothing_to_remove_nothing_is_written(&CODEX);
}

#[cfg(unix)]
#[test]
fn a_file_that_was_there_keeps_its_mode() {
    toml_adapter::a_file_that_was_there_keeps_its_mode(&CODEX);
}

#[test]
fn verify_says_where_it_looked_and_changes_nothing() {
    let seen = toml_adapter::verify_says_where_it_looked_and_changes_nothing(&CODEX);
    assert!(
        matches!(&seen[0], Verification::NotRegistered(line)
            if line.ends_with("config.toml has no server named handoff")),
        "{seen:?}"
    );
}

#[test]
fn a_change_the_person_made_to_inits_entry_is_left_by_a_later_init_and_by_init_remove() {
    toml_adapter::a_change_the_person_made_to_inits_entry_is_left(&CODEX);
}

#[test]
fn init_remove_with_another_folder_named_leaves_that_folders_file_alone() {
    toml_adapter::a_folder_variable_that_moved_leaves_the_file_it_names_now(&CODEX);
}

#[test]
fn init_remove_with_a_relative_codex_home_removes_the_recorded_entry() {
    for value in ["relative/codex", "~/codex", "."] {
        let sandbox = CODEX.sandbox_with(OTHER_SERVERS);
        let launch = sandbox.launch();
        assert_eq!(
            Codex.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        sandbox.set_var("CODEX_HOME", value);
        assert_eq!(
            Codex.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{value}"
        );
        assert_eq!(
            sandbox.read(CODEX.file).as_deref(),
            Some(OTHER_SERVERS),
            "{value}"
        );
        assert_eq!(sandbox.files().len(), 1, "{value}: no backup is left");
        assert!(
            sandbox.env().record().tools().unwrap().is_empty(),
            "{value}"
        );
        assert!(sandbox.all_runs().is_empty(), "{value}");
    }
}
