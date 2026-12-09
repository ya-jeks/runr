mod actions;
mod background;
mod meta;
mod services;
mod timers;
mod transport;
mod units;

#[cfg(test)]
mod tests;

use anyhow::{Result, anyhow};

use crate::http::dto;
use actions::ActionsApi;
use background::BackgroundApi;
use meta::MetaApi;
use services::ServicesApi;
use timers::TimersApi;
use transport::HttpTransport;
use units::UnitsApi;

/// Simple HTTP client for interacting with runr HTTP API
#[derive(Debug, Clone)]
pub struct RunrClient {
    base: String, // e.g.: http://127.0.0.1:8010
}

impl RunrClient {
    /// Create a client from a plain `host:port` API address (e.g. `127.0.0.1:8010`).
    pub fn from_api_addr(addr: &str) -> Result<Self> {
        Self::new(format!("http://{}", addr))
    }

    pub fn new(base: String) -> Result<Self> {
        // The supervisor API is plain HTTP: `https://` used to be accepted here
        // and then sent unencrypted.
        if base.starts_with("https://") {
            return Err(anyhow!(
                "https:// is not supported by the supervisor API, use http://"
            ));
        }
        if !base.starts_with("http://") {
            return Err(anyhow!("api base must start with http://"));
        }
        Ok(Self {
            base: base.trim_end_matches('/').to_string(),
        })
    }

    fn transport(&self) -> HttpTransport {
        HttpTransport::new(self.base.clone())
    }

    // -------- Meta --------
    pub async fn healthz(&self) -> Result<()> {
        MetaApi::new(&self.transport()).healthz().await
    }

    pub async fn readyz(&self) -> Result<()> {
        MetaApi::new(&self.transport()).readyz().await
    }

    pub async fn daemon_info(&self) -> Result<dto::DaemonInfo> {
        MetaApi::new(&self.transport()).daemon_info().await
    }

    pub async fn capabilities(&self) -> Result<dto::CapabilityMatrix> {
        MetaApi::new(&self.transport()).capabilities().await
    }

    pub async fn shutdown(&self) -> Result<dto::ActionAck> {
        MetaApi::new(&self.transport()).shutdown().await
    }

    // -------- Units --------
    pub async fn list_units(&self) -> Result<Vec<dto::UnitListItem>> {
        UnitsApi::new(&self.transport()).list().await
    }

    pub async fn reload_units(&self) -> Result<dto::ActionAck> {
        UnitsApi::new(&self.transport()).reload().await
    }

    pub async fn get_unit_config(&self, name: &str) -> Result<dto::UnitConfigText> {
        UnitsApi::new(&self.transport()).get_config(name).await
    }

    // -------- Services --------
    pub async fn list_services(&self) -> Result<Vec<dto::UnitName>> {
        ServicesApi::new(&self.transport()).list_names().await
    }

    pub async fn list_service_statuses(&self) -> Result<Vec<dto::ServiceStatusDto>> {
        ServicesApi::new(&self.transport()).list_statuses().await
    }

    pub async fn service_status(&self, name: &str) -> Result<dto::ServiceStatusDto> {
        ServicesApi::new(&self.transport()).status(name).await
    }

    pub async fn start_service(&self, name: &str) -> Result<dto::ActionAck> {
        ServicesApi::new(&self.transport()).start(name).await
    }

    pub async fn stop_service(&self, name: &str) -> Result<dto::ActionAck> {
        ServicesApi::new(&self.transport()).stop(name).await
    }

    pub async fn restart_service(&self, name: &str) -> Result<dto::ActionAck> {
        ServicesApi::new(&self.transport()).restart(name).await
    }

    pub async fn reload_service(&self, name: &str) -> Result<dto::ActionAck> {
        ServicesApi::new(&self.transport()).reload(name).await
    }

    pub async fn kill_service(
        &self,
        name: &str,
        sig: dto::KillSignal,
        scope: dto::KillScope,
    ) -> Result<dto::ActionAck> {
        ServicesApi::new(&self.transport())
            .kill(name, sig, scope)
            .await
    }

    pub async fn service_log_info(&self, name: &str) -> Result<dto::LogInfoResponse> {
        ServicesApi::new(&self.transport()).log_info(name).await
    }

    pub async fn service_log_tail(&self, name: &str, lines: u64) -> Result<String> {
        ServicesApi::new(&self.transport())
            .log_tail(name, lines)
            .await
    }

    pub async fn enable_service(
        &self,
        name: &str,
        opts: dto::EnableServiceOptions,
    ) -> Result<dto::ActionAck> {
        ServicesApi::new(&self.transport()).enable(name, opts).await
    }

    pub async fn disable_service(
        &self,
        name: &str,
        opts: dto::DisableServiceOptions,
    ) -> Result<dto::ActionAck> {
        ServicesApi::new(&self.transport())
            .disable(name, opts)
            .await
    }

    // -------- Background on demand services --------
    pub async fn run_background(
        &self,
        req: dto::RunBackgroundRequest,
    ) -> Result<dto::BackgroundServiceResponse> {
        BackgroundApi::new(&self.transport()).run(req).await
    }

    pub async fn list_background(&self) -> Result<Vec<dto::BackgroundServiceStatus>> {
        BackgroundApi::new(&self.transport()).list().await
    }

    pub async fn background_status(&self, id: &str) -> Result<dto::BackgroundServiceStatus> {
        BackgroundApi::new(&self.transport()).status(id).await
    }

    pub async fn remove_background(&self, id: &str) -> Result<dto::ActionAck> {
        BackgroundApi::new(&self.transport()).remove(id).await
    }

    pub async fn stop_background(&self, id: &str) -> Result<dto::ActionAck> {
        BackgroundApi::new(&self.transport()).stop(id).await
    }

    pub async fn download_background_log(&self, id: &str) -> Result<Vec<u8>> {
        BackgroundApi::new(&self.transport()).download_log(id).await
    }

    // -------- Timers --------
    pub async fn list_timers(&self) -> Result<Vec<dto::UnitName>> {
        TimersApi::new(&self.transport()).list_names().await
    }

    pub async fn list_timer_statuses(&self) -> Result<Vec<dto::TimerStatusDto>> {
        TimersApi::new(&self.transport()).list_statuses().await
    }

    pub async fn timer_status(&self, name: &str) -> Result<dto::TimerStatusDto> {
        TimersApi::new(&self.transport()).status(name).await
    }

    pub async fn start_timer(&self, name: &str) -> Result<dto::ActionAck> {
        TimersApi::new(&self.transport()).start(name).await
    }

    pub async fn stop_timer(&self, name: &str) -> Result<dto::ActionAck> {
        TimersApi::new(&self.transport()).stop(name).await
    }

    pub async fn enable_timer(
        &self,
        name: &str,
        opts: dto::EnableTimerOptions,
    ) -> Result<dto::ActionAck> {
        TimersApi::new(&self.transport()).enable(name, opts).await
    }

    pub async fn disable_timer(
        &self,
        name: &str,
        opts: dto::DisableTimerOptions,
    ) -> Result<dto::ActionAck> {
        TimersApi::new(&self.transport()).disable(name, opts).await
    }

    pub async fn timer_history(&self, name: &str) -> Result<Vec<dto::TimerRunRecordDto>> {
        TimersApi::new(&self.transport()).history(name).await
    }

    // -------- Actions --------
    pub async fn action_status(&self, id: &str) -> Result<dto::ActionStatus> {
        ActionsApi::new(&self.transport()).status(id).await
    }

    pub async fn wait_action(&self, id: &str) -> Result<()> {
        ActionsApi::new(&self.transport()).wait(id).await
    }
}
