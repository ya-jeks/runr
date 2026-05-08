use anyhow::Result;

use super::transport::{HttpTransport, url_escape};
use crate::http::dto;

/// Timer-related API methods.
pub struct TimersApi<'a> {
    transport: &'a HttpTransport,
}

impl<'a> TimersApi<'a> {
    pub fn new(transport: &'a HttpTransport) -> Self {
        Self { transport }
    }

    pub async fn start(&self, name: &str) -> Result<dto::ActionAck> {
        self.transport
            .post_json(
                &format!("/api/v1/timers/{}/start", url_escape(name)),
                &serde_json::json!({}),
            )
            .await
    }

    pub async fn stop(&self, name: &str) -> Result<dto::ActionAck> {
        self.transport
            .post_json(
                &format!("/api/v1/timers/{}/stop", url_escape(name)),
                &serde_json::json!({}),
            )
            .await
    }

    pub async fn enable(
        &self,
        name: &str,
        opts: dto::EnableTimerOptions,
    ) -> Result<dto::ActionAck> {
        self.transport
            .post_json(
                &format!("/api/v1/timers/{}/enable", url_escape(name)),
                &opts,
            )
            .await
    }

    pub async fn disable(
        &self,
        name: &str,
        opts: dto::DisableTimerOptions,
    ) -> Result<dto::ActionAck> {
        self.transport
            .post_json(
                &format!("/api/v1/timers/{}/disable", url_escape(name)),
                &opts,
            )
            .await
    }

    pub async fn status(&self, name: &str) -> Result<dto::TimerStatusDto> {
        self.transport
            .get_json(&format!("/api/v1/timers/{}", url_escape(name)))
            .await
    }

    pub async fn list_statuses(&self) -> Result<Vec<dto::TimerStatusDto>> {
        self.transport.get_json("/api/v1/timers/statuses").await
    }

    pub async fn list_names(&self) -> Result<Vec<dto::UnitName>> {
        self.transport.get_json("/api/v1/timers").await
    }

    pub async fn history(&self, name: &str) -> Result<Vec<dto::TimerRunRecordDto>> {
        self.transport
            .get_json(&format!("/api/v1/timers/{}/history", url_escape(name)))
            .await
    }
}
