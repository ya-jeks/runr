use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result as AnyResult};

use crate::common::config_utils::{parse_duration_custom_err, parse_size_bytes_custom_err};
use crate::common::ini_utils::{IniLine, classify_ini_line};
use crate::config::parser::ServiceParseError as ParseError;

use super::{LogSection, RestartPolicy, Service, ServiceType};

impl Service {
    /// Pure parser: parse a service unit from an INI-like string.
    /// Supported minimal subset:
    /// - [Service]\nType=simple|exec|oneshot\nWorkingDirectory=/path\nUser=..\nGroup=..\nCgroup=/sys/fs/cgroup/<group>/cgroup.procs\nEnvironment=KEY=VAL [KEY2=VAL2...]\nEnvironmentFile=[-]/path (multiple)\nExecStart=cmd args...\nRestart=no|on-failure|always\nTimeoutStopSec=10s|10\nTimeoutSec=10s|10\nRestartSec=2s|2
    pub fn parse_from_str(input: &str) -> Result<Service, ParseError> {
        let mut current_section: Option<String> = None;
        let mut out = Service::default();

        // [Log] accumulators
        let mut saw_log_section = false;
        let mut log_dir: Option<PathBuf> = None;
        let mut log_file_size: Option<u64> = None;
        let mut log_file_count: Option<u32> = None;
        let mut log_rotate_every: Option<Duration> = None;
        let mut log_sink: Option<String> = None;
        let mut log_prefix: Option<String> = None;
        let mut log_prefix_sink: Option<String> = None;
        let mut log_prefix_file: Option<String> = None;

        for raw_line in input.lines() {
            let (key, value) = match classify_ini_line(raw_line) {
                IniLine::Skip => continue,
                IniLine::Section(name) => match name {
                    "Unit" | "Service" | "Log" => {
                        current_section = Some(name.to_string());
                        continue;
                    }
                    _ => return Err(ParseError::UnknownSection(name.to_string())),
                },
                IniLine::KeyValue(k, v) => (k, v),
            };

            let section = current_section
                .as_deref()
                .ok_or_else(|| ParseError::NoSectionForKey(key.to_string()))?;

            match section {
                "Service" => match key {
                    "Type" => {
                        let v = value.to_ascii_lowercase();
                        out.service.r#type = match v.as_str() {
                            "simple" => ServiceType::Simple,
                            "oneshot" => ServiceType::Oneshot,
                            "forking" => ServiceType::Forking,
                            _ => {
                                return Err(ParseError::InvalidEnum(
                                    "Service.Type",
                                    value.to_string(),
                                ));
                            }
                        };
                    }
                    "Autostart" | "StartOnBoot" => {
                        let v = value.to_ascii_lowercase();
                        let parsed = match v.as_str() {
                            "yes" | "true" | "1" | "on" => Some(true),
                            "no" | "false" | "0" | "off" => Some(false),
                            _ if v.is_empty() => None,
                            _ => {
                                return Err(ParseError::InvalidEnum(
                                    "Service.Autostart",
                                    value.to_string(),
                                ));
                            }
                        };
                        out.service.autostart = parsed;
                    }
                    "Name" => {
                        if value.is_empty() {
                            out.service.name = None;
                        } else {
                            out.service.name = Some(value.to_string());
                        }
                    }
                    "WorkingDirectory" => {
                        if value.is_empty() {
                            out.service.working_directory = None;
                        } else {
                            out.service.working_directory = Some(PathBuf::from(value));
                        }
                    }
                    "User" => {
                        if value.is_empty() {
                            out.service.user = None;
                        } else {
                            out.service.user = Some(value.to_string());
                        }
                    }
                    "Group" => {
                        if value.is_empty() {
                            out.service.group = None;
                        } else {
                            out.service.group = Some(value.to_string());
                        }
                    }
                    "Cgroup" | "CgroupProcPath" | "CgroupProcPidsFile" => {
                        // Expect full path to the cgroup.procs file, e.g.,
                        // /sys/fs/cgroup/<group>/cgroup.procs
                        if value.is_empty() {
                            out.service.cgroup_procs_path = None;
                        } else {
                            out.service.cgroup_procs_path = Some(PathBuf::from(value));
                        }
                    }
                    "Environment" => {
                        if !value.is_empty() {
                            // Support multiple tokens separated by whitespace
                            for token in value.split_whitespace() {
                                if let Some((k, v)) = token.split_once('=') {
                                    out.service.environment.push((k.to_string(), v.to_string()));
                                }
                            }
                        }
                    }
                    "EnvironmentFile" => {
                        if !value.is_empty() {
                            // Support multiple whitespace separated paths
                            for token in value.split_whitespace() {
                                let (optional, path_str) =
                                    if let Some(rest) = token.strip_prefix('-') {
                                        (true, rest)
                                    } else {
                                        (false, token)
                                    };
                                if !path_str.is_empty() {
                                    out.service
                                        .environment_files
                                        .push((optional, PathBuf::from(path_str)));
                                }
                            }
                        }
                    }
                    "ExecStart" => {
                        out.service.exec_start = value.to_string();
                    }
                    "ExecStartPre" => {
                        if value.is_empty() {
                            out.service.exec_start_pre = None;
                        } else {
                            out.service.exec_start_pre = Some(value.to_string());
                        }
                    }
                    "Restart" => {
                        let v = value.to_ascii_lowercase();
                        out.service.restart = v.parse().map_err(|_| {
                            ParseError::InvalidEnum("Service.Restart", value.to_string())
                        })?;
                    }
                    "TimeoutStopSec" => {
                        let dur = parse_duration_custom_err(value, |v| {
                            ParseError::InvalidDuration(v.to_string())
                        })?;
                        out.service.timeout_stop = dur;
                    }
                    "TimeoutStartSec" => {
                        let dur = parse_duration_custom_err(value, |v| {
                            ParseError::InvalidDuration(v.to_string())
                        })?;
                        out.service.timeout_start = dur;
                    }
                    "TimeoutSec" => {
                        let dur = parse_duration_custom_err(value, |v| {
                            ParseError::InvalidDuration(v.to_string())
                        })?;
                        out.service.timeout_sec = dur;
                    }
                    "RestartSec" => {
                        let dur = parse_duration_custom_err(value, |v| {
                            ParseError::InvalidDuration(v.to_string())
                        })?;
                        out.service.restart_sec = dur;
                    }
                    "Nice" => {
                        if value.is_empty() {
                            out.service.nice = None;
                        } else {
                            let v: i32 = value.parse().map_err(|_| {
                                ParseError::InvalidEnum("Service.Nice", value.to_string())
                            })?;
                            out.service.nice = Some(v);
                        }
                    }
                    "LimitNOFILE" => {
                        if value.is_empty() {
                            out.service.limit_nofile = None;
                        } else {
                            let v: u64 = value.parse().map_err(|_| {
                                ParseError::InvalidEnum("Service.LimitNOFILE", value.to_string())
                            })?;
                            out.service.limit_nofile = Some(v);
                        }
                    }
                    "ExecReload" => {
                        if value.is_empty() {
                            out.service.exec_reload = None;
                        } else {
                            out.service.exec_reload = Some(value.to_string());
                        }
                    }
                    "ExecStop" => {
                        if value.is_empty() {
                            out.service.exec_stop = None;
                        } else {
                            out.service.exec_stop = Some(value.to_string());
                        }
                    }
                    "MaxMemoryRSS" => {
                        out.service.max_memory_rss = parse_size_bytes_custom_err(value, |_| {
                            ParseError::InvalidEnum("Service.MaxMemoryRSS", value.to_string())
                        })?;
                    }
                    "CapabilityBoundingSet" => {
                        // whitespace separated list of capabilities
                        out.service.capability_bounding_set = value
                            .split_whitespace()
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string())
                            .collect();
                    }
                    "PIDFile" => {
                        if value.is_empty() {
                            out.service.pid_file = None;
                        } else {
                            out.service.pid_file = Some(PathBuf::from(value));
                        }
                    }
                    "KillMode" => {
                        let v = value.to_ascii_lowercase();
                        out.service.kill_mode = v.parse().map_err(|_| {
                            ParseError::InvalidEnum("Service.KillMode", value.to_string())
                        })?;
                    }
                    "AdoptSurvivors" => {
                        let v = value.to_ascii_lowercase();
                        out.service.adopt_survivors = match v.as_str() {
                            "yes" | "true" | "1" | "on" => true,
                            "no" | "false" | "0" | "off" => false,
                            _ => {
                                return Err(ParseError::InvalidEnum(
                                    "Service.AdoptSurvivors",
                                    value.to_string(),
                                ));
                            }
                        };
                    }
                    _ => return Err(ParseError::UnknownKey("Service", key.to_string())),
                },
                "Unit" => match key {
                    "Description" => {
                        // ignore for now, but allow in file
                    }
                    _ => return Err(ParseError::UnknownKey("Unit", key.to_string())),
                },
                "Log" => {
                    saw_log_section = true;
                    match key {
                        "Directory" => {
                            if value.is_empty() {
                                log_dir = None;
                            } else {
                                log_dir = Some(PathBuf::from(value));
                            }
                        }
                        "FileSize" => {
                            let sz = parse_size_bytes_custom_err(value, |v| {
                                ParseError::InvalidEnum("Log.FileSize", v.to_string())
                            })?;
                            log_file_size = sz;
                        }
                        "FileCount" => {
                            if value.is_empty() {
                                log_file_count = None;
                            } else {
                                let cnt: u32 = value.parse().map_err(|_| {
                                    ParseError::InvalidEnum("Log.FileCount", value.to_string())
                                })?;
                                log_file_count = Some(cnt);
                            }
                        }
                        "RotateEvery" => {
                            let dur = parse_duration_custom_err(value, |v| {
                                ParseError::InvalidDuration(v.to_string())
                            })?;
                            log_rotate_every = dur;
                        }
                        "Sink" => {
                            if value.is_empty() {
                                log_sink = None;
                            } else {
                                let v = value.to_ascii_lowercase();
                                match v.as_str() {
                                    "none" | "stdout" | "stderr" => {
                                        log_sink = Some(v);
                                    }
                                    _ => {
                                        return Err(ParseError::InvalidEnum(
                                            "Log.Sink",
                                            value.to_string(),
                                        ));
                                    }
                                }
                            }
                        }
                        "Prefix" => {
                            if value.is_empty() {
                                log_prefix = None;
                            } else {
                                validate_prefix_pattern(value)?;
                                log_prefix = Some(value.to_string());
                            }
                        }
                        "PrefixSink" => {
                            if value.is_empty() {
                                log_prefix_sink = None;
                            } else {
                                validate_prefix_pattern(value)?;
                                log_prefix_sink = Some(value.to_string());
                            }
                        }
                        "PrefixFile" => {
                            if value.is_empty() {
                                log_prefix_file = None;
                            } else {
                                validate_prefix_pattern(value)?;
                                log_prefix_file = Some(value.to_string());
                            }
                        }
                        _ => return Err(ParseError::UnknownKey("Log", key.to_string())),
                    }
                }
                _ => return Err(ParseError::UnknownSection(section.to_string())),
            }
        }

        // TimeoutSec is a shorthand for both TimeoutStartSec and TimeoutStopSec (like systemd).
        if out.service.timeout_stop.is_none() {
            out.service.timeout_stop = out.service.timeout_sec;
        }
        if out.service.timeout_start.is_none() {
            out.service.timeout_start = out.service.timeout_sec;
        }

        if out.service.exec_start.trim().is_empty() {
            return Err(ParseError::MissingField("Service.ExecStart"));
        }

        // Finalize [Log]
        if saw_log_section {
            if log_dir.is_none() && log_sink.is_none() {
                return Err(ParseError::MissingField("Log.Directory or Log.Sink"));
            }
            let file_size_bytes = log_file_size.unwrap_or(100 * 1024 * 1024);
            let file_count = log_file_count.unwrap_or(7);
            let rotate_every = log_rotate_every.unwrap_or(Duration::from_secs(24 * 60 * 60));
            out.log = Some(LogSection {
                directory: log_dir,
                file_size_bytes,
                file_count,
                rotate_every,
                sink: log_sink,
                prefix: log_prefix,
                prefix_sink: log_prefix_sink,
                prefix_file: log_prefix_file,
            });
        }

        // Fail-fast validation rules
        // 1) ExecStart must be provided (minimal requirement)
        if out.service.exec_start.trim().is_empty() {
            return Err(ParseError::MissingField("Service.ExecStart"));
        }
        // 2) For Type=oneshot we require explicit Restart=no
        if matches!(out.service.r#type, ServiceType::Oneshot)
            && out.service.restart != RestartPolicy::No
        {
            // Important: default Restart policy is Always, which makes implicit oneshot invalid.
            // We intentionally fail fast here to force explicit Restart=no for oneshot.
            return Err(ParseError::InvalidEnum(
                "Service.Restart",
                format!(
                    "invalid for Type=oneshot: expected 'no', got '{:?}'",
                    out.service.restart
                ),
            ));
        }

        // 3) For Type=forking, PIDFile is optional.
        // If PIDFile is not set, the service will be monitored via process group (PGID).

        // 4) AdoptSurvivors: silently ignore for non-simple services.
        // The field only has effect in SimpleServiceActor; forking/oneshot actors don't read it.
        if !matches!(out.service.r#type, ServiceType::Simple) {
            out.service.adopt_survivors = false;
        }

        Ok(out)
    }

    /// Orchestrator: load from file path with I/O and map to anyhow::Result for app-level usage
    pub fn load_from_file(path: impl AsRef<Path>) -> AnyResult<Service> {
        let path_ref = path.as_ref();
        let content = std::fs::read_to_string(path_ref)
            .with_context(|| format!("failed to read service file: {}", path_ref.display()))?;
        let svc = Service::parse_from_str(&content)
            .with_context(|| format!("failed to parse service file: {}", path_ref.display()))?;
        Ok(svc)
    }
}

