use anyhow::Result;
use std::sync::Arc;

use arc_swap::ArcSwap;
use tokio::sync::mpsc;

use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceStatus};

/// Handle held by the Supervisor (command channel + convenient helpers).
#[derive(Clone)]
pub struct ServiceHandle {
    name: Arc<str>,
    cmd_tx: mpsc::Sender<ServiceCommand>,
    status: Arc<ArcSwap<ServiceStatus>>,
}

impl ServiceHandle {
    pub fn new(
        name: impl Into<Arc<str>>,
        cmd_tx: mpsc::Sender<ServiceCommand>,
        status: Arc<ArcSwap<ServiceStatus>>,
    ) -> Self {
        Self {
            name: name.into(),
            cmd_tx,
            status,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn command_tx(&self) -> mpsc::Sender<ServiceCommand> {
        self.cmd_tx.clone()
    }

    pub async fn send(&self, cmd: ServiceCommand) -> Result<()> {
        self.cmd_tx.send(cmd).await?;
        Ok(())
    }

    pub fn status(&self) -> Arc<ServiceStatus> {
        self.status.load_full()
    }

    pub(crate) fn shared_status(&self) -> Arc<ArcSwap<ServiceStatus>> {
        self.status.clone()
    }
}

#[async_trait::async_trait]
pub trait ServiceActor: Send {
    /// Human-readable service name (unit name).
    fn name(&self) -> &str;
    /// Returns a handle for controlling the actor.
    fn handle(&self) -> ServiceHandle;
    /// Supervisor takes event_rx exactly once.
    fn take_event_rx(&mut self) -> Option<mpsc::Receiver<ServiceEvent>>;
    /// Main run-loop of the actor.
    async fn run(self: Box<Self>) -> Result<()>;
}
