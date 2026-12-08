//! The Grok Build adapter on sample configuration files (section 9, Agent
//! tool adapters; section 12, stage 5 and acceptance test 17).
//!
//! Every test runs in a sandbox: a temporary folder as the home directory,
//! with a sample `~/.grok/config.toml` in it. `init` edits that file and
//! runs no command of Grok Build (section 9: "Codex, Grok Build and Gemini
//! CLI. Each has an `mcp add` command, and `init` does not use it"), so the
//! stand-in for `grok` on the sandbox's `PATH` fails when it is run, and
//! each check asserts that it was not. No real Grok Build is run and no
//! real configuration is read.
//!
//! The checks are those of `support/toml_adapter.rs`, which Codex's tests
//! run too, and two of Grok Build's own: the other files it loads servers
//! from, and a project's file.

#[path = "support/adapters.rs"]
mod support;
#[path = "support/toml_adapter.rs"]
mod toml_adapter;
#[path = "support/toml_tool.rs"]
mod toml_tool;

use handoff_cli::adapters::grok_build::GrokBuild;
use handoff_cli::adapters::toml_file::Form;
use handoff_cli::adapters::{Adapter, Change, Verification};
use toml_adapter::Tool;

/// The file of a project, inside the home directory.
const PROJECT_FILE: &str = "project/.grok/config.toml";

/// What `verify` adds when the user's file has no entry.
const OTHER_SOURCES: &str = "Grok Build also loads the servers of Claude Code (~/.claude.json) \
                             and of Cursor (~/.cursor/mcp.json), which are not looked at here";

/// A file with settings, two other servers, one of them with a token, and
/// comments in every place a comment can be. The tables are those of Grok
/// Build's documentation.
const OTHER_SERVERS: &str = r#"# Grok Build settings.
[mcp]
max_output_bytes = 20000   # the default

[mcp_servers.filesystem]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "/path/to/dir"]
env = { API_KEY = "xai-sample-token" }   # a sample
startup_timeout_sec = 30

# Remote.
[mcp_servers.linear]
url = "https://mcp.linear.app/mcp"
headers = { "x-mcp-session-id" = "{{session_id}}" }

[compat.cursor]
mcps = false # after the servers
"#;

/// What must be in the file as often after a change as before it.
const KEPT: [&str; 9] = [
    "# Grok Build settings.",
    "# the default",
    "# a sample",
    "# Remote.",
    "# after the servers",
    "[mcp_servers.filesystem]",
    "env = { API_KEY = \"xai-sample-token\" }",
    "[mcp_servers.linear]",
    "[compat.cursor]",
];

/// Grok Build as the checks see it.
const GROK_BUILD: Tool = Tool {
    adapter: &GrokBuild,
    name: "Grok Build",
    command: "grok",
    folder: ".grok",
    file: ".grok/config.toml",
    folder_variable: "GROK_HOME",
    // "env = { API_KEY = ... }" in the user guide's example.
    form: Form::EnvInline,
    sample: OTHER_SERVERS,
    kept: &KEPT,
    last_table: "[compat.cursor]\n",
};

#[test]
fn grok_build_is_found_by_its_command_or_by_its_folder() {
    toml_adapter::found_by_its_command_or_by_its_folder(&GROK_BUILD);
}

