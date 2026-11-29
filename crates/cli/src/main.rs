//! SystemCircuit CLI entrypoint (`sc`).

#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "sc", version, about = "SystemCircuit causal observability CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Print schema and CLI version metadata.
    Version,
}

fn main() {
    let cli = Cli::parse();
    match cli.command {
        Commands::Version => {
            println!(
                "{{\"cli_version\":\"{}\",\"schema_version\":\"v1\"}}",
                env!("CARGO_PKG_VERSION")
            );
        }
    }
}
