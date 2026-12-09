use std::path::PathBuf;

/// Returns the cgroup v2 root directory.
/// It first checks the `RUNR_CGROUP_DIR` environment variable,
/// and falls back to `/sys/fs/cgroup` if not set.
pub fn get_cgroup_v2_root() -> PathBuf {
    std::env::var("RUNR_CGROUP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/sys/fs/cgroup"))
}

/// Returns the proc filesystem root directory.
/// It first checks the `RUNR_PROC_DIR` environment variable,
/// and falls back to `/proc` if not set.
pub fn get_proc_root() -> PathBuf {
    std::env::var("RUNR_PROC_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/proc"))
}

/// Returns the base directory for service logs.
/// It first checks the `RUNR_LOG_DIR` environment variable,
/// and falls back to `/var/log/runr` if not set.
pub fn get_log_dir() -> PathBuf {
    std::env::var("RUNR_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/var/log/runr"))
}

/// Returns the timeout (in ms) to wait for log file appearance when following.
/// It first checks the `RUNR_LOG_FOLLOW_TIMEOUT_MS` environment variable,
/// and falls back to 5000 if not set.
pub fn get_log_follow_timeout_ms() -> u64 {
    std::env::var("RUNR_LOG_FOLLOW_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(5000)
}

/// Returns the interval (in ms) between log file presence checks when following.
/// It first checks the `RUNR_LOG_FOLLOW_INTERVAL_MS` environment variable,
/// and falls back to 200 if not set.
pub fn get_log_follow_interval_ms() -> u64 {
    std::env::var("RUNR_LOG_FOLLOW_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200)
}

/// Splits the value of `Environment=` into `NAME=VALUE` assignments.
///
/// Assignments are separated by whitespace. Single or double quotes keep the
/// words of one assignment together, so a value may contain spaces:
/// `"A=one two"`, `B="three four"` and `C='five six'` each give one assignment.
/// The quotes themselves are not part of the value.
///
/// A word without `=` or an unterminated quote is an error: such a word is a
/// typo, and dropping it silently left the service with another environment
/// than the one written in the unit file.
pub fn parse_env_assignments(input: &str) -> Result<Vec<(String, String)>, String> {
    let mut assignments = Vec::new();
    let mut word = String::new();
    // The word counts even while it is empty: `A=""` sets `A` to an empty value.
    let mut started = false;
    let mut chars = input.chars();

    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' => {
                if started {
                    assignments.push(parse_assignment(std::mem::take(&mut word))?);
                    started = false;
                }
            }
            '\'' | '"' => {
                started = true;
                let mut closed = false;
                let quoted: String = chars
                    .by_ref()
                    .take_while(|&c| {
                        if c == ch {
                            closed = true;
                            false
                        } else {
                            true
                        }
                    })
                    .collect();
                if !closed {
                    return Err(format!("unterminated quote in '{input}'"));
                }
                word.push_str(&quoted);
            }
            _ => {
                started = true;
                word.push(ch);
            }
        }
    }
    if started {
        assignments.push(parse_assignment(word)?);
    }
    Ok(assignments)
}

fn parse_assignment(word: String) -> Result<(String, String), String> {
    match word.split_once('=') {
        Some((name, value)) if is_env_name(name) => Ok((name.to_string(), value.to_string())),
        _ => Err(format!("'{word}' is not a NAME=VALUE assignment")),
    }
}

/// A variable name as POSIX defines it: letters, digits and `_`, not starting
/// with a digit.
fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> Vec<(String, String)> {
        parse_env_assignments(input).unwrap_or_else(|e| panic!("{input:?}: {e}"))
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn should_split_whitespace_separated_assignments() {
        assert_eq!(parse("A=1 B=two"), pairs(&[("A", "1"), ("B", "two")]));
        assert_eq!(parse("  A=1   B=2  "), pairs(&[("A", "1"), ("B", "2")]));
        assert_eq!(parse("A="), pairs(&[("A", "")]));
        assert!(parse("").is_empty());
        assert!(parse("   ").is_empty());
    }

    #[test]
    fn should_keep_quoted_values_together() {
        // The whole assignment in quotes, like in systemd.
        assert_eq!(
            parse("\"A=one two\" B=3"),
            pairs(&[("A", "one two"), ("B", "3")])
        );
        // Only the value in quotes.
        assert_eq!(
            parse("A=\"one two\" B='three four'"),
            pairs(&[("A", "one two"), ("B", "three four")])
        );
        // An empty quoted value is still an assignment.
        assert_eq!(parse("A=\"\" B=x"), pairs(&[("A", ""), ("B", "x")]));
        assert_eq!(parse("\"EMPTY=\""), pairs(&[("EMPTY", "")]));
    }

    #[test]
    fn should_keep_spaces_and_quotes_inside_a_value() {
        assert_eq!(
            parse("A=\"it's here\" B='say \"hi\"'"),
            pairs(&[("A", "it's here"), ("B", "say \"hi\"")])
        );
        // Only the first `=` separates name and value.
        assert_eq!(parse("A=a=b"), pairs(&[("A", "a=b")]));
    }

    #[test]
    fn should_reject_words_that_are_not_assignments() {
        // These used to be dropped without a word.
        assert!(parse_env_assignments("TYPO B=2").is_err());
        assert!(parse_env_assignments("A=1 OOPS").is_err());
        assert!(parse_env_assignments("=value").is_err());
        assert!(parse_env_assignments("1ABC=x").is_err());
        assert!(parse_env_assignments("A-B=x").is_err());
    }

    #[test]
    fn should_reject_an_unterminated_quote() {
        assert!(parse_env_assignments("A=\"unterminated").is_err());
        assert!(parse_env_assignments("\"A=1").is_err());
    }
}
