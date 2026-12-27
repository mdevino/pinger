use std::path::PathBuf;

use anyhow::{Context, Result};
use chrono::{Local, NaiveDate};
use pinger_core::report::{self, DateRange};

#[derive(clap::Args, Debug)]
pub struct ReportArgs {
    /// Directory with the samples-*.csv and events-*.csv files written by `pinger monitor`
    #[arg(value_name = "DATA_DIR", default_value = "pinger-data")]
    data_dir: PathBuf,

    /// HTML file to write
    #[arg(short, long, default_value = "pinger-report.html")]
    output: PathBuf,

    /// First day to include (YYYY-MM-DD)
    #[arg(long)]
    from: Option<NaiveDate>,

    /// Last day to include (YYYY-MM-DD)
    #[arg(long)]
    to: Option<NaiveDate>,
}

pub fn run(args: ReportArgs) -> Result<()> {
    let dataset = report::load(&args.data_dir, DateRange { from: args.from, to: args.to })?;
    let html = report::render(&dataset, Local::now());
    std::fs::write(&args.output, html).with_context(|| format!("cannot write {}", args.output.display()))?;
    let path = std::path::absolute(&args.output).unwrap_or(args.output);
    println!("Wrote {} ({} targets, {} sample files)", path.display(), dataset.targets.len(), dataset.sample_files);
    Ok(())
}
