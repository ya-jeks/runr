//! Common helpers for configuration parsing.

use std::time::Duration;

/// Parses a byte size with optional suffixes `K`/`M`/`G` (case-insensitive).
/// Returns `Ok(None)` when the input is empty or whitespace-only.
/// Errors are created via the `make_err` closure which receives the original value.
pub fn parse_size_bytes_custom_err<E>(
    value: &str,
    make_err: impl Fn(&str) -> E,
) -> Result<Option<u64>, E> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    let v = value.trim().to_ascii_lowercase();
    if let Some(num) = v.strip_suffix('g') {
        let n: u64 = num.trim().parse().map_err(|_| make_err(value))?;
        return Ok(Some(n * 1024 * 1024 * 1024));
    }
    if let Some(num) = v.strip_suffix('m') {
        let n: u64 = num.trim().parse().map_err(|_| make_err(value))?;
        return Ok(Some(n * 1024 * 1024));
    }
    if let Some(num) = v.strip_suffix('k') {
        let n: u64 = num.trim().parse().map_err(|_| make_err(value))?;
        return Ok(Some(n * 1024));
    }
    // plain bytes
    let n: u64 = v.parse().map_err(|_| make_err(value))?;
    Ok(Some(n))
}

/// Parses a percentage as `f64` with an optional trailing `%` sign.
/// Returns `Ok(None)` for an empty string. Errors are created using `make_err`.
pub fn parse_percent_custom_err<E>(
    value: &str,
    make_err: impl Fn(&str) -> E,
) -> Result<Option<f64>, E> {
    let s = value.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let num = s.strip_suffix('%').unwrap_or(s);
    let v: f64 = num.trim().parse().map_err(|_| make_err(value))?;
    Ok(Some(v))
}

/// Parses a duration with optional suffixes `h`/`m`/`s` (case-insensitive).
/// Returns `Ok(None)` when the input is empty or whitespace-only.
/// If no suffix is provided, the value is treated as seconds.
/// Examples: "24h", "30m", "60s", "3600" (seconds by default)
/// Errors are created via the `make_err` closure which receives the original value.
pub fn parse_duration_custom_err<E>(
    value: &str,
    make_err: impl Fn(&str) -> E,
) -> Result<Option<Duration>, E> {
    let s = value.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let v = s.to_ascii_lowercase();
    if let Some(num) = v.strip_suffix('h') {
        let n: u64 = num.trim().parse().map_err(|_| make_err(value))?;
        return Ok(Some(Duration::from_secs(n * 3600)));
    }
    if let Some(num) = v.strip_suffix('m') {
        let n: u64 = num.trim().parse().map_err(|_| make_err(value))?;
        return Ok(Some(Duration::from_secs(n * 60)));
    }
    if let Some(num) = v.strip_suffix('s') {
        let n: u64 = num.trim().parse().map_err(|_| make_err(value))?;
        return Ok(Some(Duration::from_secs(n)));
    }
    // plain seconds
    let n: u64 = v.parse().map_err(|_| make_err(value))?;
    Ok(Some(Duration::from_secs(n)))
}

