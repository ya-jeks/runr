use anyhow::Result;
use runr::common::human::human_bytes;
use runr::http_client::RunrClient;

use crate::cli::output::{COLOR_GREEN, colorize, print_json_pretty, print_single_row};

/// Handle healthz command.
pub async fn handle_healthz(client: &RunrClient, show_header: bool) -> Result<()> {
    client.healthz().await?;
    print_single_row(
        &["CHECK", "RESULT"],
        vec!["healthz".into(), colorize("ok", COLOR_GREEN)],
        show_header,
    );
    Ok(())
}

/// Handle readyz command.
pub async fn handle_readyz(client: &RunrClient, show_header: bool) -> Result<()> {
    client.readyz().await?;
    print_single_row(
        &["CHECK", "RESULT"],
        vec!["readyz".into(), colorize("ok", COLOR_GREEN)],
        show_header,
    );
    Ok(())
}

/// Handle daemon info command.
pub async fn handle_info(client: &RunrClient, json: bool, show_header: bool) -> Result<()> {
    let info = client.daemon_info().await?;
    if json {
        print_json_pretty(&info)?;
    } else {
        print_single_row(
            &[
                "NAME",
                "VERSION",
                "PID",
                "STARTED_AT",
                "SELF_RSS",
                "SELF_HWM",
                "TOTAL_RSS",
                "TOTAL_HWM",
                "TOTAL_CPU%",
            ],
            vec![
                info.name,
                info.version,
                info.pid.to_string(),
                info.started_at.format("%Y-%m-%dT%H:%M:%S").to_string(),
                human_bytes(info.self_vm_rss_bytes),
                human_bytes(info.self_vm_hwm_bytes),
                human_bytes(info.memory_vm_rss_bytes),
                human_bytes(info.memory_vm_hwm_bytes),
                format!("{:.0}", info.cpu_usage_percent),
            ],
            show_header,
        );
    }
    Ok(())
}
