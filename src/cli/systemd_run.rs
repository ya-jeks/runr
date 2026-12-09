//! Systemd-run compatibility mode.
//!
//! When the binary is invoked as `systemd-run`, this module provides
//! a systemd-run compatible CLI interface.

use std::env;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use clap::Parser;
use runr::http::dto::RunBackgroundRequest;
use runr::http_client::RunrClient;
use runr::repository::background_store::BackgroundState;
use tokio::time::sleep;

/// Check if we're running as systemd-run (binary name detection).
pub fn is_systemd_run_mode() -> bool {
    env::args()
        .next()
        .and_then(|arg0| {
            Path::new(&arg0)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .map(|name| name == "systemd-run")
        .unwrap_or(false)
}

/// CLI options for systemd-run compatibility mode
#[derive(Debug, Parser)]
#[command(
    name = "systemd-run",
    about = "Runr systemd-run compatibility mode",
    arg_required_else_help = true
)]
pub struct SystemdRunCli {
    /// HTTP API address
    #[arg(
        long = "http-listen-api",
        default_value = "127.0.0.1:8010",
        global = true
    )]
    pub http_listen_api: String,

    /// Wait for the service to terminate
    #[arg(long = "wait")]
    pub wait: bool,

    /// Set the unit name
    #[arg(long = "unit")]
    pub unit: Option<String>,

    /// Quiet mode (ignored)
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,

    /// Do not ask for password (ignored)
    #[arg(long = "no-ask-password")]
    pub no_ask_password: bool,

    /// Collect the unit after it finished (ignored)
    #[arg(long = "collect")]
    pub collect: bool,

    /// Service type (e.g. simple, oneshot) (ignored)
    #[arg(short = 't', long = "type")]
    pub service_type: Option<String>,

    /// Command and arguments
    #[arg(value_name = "COMMAND ...", trailing_var_arg = true, required = true)]
    pub cmd: Vec<String>,
}

/// Create HTTP client from systemd-run CLI configuration.
fn make_client(cli: &SystemdRunCli) -> Result<RunrClient> {
    RunrClient::from_api_addr(&cli.http_listen_api)
}

/// Run systemd-run CLI.
pub async fn run_systemd_run(cli: &SystemdRunCli) -> Result<()> {
    let client = make_client(cli)?;

    let mut target_id = None;

    // 1. Try to find existing unit by name if provided
    if let Some(ref unit_name) = cli.unit {
        // If unit name is provided, we use it directly as ID.
        // We don't need to search for it, as the API allows specifying ID.
        target_id = Some(unit_name.clone());
    }

    let id = if let Some(id) = target_id {
        // 1a. Check if it exists and is running
        if let Ok(status) = client.background_status(&id).await {
            if status.state == BackgroundState::Running {
                // Already running, return error or handle as conflict
                // Re-reading requirements: "повторно не падать, только добавлять логи".
                // This usually means we should just continue if it's already there?
                // But the API returns 409 Conflict if it's Running.
                // If it's running, we just reuse the ID and maybe skip run_background?
                // But wait, "повторно не падать" might mean we SHOULD start it again if it finished,
                // or just attach to logs if it's running.

                if !cli.quiet {
                    println!("Unit {} is already running, attaching to logs...", id);
                }
                id
            } else {
                // Finished, start a new one with same ID
                let req = RunBackgroundRequest {
                    exec: cli.cmd.clone(),
                    id: Some(id.clone()),
                    ..Default::default()
                };
                let resp = client.run_background(req).await?;
                if !cli.quiet {
                    println!("Reusing unit: {}", resp.id);
                }
                resp.id
            }
        } else {
            // Does not exist yet, start new one
            let req = RunBackgroundRequest {
                exec: cli.cmd.clone(),
                id: Some(id.clone()),
                ..Default::default()
            };
            let resp = client.run_background(req).await?;
            if !cli.quiet {
                println!("Running as unit: {}", resp.id);
            }
            resp.id
        }
    } else {
        // 2. Start new background task with auto-generated ID
        let req = RunBackgroundRequest {
            exec: cli.cmd.clone(),
            ..Default::default()
        };
        let resp = client.run_background(req).await?;
        if !cli.quiet {
            println!("Running as unit: {}", resp.id);
        }
        resp.id
    };

    // 3. Wait if requested
    if cli.wait {
        let exit_code = handle_wait(&client, &id, cli.quiet).await?;
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
    }

    Ok(())
}

async fn handle_wait(client: &RunrClient, id: &str, quiet: bool) -> Result<i32> {
    let mut last_size = 0;
    loop {
        let status = client.background_status(id).await?;

        // Print new logs
        match client.download_background_log(id).await {
            Ok(log) => {
                if log.len() > last_size {
                    let new_content = &log[last_size..];
                    print!("{}", String::from_utf8_lossy(new_content));
                    last_size = log.len();
                }
            }
            Err(e) => {
                if !quiet {
                    eprintln!("Warning: failed to download logs: {}", e);
                }
            }
        }

        match status.state {
            BackgroundState::Exited | BackgroundState::Failed | BackgroundState::Orphaned => {
                // If it finished, but exit_code is not yet updated in store, wait a bit
                let mut code = status.exit_code;
                if code.is_none() && status.state != BackgroundState::Orphaned {
                    for _ in 0..10 {
                        sleep(Duration::from_millis(500)).await;
                        let status = client.background_status(id).await?;
                        code = status.exit_code;
                        if code.is_some() {
                            break;
                        }
                    }
                }

                // A job killed by a signal has no exit code: report 128 + signal
                // like a shell does. An unknown outcome is a failure as well.
                let exit_code = code
                    .or_else(|| status.exit_signal.map(|sig| 128 + sig))
                    .unwrap_or(1);
                return Ok(exit_code);
            }
            _ => {
                sleep(Duration::from_millis(500)).await;
            }
        }
    }
}
