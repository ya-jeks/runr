//! Syslog server configuration parsing.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result as AnyResult};
use thiserror::Error;

use crate::common::config_utils::{parse_duration_custom_err, parse_size_bytes_custom_err};
use crate::common::ini_utils::{IniLine, classify_ini_line};

/// Errors that can occur during syslog configuration parsing.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SyslogParseError {
    #[error("missing required field: {0}")]
    MissingField(&'static str),
    #[error("invalid value for {0}: {1}")]
    InvalidValue(&'static str, String),
    #[error("unknown section: {0}")]
    UnknownSection(String),
    #[error("unknown key in {0}: {1}")]
    UnknownKey(&'static str, String),
    #[error("no section for key: {0}")]
    NoSectionForKey(String),
    #[error("duplicate section: {0}")]
    DuplicateSection(String),
    #[error("duplicate appname: {0}")]
    DuplicateAppname(String),
    #[error("line is not a Key=Value assignment: {0}")]
    NotAnAssignment(String),
}

/// Configuration for a routing rule.
#[derive(Debug, Clone)]
pub struct SyslogRule {
    /// Rule name (section name)
    pub name: String,
    /// appname from syslog message
    pub appname: String,
    /// Directory for log files
    pub directory: PathBuf,
    /// Maximum file size in bytes
    pub max_size: u64,
    /// Number of files for rotation
    pub max_count: u32,
    /// Maximum age of files
    pub max_age: Duration,
}

/// Configuration for the default rule.
#[derive(Debug, Clone)]
pub struct SyslogDefault {
    /// Directory for log files
    pub directory: PathBuf,
    /// Maximum file size in bytes
    pub max_size: u64,
    /// Number of files for rotation
    pub max_count: u32,
    /// Maximum age of files
    pub max_age: Duration,
}

/// Full syslog server configuration.
#[derive(Debug, Clone)]
pub struct SyslogConfig {
    /// Unix socket path (e.g., /dev/log)
    pub listen: PathBuf,
    /// Routing rules by appname
    pub rules: Vec<SyslogRule>,
    /// Default rule
    pub default: SyslogDefault,
}

// Default values
const DEFAULT_MAX_SIZE: u64 = 10 * 1024 * 1024; // 10M
const DEFAULT_MAX_COUNT: u32 = 7;
const DEFAULT_MAX_AGE_SECS: u64 = 7 * 24 * 3600; // 7 days

impl SyslogConfig {
    /// Parse syslog configuration from an INI-like string.
    ///
    /// Format:
    /// ```ini
    /// [server]
    /// listen = /dev/log
    ///
    /// [default]
    /// directory = /var/log/syslog
    /// max_size = 10M
    /// max_count = 7
    /// max_age = 7d
    ///
    /// [rule:myapp]
    /// appname = myapp
    /// directory = /var/log/myapp
    /// max_size = 50M
    /// max_count = 10
    /// max_age = 30d
    /// ```
    pub fn parse_from_str(input: &str) -> Result<SyslogConfig, SyslogParseError> {
        let mut current_section: Option<String> = None;

        // Server section
        let mut listen: Option<PathBuf> = None;
        let mut saw_server = false;

        // Default section
        let mut default_directory: Option<PathBuf> = None;
        let mut default_max_size: Option<u64> = None;
        let mut default_max_count: Option<u32> = None;
        let mut default_max_age: Option<Duration> = None;
        let mut saw_default = false;

        // Rules (dynamic sections)
        let mut rules: Vec<SyslogRule> = Vec::new();
        let mut current_rule_name: Option<String> = None;
        let mut rule_appname: Option<String> = None;
        let mut rule_directory: Option<PathBuf> = None;
        let mut rule_max_size: Option<u64> = None;
        let mut rule_max_count: Option<u32> = None;
        let mut rule_max_age: Option<Duration> = None;

        // Helper to finalize current rule
        let finalize_rule = |name: &str,
                             appname: Option<String>,
                             directory: Option<PathBuf>,
                             max_size: Option<u64>,
                             max_count: Option<u32>,
                             max_age: Option<Duration>|
         -> Result<SyslogRule, SyslogParseError> {
            let appname = appname.ok_or(SyslogParseError::MissingField("rule.appname"))?;
            let directory = directory.ok_or(SyslogParseError::MissingField("rule.directory"))?;
            Ok(SyslogRule {
                name: name.to_string(),
                appname,
                directory,
                max_size: max_size.unwrap_or(DEFAULT_MAX_SIZE),
                max_count: max_count.unwrap_or(DEFAULT_MAX_COUNT),
                max_age: max_age.unwrap_or(Duration::from_secs(DEFAULT_MAX_AGE_SECS)),
            })
        };

        for raw_line in input.lines() {
            let (key, value) = match classify_ini_line(raw_line) {
                IniLine::Skip => continue,
                IniLine::Section(section_name) => {
                    // Finalize previous rule if any
                    if let Some(rule_name) = current_rule_name.take() {
                        let rule = finalize_rule(
                            &rule_name,
                            rule_appname.take(),
                            rule_directory.take(),
                            rule_max_size.take(),
                            rule_max_count.take(),
                            rule_max_age.take(),
                        )?;
                        rules.push(rule);
                    }

                    match section_name {
                        "server" => {
                            if saw_server {
                                return Err(SyslogParseError::DuplicateSection(
                                    "server".to_string(),
                                ));
                            }
                            saw_server = true;
                            current_section = Some("server".to_string());
                        }
                        "default" => {
                            if saw_default {
                                return Err(SyslogParseError::DuplicateSection(
                                    "default".to_string(),
                                ));
                            }
                            saw_default = true;
                            current_section = Some("default".to_string());
                        }
                        _ => {
                            // Dynamic rule section - any other section is a rule
                            current_section = Some(section_name.to_string());
                            current_rule_name = Some(section_name.to_string());
                        }
                    }
                    continue;
                }
                IniLine::NotAnAssignment(line) => {
                    return Err(SyslogParseError::NotAnAssignment(line.to_string()));
                }
                IniLine::KeyValue(k, v) => (k, v),
            };

            let section = current_section
                .as_deref()
                .ok_or_else(|| SyslogParseError::NoSectionForKey(key.to_string()))?;

            match section {
                "server" => match key {
                    "listen" => {
                        listen = Some(PathBuf::from(value));
                    }
                    _ => {
                        return Err(SyslogParseError::UnknownKey("server", key.to_string()));
                    }
                },
                "default" => match key {
                    "directory" => {
                        default_directory = Some(PathBuf::from(value));
                    }
                    "max_size" => {
                        default_max_size = parse_size_bytes_custom_err(value, |v| {
                            SyslogParseError::InvalidValue("default.max_size", v.to_string())
                        })?;
                    }
                    "max_count" => {
                        let count: u32 = value.parse().map_err(|_| {
                            SyslogParseError::InvalidValue("default.max_count", value.to_string())
                        })?;
                        default_max_count = Some(count);
                    }
                    "max_age" => {
                        default_max_age = parse_duration_custom_err(value, |v| {
                            SyslogParseError::InvalidValue("default.max_age", v.to_string())
                        })?;
                    }
                    _ => {
                        return Err(SyslogParseError::UnknownKey("default", key.to_string()));
                    }
                },
                // Dynamic rule section
                _ => match key {
                    "appname" => {
                        rule_appname = Some(value.to_string());
                    }
                    "directory" => {
                        rule_directory = Some(PathBuf::from(value));
                    }
                    "max_size" => {
                        rule_max_size = parse_size_bytes_custom_err(value, |v| {
                            SyslogParseError::InvalidValue("rule.max_size", v.to_string())
                        })?;
                    }
                    "max_count" => {
                        let count: u32 = value.parse().map_err(|_| {
                            SyslogParseError::InvalidValue("rule.max_count", value.to_string())
                        })?;
                        rule_max_count = Some(count);
                    }
                    "max_age" => {
                        rule_max_age = parse_duration_custom_err(value, |v| {
                            SyslogParseError::InvalidValue("rule.max_age", v.to_string())
                        })?;
                    }
                    _ => {
                        return Err(SyslogParseError::UnknownKey("rule", key.to_string()));
                    }
                },
            }
        }

        // Finalize last rule if any
        if let Some(rule_name) = current_rule_name.take() {
            let rule = finalize_rule(
                &rule_name,
                rule_appname.take(),
                rule_directory.take(),
                rule_max_size.take(),
                rule_max_count.take(),
                rule_max_age.take(),
            )?;
            rules.push(rule);
        }

        // Check for duplicate appnames
        let mut seen_appnames = std::collections::HashSet::new();
        for rule in &rules {
            if !seen_appnames.insert(&rule.appname) {
                return Err(SyslogParseError::DuplicateAppname(rule.appname.clone()));
            }
        }

        // Validate required fields
        let listen = listen.ok_or(SyslogParseError::MissingField("server.listen"))?;
        let default_directory =
            default_directory.ok_or(SyslogParseError::MissingField("default.directory"))?;

        Ok(SyslogConfig {
            listen,
            rules,
            default: SyslogDefault {
                directory: default_directory,
                max_size: default_max_size.unwrap_or(DEFAULT_MAX_SIZE),
                max_count: default_max_count.unwrap_or(DEFAULT_MAX_COUNT),
                max_age: default_max_age.unwrap_or(Duration::from_secs(DEFAULT_MAX_AGE_SECS)),
            },
        })
    }

    /// Load syslog configuration from a file.
    pub fn load_from_file(path: impl AsRef<Path>) -> AnyResult<SyslogConfig> {
        let content = std::fs::read_to_string(path.as_ref())
            .with_context(|| format!("failed to read syslog config: {:?}", path.as_ref()))?;
        SyslogConfig::parse_from_str(&content)
            .with_context(|| format!("failed to parse syslog config: {:?}", path.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_reject_a_line_without_an_equal_sign() {
        let input = "[server]\nlisten /dev/log\n";
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert!(
            matches!(err, SyslogParseError::NotAnAssignment(ref line) if line == "listen /dev/log"),
            "{err}"
        );
    }

    #[test]
    fn should_parse_minimal_config() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog
"#;
        let config = SyslogConfig::parse_from_str(input).expect("should parse");
        assert_eq!(config.listen, PathBuf::from("/dev/log"));
        assert_eq!(config.default.directory, PathBuf::from("/var/log/syslog"));
        assert_eq!(config.default.max_size, DEFAULT_MAX_SIZE);
        assert_eq!(config.default.max_count, DEFAULT_MAX_COUNT);
        assert_eq!(
            config.default.max_age,
            Duration::from_secs(DEFAULT_MAX_AGE_SECS)
        );
        assert!(config.rules.is_empty());
    }

    #[test]
    fn should_parse_config_with_all_default_fields() {
        let input = r#"
[server]
listen = /run/syslog.sock

[default]
directory = /var/log/default
max_size = 50M
max_count = 10
max_age = 24h
"#;
        let config = SyslogConfig::parse_from_str(input).expect("should parse");
        assert_eq!(config.listen, PathBuf::from("/run/syslog.sock"));
        assert_eq!(config.default.directory, PathBuf::from("/var/log/default"));
        assert_eq!(config.default.max_size, 50 * 1024 * 1024);
        assert_eq!(config.default.max_count, 10);
        assert_eq!(config.default.max_age, Duration::from_secs(24 * 3600));
    }

    #[test]
    fn should_parse_config_without_blank_lines() {
        // Test parsing config without blank lines between sections
        let input = r#"[server]
listen = /dev/log
[default]
directory = /var/log/syslog
max_size = 10M
max_count = 7
max_age = 168h
[myapp]
appname = myapp
directory = /var/log/myapp
max_size = 10M
max_count = 5
max_age = 168h
"#;
        let config = SyslogConfig::parse_from_str(input).expect("should parse without blank lines");
        assert_eq!(config.listen, PathBuf::from("/dev/log"));
        assert_eq!(config.default.directory, PathBuf::from("/var/log/syslog"));
        assert_eq!(config.rules.len(), 1);
        assert_eq!(config.rules[0].appname, "myapp");
    }

    #[test]
    fn should_parse_config_with_rules() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog

[nginx]
appname = nginx
directory = /var/log/nginx
max_size = 100M
max_count = 14
max_age = 30m

[myapp]
appname = myapp
directory = /var/log/myapp
"#;
        let config = SyslogConfig::parse_from_str(input).expect("should parse");
        assert_eq!(config.rules.len(), 2);

        let nginx = &config.rules[0];
        assert_eq!(nginx.name, "nginx");
        assert_eq!(nginx.appname, "nginx");
        assert_eq!(nginx.directory, PathBuf::from("/var/log/nginx"));
        assert_eq!(nginx.max_size, 100 * 1024 * 1024);
        assert_eq!(nginx.max_count, 14);
        assert_eq!(nginx.max_age, Duration::from_secs(30 * 60));

        let myapp = &config.rules[1];
        assert_eq!(myapp.name, "myapp");
        assert_eq!(myapp.appname, "myapp");
        assert_eq!(myapp.directory, PathBuf::from("/var/log/myapp"));
        // defaults
        assert_eq!(myapp.max_size, DEFAULT_MAX_SIZE);
        assert_eq!(myapp.max_count, DEFAULT_MAX_COUNT);
    }

    #[test]
    fn should_error_when_server_listen_missing() {
        let input = r#"
[default]
directory = /var/log/syslog
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(err, SyslogParseError::MissingField("server.listen"));
    }

    #[test]
    fn should_error_when_default_directory_missing() {
        let input = r#"
[server]
listen = /dev/log

[default]
max_size = 10M
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(err, SyslogParseError::MissingField("default.directory"));
    }

    #[test]
    fn should_error_when_rule_appname_missing() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog

[myrule]
directory = /var/log/myrule
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(err, SyslogParseError::MissingField("rule.appname"));
    }

    #[test]
    fn should_error_when_rule_directory_missing() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog

[myrule]
appname = myrule
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(err, SyslogParseError::MissingField("rule.directory"));
    }

    #[test]
    fn should_error_on_duplicate_server_section() {
        let input = r#"
[server]
listen = /dev/log

[server]
listen = /run/syslog.sock

[default]
directory = /var/log/syslog
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::DuplicateSection("server".to_string())
        );
    }

    #[test]
    fn should_error_on_duplicate_default_section() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog

[default]
directory = /var/log/other
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::DuplicateSection("default".to_string())
        );
    }

    #[test]
    fn should_error_on_duplicate_appname() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog

