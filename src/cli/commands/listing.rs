use anyhow::Result;
use runr::common::human::{human_bytes, human_ms};
use runr::http::dto::{ServiceStatusDto, TimerStatusDto, UnitKind, UnitListItem};
use runr::http_client::RunrClient;

use crate::cli::UnitTypeCli;
use crate::cli::output::{
    COLOR_CYAN, COLOR_DIM, COLOR_GREEN, COLOR_RED, COLOR_YELLOW, colorize, colorize_cgroup_summary,
    fmt_rfc3339_opt, fmt_yes_no, is_quiet, print_json_pretty, print_service_status_detailed,
    print_table, sort_rows_by_col0, state_color,
};

/// Check if a state matches the given filter (case-insensitive).
/// Returns true if filter is empty (no filtering).
fn matches_state_filter(state: &str, filter: &[String]) -> bool {
    filter.is_empty() || filter.iter().any(|f| f.eq_ignore_ascii_case(state))
}

struct ServiceTopValues {
    rss: Vec<u64>,
    hwm: Vec<u64>,
    cpu: Vec<f64>,
}

/// Get top 3 values from a list of services.
fn get_top_values(list: &[ServiceStatusDto]) -> ServiceTopValues {
    let mut rss: Vec<u64> = list.iter().map(|s| s.memory_vm_rss_bytes).collect();
    let mut hwm: Vec<u64> = list.iter().map(|s| s.memory_vm_hwm_bytes).collect();
    let mut cpu: Vec<f64> = list.iter().map(|s| s.cpu_usage_percent).collect();

    rss.sort_by(|a, b| b.cmp(a));
    hwm.sort_by(|a, b| b.cmp(a));
    cpu.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));

    rss.truncate(3);
    hwm.truncate(3);
    cpu.truncate(3);

    ServiceTopValues { rss, hwm, cpu }
}

fn get_color_u64(val: u64, top: &[u64]) -> Option<&str> {
    if val == 0 || top.is_empty() {
        return None;
    }
    if val == top[0] {
        return Some(COLOR_RED);
    }
    if top.get(1).is_some_and(|&v| val == v) || top.get(2).is_some_and(|&v| val == v) {
        return Some(COLOR_YELLOW);
    }
    None
}

fn get_color_f64(val: f64, top: &[f64]) -> Option<&str> {
    if val <= 0.0 || top.is_empty() {
        return None;
    }
    if (val - top[0]).abs() < f64::EPSILON {
        return Some(COLOR_RED);
    }
    if top.get(1).is_some_and(|&v| (val - v).abs() < f64::EPSILON)
        || top.get(2).is_some_and(|&v| (val - v).abs() < f64::EPSILON)
    {
        return Some(COLOR_YELLOW);
    }
    None
}

/// Format service status as a table row.
fn format_service_status_row(s: ServiceStatusDto, top: Option<&ServiceTopValues>) -> Vec<String> {
    // Show PID if available, otherwise show PGID with "g" prefix, otherwise "-"
    let pid_display = match (s.pid, s.pgid) {
        (Some(pid), _) => pid.to_string(),
        (None, Some(pgid)) => format!("g{}", pgid),
        (None, None) => "-".to_string(),
    };

    let state_str = s.state.to_string();
    let colored_state = colorize(&state_str, state_color(s.state));

    let restarts_str = s.restarts.to_string();
    let colored_restarts = if s.restarts > 0 {
        colorize(&restarts_str, COLOR_YELLOW)
    } else {
        restarts_str
    };

    let rss_str = human_bytes(s.memory_vm_rss_bytes);
    let colored_rss = if let Some(m) = top {
        if let Some(color) = get_color_u64(s.memory_vm_rss_bytes, &m.rss) {
            colorize(&rss_str, color)
        } else {
            rss_str
        }
    } else {
        rss_str
    };

    let hwm_str = human_bytes(s.memory_vm_hwm_bytes);
    let colored_hwm = if let Some(m) = top {
        if let Some(color) = get_color_u64(s.memory_vm_hwm_bytes, &m.hwm) {
            colorize(&hwm_str, color)
        } else {
            hwm_str
        }
    } else {
        hwm_str
    };

    let cpu_str = format!("{:.0}", s.cpu_usage_percent);
    let colored_cpu = if let Some(m) = top {
        if let Some(color) = get_color_f64(s.cpu_usage_percent, &m.cpu) {
            colorize(&cpu_str, color)
        } else {
            cpu_str
        }
    } else {
        cpu_str
    };

    let uptime_str = s.uptime_ms.map(human_ms).unwrap_or_else(|| "-".into());
    let colored_uptime = if let Some(uptime_ms) = s.uptime_ms {
        if uptime_ms < 60_000 {
            colorize(&uptime_str, COLOR_CYAN)
        } else {
            uptime_str
        }
    } else {
        uptime_str
    };

    let autostart_str = fmt_yes_no(s.autostart);
    let colored_autostart = if !s.autostart {
        colorize(autostart_str, COLOR_DIM)
    } else {
        autostart_str.to_string()
    };

    vec![
        s.name,
        colored_state,
        pid_display,
        colored_uptime,
        colored_restarts,
        colored_autostart,
        colored_rss,
        colored_hwm,
        colored_cpu,
    ]
}

