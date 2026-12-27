use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::Serialize;

/// Appends CSV records to one file per local day (`<prefix>-YYYY-MM-DD.csv`),
/// flushing after every record so nothing is lost if the process is killed.
pub struct DailyCsv {
    dir: PathBuf,
    prefix: &'static str,
    current: Option<(NaiveDate, csv::Writer<File>)>,
}

impl DailyCsv {
    pub fn new(dir: impl Into<PathBuf>, prefix: &'static str) -> Self {
        Self { dir: dir.into(), prefix, current: None }
    }

    pub fn path_for(&self, date: NaiveDate) -> PathBuf {
        file_path(&self.dir, self.prefix, date)
    }

    pub fn write<T: Serialize>(&mut self, date: NaiveDate, record: &T) -> Result<()> {
        if self.current.as_ref().is_none_or(|(d, _)| *d != date) {
            let path = self.path_for(date);
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .with_context(|| format!("cannot open {}", path.display()))?;
            let is_new = file.metadata()?.len() == 0;
            let writer = csv::WriterBuilder::new().has_headers(is_new).from_writer(file);
            self.current = Some((date, writer));
        }
        let (date, writer) = self.current.as_mut().expect("writer was just opened");
        let path = || file_path(&self.dir, self.prefix, *date);
        writer.serialize(record).with_context(|| format!("cannot write to {}", path().display()))?;
        writer.flush().with_context(|| format!("cannot write to {}", path().display()))?;
        Ok(())
    }
}

fn file_path(dir: &Path, prefix: &str, date: NaiveDate) -> PathBuf {
    dir.join(format!("{prefix}-{date}.csv"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct Row {
        a: u32,
        b: Option<f64>,
    }

    #[test]
    fn writes_header_once_and_rotates_daily() {
        let dir = tempfile::tempdir().unwrap();
        let day1 = NaiveDate::from_ymd_opt(2026, 12, 27).unwrap();
        let day2 = day1.succ_opt().unwrap();

        let mut csv = DailyCsv::new(dir.path(), "samples");
        csv.write(day1, &Row { a: 1, b: Some(1.5) }).unwrap();
        csv.write(day1, &Row { a: 2, b: None }).unwrap();
        csv.write(day2, &Row { a: 3, b: None }).unwrap();
        drop(csv);
        // A restarted monitor appends without repeating the header.
        DailyCsv::new(dir.path(), "samples").write(day1, &Row { a: 4, b: None }).unwrap();

        let read = |d| std::fs::read_to_string(dir.path().join(format!("samples-{d}.csv"))).unwrap();
        assert_eq!(read(day1), "a,b\n1,1.5\n2,\n4,\n");
        assert_eq!(read(day2), "a,b\n3,\n");
    }
}
