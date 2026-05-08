use anyhow::Result;
use runr::http::dto::UnitKind;
use runr::http_client::RunrClient;
use runr::orchestration::ServiceState;

use crate::cli::output::{COLOR_DIM, COLOR_GREEN, active_state_str, colorize, state_color};

/// Handle `is-active` command.
/// Prints the active state and exits with code 0 if running, 3 otherwise (systemd-compatible).
pub async fn handle_is_active(client: &RunrClient, name: &str) -> Result<()> {
    let status = client.service_status(name).await?;
    println!(
        "{}",
        colorize(active_state_str(status.state), state_color(status.state))
    );
    if status.state == ServiceState::Running {
        std::process::exit(0);
    } else {
        std::process::exit(3);
    }
}

/// Handle `is-failed` command.
/// Prints the state and exits with code 0 if failed, 1 otherwise (systemd-compatible).
pub async fn handle_is_failed(client: &RunrClient, name: &str) -> Result<()> {
    let status = client.service_status(name).await?;
    println!(
        "{}",
        colorize(active_state_str(status.state), state_color(status.state))
    );
    if status.state == ServiceState::Failed {
        std::process::exit(0);
    } else {
        std::process::exit(1);
    }
}

/// Handle `is-enabled` command.
/// Prints enabled/disabled and exits with code 0 if enabled, 1 if disabled (systemd-compatible).
pub async fn handle_is_enabled(client: &RunrClient, name: &str, kind: UnitKind) -> Result<()> {
    let enabled = match kind {
        UnitKind::Timer => {
            let st = client.timer_status(name).await?;
            st.enabled.unwrap_or(true)
        }
        _ => {
            let st = client.service_status(name).await?;
            st.autostart
        }
    };
    if enabled {
        println!("{}", colorize("enabled", COLOR_GREEN));
        std::process::exit(0);
    } else {
        println!("{}", colorize("disabled", COLOR_DIM));
        std::process::exit(1);
    }
}