/// Parse compound duration: "30", "30s", "5min", "1h", "1h 30min", "1h30min".
/// Returns `Ok(None)` for empty input. Does NOT reject zero (caller decides).
/// Errors are created via the `make_err` closure which receives the original value.
pub fn parse_compound_duration_custom_err<E>(
    value: &str,
    make_err: impl Fn(&str) -> E,
) -> Result<Option<Duration>, E> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(None);
    }

    let mut total_secs: u64 = 0;
    let mut current_num = String::new();
    let mut chars = v.chars().peekable();

    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            current_num.push(c);
        } else if c.is_ascii_whitespace() {
            // Skip whitespace between components
            continue;
        } else if c == 's' && chars.peek() != Some(&'e') {
            // 's' for seconds (but not 'sec')
            if current_num.is_empty() {
                return Err(make_err(value));
            }
            let n: u64 = current_num.parse().map_err(|_| make_err(value))?;
            total_secs += n;
            current_num.clear();
        } else if c == 'm' {
            // Check for 'min' or 'm'
            if chars.peek() == Some(&'i') {
                chars.next(); // consume 'i'
                if chars.next() != Some('n') {
                    return Err(make_err(value));
                }
                if current_num.is_empty() {
                    return Err(make_err(value));
                }
                let n: u64 = current_num.parse().map_err(|_| make_err(value))?;
                total_secs += n * 60;
                current_num.clear();
            } else {
                // Just 'm' for minutes
                if current_num.is_empty() {
                    return Err(make_err(value));
                }
                let n: u64 = current_num.parse().map_err(|_| make_err(value))?;
                total_secs += n * 60;
                current_num.clear();
            }
        } else if c == 'h' {
            if current_num.is_empty() {
                return Err(make_err(value));
            }
            let n: u64 = current_num.parse().map_err(|_| make_err(value))?;
            total_secs += n * 3600;
            current_num.clear();
        } else {
            return Err(make_err(value));
        }
    }

    // Handle trailing number without unit (treat as seconds)
    if !current_num.is_empty() {
        let n: u64 = current_num.parse().map_err(|_| make_err(value))?;
        total_secs += n;
    }

    Ok(Some(Duration::from_secs(total_secs)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parse_sizes_with_suffixes_and_plain_bytes() {
        let m = parse_size_bytes_custom_err("1G", |v| v.to_string()).unwrap();
        assert_eq!(m, Some(1024 * 1024 * 1024));

        let m = parse_size_bytes_custom_err("512m", |v| v.to_string()).unwrap();
        assert_eq!(m, Some(512 * 1024 * 1024));

        let m = parse_size_bytes_custom_err("128K", |v| v.to_string()).unwrap();
        assert_eq!(m, Some(128 * 1024));

        let m = parse_size_bytes_custom_err("4096", |v| v.to_string()).unwrap();
        assert_eq!(m, Some(4096));
    }

    #[test]
    fn should_return_none_on_empty_for_sizes() {
        assert_eq!(
            parse_size_bytes_custom_err("  ", |v| v.to_string()).unwrap(),
            None
        );
    }

    #[test]
    fn should_error_on_invalid_sizes() {
        let err = parse_size_bytes_custom_err("not-a-number", |v| format!("E:{v}")).unwrap_err();
        assert!(err.starts_with("E:"));
    }

    #[test]
    fn should_parse_percent_with_and_without_sign() {
        assert_eq!(
            parse_percent_custom_err("50%", |v| v.to_string()).unwrap(),
            Some(50.0)
        );
        assert_eq!(
            parse_percent_custom_err("12.5%", |v| v.to_string()).unwrap(),
            Some(12.5)
        );
        assert_eq!(
            parse_percent_custom_err("250", |v| v.to_string()).unwrap(),
            Some(250.0)
        );
    }

    #[test]
    fn should_return_none_on_empty_for_percent() {
        assert_eq!(
            parse_percent_custom_err("", |v| v.to_string()).unwrap(),
            None
        );
    }

    #[test]
    fn should_error_on_invalid_percent() {
        let err = parse_percent_custom_err("abc%", |v| format!("E:{v}")).unwrap_err();
        assert!(err.starts_with("E:"));
    }

    #[test]
    fn should_parse_duration_with_suffixes() {
        assert_eq!(
            parse_duration_custom_err("24h", |v| v.to_string()).unwrap(),
            Some(Duration::from_secs(24 * 3600))
        );
        assert_eq!(
            parse_duration_custom_err("30m", |v| v.to_string()).unwrap(),
            Some(Duration::from_secs(30 * 60))
        );
        assert_eq!(
            parse_duration_custom_err("60s", |v| v.to_string()).unwrap(),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            parse_duration_custom_err("3600", |v| v.to_string()).unwrap(),
            Some(Duration::from_secs(3600))
        );
    }

    #[test]
    fn should_parse_duration_case_insensitive() {
        assert_eq!(
            parse_duration_custom_err("1H", |v| v.to_string()).unwrap(),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            parse_duration_custom_err("1M", |v| v.to_string()).unwrap(),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            parse_duration_custom_err("1S", |v| v.to_string()).unwrap(),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn should_return_none_on_empty_for_duration() {
        assert_eq!(
            parse_duration_custom_err("", |v| v.to_string()).unwrap(),
            None
        );
        assert_eq!(
            parse_duration_custom_err("  ", |v| v.to_string()).unwrap(),
            None
        );
    }

    #[test]
    fn should_error_on_invalid_duration() {
        let err = parse_duration_custom_err("abc", |v| format!("E:{v}")).unwrap_err();
        assert!(err.starts_with("E:"));
        let err = parse_duration_custom_err("10x", |v| format!("E:{v}")).unwrap_err();
        assert!(err.starts_with("E:"));
    }

    // -------------------------
    // parse_compound_duration_custom_err tests
    // -------------------------

    #[test]
    fn should_parse_compound_duration_seconds_only() {
        let m = |v: &str| v.to_string();
        assert_eq!(
            parse_compound_duration_custom_err("30", m).unwrap(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            parse_compound_duration_custom_err("30s", m).unwrap(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            parse_compound_duration_custom_err("  60s  ", m).unwrap(),
            Some(Duration::from_secs(60))
        );
    }

    #[test]
    fn should_parse_compound_duration_minutes() {
        let m = |v: &str| v.to_string();
        assert_eq!(
            parse_compound_duration_custom_err("5min", m).unwrap(),
            Some(Duration::from_secs(300))
        );
        assert_eq!(
            parse_compound_duration_custom_err("5m", m).unwrap(),
            Some(Duration::from_secs(300))
        );
    }

    #[test]
    fn should_parse_compound_duration_hours() {
        let m = |v: &str| v.to_string();
        assert_eq!(
            parse_compound_duration_custom_err("1h", m).unwrap(),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            parse_compound_duration_custom_err("2h", m).unwrap(),
            Some(Duration::from_secs(7200))
        );
    }

    #[test]
    fn should_parse_compound_duration_combined() {
        let m = |v: &str| v.to_string();
        assert_eq!(
            parse_compound_duration_custom_err("1h 30min", m).unwrap(),
            Some(Duration::from_secs(5400))
        );
        assert_eq!(
            parse_compound_duration_custom_err("1h30min", m).unwrap(),
            Some(Duration::from_secs(5400))
        );
        assert_eq!(
            parse_compound_duration_custom_err("1h 30m", m).unwrap(),
            Some(Duration::from_secs(5400))
        );
        assert_eq!(
            parse_compound_duration_custom_err("2h 15min 30s", m).unwrap(),
            Some(Duration::from_secs(8130))
        );
    }

    #[test]
    fn should_return_none_on_empty_for_compound_duration() {
        let m = |v: &str| v.to_string();
        assert_eq!(parse_compound_duration_custom_err("", m).unwrap(), None);
        assert_eq!(parse_compound_duration_custom_err("  ", m).unwrap(), None);
    }

    #[test]
    fn should_return_zero_for_compound_duration_zero() {
        let m = |v: &str| v.to_string();
        assert_eq!(
            parse_compound_duration_custom_err("0", m).unwrap(),
            Some(Duration::ZERO)
        );
        assert_eq!(
            parse_compound_duration_custom_err("0s", m).unwrap(),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn should_reject_invalid_compound_duration() {
        let m = |v: &str| format!("E:{v}");
        assert!(parse_compound_duration_custom_err("abc", m).is_err());
    }
}
