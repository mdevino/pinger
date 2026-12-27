//! `pinger.toml`: the monitoring setup, saved by the first run with explicit
//! targets so that later runs need no arguments.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use pinger_core::target::TargetSpec;
use serde::{Deserialize, Serialize};

use crate::duration::{format_exact, parse_duration};

/// Looked up in the current directory.
pub const FILE_NAME: &str = "pinger.toml";

const HEADER: &str = "\
# Settings for `pinger monitor`, used when it runs in this folder.
# Options given on the command line override these for that run only.
# To start over, delete this file and run `pinger monitor` with your targets.

";

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, with = "duration_text")]
    pub interval: Option<Duration>,
    #[serde(default, with = "duration_text")]
    pub timeout: Option<Duration>,
    pub threshold: Option<NonZeroU32>,
    pub out_dir: Option<PathBuf>,
    #[serde(default, with = "duration_text")]
    pub summary_every: Option<Duration>,
    pub quiet: Option<bool>,
    pub dashboard: Option<bool>,
    /// Last, because TOML tables come after plain values.
    #[serde(with = "target_table")]
    pub targets: Vec<TargetSpec>,
}

impl Config {
    /// Returns `None` if the file doesn't exist. Any other problem is an error:
    /// falling back to defaults could collect days of data from the wrong targets.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        Self::parse(&text).with_context(|| format!("invalid settings in {}", path.display())).map(Some)
    }

    fn parse(text: &str) -> Result<Self> {
        // Some Windows editors start UTF-8 files with a byte order mark.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let config: Self = toml::from_str(text).map_err(|e| anyhow!("{}", e.to_string().trim_end()))?;
        if config.targets.is_empty() {
            bail!("no targets; add at least one under [targets], e.g. gateway = \"192.168.0.1\"");
        }
        Ok(config)
    }

    /// Writes a new file; fails rather than replace an existing one.
    pub fn save_new(&self, path: &Path) -> Result<()> {
        let text = format!("{HEADER}{}", toml::to_string(self)?);
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        if let Err(e) = file.write_all(text.as_bytes()) {
            // A partial file would break the next run.
            drop(file);
            let _ = fs::remove_file(path);
            return Err(e.into());
        }
        Ok(())
    }
}

mod duration_text {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(value: &Option<Duration>, s: S) -> Result<S::Ok, S::Error> {
        value.map(format_exact).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
        parse_duration(&String::deserialize(d)?).map(Some).map_err(D::Error::custom)
    }
}

/// `name = "address"` pairs, in file order.
mod target_table {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(targets: &[TargetSpec], s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(targets.iter().map(|t| (&t.name, t.address())))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<TargetSpec>, D::Error> {
        toml::Table::deserialize(d)?
            .into_iter()
            .map(|(name, value)| parse(&name, &value).map_err(D::Error::custom))
            .collect()
    }

    fn parse(name: &str, value: &toml::Value) -> Result<TargetSpec, String> {
        let address = value.as_str().ok_or_else(|| format!("target '{name}': the address must be in quotes"))?;
        if name.trim().is_empty() {
            return Err(format!("target '{address}' has an empty name"));
        }
        if address.contains('=') {
            return Err(format!("target '{name}': '{address}' must be only the address, without a name"));
        }
        let spec: TargetSpec = address.parse().map_err(|e| format!("target '{name}': {e}"))?;
        Ok(TargetSpec { name: name.trim().to_owned(), ..spec })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_never_overwrites() {
        let specs = ["z=192.168.0.1", "1.1.1.1", "a=tcp://[::1]:443", "my isp=tcp://example.com:80"];
        let config = Config {
            interval: Some(Duration::from_millis(1500)),
            timeout: Some(Duration::from_secs(1)),
            threshold: NonZeroU32::new(5),
            out_dir: Some(r"C:\data\pinger".into()),
            summary_every: Some(Duration::ZERO),
            quiet: Some(true),
            dashboard: Some(true),
            targets: specs.iter().map(|s| s.parse().unwrap()).collect(),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        assert_eq!(Config::load(&path).unwrap(), None);
        config.save_new(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), Some(config));
        assert!(Config::default().save_new(&path).is_err());
    }

    #[test]
    fn settings_other_than_targets_are_optional() {
        let config = Config::parse("\u{feff}[targets]\ngateway = \"192.168.0.1\"\n").unwrap();
        assert_eq!(config, Config { targets: vec!["gateway=192.168.0.1".parse().unwrap()], ..Config::default() });
    }

    #[test]
    fn rejects_mistakes() {
        let ok = "\n[targets]\ngateway = \"192.168.0.1\"\n";
        for (text, expected) in [
            (format!("treshold = 3{ok}"), "treshold"),
            (format!("threshold = 0{ok}"), "nonzero"),
            (format!("interval = \"1x\"{ok}"), "unknown unit"),
            (String::new(), "targets"),
            ("[targets]".into(), "no targets"),
            ("[targets]\ngateway = 5".into(), "in quotes"),
            ("[targets]\ngateway = \"x=1.1.1.1\"".into(), "without a name"),
            ("[targets]\ngateway = \"tcp://1.1.1.1\"".into(), "need a port"),
            ("[targets]\ngateway = \"a\"\ngateway = \"b\"".into(), "duplicate"),
        ] {
            let error = format!("{:#}", Config::parse(&text).unwrap_err());
            assert!(error.contains(expected), "{text:?}: {error}");
        }
    }
}
