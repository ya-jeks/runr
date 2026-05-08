use anyhow::Result;

use super::transport::HttpTransport;
use crate::http::dto;

/// Meta/health/daemon-related API methods.
pub struct MetaApi<'a> {
    transport: &'a HttpTransport,
}

impl<'a> MetaApi<'a> {
    pub fn new(transport: &'a HttpTransport) -> Self {
        Self { transport }
    }

    pub async fn healthz(&self) -> Result<()> {
        self.transport.get_ok("/api/v1/healthz").await
    }

    pub async fn readyz(&self) -> Result<()> {
        self.transport.get_ok("/api/v1/readyz").await
    }

    pub async fn daemon_info(&self) -> Result<dto::DaemonInfo> {
        self.transport.get_json("/api/v1/daemon/info").await
    }

    pub async fn capabilities(&self) -> Result<dto::CapabilityMatrix> {
        self.transport.get_json("/api/v1/capabilities").await
    }

    /// Shutdown the daemon
    pub async fn shutdown(&self) -> Result<dto::ActionAck> {
        self.transport
            .post_json::<dto::ActionAck>("/api/v1/daemon/shutdown", &serde_json::json!({}))
            .await
    }
}
