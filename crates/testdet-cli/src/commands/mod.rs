//! CLI subcommands.
//!
//! Each subcommand exposes a `run(args) -> (Exit, String)` function: it returns
//! the process exit code and the complete rendered output as a string, leaving
//! every write to `testdet-cli::run` so tests never have to spawn a process to
//! assert on content or exit codes.

pub mod config;
pub mod env;
pub mod run;
pub mod schema;
pub mod show;
pub mod tui;
pub mod validate;

/// The usage error returned when `--format ndjson` is passed to a command
/// other than `run` (Task 18).
pub(crate) fn ndjson_usage_error() -> String {
    "`--format ndjson` only applies to `run`\n".to_string()
}

/// The working directory, or the reply to print when the shell sits in a
/// directory that was deleted or renamed under it. That is a normal mistake
/// (`git worktree remove` on the tree you are standing in, a deleted temp
/// dir), not an internal error, so it exits as a usage error with a fix.
pub(crate) fn working_directory() -> Result<std::path::PathBuf, (crate::exit::Exit, String)> {
    std::env::current_dir().map_err(|error| {
        (
            crate::exit::Exit::Usage,
            format!(
                "cannot run here: the current directory no longer exists ({error})\n\
                 change to a directory that exists and try again\n"
            ),
        )
    })
}
