//! `shiori` command-line front end for Shiori Core. Command implementations
//! live in the `cli` module; this file only starts the CLI thread.

mod cli;

use std::process::ExitCode;

use clap::Parser;
use cli::args::Cli;
use cli::{resolve_hub_dir, resolve_runtime_dir, run};

fn main() -> ExitCode {
    // Clap's command tree and large command handlers exceed the 1 MiB Windows
    // main-thread stack in debug builds; run CLI work on a dedicated stack.
    let entry = || -> ExitCode {
        let cli = match Cli::try_parse() {
            Ok(cli) => cli,
            Err(error) => {
                let _ = error.print();
                return ExitCode::from(if error.use_stderr() { 2 } else { 0 });
            }
        };
        let runtime_dir = resolve_runtime_dir(&cli.runtime_dir);
        let hub_dir = resolve_hub_dir(&cli.hub_dir);
        match run(cli, runtime_dir, hub_dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("shiori: {}", error.message);
                ExitCode::from(error.exit_code)
            }
        }
    };
    match std::thread::Builder::new()
        .name("shiori-cli".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(entry)
    {
        Ok(handle) => handle
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
        Err(error) => {
            eprintln!("shiori: failed to start CLI thread: {error}");
            ExitCode::from(1)
        }
    }
}