/// Validate prefix pattern placeholders at parse time.
/// Accepted: %s (service name), %T (time), %% (literal %).
fn validate_prefix_pattern(pattern: &str) -> Result<(), ParseError> {
    let bytes = pattern.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 1 >= bytes.len() {
                return Err(ParseError::InvalidEnum(
                    "Log.Prefix",
                    format!("trailing '%' in pattern: {}", pattern),
                ));
            }
            match bytes[i + 1] {
                b's' | b'T' | b'd' | b'I' | b'U' | b'p' | b'S' | b'R' | b'%' => {
                    i += 2;
                }
                ch => {
                    return Err(ParseError::InvalidEnum(
                        "Log.Prefix",
                        format!(
                            "unknown placeholder '%{}' in pattern: {}",
                            ch as char, pattern
                        ),
                    ));
                }
            }
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// Parse a simple environment file (KEY=VAL lines).
/// Comments (#, ;) and empty lines are ignored.
/// Quotes (single or double) around values are stripped, matching systemd behavior.
/// Supports backslash continuation: lines ending with \ are joined with the next line.
pub fn parse_env_file(path: &Path) -> AnyResult<Vec<(String, String)>> {
    let content = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read environment file: {}", path.display()))?;
    let mut out = Vec::new();

    // Process lines with backslash continuation support
    let lines_iter = content.lines();
    let mut accumulated_line = String::new();

    for line in lines_iter {
        let trimmed = line.trim();

        // Skip comments and empty lines (only if not in continuation)
        if accumulated_line.is_empty()
            && (trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';'))
        {
            continue;
        }

        // Check if line ends with backslash (continuation)
        if let Some(without_backslash) = trimmed.strip_suffix('\\') {
            // Remove trailing backslash and accumulate
            accumulated_line.push_str(without_backslash);
            accumulated_line.push(' '); // Add space between continued lines
            continue;
        }

        // No continuation, process the complete line
        accumulated_line.push_str(trimmed);

        // Parse KEY=VALUE
        if let Some((k, v)) = accumulated_line.split_once('=') {
            let value = strip_quotes(v.trim());
            out.push((k.trim().to_string(), value));
        }

        // Reset for next line
        accumulated_line.clear();
    }

    Ok(out)
}

