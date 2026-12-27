use std::time::Duration;

/// Compact human-readable duration: `850ms`, `4.2s`, `1m36s`, `3h02m05s`, `2d04h10m`.
pub fn format_duration(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        return format!("{}ms", d.as_millis());
    }
    if d < Duration::from_secs(60) {
        return if d.subsec_millis() == 0 { format!("{}s", d.as_secs()) } else { format!("{:.1}s", d.as_secs_f64()) };
    }
    let total = d.as_secs();
    let (days, hours, minutes, seconds) = (total / 86_400, total / 3600 % 24, total / 60 % 60, total % 60);
    if days > 0 {
        format!("{days}d{hours:02}h{minutes:02}m")
    } else if hours > 0 {
        format!("{hours}h{minutes:02}m{seconds:02}s")
    } else {
        format!("{minutes}m{seconds:02}s")
    }
}

/// Converts a possibly negative chrono delta to its magnitude.
pub fn abs_duration(delta: chrono::TimeDelta) -> Duration {
    delta.abs().to_std().unwrap_or(Duration::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_durations() {
        let s = Duration::from_secs;
        assert_eq!(format_duration(Duration::from_millis(850)), "850ms");
        assert_eq!(format_duration(Duration::from_millis(4200)), "4.2s");
        assert_eq!(format_duration(s(1)), "1s");
        assert_eq!(format_duration(s(96)), "1m36s");
        assert_eq!(format_duration(s(3 * 3600 + 2 * 60 + 5)), "3h02m05s");
        assert_eq!(format_duration(s(2 * 86_400 + 4 * 3600 + 600)), "2d04h10m");
    }
}
