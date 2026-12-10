use anyhow::Result;

use super::transport::{HttpTransport, url_escape};
use crate::http::dto;

/// Units-related API methods (listing, reloading).
pub struct UnitsApi<'a> {
    transport: &'a HttpTransport,
}

impl<'a> UnitsApi<'a> {
    pub fn new(transport: &'a HttpTransport) -> Self {
        Self { transport }
    }

    pub async fn list(&self) -> Result<Vec<dto::UnitListItem>> {
        self.transport.get_json("/api/v1/units").await
    }

    /// Reload units from repository (rescan FS, apply cgroup configs if possible)
    pub async fn reload(&self) -> Result<dto::ActionAck> {
        self.transport
            .post_json::<dto::ActionAck>("/api/v1/units/reload", &serde_json::json!({}))
            .await
    }

    pub async fn get_config(&self, name: &str) -> Result<dto::UnitConfigText> {
        self.transport
            .get_json(&format!("/api/v1/units/{}/config", url_escape(name)))
            .await
    }
}