/// Strip surrounding quotes (single or double) from a string value.
/// This matches systemd's behavior for EnvironmentFile parsing.
fn strip_quotes(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

// --- Helpers to resolve user/group identifiers on Unix ---
#[cfg(unix)]
/// Resolve user string to numeric uid.
///
/// Rules:
/// - If string is all digits — parse as uid (`u32`).
/// - Otherwise lookup user by name via system DBs (`/etc/passwd`, NSS).
/// - Error if user not found or lookup fails.
pub fn resolve_user_to_uid(user: &str) -> AnyResult<u32> {
    if user.chars().all(|c| c.is_ascii_digit()) {
        let uid: u32 = user
            .parse()
            .with_context(|| format!("invalid numeric uid: {}", user))?;
        return Ok(uid);
    }
    use nix::unistd::User;
    match User::from_name(user).map_err(|e| anyhow::anyhow!(e.to_string()))? {
        Some(u) => Ok(u.uid.as_raw()),
        None => Err(anyhow::anyhow!(format!("user not found: {}", user))),
    }
}

/// User information returned by resolve_user_info.
#[cfg(unix)]
#[derive(Debug, Clone)]
pub struct UserInfo {
    pub uid: u32,
    pub home_dir: PathBuf,
}

#[cfg(unix)]
/// Resolve user string to uid and home directory.
///
/// Rules:
/// - If the string is all digits — parse as uid and lookup user by uid.
/// - Otherwise lookup user by name via system DBs (`/etc/passwd`, NSS).
/// - Returns uid and home directory.
/// - Error if user not found or lookup fails.
pub fn resolve_user_info(user: &str) -> AnyResult<UserInfo> {
    use nix::unistd::{Uid, User};

    if user.chars().all(|c| c.is_ascii_digit()) {
        let uid: u32 = user
            .parse()
            .with_context(|| format!("invalid numeric uid: {}", user))?;
        // Lookup user by uid to get home directory
        match User::from_uid(Uid::from_raw(uid)).map_err(|e| anyhow::anyhow!(e.to_string()))? {
            Some(u) => Ok(UserInfo {
                uid,
                home_dir: u.dir,
            }),
            None => {
                // User not found by uid, return uid with empty home (fallback)
                Ok(UserInfo {
                    uid,
                    home_dir: PathBuf::new(),
                })
            }
        }
    } else {
        match User::from_name(user).map_err(|e| anyhow::anyhow!(e.to_string()))? {
            Some(u) => Ok(UserInfo {
                uid: u.uid.as_raw(),
                home_dir: u.dir,
            }),
            None => Err(anyhow::anyhow!(format!("user not found: {}", user))),
        }
    }
}

#[cfg(unix)]
/// Resolve group string to numeric gid.
///
/// Rules are analogous to `resolve_user_to_uid`.
pub fn resolve_group_to_gid(group: &str) -> AnyResult<u32> {
    if group.chars().all(|c| c.is_ascii_digit()) {
        let gid: u32 = group
            .parse()
            .with_context(|| format!("invalid numeric gid: {}", group))?;
        return Ok(gid);
    }
    use nix::unistd::Group;
    match Group::from_name(group).map_err(|e| anyhow::anyhow!(e.to_string()))? {
        Some(g) => Ok(g.gid.as_raw()),
        None => Err(anyhow::anyhow!(format!("group not found: {}", group))),
    }
}
