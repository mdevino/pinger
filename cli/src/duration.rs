use std::time::Duration;

const EXAMPLES: &str = "examples: 500ms, 1s, 2.5s, 10m, 24h, 7d";

/// Parses `500ms`, `1s`, `1.5s`, `10m`, `24h`, `7d`; a bare number means seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let value: f64 = number.parse().map_err(|_| format!("invalid duration '{s}' ({EXAMPLES})"))?;
    let seconds = match unit.trim() {
        "ms" => value / 1000.0,
        "" | "s" => value,
        "m" | "min" => value * 60.0,
        "h" => value * 3600.0,
        "d" => value * 86_400.0,
        other => return Err(format!("unknown unit '{other}' in '{s}' ({EXAMPLES})")),
    };
    Duration::try_from_secs_f64(seconds).map_err(|_| format!("invalid duration '{s}'"))
}

/// The shortest text that `parse_duration` turns back into the same duration, e.g. `90s`, `1m`, `1500ms`.
pub fn format_exact(d: Duration) -> String {
    if d.subsec_nanos() != 0 {
        return format!("{}ms", d.as_secs_f64() * 1000.0);
    }
    match d.as_secs() {
        0 => "0s".into(),
        s if s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units() {
        assert_eq!(parse_duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(parse_duration("1.5s"), Ok(Duration::from_millis(1500)));
        assert_eq!(parse_duration("2"), Ok(Duration::from_secs(2)));
        assert_eq!(parse_duration("10m"), Ok(Duration::from_secs(600)));
        assert_eq!(parse_duration("24h"), Ok(Duration::from_secs(86_400)));
        assert_eq!(parse_duration("0"), Ok(Duration::ZERO));
    }

    #[test]
    fn formats_exactly() {
        for text in ["0s", "200ms", "1500ms", "0.5ms", "1s", "90s", "10m", "36h", "7d"] {
            assert_eq!(format_exact(parse_duration(text).unwrap()), text);
        }
    }

    #[test]
    fn rejects_garbage() {
        for bad in ["", "s", "1x", "-1s", "1.2.3s"] {
            assert!(parse_duration(bad).is_err(), "{bad:?}");
        }
    }
}
