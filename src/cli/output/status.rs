use super::should_use_color;
use crate::cli::output::{
    COLOR_BOLD, COLOR_CYAN, COLOR_RESET, COLOR_YELLOW, active_state_str, colorize,
    colorize_log_line, state_color, sub_state_str,
};
use anyhow::Result;
use runr::common::human::{human_bytes, human_ms};
use runr::http_client::RunrClient;

/// Handle status command for a single service.
/// Output format mimics systemd's systemctl status output.
pub async fn print_service_status_detailed(
    client: &RunrClient,
    service_name: &str,
    lines: u64,
) -> Result<()> {
    if super::is_quiet() {
        return Ok(());
    }

    let status = client.service_status(service_name).await?;

    // Get daemon info for hostname
    let daemon_info = client.daemon_info().await.ok();

    // Determine active state string
    let use_color = should_use_color();
    let active_str = active_state_str(status.state);
    let sub_str = sub_state_str(status.state);
    let active_state_display = if active_str == "failed" {
        active_str.to_string()
    } else {
        format!("{} ({})", active_str, sub_str)
    };
    let color = state_color(status.state);
    let active_color = if use_color { color } else { "" };

    // Format the status indicator
    let status_indicator = match status.state {
        runr::orchestration::ServiceState::Running => "●",
        runr::orchestration::ServiceState::Failed => "×",
        _ => "○",
    };

    let reset_color = if use_color { COLOR_RESET } else { "" };

    // Print header line
    println!(
        "{}{} {}.service{}",
        active_color, status_indicator, service_name, reset_color
    );

    // Loaded line (we don't have the actual file path, so we'll indicate it's managed by runr)
    let enabled = if status.autostart {
        "enabled"
    } else {
        "disabled"
    };
    println!(
        "     {} loaded (runr managed; {})",
        colorize("Loaded:", COLOR_BOLD),
        enabled
    );

    // Active line with uptime
    let active_since = if let Some(started_at) = status.started_at {
        started_at.format("%a %Y-%m-%d %H:%M:%S UTC").to_string()
    } else {
        String::new()
    };

    let uptime_str = if let Some(uptime_ms) = status.uptime_ms {
        format!("; {}", human_ms(uptime_ms))
    } else {
        String::new()
    };

    println!(
        "     {} {}{}{}{}",
        colorize("Active:", COLOR_BOLD),
        active_color,
        active_state_display,
        reset_color,
        if status.started_at.is_some() {
            format!(" since {}{}", active_since, uptime_str)
        } else {
            String::new()
        }
    );

    // Main PID line
    if let Some(pid) = status.pid {
        println!(
            "   {} {} ({})",
            colorize("Main PID:", COLOR_BOLD),
            colorize(&pid.to_string(), COLOR_CYAN),
            service_name
        );
    } else if let Some(pgid) = status.pgid {
        println!(
            "   {} {} (process group)",
            colorize("Main PID:", COLOR_BOLD),
            colorize(&pgid.to_string(), COLOR_CYAN)
        );
    }

    // Memory line
    if status.memory_vm_rss_bytes > 0 {
        println!(
            "     {} {}",
            colorize("Memory:", COLOR_BOLD),
            human_bytes(status.memory_vm_rss_bytes)
        );
    }

    // CPU line
    if status.cpu_usage_percent > 0.0 {
        println!(
            "        {} {:.1}%",
            colorize("CPU:", COLOR_BOLD),
            status.cpu_usage_percent
        );
    }

    // Restarts line (if any)
    if status.restarts > 0 {
        println!(
            "   {} {}",
            colorize("Restarts:", COLOR_BOLD),
            colorize(&status.restarts.to_string(), COLOR_YELLOW)
        );
    }

    // Config properties
    if let Some(ref exec_start) = status.exec_start {
        println!("  {} {}", colorize("ExecStart:", COLOR_BOLD), exec_start);
    }
    if let Some(ref restart_policy) = status.restart_policy {
        let restart_sec = status
            .restart_sec
            .map(|s| format!(" ({}s)", s))
            .unwrap_or_default();
        println!(
            "    {} {}{}",
            colorize("Restart:", COLOR_BOLD),
            restart_policy,
            restart_sec
        );
    }
    if let Some(ref kill_mode) = status.kill_mode {
        println!("   {} {}", colorize("KillMode:", COLOR_BOLD), kill_mode);
    }
    if let Some(timeout) = status.timeout_stop_sec {
        println!(" {} {}s", colorize("TimeoutStop:", COLOR_BOLD), timeout);
    }
    if let Some(ref user) = status.user {
        println!("       {} {}", colorize("User:", COLOR_BOLD), user);
    }
    if let Some(ref wd) = status.working_directory {
        println!("   {} {}", colorize("WorkDir:", COLOR_BOLD), wd);
    }

    // Empty line before logs
    println!();

    // Fetch and display recent logs
    if lines > 0 {
        match client.service_log_tail(service_name, lines).await {
            Ok(log_content) => {
                let hostname = daemon_info
                    .as_ref()
                    .map(|info| info.name.clone())
                    .unwrap_or_else(|| "localhost".to_string());

                // Print log lines with systemd-style formatting
                for line in log_content.lines() {
                    // The line is printed as it was written: a `[Log] Prefix=` adds
                    // the service's own timestamp. The time of this command and a
                    // hostname of "runr" would only be misleading here.
                    let _ = hostname;
                    println!("{}", colorize_log_line(line));
                }
            }
            Err(_) => {
                // No logs available or error fetching
            }
        }
    }

    Ok(())
}