/// Service status table headers.
const SERVICE_STATUS_HEADERS: &[&str] = &[
    "NAME",
    "STATE",
    "PID",
    "UPTIME",
    "RESTARTS",
    "AUTOSTART",
    "VM_RSS",
    "VM_HWM",
    "CPU%",
];

/// Format timer status as a table row.
fn format_timer_status_row(t: TimerStatusDto) -> Vec<String> {
    let state_str = t.state.to_string();
    let colored_state = match t.state {
        runr::repository::TimerRuntimeState::Started => colorize(&state_str, COLOR_GREEN),
        runr::repository::TimerRuntimeState::Stopped => colorize(&state_str, COLOR_DIM),
    };

    let next_run_str = fmt_rfc3339_opt(t.next_run);
    let colored_next_run = if let Some(next_run) = t.next_run {
        let now = chrono::Utc::now();
        if next_run > now && (next_run - now).num_seconds() < 60 {
            colorize(&next_run_str, COLOR_YELLOW)
        } else {
            next_run_str
        }
    } else {
        next_run_str
    };

    let left_str = if let Some(next_run) = t.next_run {
        let now = chrono::Utc::now();
        if next_run > now {
            human_ms((next_run - now).num_milliseconds() as u64)
        } else {
            "now".to_string()
        }
    } else {
        "-".to_string()
    };

    let last_run_str = fmt_rfc3339_opt(t.last_run);

    vec![
        format!("{}.timer", t.name),
        colored_state,
        last_run_str,
        colored_next_run,
        left_str,
    ]
}

/// Handle status command (single service or all services).
pub async fn handle_status(
    client: &RunrClient,
    name: Option<&str>,
    json: bool,
    show_header: bool,
) -> Result<()> {
    if let Some(name) = name {
        // Try to find what kind of unit it is
        let units = client.list_units().await?;
        let unit = units.iter().find(|u| {
            u.name == name
                || (u.kind == UnitKind::Service && name == format!("{}.service", u.name))
                || (u.kind == UnitKind::Timer && name == format!("{}.timer", u.name))
        });

        match unit.map(|u| u.kind) {
            Some(UnitKind::Timer) => {
                let timer_name = name.strip_suffix(".timer").unwrap_or(name);
                let st = client.timer_status(timer_name).await?;
                if json {
                    print_json_pretty(&st)?;
                } else {
                    print_table(
                        &["NAME", "STATE", "LAST", "NEXT_RUN", "LEFT"],
                        &[format_timer_status_row(st)],
                        show_header,
                    );
                }
            }
            _ => {
                // Default to service or let it fail if not found
                let service_name = name.strip_suffix(".service").unwrap_or(name);
                if json {
                    let st = client.service_status(service_name).await?;
                    print_json_pretty(&st)?;
                } else {
                    print_service_status_detailed(client, service_name, 10).await?;
                }
            }
        }
    } else {
        let list = client.list_service_statuses().await?;
        if json {
            print_json_pretty(&list)?;
        } else {
            if show_header {
                print_service_summary(&list);
            }
            let top_values = if list.is_empty() {
                None
            } else {
                Some(get_top_values(&list))
            };
            let mut rows: Vec<Vec<String>> = list
                .into_iter()
                .map(|s| format_service_status_row(s, top_values.as_ref()))
                .collect();
            sort_rows_by_col0(&mut rows);
            print_table(SERVICE_STATUS_HEADERS, &rows, show_header);
        }
    }
    Ok(())
}

