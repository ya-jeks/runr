//! Systemctl compatibility mode.
//!
//! When the binary is invoked as `systemctl`, this module provides
//! a systemd-compatible CLI interface supporting commands:
//! - `systemctl status <unit>` - show unit status with logs
//! - `systemctl start <unit>` - start a unit
//! - `systemctl stop <unit>` - stop a unit
//! - `systemctl show <unit>` - show unit properties
//! - `systemctl cat <unit>` - show unit file content
//! - `systemctl kill <unit>` - send signal to unit
//! - `systemctl daemon-reload` - reload unit configurations
//! - `systemctl reload <unit>` - reload a unit

use std::env;
use std::path::Path;

use crate::cli::commands::services::handle_cat as services_handle_cat;
use crate::cli::output::{
    active_state_str, normalize_unit_name, parse_signal_str, print_service_status_detailed,
    sub_state_str,
};
use anyhow::Result;
use clap::{Parser, Subcommand};
use runr::http::dto::KillScope;
use runr::http_client::RunrClient;

/// Check if we're running as systemctl (binary name detection).
pub fn is_systemctl_mode() -> bool {
    env::args()
        .next()
        .and_then(|arg0| {
            Path::new(&arg0)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .map(|name| name == "systemctl")
        .unwrap_or(false)
}

/// CLI options for systemctl compatibility mode
#[derive(Debug, Parser)]
#[command(
    name = "systemctl",
    about = "Runr systemctl compatibility mode",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct SystemctlCli {
    /// HTTP API address
    #[arg(
        long = "http-listen-api",
        default_value = "127.0.0.1:8010",
        global = true
    )]
    pub http_listen_api: String,

    /// Subcommand
    #[command(subcommand)]
    pub command: SystemctlCommand,
}

/// Systemctl subcommands
#[derive(Debug, Subcommand)]
pub enum SystemctlCommand {
    /// Show unit status with recent logs (systemd-style output)
    Status {
        /// Unit name (e.g., myapp.service)
        name: String,
        /// Number of log lines to show
        #[arg(short = 'n', long = "lines", default_value_t = 10)]
        lines: u64,
    },
    /// Start a unit
    Start {
        /// Unit name (e.g., myapp.service)
        name: String,
        /// Do not wait for the operation to finish
        #[arg(long = "no-block")]
        no_block: bool,
    },
    /// Stop a unit
    Stop {
        /// Unit name (e.g., myapp.service)
        name: String,
        /// Do not wait for the operation to finish
        #[arg(long = "no-block")]
        no_block: bool,
    },
    /// Show unit properties
    Show {
        /// Unit name (e.g., myapp.service)
        name: String,
        /// Property to show (if not specified, shows all)
        #[arg(short = 'p', long = "property")]
        property: Option<String>,
    },
    /// Show unit file content
    Cat {
        /// Unit name (e.g., myapp.service)
        name: String,
    },
    /// Send a signal to service process(es)
    Kill {
        /// Unit name (e.g., myapp.service)
        name: String,
        /// Signal to send (e.g., HUP, TERM, KILL)
        #[arg(short = 's', long = "signal", default_value = "TERM")]
        signal: String,
    },
    /// Reload systemd manager configuration
    DaemonReload,
    /// Reload a unit (send reload signal)
    Reload {
        /// Unit name (e.g., myapp.service)
        name: String,
    },
}

/// Create HTTP client from systemctl CLI configuration.
fn make_client(cli: &SystemctlCli) -> Result<RunrClient> {
    RunrClient::from_api_addr(&cli.http_listen_api)
}

/// Format an optional seconds value as microseconds string.
fn fmt_opt_usec(v: Option<f64>) -> String {
    v.map(|s| ((s * 1_000_000.0) as u64).to_string())
        .unwrap_or_else(|| "0".to_string())
}

/// Run systemctl CLI.
pub async fn run_systemctl(cli: &SystemctlCli) -> Result<()> {
    let client = make_client(cli)?;

    match &cli.command {
        SystemctlCommand::Status { name, lines } => handle_status(&client, name, *lines).await,
        SystemctlCommand::Start { name, no_block } => handle_start(&client, name, *no_block).await,
        SystemctlCommand::Stop { name, no_block } => handle_stop(&client, name, *no_block).await,
        SystemctlCommand::Show { name, property } => {
            handle_show(&client, name, property.as_deref()).await
        }
        SystemctlCommand::Cat { name } => handle_cat(&client, name).await,
        SystemctlCommand::Kill { name, signal } => handle_kill(&client, name, signal).await,
        SystemctlCommand::DaemonReload => handle_daemon_reload(&client).await,
        SystemctlCommand::Reload { name } => handle_reload(&client, name).await,
    }
}

