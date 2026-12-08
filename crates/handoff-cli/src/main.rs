//! The `handoff` binary: the commands of section 9.

#![forbid(unsafe_code)]

use std::io::Write;
use std::process::ExitCode;

use handoff_cli::cli;

fn main() -> ExitCode {
    // Wrong usage ends here, with status 2.
    let command_line = cli::parse();

    // Section 10, Notices: a hook or an agent tool's extension runs
    // `notify`, and it must never be in the person's way. With a correct
    // command line it ends with status 0 and writes nothing to standard
    // error, whatever is wrong with the machine. It reads a folder and
    // prints lines, which needs no runtime, so it runs before one is built:
    // a runtime that cannot be built would otherwise end the hook with
    // status 1 and a line that the tool shows as a hook error.
    if let cli::Command::Notify(args) = &command_line.command {
        cli::notify::run(args.tool());
        return ExitCode::SUCCESS;
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "could not start: {error}");
            return ExitCode::from(1);
        }
    };
    let status = runtime.block_on(cli::run(command_line));
    // Nothing is waited for: a command has ended when its answer is printed.
    runtime.shutdown_background();
    status
}