/// Handle list-services command.
pub async fn handle_list_services(
    client: &RunrClient,
    json: bool,
    show_header: bool,
    state_filter: &[String],
) -> Result<()> {
    let all = client.list_service_statuses().await?;
    let list: Vec<_> = all
        .into_iter()
        .filter(|s| matches_state_filter(&s.state.to_string(), state_filter))
        .collect();
    if json {
        print_json_pretty(&list)?;
    } else {
        if show_header {
            print_service_summary(&list);
        }
        let top_values = if list.is_empty() {
            None
        } else {
            Some(get_top_values(&list))
        };
        let mut rows: Vec<Vec<String>> = list
            .into_iter()
            .map(|s| format_service_status_row(s, top_values.as_ref()))
            .collect();
        sort_rows_by_col0(&mut rows);
        print_table(SERVICE_STATUS_HEADERS, &rows, show_header);
    }
    Ok(())
}

/// Handle list-timers command.
pub async fn handle_list_timers(
    client: &RunrClient,
    json: bool,
    show_header: bool,
    state_filter: &[String],
) -> Result<()> {
    let all = client.list_timer_statuses().await?;
    let list: Vec<_> = all
        .into_iter()
        .filter(|t| matches_state_filter(&t.state.to_string(), state_filter))
        .collect();
    if json {
        print_json_pretty(&list)?;
    } else {
        if show_header {
            print_timer_summary(&list);
        }
        let mut rows: Vec<Vec<String>> = list.into_iter().map(format_timer_status_row).collect();
        sort_rows_by_col0(&mut rows);
        print_table(
            &["NAME", "STATE", "LAST", "NEXT_RUN", "LEFT"],
            &rows,
            show_header,
        );
    }
    Ok(())
}

/// Ensure unit name has the specified suffix.
fn ensure_suffix(name: &str, suffix: &str) -> String {
    if name.ends_with(suffix) {
        name.to_string()
    } else {
        format!("{name}{suffix}")
    }
}

/// Handle list-units command.
pub async fn handle_list_units(
    client: &RunrClient,
    kind: Option<UnitTypeCli>,
    json: bool,
    show_header: bool,
    state_filter: &[String],
) -> Result<()> {
    let list = client.list_units().await?;

    let filtered: Vec<_> = list
        .into_iter()
        .filter(|u| {
            if let Some(kind) = kind
                && !matches!(
                    (kind, &u.kind),
                    (UnitTypeCli::Service, UnitKind::Service)
                        | (UnitTypeCli::Timer, UnitKind::Timer)
                )
            {
                return false;
            }
            matches_state_filter(&u.state, state_filter)
        })
        .collect();

    if json {
        print_json_pretty(&filtered)?;
    } else {
        let mut rows: Vec<Vec<String>> = filtered
            .into_iter()
            .map(|u: UnitListItem| {
                let (display_name, name_color) = match u.kind {
                    UnitKind::Service => (ensure_suffix(&u.name, ".service"), None),
                    UnitKind::Timer => (ensure_suffix(&u.name, ".timer"), Some(COLOR_CYAN)),
                    UnitKind::Cgroup => (ensure_suffix(&u.name, ".cgroup"), Some(COLOR_CYAN)),
                };
                let colored_name = if let Some(c) = name_color {
                    colorize(&display_name, c)
                } else {
                    display_name
                };

                let colored_state = match u.state.to_lowercase().as_str() {
                    "running" | "started" | "active" => colorize(&u.state, COLOR_GREEN),
                    "failed" => colorize(&u.state, COLOR_RED),
                    "starting" | "stopping" | "backoff" | "activating" | "deactivating" => {
                        colorize(&u.state, COLOR_YELLOW)
                    }
                    "stopped" | "inactive" => colorize(&u.state, COLOR_DIM),
                    _ => u.state,
                };

                vec![
                    colored_name,
                    format!("{:?}", u.kind),
                    colored_state,
                    fmt_rfc3339_opt(u.active_at),
                    u.summary
                        .map(|s| {
                            if u.kind == UnitKind::Cgroup {
                                colorize_cgroup_summary(&s)
                            } else {
                                s
                            }
                        })
                        .unwrap_or_else(|| "-".into()),
                ]
            })
            .collect();
        sort_rows_by_col0(&mut rows);
        print_table(
            &["NAME", "KIND", "STATE", "TIME", "SUMMARY"],
            &rows,
            show_header,
        );
    }
    Ok(())
}

