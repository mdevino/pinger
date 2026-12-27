use std::process::ExitCode;

use anstyle::{AnsiColor, Style};
use clap::{Parser, Subcommand};

mod config;
mod dashboard;
mod duration;
mod monitor;
mod report;
mod term;

/// Track latency and packet loss over long periods, keeping timestamped
/// evidence of connection problems.
#[derive(Parser)]
#[command(name = "pinger", version, about, propagate_version = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Probe targets continuously, printing results and writing them to CSV files
    Monitor(monitor::MonitorArgs),
    /// Build an HTML report from the collected data, to view, print or send to your ISP
    Report(report::ReportArgs),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Command::Monitor(args) => monitor::run(args),
        Command::Report(args) => report::run(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let red = Style::new().fg_color(Some(AnsiColor::Red.into())).bold();
            anstream::eprintln!("{red}error:{red:#} {e:#}");
            ExitCode::FAILURE
        }
    }
}
