/// Formats milliseconds into a compact human-readable duration, e.g., "1h2m3s".
/// Rules:
/// - Omits zero units except when everything is zero (then prints "0s").
/// - Uses days (d), hours (h), minutes (m), seconds (s); milliseconds are truncated.
pub fn human_ms(ms: u64) -> String {
    let mut secs = ms / 1000;
    let days = secs / 86_400;
    secs %= 86_400;
    let hours = secs / 3_600;
    secs %= 3_600;
    let minutes = secs / 60;
    secs %= 60;
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{}d", days));
    }
    if hours > 0 {
        parts.push(format!("{}h", hours));
    }
    if minutes > 0 {
        parts.push(format!("{}m", minutes));
    }
    if secs > 0 || parts.is_empty() {
        parts.push(format!("{}s", secs));
    }
    parts.join("")
}

/// Formats bytes into a compact human-readable string using binary units.
/// Examples: 0 -> "0B", 1024 -> "1.0KiB", 10_485_760 -> "10.0MiB".
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes == 0 {
        return "0B".to_string();
    }
    let mut val = bytes as f64;
    let mut idx = 0usize;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{}{}", bytes, UNITS[idx])
    } else {
        format!("{:.1}{}", val, UNITS[idx])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_format_human_ms() {
        assert_eq!(human_ms(1000), "1s");
        assert!(human_ms(61_000).contains('m'));
        assert!(human_ms(3_661_000).starts_with("1h"));
    }

    #[test]
    fn should_show_zero_seconds_when_zero() {
        assert_eq!(human_ms(0), "0s");
    }

    #[test]
    fn should_format_full_day_and_remainder() {
        // 1 day + 2 hours + 3 minutes + 4 seconds
        let ms = (24 * 3600 + 2 * 3600 + 3 * 60 + 4) * 1000;
        assert_eq!(human_ms(ms), "1d2h3m4s");
    }

    #[test]
    fn should_not_print_zero_units_except_when_all_zero() {
        // exactly 2 minutes
        assert_eq!(human_ms(120_000), "2m");
        // exactly 2 hours
        assert_eq!(human_ms(7_200_000), "2h");
    }

    #[test]
    fn should_format_human_bytes() {
        assert_eq!(human_bytes(0), "0B");
        assert_eq!(human_bytes(999), "999B");
        assert_eq!(human_bytes(1024), "1.0KiB");
        assert_eq!(human_bytes(10 * 1024 * 1024), "10.0MiB");
    }
}