[rule1]
appname = myapp
directory = /var/log/rule1

[rule2]
appname = myapp
directory = /var/log/rule2
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(err, SyslogParseError::DuplicateAppname("myapp".to_string()));
    }

    #[test]
    fn should_error_on_unknown_key_in_server() {
        let input = r#"
[server]
listen = /dev/log
unknown = value

[default]
directory = /var/log/syslog
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::UnknownKey("server", "unknown".to_string())
        );
    }

    #[test]
    fn should_error_on_unknown_key_in_default() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog
unknown = value
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::UnknownKey("default", "unknown".to_string())
        );
    }

    #[test]
    fn should_error_on_unknown_key_in_rule() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog

[myrule]
appname = myrule
directory = /var/log/myrule
unknown = value
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::UnknownKey("rule", "unknown".to_string())
        );
    }

    #[test]
    fn should_error_on_key_without_section() {
        let input = r#"
listen = /dev/log

[default]
directory = /var/log/syslog
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(err, SyslogParseError::NoSectionForKey("listen".to_string()));
    }

    #[test]
    fn should_error_on_invalid_max_size() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog
max_size = invalid
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::InvalidValue("default.max_size", "invalid".to_string())
        );
    }

    #[test]
    fn should_error_on_invalid_max_count() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog
max_count = abc
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::InvalidValue("default.max_count", "abc".to_string())
        );
    }

    #[test]
    fn should_error_on_invalid_max_age() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog
max_age = invalid
"#;
        let err = SyslogConfig::parse_from_str(input).unwrap_err();
        assert_eq!(
            err,
            SyslogParseError::InvalidValue("default.max_age", "invalid".to_string())
        );
    }

    #[test]
    fn should_ignore_comments_and_empty_lines() {
        let input = r#"
# This is a comment
; This is also a comment

[server]
listen = /dev/log  # inline comments are NOT supported, this becomes part of value

[default]
directory = /var/log/syslog
"#;
        let config = SyslogConfig::parse_from_str(input).expect("should parse");
        // Note: inline comments are not stripped
        assert!(config.listen.to_string_lossy().contains("/dev/log"));
    }

    #[test]
    fn should_parse_duration_with_different_suffixes() {
        let input = r#"
[server]
listen = /dev/log

[default]
directory = /var/log/syslog
max_age = 3600
"#;
        let config = SyslogConfig::parse_from_str(input).expect("should parse");
        assert_eq!(config.default.max_age, Duration::from_secs(3600));
    }
}