#[test]
fn no_program_named_grok_is_started_even_when_one_is_on_the_path() {
    toml_adapter::no_program_of_that_name_is_started(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_the_folder_that_grok_home_names() {
    toml_adapter::the_folder_the_variable_names(&GROK_BUILD);
}

#[test]
fn a_grok_home_that_is_not_an_absolute_path_is_left_to_the_person() {
    toml_adapter::a_folder_variable_that_is_not_absolute_is_left_to_the_person(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_a_file_with_other_servers_other_tables_and_comments() {
    toml_adapter::a_file_with_other_servers_other_tables_and_comments(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_over_a_server_of_the_persons_own_named_handoff() {
    toml_adapter::over_a_server_of_the_persons_own_named_handoff(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_a_file_with_settings_and_no_servers() {
    toml_adapter::a_file_with_settings_and_no_servers(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_an_empty_file() {
    toml_adapter::an_empty_file(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_a_missing_file_is_created_and_does_not_exist_afterwards() {
    toml_adapter::a_missing_file_is_created_and_does_not_exist_afterwards(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_a_file_with_windows_line_endings_and_no_final_line_feed() {
    toml_adapter::a_file_with_windows_line_endings_and_no_final_line_feed(&GROK_BUILD);
}

#[test]
fn e2e_17_grok_build_servers_written_as_dotted_keys() {
    toml_adapter::servers_written_as_dotted_keys(&GROK_BUILD);
}

#[test]
fn servers_written_as_one_inline_table_are_left_to_the_person() {
    toml_adapter::servers_written_as_one_inline_table_are_left_to_the_person(&GROK_BUILD);
}

#[test]
fn the_table_follows_everything_else_and_every_other_byte_stays() {
    toml_adapter::the_table_follows_everything_else_and_every_other_byte_stays(&GROK_BUILD);
}

#[test]
fn an_entry_that_is_right_is_left_alone_byte_for_byte() {
    toml_adapter::an_entry_that_is_right_is_left_alone_byte_for_byte(&GROK_BUILD);
}

#[test]
fn an_entry_the_person_switched_off_is_still_the_entry() {
    toml_adapter::an_entry_the_person_switched_off_is_still_the_entry(&GROK_BUILD);
}

#[test]
fn an_entry_with_another_path_is_replaced_and_nothing_else_changes() {
    toml_adapter::an_entry_with_another_path_is_replaced_and_nothing_else_changes(&GROK_BUILD);
}

#[test]
fn an_entry_of_the_persons_own_in_another_layout_is_replaced() {
    toml_adapter::an_entry_of_the_persons_own_in_another_layout_is_replaced(&GROK_BUILD);
}

#[test]
fn the_persons_own_table_is_put_back_also_after_init_replaced_its_own_table() {
    toml_adapter::the_persons_own_table_is_put_back_also_after_init_replaced_its_own_table(
        &GROK_BUILD,
    );
}

#[test]
fn the_persons_own_table_is_put_back_into_a_file_that_was_changed_since() {
    toml_adapter::the_persons_own_table_is_put_back_into_a_file_that_was_changed_since(&GROK_BUILD);
}

#[test]
fn the_persons_own_table_is_not_put_back_over_a_table_the_person_changed_since() {
    toml_adapter::the_persons_own_table_is_not_put_back_over_a_table_the_person_changed_since(
        &GROK_BUILD,
    );
}

#[test]
fn the_persons_own_keys_are_not_put_back_where_they_would_say_something_else() {
    toml_adapter::the_persons_own_keys_are_not_put_back_where_they_would_say_something_else(
        &GROK_BUILD,
    );
}

#[test]
fn an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it() {
    toml_adapter::an_entry_init_wrote_earlier_is_replaced_and_no_backup_is_written_for_it(
        &GROK_BUILD,
    );
}

#[test]
fn a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it() {
    toml_adapter::a_server_of_the_persons_own_is_not_replaced_when_no_backup_can_hold_it(
        &GROK_BUILD,
    );
}

#[test]
fn a_file_that_cannot_be_parsed_is_left_untouched_and_the_table_is_given() {
    toml_adapter::a_file_that_cannot_be_parsed_is_left_untouched_and_the_table_is_given(
        &GROK_BUILD,
    );
}

#[test]
fn a_registration_that_fails_leaves_nothing_in_the_record() {
    toml_adapter::a_registration_that_fails_leaves_nothing_in_the_record(&GROK_BUILD);
}

#[test]
fn what_grok_saves_while_init_edits_the_file_is_kept() {
    toml_adapter::what_the_tool_saves_while_init_edits_the_file_is_kept(&GROK_BUILD);
}

#[test]
fn what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed() {
    toml_adapter::what_the_person_changed_after_registering_is_kept_when_the_entry_is_removed(
        &GROK_BUILD,
    );
}

#[test]
fn an_entry_is_removed_also_without_a_record_and_other_names_stay() {
    toml_adapter::an_entry_is_removed_also_without_a_record_and_other_names_stay(&GROK_BUILD);
}

#[test]
fn where_there_is_nothing_to_remove_nothing_is_written() {
    toml_adapter::where_there_is_nothing_to_remove_nothing_is_written(&GROK_BUILD);
}

#[cfg(unix)]
#[test]
fn a_file_that_was_there_keeps_its_mode() {
    toml_adapter::a_file_that_was_there_keeps_its_mode(&GROK_BUILD);
}

#[test]
fn verify_says_where_it_looked_and_that_grok_build_has_other_sources() {
    let seen = toml_adapter::verify_says_where_it_looked_and_changes_nothing(&GROK_BUILD);
    assert!(
        matches!(&seen[0], Verification::NotRegistered(line)
            if line.ends_with(&format!("config.toml has no server named handoff. {OTHER_SOURCES}"))),
        "{seen:?}"
    );
}

/// Section 9: Grok Build "also loads servers from Claude Code's
/// `~/.claude.json`, from Cursor's `.cursor/mcp.json` and from a project's
/// `.mcp.json`", so "removing Grok's own entry may not remove the server
/// from Grok, and `doctor` looks at the user's `config.toml` alone". The
/// other files are neither read nor changed, and a project's own
/// `.grok/config.toml` is not either.
#[test]
fn the_files_of_other_tools_and_of_a_project_are_neither_seen_nor_touched() {
    let sandbox = GROK_BUILD.sandbox_with(OTHER_SERVERS);
    let launch = sandbox.launch();
    let theirs = format!(
        "{{\n  \"mcpServers\": {{\n    \"handoff\": {{ \"command\": {}, \"args\": [\"mcp\"] }}\n  \
         }}\n}}\n",
        serde_json::Value::String(launch.command.clone())
    );
    sandbox.place(".claude.json", &theirs);
    sandbox.place(".cursor/mcp.json", &theirs);
    sandbox.place(PROJECT_FILE, GROK_BUILD.table(&launch));
    let before = sandbox.files();

    let not_registered = GrokBuild.verify(sandbox.env(), &launch);
    assert!(
        matches!(&not_registered, Verification::NotRegistered(line) if line.ends_with(OTHER_SOURCES)),
        "{not_registered:?}"
    );
    assert_eq!(
        GrokBuild.unregister(sandbox.env()).unwrap(),
        Change::NothingToRemove
    );
    assert_eq!(sandbox.files(), before);

    assert_eq!(
        GrokBuild.register(sandbox.env(), &launch).unwrap(),
        Change::Added
    );
    assert_eq!(
        GrokBuild.unregister(sandbox.env()).unwrap(),
        Change::Removed
    );
    assert_eq!(sandbox.files(), before);
    assert!(sandbox.all_runs().is_empty());
}

#[test]
fn a_change_the_person_made_to_inits_entry_is_left_by_a_later_init_and_by_init_remove() {
    toml_adapter::a_change_the_person_made_to_inits_entry_is_left(&GROK_BUILD);
}

#[test]
fn init_remove_with_another_folder_named_leaves_that_folders_file_alone() {
    toml_adapter::a_folder_variable_that_moved_leaves_the_file_it_names_now(&GROK_BUILD);
}

#[test]
fn init_remove_with_a_relative_grok_home_removes_the_recorded_entry() {
    for value in ["relative/grok", "~/grok", "."] {
        let sandbox = GROK_BUILD.sandbox_with(OTHER_SERVERS);
        let launch = sandbox.launch();
        assert_eq!(
            GrokBuild.register(sandbox.env(), &launch).unwrap(),
            Change::Added
        );
        sandbox.set_var("GROK_HOME", value);
        assert_eq!(
            GrokBuild.unregister(&sandbox.later()).unwrap(),
            Change::Removed,
            "{value}"
        );
        assert_eq!(
            sandbox.read(GROK_BUILD.file).as_deref(),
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
