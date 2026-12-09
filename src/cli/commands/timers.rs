use anyhow::Result;
use runr::http::dto::{DisableTimerOptions, EnableTimerOptions};
use runr::http_client::RunrClient;
use runr::repository::TimerRunOutcome;

use crate::cli::output::table::print_table;
use crate::cli::output::{COLOR_GREEN, COLOR_RED, COLOR_YELLOW, colorize, normalize_unit_name};

/// Handle timer history command.
pub async fn handle_timer_history(
    client: &RunrClient,
    name: &str,
    show_header: bool,
) -> Result<()> {
    let unit = normalize_unit_name(name);
    let history = client.timer_history(unit).await?;

    if history.is_empty() {
        println!("No history found for timer: {}", unit);
        return Ok(());
    }

    let headers = vec!["FIRED AT", "SERVICE", "STATUS", "ERROR"];
    let mut rows = Vec::new();

    for record in history {
        let status = match record.outcome {
            Some(TimerRunOutcome::Started) => colorize("SUCCESS", COLOR_GREEN),
            // The service was still running from its previous start: the timer
            // had nothing to start.
            Some(TimerRunOutcome::Skipped) => colorize("SKIPPED", COLOR_YELLOW),
            Some(TimerRunOutcome::Failed) => colorize("FAILED", COLOR_RED),
            // An older supervisor does not tell: a start without error.
            None if record.success => colorize("SUCCESS", COLOR_GREEN),
            None => colorize("FAILED", COLOR_RED),
        };
        let error = record.error.unwrap_or_default();
        let error = if error.is_empty() {
            error
        } else {
            colorize(&error, COLOR_RED)
        };
        rows.push(vec![
            record.fired_at.to_rfc3339(),
            record.service_name,
            status,
            error,
        ]);
    }

    print_table(&headers, &rows, show_header);
    Ok(())
}

/// Handle timer start command.
pub async fn handle_start_timer(client: &RunrClient, name: &str) -> Result<()> {
    let ack = client.start_timer(name).await?;
    client.wait_action(&ack.action_id).await
}

/// Handle timer stop command.
pub async fn handle_stop_timer(client: &RunrClient, name: &str) -> Result<()> {
    let ack = client.stop_timer(name).await?;
    client.wait_action(&ack.action_id).await
}

/// Handle timer enable command.
pub async fn handle_enable_timer(client: &RunrClient, name: &str, now: bool) -> Result<()> {
    let unit = normalize_unit_name(name);
    let ack = client
        .enable_timer(unit, EnableTimerOptions { now })
        .await?;
    client.wait_action(&ack.action_id).await
}

/// Handle timer disable command.
pub async fn handle_disable_timer(client: &RunrClient, name: &str, now: bool) -> Result<()> {
    let unit = normalize_unit_name(name);
    let ack = client
        .disable_timer(unit, DisableTimerOptions { now })
        .await?;
    client.wait_action(&ack.action_id).await
}
