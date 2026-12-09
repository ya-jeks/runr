//! Background on demand services API client.

use anyhow::Result;

use crate::http::dto::{
    ActionAck, BackgroundServiceResponse, BackgroundServiceStatus, RunBackgroundRequest,
};
use crate::http_client::transport::{HttpTransport, url_escape};

/// Background services API
pub struct BackgroundApi<'a> {
    transport: &'a HttpTransport,
}

impl<'a> BackgroundApi<'a> {
    pub fn new(transport: &'a HttpTransport) -> Self {
        Self { transport }
    }

    /// Run a new background service
    pub async fn run(&self, req: RunBackgroundRequest) -> Result<BackgroundServiceResponse> {
        self.transport.post_json("/api/v1/background", &req).await
    }

    /// List all background services
    pub async fn list(&self) -> Result<Vec<BackgroundServiceStatus>> {
        self.transport.get_json("/api/v1/background").await
    }

    /// Get status of a background service
    pub async fn status(&self, id: &str) -> Result<BackgroundServiceStatus> {
        self.transport
            .get_json(&format!("/api/v1/background/{}", url_escape(id)))
            .await
    }

    /// Remove a background service
    pub async fn remove(&self, id: &str) -> Result<ActionAck> {
        self.transport
            .delete_json(&format!("/api/v1/background/{}", url_escape(id)))
            .await
    }

    /// Stop a running background service
    pub async fn stop(&self, id: &str) -> Result<ActionAck> {
        self.transport
            .request_json(
                http::Method::POST,
                &format!("/api/v1/background/{}/stop", url_escape(id)),
                None,
            )
            .await
    }

    /// Download log for a background service
    pub async fn download_log(&self, id: &str) -> Result<Vec<u8>> {
        self.transport
            .get_bytes(&format!("/api/v1/background/{}/log", url_escape(id)))
            .await
    }
}
