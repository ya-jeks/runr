use anyhow::{Result, bail};
use runr::http::dto::KillSignal;
use runr::orchestration::ServiceState;

use super::should_use_color;

/// Format boolean as "yes" or "no".
pub fn fmt_yes_no(v: bool) -> &'static str {
    if v { "yes" } else { "no" }
}

/// Format optional DateTime as RFC3339 string.
pub fn fmt_rfc3339_opt(dt: Option<chrono::DateTime<chrono::Utc>>) -> String {
    dt.map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|| "-".into())
}

pub const COLOR_RESET: &str = "\x1b[0m";
pub const COLOR_BOLD: &str = "\x1b[1m";
pub const COLOR_RED: &str = "\x1b[31m";
pub const COLOR_GREEN: &str = "\x1b[32m";
pub const COLOR_YELLOW: &str = "\x1b[33m";
pub const COLOR_CYAN: &str = "\x1b[36m";
pub const COLOR_DIM: &str = "\x1b[2m";

pub fn colorize(s: &str, color: &str) -> String {
    if should_use_color() {
        format!("{}{}{}", color, s, COLOR_RESET)
    } else {
        s.to_string()
    }
}

/// Colorize log line based on keywords.
pub fn colorize_log_line(line: &str) -> String {
    let lower = line.to_lowercase();
    if lower.contains("error") || lower.contains("err") || lower.contains("fatal") {
        colorize(line, COLOR_RED)
    } else if lower.contains("warn") || lower.contains("warning") {
        colorize(line, COLOR_YELLOW)
    } else if lower.contains("debug") || lower.contains("trace") {
        colorize(line, COLOR_DIM)
    } else {
        line.to_string()
    }
}

/// Colorize a single INI-style config line.
///
/// - Section headers `[...]` → BOLD
/// - Comments starting with `#` or `;` → DIM
/// - Key before `=` → CYAN, value stays plain
pub fn colorize_ini_line(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        colorize(line, COLOR_BOLD)
    } else if trimmed.starts_with('#') || trimmed.starts_with(';') {
        colorize(line, COLOR_DIM)
    } else if let Some(eq_pos) = line.find('=') {
        let key = &line[..eq_pos];
        let rest = &line[eq_pos..];
        format!("{}{}", colorize(key, COLOR_CYAN), rest)
    } else {
        line.to_string()
    }
}

/// Systemd-compatible active state string for a ServiceState.
pub fn active_state_str(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Running => "active",
        ServiceState::Starting | ServiceState::Backoff => "activating",
        ServiceState::Stopping => "deactivating",
        ServiceState::Stopped => "inactive",
        ServiceState::Failed => "failed",
    }
}

/// Systemd-compatible sub-state string for a ServiceState.
pub fn sub_state_str(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Running => "running",
        ServiceState::Starting => "start",
        ServiceState::Stopping => "stop",
        ServiceState::Stopped => "dead",
        ServiceState::Failed => "failed",
        ServiceState::Backoff => "auto-restart",
    }
}

/// ANSI color code for a ServiceState.
pub fn state_color(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Running => COLOR_GREEN,
        ServiceState::Failed => COLOR_RED,
        ServiceState::Starting | ServiceState::Stopping | ServiceState::Backoff => COLOR_YELLOW,
        ServiceState::Stopped => COLOR_DIM,
    }
}

/// Strip .timer or .service suffix from unit name, trim whitespace.
pub fn normalize_unit_name(name: &str) -> &str {
    let s = name.trim();
    s.strip_suffix(".timer")
        .or_else(|| s.strip_suffix(".service"))
        .unwrap_or(s)
}

/// Parse signal string (HUP/SIGHUP/1/etc) to KillSignal.
pub fn parse_signal_str(s: &str) -> Result<KillSignal> {
    match s.to_uppercase().as_str() {
        "HUP" | "SIGHUP" | "1" => Ok(KillSignal::Hup),
        "INT" | "SIGINT" | "2" => Ok(KillSignal::Int),
        "TERM" | "SIGTERM" | "15" => Ok(KillSignal::Term),
        "KILL" | "SIGKILL" | "9" => Ok(KillSignal::Kill),
        _ => bail!(
            "Unsupported signal: {}. Supported signals: HUP, INT, TERM, KILL",
            s
        ),
    }
}

/// Colorize cgroup summary string.
pub fn colorize_cgroup_summary(summary: &str) -> String {
    let mut res = summary.to_string();
    for key in ["cpu:", "mem:", "press:", "Some:", "Full:"] {
        res = res.replace(key, &colorize(key, COLOR_DIM));
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_unit_name_strips_service() {
        assert_eq!(normalize_unit_name("myapp.service"), "myapp");
        assert_eq!(normalize_unit_name("my.app.service"), "my.app");
    }

    #[test]
    fn test_normalize_unit_name_strips_timer() {
        assert_eq!(normalize_unit_name("job1.timer"), "job1");
    }

    #[test]
    fn test_normalize_unit_name_keeps_plain() {
        assert_eq!(normalize_unit_name("plain"), "plain");
        assert_eq!(normalize_unit_name("myapp"), "myapp");
    }

    #[test]
    fn test_normalize_unit_name_trims_whitespace() {
        assert_eq!(normalize_unit_name("  svc1.service  "), "svc1");
        assert_eq!(normalize_unit_name("  plain  "), "plain");
    }

    #[test]
    fn test_normalize_unit_name_timer_priority() {
        // .timer is stripped first, so ".timer.service" would strip ".service"
        assert_eq!(normalize_unit_name("x.timer"), "x");
    }

    #[test]
    fn test_active_state_str() {
        assert_eq!(active_state_str(ServiceState::Running), "active");
        assert_eq!(active_state_str(ServiceState::Starting), "activating");
        assert_eq!(active_state_str(ServiceState::Backoff), "activating");
        assert_eq!(active_state_str(ServiceState::Stopping), "deactivating");
        assert_eq!(active_state_str(ServiceState::Stopped), "inactive");
        assert_eq!(active_state_str(ServiceState::Failed), "failed");
    }

    #[test]
    fn test_sub_state_str() {
        assert_eq!(sub_state_str(ServiceState::Running), "running");
        assert_eq!(sub_state_str(ServiceState::Starting), "start");
        assert_eq!(sub_state_str(ServiceState::Stopping), "stop");
        assert_eq!(sub_state_str(ServiceState::Stopped), "dead");
        assert_eq!(sub_state_str(ServiceState::Failed), "failed");
        assert_eq!(sub_state_str(ServiceState::Backoff), "auto-restart");
    }

    #[test]
    fn test_parse_signal_str_valid() {
        assert_eq!(parse_signal_str("HUP").unwrap(), KillSignal::Hup);
        assert_eq!(parse_signal_str("SIGHUP").unwrap(), KillSignal::Hup);
        assert_eq!(parse_signal_str("1").unwrap(), KillSignal::Hup);
        assert_eq!(parse_signal_str("term").unwrap(), KillSignal::Term);
        assert_eq!(parse_signal_str("SIGKILL").unwrap(), KillSignal::Kill);
        assert_eq!(parse_signal_str("9").unwrap(), KillSignal::Kill);
        assert_eq!(parse_signal_str("INT").unwrap(), KillSignal::Int);
        assert_eq!(parse_signal_str("2").unwrap(), KillSignal::Int);
    }

    #[test]
    fn test_parse_signal_str_invalid() {
        assert!(parse_signal_str("UNKNOWN").is_err());
        assert!(parse_signal_str("99").is_err());
    }
}