/// Print service summary header (e.g., "5 loaded, 3 running, 1 stopped, 1 failed").
fn print_service_summary(services: &[ServiceStatusDto]) {
    if is_quiet() {
        return;
    }
    use runr::orchestration::ServiceState;

    let total = services.len();
    let (mut running, mut stopped, mut failed, mut starting, mut stopping, mut backoff) =
        (0, 0, 0, 0, 0, 0);
    for s in services {
        match s.state {
            ServiceState::Running => running += 1,
            ServiceState::Stopped => stopped += 1,
            ServiceState::Failed => failed += 1,
            ServiceState::Starting => starting += 1,
            ServiceState::Stopping => stopping += 1,
            ServiceState::Backoff => backoff += 1,
        }
    }

    let mut parts = vec![format!("{} loaded", total)];
    if running > 0 {
        parts.push(colorize(&format!("{} running", running), COLOR_GREEN));
    }
    if stopped > 0 {
        parts.push(format!("{} stopped", stopped));
    }
    if failed > 0 {
        parts.push(colorize(&format!("{} failed", failed), COLOR_RED));
    }
    if starting > 0 {
        parts.push(colorize(&format!("{} starting", starting), COLOR_YELLOW));
    }
    if stopping > 0 {
        parts.push(colorize(&format!("{} stopping", stopping), COLOR_YELLOW));
    }
    if backoff > 0 {
        parts.push(colorize(&format!("{} backoff", backoff), COLOR_YELLOW));
    }

    println!("{}", parts.join(", "));
}

/// Print timer summary header (e.g., "3 loaded, 2 started, 1 stopped").
fn print_timer_summary(timers: &[TimerStatusDto]) {
    if is_quiet() {
        return;
    }
    use runr::repository::TimerRuntimeState;

    let total = timers.len();
    let (mut started, mut stopped) = (0, 0);
    for t in timers {
        match t.state {
            TimerRuntimeState::Started => started += 1,
            TimerRuntimeState::Stopped => stopped += 1,
        }
    }

    let mut parts = vec![format!("{} loaded", total)];
    if started > 0 {
        parts.push(colorize(&format!("{} started", started), COLOR_GREEN));
    }
    if stopped > 0 {
        parts.push(format!("{} stopped", stopped));
    }

    println!("{}", parts.join(", "));
}

/// Handle list-cgroups command.
pub async fn handle_list_cgroups(client: &RunrClient, json: bool, show_header: bool) -> Result<()> {
    let list = client.list_units().await?;
    let only_cgroups: Vec<_> = list
        .into_iter()
        .filter(|u| matches!(u.kind, UnitKind::Cgroup))
        .collect();

    if json {
        print_json_pretty(&only_cgroups)?;
    } else {
        let mut rows: Vec<Vec<String>> = only_cgroups
            .into_iter()
            .map(|u: UnitListItem| {
                let name = colorize(&ensure_suffix(&u.name, ".cgroup"), COLOR_CYAN);
                let state = colorize("Loaded", COLOR_GREEN);
                let summary = u
                    .summary
                    .map(|s| colorize_cgroup_summary(&s))
                    .unwrap_or_else(|| "-".into());
                vec![name, state, summary]
            })
            .collect();
        sort_rows_by_col0(&mut rows);
        print_table(&["NAME", "STATE", "SUMMARY"], &rows, show_header);
    }
    Ok(())
}
