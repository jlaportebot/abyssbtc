//! `abyss-bench` command-line entry point.

use std::io::{self, Write};
use std::process::ExitCode;

use abyss_bench::args::{Cli, Config};
use abyss_bench::engine;
use anyhow::Result;
use clap::Parser;

const EXIT_TRANSPORT_ERRORS: u8 = 2;
const EXIT_SETUP_FAILURE: u8 = 1;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => code,
        Err(err) => {
            // Stderr write failures cannot be reported anywhere else, so they are ignored.
            let _ = writeln!(io::stderr(), "error: {err:#}");
            ExitCode::from(EXIT_SETUP_FAILURE)
        }
    }
}

async fn run() -> Result<ExitCode> {
    let config = Config::from_cli(Cli::parse())?;
    let summary = engine::run(&config).await?;
    let output = if config.json {
        format!("{}\n", summary.to_json()?)
    } else {
        summary.to_table()?
    };
    io::stdout().write_all(output.as_bytes())?;
    Ok(if summary.has_transport_errors() {
        ExitCode::from(EXIT_TRANSPORT_ERRORS)
    } else {
        ExitCode::SUCCESS
    })
}
