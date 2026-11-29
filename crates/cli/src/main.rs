//! SystemCircuit CLI entrypoint (`sc`).

#![forbid(unsafe_code)]

use std::process::ExitCode;

use clap::Parser;
use systemcircuit_cli::{execute, Cli};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute(cli) {
        Ok(json_stdout) => {
            println!("{json_stdout}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
