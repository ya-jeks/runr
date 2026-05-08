use anyhow::Result;
use runr::http_client::RunrClient;

/// Handle refresh-units command.
pub async fn handle_refresh_units(client: &RunrClient, _show_header: bool) -> Result<()> {
    let ack = client.reload_units().await?;
    client.wait_action(&ack.action_id).await
}