/// Handle `systemctl status <unit>` command.
/// Output format mimics systemd's systemctl status output.
async fn handle_status(client: &RunrClient, name: &str, lines: u64) -> Result<()> {
    let service_name = normalize_unit_name(name);
    print_service_status_detailed(client, service_name, lines).await
}

/// Handle `systemctl start <unit>` command.
async fn handle_start(client: &RunrClient, name: &str, no_block: bool) -> Result<()> {
    let service_name = normalize_unit_name(name);
    let ack = client.start_service(service_name).await?;
    if !no_block {
        client.wait_action(&ack.action_id).await?;
    }
    Ok(())
}

/// Handle `systemctl stop <unit>` command.
async fn handle_stop(client: &RunrClient, name: &str, no_block: bool) -> Result<()> {
    let service_name = normalize_unit_name(name);
    let ack = client.stop_service(service_name).await?;
    if !no_block {
        client.wait_action(&ack.action_id).await?;
    }
    Ok(())
}

/// Handle `systemctl show <unit>` command.
/// Shows unit properties in key=value format.
async fn handle_show(client: &RunrClient, name: &str, property: Option<&str>) -> Result<()> {
    let service_name = normalize_unit_name(name);
    let status = client.service_status(service_name).await?;

    // Build properties map
    let properties = vec![
        ("Id", format!("{}.service", service_name)),
        ("Names", format!("{}.service", service_name)),
        ("Type", format!("{:?}", status.service_type).to_lowercase()),
        ("ActiveState", active_state_str(status.state).to_string()),
        ("SubState", sub_state_str(status.state).to_string()),
        (
            "MainPID",
            status
                .pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "0".to_string()),
        ),
        ("ControlPID", "0".to_string()),
        (
            "ExecMainPID",
            status
                .pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "0".to_string()),
        ),
        (
            "ExecMainStartTimestamp",
            status
                .started_at
                .map(|t| t.format("%a %Y-%m-%d %H:%M:%S UTC").to_string())
                .unwrap_or_default(),
        ),
        ("MemoryCurrent", status.memory_vm_rss_bytes.to_string()),
        ("MemoryPeak", status.memory_vm_hwm_bytes.to_string()),
        ("CPUUsageNSec", (status.cpu_ticks * 10_000_000).to_string()), // Convert ticks to nanoseconds (rough)
        ("NRestarts", status.restarts.to_string()),
        (
            "Restart",
            status
                .restart_policy
                .clone()
                .unwrap_or_else(|| if status.autostart { "always" } else { "no" }.to_string()),
        ),
        ("RestartUSec", fmt_opt_usec(status.restart_sec)),
        ("ExecStart", status.exec_start.clone().unwrap_or_default()),
        (
            "KillMode",
            status
                .kill_mode
                .clone()
                .unwrap_or_else(|| "control-group".to_string()),
        ),
        ("TimeoutStopUSec", fmt_opt_usec(status.timeout_stop_sec)),
        ("TimeoutStartUSec", fmt_opt_usec(status.timeout_start_sec)),
        ("User", status.user.clone().unwrap_or_default()),
        ("Group", status.group.clone().unwrap_or_default()),
        (
            "WorkingDirectory",
            status.working_directory.clone().unwrap_or_default(),
        ),
    ];

    if let Some(prop) = property {
        // Show only the requested property
        if let Some((_, value)) = properties
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(prop))
        {
            println!("{}={}", prop, value);
        }
    } else {
        // Show all properties
        for (key, value) in properties {
            println!("{}={}", key, value);
        }
    }

    Ok(())
}

/// Handle `systemctl cat <unit>` command.
async fn handle_cat(client: &RunrClient, name: &str) -> Result<()> {
    services_handle_cat(client, name).await
}

/// Handle `systemctl daemon-reload` command.
async fn handle_daemon_reload(client: &RunrClient) -> Result<()> {
    let ack = client.reload_units().await?;
    client.wait_action(&ack.action_id).await
}

/// Handle `systemctl reload <unit>` command.
async fn handle_reload(client: &RunrClient, name: &str) -> Result<()> {
    let service_name = normalize_unit_name(name);
    let ack = client.reload_service(service_name).await?;
    client.wait_action(&ack.action_id).await
}

/// Handle `systemctl kill <unit>` command.
async fn handle_kill(client: &RunrClient, name: &str, signal: &str) -> Result<()> {
    let service_name = normalize_unit_name(name);
    let sig = parse_signal_str(signal)?;
    // systemd's `systemctl kill` addresses all processes of the unit by default.
    let ack = client
        .kill_service(service_name, sig, KillScope::Group)
        .await?;
    client.wait_action(&ack.action_id).await?;
    Ok(())
}
