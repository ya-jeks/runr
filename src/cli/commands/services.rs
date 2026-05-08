use std::time::Duration;

use anyhow::{Result, bail};
use runr::common::DEFAULT_TIMEOUT;
use runr::config::service::ServiceType;
use runr::http_client::RunrClient;
use runr::orchestration::ServiceState;
use tokio::time::{Instant, sleep};

use crate::cli::KillArgs;
use crate::cli::output::{colorize_ini_line, colorize_log_line};
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Build timeout from an optional config value (seconds), with a safety margin.
fn timeout_from_config(config_sec: Option<f64>, default: Duration) -> Duration {
    match config_sec {
        Some(s) if s > 0.0 => Duration::from_secs_f64(s) + Duration::from_secs(2),
        _ => default,
    }
}

/// Wait for service to reach Running state (or Stopped for oneshot services).
async fn wait_for_running(
    client: &RunrClient,
    name: &str,
    initial_restarts: u64,
    timeout: Duration,
) -> Result<()> {
    let start = Instant::now();

    loop {
        let status = client.service_status(name).await?;
        let is_oneshot = status.service_type == ServiceType::Oneshot;

        // Check if restart count changed (service crashed and restarted)
        if status.restarts != initial_restarts {
            bail!(
                "service '{}' restart count changed from {} to {} (service may have crashed)",
                name,
                initial_restarts,
                status.restarts
            );
        }

        // Check if service is running
        if status.state == ServiceState::Running {
            return Ok(());
        }

        // For oneshot services, Stopped is a valid success state
        if is_oneshot && status.state == ServiceState::Stopped {
            return Ok(());
        }

        // Check if service failed
        if status.state == ServiceState::Failed {
            bail!(
                "service '{}' failed to start (current state: {})",
                name,
                status.state
            );
        }

        // For non-oneshot services, Stopped means failure
        if !is_oneshot && status.state == ServiceState::Stopped {
            bail!(
                "service '{}' failed to start (current state: {})",
                name,
                status.state
            );
        }

        if start.elapsed() >= timeout {
            bail!(
                "timeout waiting for service '{}' to reach Running state (current state: {})",
                name,
                status.state
            );
        }

        sleep(POLL_INTERVAL).await;
    }
}

/// Wait for service to reach Stopped state.
async fn wait_for_stopped(client: &RunrClient, name: &str, timeout: Duration) -> Result<()> {
    let start = Instant::now();

    loop {
        let status = client.service_status(name).await?;

        // Check if service is stopped or failed (both are valid "stopped" states)
        if status.state == ServiceState::Stopped || status.state == ServiceState::Failed {
            return Ok(());
        }

        if start.elapsed() >= timeout {
            bail!(
                "timeout waiting for service '{}' to reach Stopped state (current state: {})",
                name,
                status.state
            );
        }

        sleep(POLL_INTERVAL).await;
    }
}

/// Handle service start command.
pub async fn handle_start(client: &RunrClient, name: &str, _show_header: bool) -> Result<()> {
    let initial_status = client.service_status(name).await?;
    let initial_restarts = initial_status.restarts;
    let timeout = timeout_from_config(initial_status.timeout_start_sec, DEFAULT_TIMEOUT);

    let ack = client.start_service(name).await?;
    client.wait_action(&ack.action_id).await?;
    wait_for_running(client, name, initial_restarts, timeout).await
}

/// Handle service stop command.
pub async fn handle_stop(client: &RunrClient, name: &str, _show_header: bool) -> Result<()> {
    let status = client.service_status(name).await?;
    let timeout = timeout_from_config(status.timeout_stop_sec, DEFAULT_TIMEOUT);

    let ack = client.stop_service(name).await?;
    client.wait_action(&ack.action_id).await?;
    wait_for_stopped(client, name, timeout).await
}

/// Handle service restart command.
pub async fn handle_restart(client: &RunrClient, name: &str, _show_header: bool) -> Result<()> {
    let initial_status = client.service_status(name).await?;
    let initial_restarts = initial_status.restarts;
    let timeout = timeout_from_config(initial_status.timeout_start_sec, DEFAULT_TIMEOUT);

    let ack = client.restart_service(name).await?;
    client.wait_action(&ack.action_id).await?;
    wait_for_running(client, name, initial_restarts, timeout).await
}

/// Handle service reload command.
pub async fn handle_reload(client: &RunrClient, name: &str, _show_header: bool) -> Result<()> {
    let ack = client.reload_service(name).await?;
    client.wait_action(&ack.action_id).await
}

/// Handle service kill command.
pub async fn handle_kill(client: &RunrClient, name: &str, kill: &KillArgs) -> Result<()> {
    let sig = kill.sig.into();
    let scope = kill.scope.into();
    let ack = client.kill_service(name, sig, scope).await?;
    client.wait_action(&ack.action_id).await
}

/// Handle service enable command.
pub async fn handle_enable_service(client: &RunrClient, name: &str, now: bool) -> Result<()> {
    let opts = runr::http::dto::EnableServiceOptions { now };
    let ack = client.enable_service(name, opts).await?;
    client.wait_action(&ack.action_id).await
}

/// Handle service disable command.
pub async fn handle_disable_service(client: &RunrClient, name: &str, now: bool) -> Result<()> {
    let opts = runr::http::dto::DisableServiceOptions { now };
    let ack = client.disable_service(name, opts).await?;
    client.wait_action(&ack.action_id).await
}

/// Handle `cat` command — print unit config body.
pub async fn handle_cat(client: &RunrClient, name: &str) -> Result<()> {
    let unit_name = if !name.contains('.') {
        format!("{}.service", name)
    } else {
        name.to_string()
    };
    let config = client.get_unit_config(&unit_name).await?;
    for line in config.body.lines() {
        println!("{}", colorize_ini_line(line));
    }
    Ok(())
}

/// Stream log lines to stdout in follow mode.
/// If `colorize_output` is true, each line is colorized based on keywords.
pub async fn stream_log_follow(log_dir: &str, lines: u64, colorize_output: bool) -> Result<()> {
    use std::io::Write;
    use std::time::Duration;
    use tokio_stream::StreamExt;

    let reader = runr::log_collector::reader::LogReader::new(log_dir.into());
    let poll_interval = Duration::from_millis(100);
    let mut stream = std::pin::pin!(reader.follow(Some(lines), poll_interval));

    while let Some(result) = stream.next().await {
        match result {
            Ok(line) => {
                if colorize_output {
                    println!("{}", colorize_log_line(line.trim_end()));
                } else {
                    print!("{}", line);
                }
                std::io::stdout().flush()?;
            }
            Err(e) => {
                return Err(e);
            }
        }
    }

    Ok(())
}

/// Handle service log command.
pub async fn handle_log(client: &RunrClient, name: &str, lines: u64, follow: bool) -> Result<()> {
    // Get log directory info first
    let info = client.service_log_info(name).await?;
    let log_dir = info
        .log_directory
        .ok_or_else(|| anyhow::anyhow!("log directory not configured for service '{}'", name))?;

    if follow {
        stream_log_follow(&log_dir, lines, true).await
    } else {
        // One-shot mode: get last N lines via HTTP API
        let content = client.service_log_tail(name, lines).await?;
        for line in content.lines() {
            println!("{}", colorize_log_line(line));
        }
        Ok(())
    }
}
