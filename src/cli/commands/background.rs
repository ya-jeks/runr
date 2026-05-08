//! CLI commands for background on demand services.

use anyhow::Result;

use runr::http::dto::{BackgroundServiceStatus, RunBackgroundRequest};
use runr::http_client::RunrClient;
use runr::repository::background_store::BackgroundState;

use crate::cli::KillSigCli;
use crate::cli::output::colorize_log_line;
use crate::cli::output::table::print_table;
use crate::cli::output::{COLOR_DIM, COLOR_GREEN, COLOR_RED, COLOR_YELLOW, colorize};

/// Options for controlling output format
pub struct OutputOptions {
    pub json: bool,
    pub show_header: bool,
}

/// Parameters for running a background process
pub struct RunParams {
    pub exec: Vec<String>,
    pub user: Option<String>,
    pub group: Option<String>,
    pub envs: Vec<String>,
    pub cwd: Option<String>,
    pub cgroup_procs_path: Option<String>,
    pub kill_timeout_sec: Option<u64>,
}

/// Handle `runr background run` command
pub async fn handle_run(
    client: &RunrClient,
    params: RunParams,
    output: OutputOptions,
) -> Result<()> {
    // Parse environment variables
    let env: Vec<(String, String)> = params
        .envs
        .iter()
        .filter_map(|e| {
            let parts: Vec<&str> = e.splitn(2, '=').collect();
            if parts.len() == 2 {
                Some((parts[0].to_string(), parts[1].to_string()))
            } else {
                None
            }
        })
        .collect();

    let req = RunBackgroundRequest {
        exec: params.exec,
        id: None,
        user: params.user,
        group: params.group,
        env,
        cwd: params.cwd,
        cgroup_procs_path: params.cgroup_procs_path,
        kill_timeout_sec: params.kill_timeout_sec,
    };

    let resp = client.run_background(req).await?;

    if output.json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else {
        if output.show_header {
            println!("ID                                    PID     LOG_PATH");
        }
        println!("{:<37} {:<7} {}", resp.id, resp.pid, resp.log_path);
    }

    Ok(())
}

/// Colorize a BackgroundState value.
fn colorize_bg_state(state: BackgroundState) -> String {
    let label = format!("{:?}", state);
    match state {
        BackgroundState::Running => colorize(&label, COLOR_GREEN),
        BackgroundState::Failed => colorize(&label, COLOR_RED),
        BackgroundState::Exited => colorize(&label, COLOR_DIM),
        BackgroundState::Orphaned | BackgroundState::Starting => colorize(&label, COLOR_YELLOW),
    }
}

/// Colorize an exit code value (non-zero → RED).
fn colorize_exit_code(exit_code: Option<i32>) -> String {
    match exit_code {
        Some(c) if c != 0 => colorize(&c.to_string(), COLOR_RED),
        Some(c) => c.to_string(),
        None => "-".to_string(),
    }
}

const BG_HEADERS: &[&str] = &[
    "ID",
    "STATE",
    "PID",
    "EXIT_CODE",
    "STARTED_AT",
    "FINISHED_AT",
    "LOG_PATH",
];

fn format_bg_row(item: &BackgroundServiceStatus) -> Vec<String> {
    let pid = item.pid.map(|p| p.to_string()).unwrap_or("-".to_string());
    let started_at = item.created_at.format("%Y-%m-%d %H:%M:%S").to_string();
    let finished_at = item
        .finished_at
        .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or("-".to_string());
    vec![
        item.id.clone(),
        colorize_bg_state(item.state),
        pid,
        colorize_exit_code(item.exit_code),
        started_at,
        finished_at,
        item.log_path.clone(),
    ]
}

/// Handle `runr background list` command
pub async fn handle_list(client: &RunrClient, json: bool, show_header: bool) -> Result<()> {
    let resp = client.list_background().await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else {
        let rows: Vec<Vec<String>> = resp.iter().map(format_bg_row).collect();
        print_table(BG_HEADERS, &rows, show_header);
    }

    Ok(())
}

/// Handle `runr background status` command
pub async fn handle_status(
    client: &RunrClient,
    id: &str,
    json: bool,
    show_header: bool,
) -> Result<()> {
    let resp = client.background_status(id).await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&resp)?);
    } else {
        let row = format_bg_row(&resp);
        print_table(BG_HEADERS, &[row], show_header);
    }

    Ok(())
}

/// Handle `runr background log` command
pub async fn handle_log(client: &RunrClient, id: &str) -> Result<()> {
    let resp = client.download_background_log(id).await?;
    let content = String::from_utf8_lossy(&resp);
    for line in content.lines() {
        println!("{}", colorize_log_line(line));
    }
    Ok(())
}

/// Resolve a partial background service ID to a full UUID.
///
/// - If `partial` is a full UUID (36 chars with dashes), return as-is.
/// - Otherwise, list all background services and match by prefix.
/// - Exactly 1 match → return full ID.
/// - 0 matches → error.
/// - >1 matches → error with first 3 matches shown.
pub async fn resolve_bg_id(client: &RunrClient, partial: &str) -> Result<String> {
    // Full UUID format: 8-4-4-4-12 = 36 chars
    if partial.len() == 36 && partial.chars().filter(|c| *c == '-').count() == 4 {
        return Ok(partial.to_string());
    }

    let all = client.list_background().await?;
    let matches: Vec<_> = all.iter().filter(|s| s.id.starts_with(partial)).collect();

    match matches.len() {
        0 => anyhow::bail!("No background service matching '{}'", partial),
        1 => Ok(matches[0].id.clone()),
        n => {
            let shown: Vec<_> = matches.iter().take(3).map(|s| s.id.as_str()).collect();
            let suffix = if n > 3 {
                format!(" (and {} more)", n - 3)
            } else {
                String::new()
            };
            anyhow::bail!(
                "Ambiguous ID '{}', matches: {}{}",
                partial,
                shown.join(", "),
                suffix
            )
        }
    }
}

/// Handle `runr background remove` command
pub async fn handle_remove(client: &RunrClient, id: &str) -> Result<()> {
    client.remove_background(id).await?;
    Ok(())
}

/// Handle `runr background stop` command
pub async fn handle_stop(client: &RunrClient, id: &str) -> Result<()> {
    client.stop_background(id).await?;
    Ok(())
}

/// Handle `runr background kill` command
pub async fn handle_kill(client: &RunrClient, id: &str, sig: KillSigCli) -> Result<()> {
    match sig {
        KillSigCli::Term | KillSigCli::Kill => {
            client.stop_background(id).await?;
        }
        _ => {
            anyhow::bail!("Background tasks only support TERM and KILL signals");
        }
    }
    Ok(())
}
