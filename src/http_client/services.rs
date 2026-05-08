use anyhow::Result;

use super::transport::{HttpTransport, url_escape};
use crate::http::dto;

/// Service-related API methods.
pub struct ServicesApi<'a> {
    transport: &'a HttpTransport,
}

impl<'a> ServicesApi<'a> {
    pub fn new(transport: &'a HttpTransport) -> Self {
        Self { transport }
    }

    pub async fn start(&self, name: &str) -> Result<dto::ActionAck> {
        let opts = dto::StartOptions { idempotent: true };
        self.transport
            .post_json(
                &format!("/api/v1/services/{}/start", url_escape(name)),
                &opts,
            )
            .await
    }

    pub async fn stop(&self, name: &str) -> Result<dto::ActionAck> {
        let opts = dto::StopOptions {
            timeout: None,
            force: false,
        };
        self.transport
            .post_json(
                &format!("/api/v1/services/{}/stop", url_escape(name)),
                &opts,
            )
            .await
    }

    pub async fn restart(&self, name: &str) -> Result<dto::ActionAck> {
        let opts = dto::RestartOptions {
            stop: dto::StopOptions {
                timeout: None,
                force: false,
            },
            start: dto::StartOptions { idempotent: true },
        };
        self.transport
            .post_json(
                &format!("/api/v1/services/{}/restart", url_escape(name)),
                &opts,
            )
            .await
    }

    pub async fn reload(&self, name: &str) -> Result<dto::ActionAck> {
        self.transport
            .post_json::<dto::ActionAck>(
                &format!("/api/v1/services/{}/reload", url_escape(name)),
                &serde_json::json!({}),
            )
            .await
    }

    pub async fn kill(
        &self,
        name: &str,
        sig: dto::KillSignal,
        scope: dto::KillScope,
    ) -> Result<dto::ActionAck> {
        self.transport
            .post_json(
                &format!("/api/v1/services/{}/kill", url_escape(name)),
                &serde_json::json!({"sig": sig, "scope": scope}),
            )
            .await
    }

    pub async fn status(&self, name: &str) -> Result<dto::ServiceStatusDto> {
        self.transport
            .get_json(&format!("/api/v1/services/{}", url_escape(name)))
            .await
    }

    pub async fn list_statuses(&self) -> Result<Vec<dto::ServiceStatusDto>> {
        self.transport.get_json("/api/v1/services/statuses").await
    }

    pub async fn list_names(&self) -> Result<Vec<dto::UnitName>> {
        self.transport.get_json("/api/v1/services").await
    }

    pub async fn log_info(&self, name: &str) -> Result<dto::LogInfoResponse> {
        self.transport
            .get_json(&format!("/api/v1/services/{}/log/info", url_escape(name)))
            .await
    }

    pub async fn log_tail(&self, name: &str, lines: u64) -> Result<String> {
        self.transport
            .get_text(&format!(
                "/api/v1/services/{}/log?lines={}",
                url_escape(name),
                lines
            ))
            .await
    }

    pub async fn enable(
        &self,
        name: &str,
        opts: dto::EnableServiceOptions,
    ) -> Result<dto::ActionAck> {
        self.transport
            .post_json(
                &format!("/api/v1/services/{}/enable", url_escape(name)),
                &opts,
            )
            .await
    }

    pub async fn disable(
        &self,
        name: &str,
        opts: dto::DisableServiceOptions,
    ) -> Result<dto::ActionAck> {
        self.transport
            .post_json(
                &format!("/api/v1/services/{}/disable", url_escape(name)),
                &opts,
            )
            .await
    }
}
