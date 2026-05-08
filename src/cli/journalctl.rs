//! Journalctl compatibility mode.
//!
//! When the binary is invoked as `journalctl`, this module provides
//! a journald-compatible CLI interface supporting options:
//! - `-f` / `--follow` - follow log output
//! - `-n` / `--lines` - number of lines to show
//! - `-u` / `--unit` - unit name to filter logs

use std::env;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::Parser;
use futures::stream::{self, StreamExt as FuturesStreamExt};
use runr::http_client::RunrClient;

use crate::cli::commands::services::stream_log_follow;
use crate::cli::output::normalize_unit_name;

/// Check if we're running as journalctl (binary name detection).
pub fn is_journalctl_mode() -> bool {
    env::args()
        .next()
        .and_then(|arg0| {
            Path::new(&arg0)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .map(|name| name == "journalctl")
        .unwrap_or(false)
}

/// CLI options for journalctl compatibility mode
#[derive(Debug, Parser)]
#[command(
    name = "journalctl",
    about = "Runr journalctl compatibility mode",
    arg_required_else_help = false
)]
pub struct JournalctlCli {
    /// HTTP API address
    #[arg(
        long = "http-listen-api",
        default_value = "127.0.0.1:8010",
        global = true
    )]
    pub http_listen_api: String,

    /// Unit names to filter logs (e.g., myapp.service)
    #[arg(short = 'u', long = "unit")]
    pub unit: Vec<String>,

    /// Number of log lines to show
    #[arg(short = 'n', long = "lines")]
    pub lines: Option<u64>,

    /// Follow log output (like tail -f)
    #[arg(short = 'f', long = "follow")]
    pub follow: bool,

    /// Show extra information (ignored for compatibility)
    #[arg(short = 'x', long = "catalog")]
    pub catalog: bool,

    /// Jump to the end of the journal
    #[arg(short = 'e', long = "pager-end")]
    pub pager_end: bool,
}

/// Create HTTP client from journalctl CLI configuration.
fn make_client(cli: &JournalctlCli) -> Result<RunrClient> {
    RunrClient::from_api_addr(&cli.http_listen_api)
}

/// Run journalctl CLI.
pub async fn run_journalctl(cli: &JournalctlCli) -> Result<()> {
    let client = make_client(cli)?;

    if cli.unit.is_empty() {
        bail!("Unit name is required. Use -u/--unit to specify the unit.");
    }

    let lines = match (cli.lines, cli.pager_end, cli.follow) {
        (Some(n), _, _) => n,
        (None, true, _) => 10, // -e without -n defaults to 10 lines from the end
        (None, false, true) => 10, // -f without -n or -e also defaults to 10 lines
        (None, false, false) => 0, // neither -e nor -n nor -f: show everything
    };

    if cli.unit.len() == 1 {
        let service_name = normalize_unit_name(&cli.unit[0]);
        handle_logs(&client, service_name, lines, cli.follow).await
    } else if cli.follow {
        handle_logs_multiple_follow(&client, &cli.unit, lines).await
    } else {
        for (i, unit) in cli.unit.iter().enumerate() {
            let service_name = normalize_unit_name(unit);
            if i > 0 {
                println!("\n-- Unit {} --", unit);
            }
            handle_logs(&client, service_name, lines, false).await?;
        }
        Ok(())
    }
}

/// Get log directory for a service, with retry logic.
async fn get_log_dir(client: &RunrClient, name: &str) -> Result<String> {
    let info = match client.service_log_info(name).await {
        Ok(info) => info,
        Err(_) => {
            let _ = client.service_status(name).await?;
            tokio::time::sleep(Duration::from_secs(1)).await;
            client.service_log_info(name).await?
        }
    };
    info.log_directory
        .ok_or_else(|| anyhow::anyhow!("log directory not configured for service '{}'", name))
}

/// Handle follow mode for multiple units by merging their log streams.
async fn handle_logs_multiple_follow(
    client: &RunrClient,
    units: &[String],
    lines: u64,
) -> Result<()> {
    let poll_interval = Duration::from_millis(100);

    // Collect log directories and unit names for all units
    let mut unit_log_dirs = Vec::new();
    for unit in units {
        let service_name = normalize_unit_name(unit);
        let log_dir = get_log_dir(client, service_name).await?;
        unit_log_dirs.push((service_name.to_string(), log_dir));
    }

    // Create streams with unit name prefixes
    let streams: Vec<_> = unit_log_dirs
        .into_iter()
        .map(|(unit_name, log_dir)| {
            let reader = runr::log_collector::reader::LogReader::new(log_dir.into());
            let stream = reader.follow(Some(lines), poll_interval);
            FuturesStreamExt::map(stream, move |result| {
                result.map(|line| format!("[{}] {}", unit_name, line))
            })
        })
        .collect();

    // Merge all streams
    let mut merged = stream::select_all(streams.into_iter().map(Box::pin));

    while let Some(result) = FuturesStreamExt::next(&mut merged).await {
        match result {
            Ok(line) => {
                print!("{}", line);
                std::io::stdout().flush()?;
            }
            Err(e) => {
                return Err(e);
            }
        }
    }

    Ok(())
}

/// Handle log viewing with optional follow mode.
async fn handle_logs(client: &RunrClient, name: &str, lines: u64, follow: bool) -> Result<()> {
    let log_dir = get_log_dir(client, name).await?;

    if follow {
        stream_log_follow(&log_dir, lines, false).await
    } else {
        // One-shot mode: get last N lines via HTTP API
        let content = client.service_log_tail(name, lines).await?;
        print!("{}", content);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_journalctl_mode_false() {
        // In test context, arg0 is not "journalctl"
        assert!(!is_journalctl_mode());
    }
}
