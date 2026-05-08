use runr::http::dto::ServiceStatusDto;
use runr::http_client::RunrClient;

/// Get service status or panic with a descriptive message.
pub async fn get_service_status(client: &RunrClient, name: &str) -> ServiceStatusDto {
    client
        .service_status(name)
        .await
        .unwrap_or_else(|_| panic!("Failed to get status for service {}", name))
}
