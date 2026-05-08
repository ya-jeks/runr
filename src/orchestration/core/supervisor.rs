use std::sync::Arc;

use anyhow::{Result, anyhow};
use dashmap::DashMap;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep};
use tracing::{instrument, warn};

use crate::config::service::ServiceSection;
use crate::orchestration::actors::{ServiceActor, ServiceHandle};
use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceState, ServiceStatus};

pub use crate::orchestration::domain::SupervisorCommand;

#[async_trait::async_trait]
pub trait Supervisor: Send + Sync {
    fn register(&self, handle: ServiceHandle) -> Result<()>;
    /// Register a dynamically created actor and spawn its run loop.
    /// Default implementation returns NotSupported; concrete supervisors may override.
    fn register_actor(&self, _actor: Box<dyn ServiceActor>) -> Result<()> {
        Err(anyhow!("register_actor not supported by this supervisor"))
    }
    /// Unregister actor by name and stop its fan-in task if any.
    fn unregister_actor(&self, _name: &str) -> Result<()> {
        Err(anyhow!("unregister_actor not supported by this supervisor"))
    }
    fn services(&self) -> Vec<ServiceHandle>;
    /// Returns a new subscriber to the event stream.
    /// Multiple subscribers are supported simultaneously.
    fn subscribe_events(&self) -> Result<broadcast::Receiver<ServiceEvent>>;

    async fn start_all(&self) -> Result<()>;
    async fn start_selected(&self, names: &[String]) -> Result<()>;
    async fn stop_all(&self) -> Result<()>;
    async fn shutdown(&self) -> Result<()>;

    async fn start(&self, name: &str) -> Result<()>;
    async fn stop(&self, name: &str) -> Result<()>;
    async fn reload(&self, name: &str) -> Result<()>;
    async fn kill(&self, name: &str) -> Result<()>;
    /// Hot-reload: send updated config to a running actor without restart.
    async fn update_config(&self, name: &str, config: ServiceSection) -> Result<()>;

    fn status(&self, name: &str) -> Result<Arc<ServiceStatus>>;
    fn list_statuses(&self) -> Result<Vec<Arc<ServiceStatus>>>;
}

/// Simple supervisor with event fan-in.
pub struct SimpleSupervisor {
    services: DashMap<String, ServiceHandle>,
    events_tx: broadcast::Sender<ServiceEvent>,
    fan_in: DashMap<String, JoinHandle<()>>,
}

impl Default for SimpleSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl SimpleSupervisor {
    pub fn new() -> Self {
        // broadcast is unlimited in number of subscribers; buffer is moderate,
        // lagging consumers will receive Lagged(n)
        let (tx, _rx) = broadcast::channel(1024);
        Self {
            services: DashMap::new(),
            events_tx: tx,
            fan_in: DashMap::new(),
        }
    }

    /// Register a service and connect its event channel (fan-in).
    /// The caller must pass event_rx obtained via `actor.take_event_rx()`.
    #[instrument(skip(self, handle, event_rx), fields(name = handle.name()))]
    pub fn register_with_events(
        &self,
        handle: ServiceHandle,
        mut event_rx: mpsc::Receiver<ServiceEvent>,
    ) -> Result<()> {
        let name = handle.name().to_string();
        if self.services.contains_key(&name) {
            return Err(anyhow!(format!("service already registered: {}", name)));
        }
        let tx = self.events_tx.clone();
        // Fan-in task: forward events to the shared channel
        let task = tokio::spawn(async move {
            while let Some(ev) = event_rx.recv().await {
                // broadcast::Sender::send is non-blocking. If there are no subscribers, it returns Err,
                // which is fine for us.
                let _ = tx.send(ev);
            }
        });
        self.fan_in.insert(name.clone(), task);
        self.services.insert(name, handle);
        Ok(())
    }
}

#[async_trait::async_trait]
impl Supervisor for SimpleSupervisor {
    fn register(&self, handle: ServiceHandle) -> Result<()> {
        // Without event_rx we cannot fan-in; therefore return error and require register_with_events
        Err(anyhow!(format!(
            "register() without events is not supported; call register_with_events(handle, event_rx) for {}",
            handle.name()
        )))
    }

    fn register_actor(&self, mut actor: Box<dyn ServiceActor>) -> Result<()> {
        let handle = actor.handle();
        let event_rx = actor
            .take_event_rx()
            .ok_or_else(|| anyhow!("actor had no event receiver"))?;
        self.register_with_events(handle, event_rx)?;
        tokio::spawn(async move {
            if let Err(e) = actor.run().await {
                warn!(error=%e, "service actor finished with error");
            }
        });
        Ok(())
    }

    fn unregister_actor(&self, name: &str) -> Result<()> {
        // Remove handle if exists
        let _ = self.services.remove(name);
        // Abort and remove fan-in task if exists
        if let Some((_, task)) = self.fan_in.remove(name) {
            task.abort();
        }
        Ok(())
    }

    fn services(&self) -> Vec<ServiceHandle> {
        self.services.iter().map(|r| r.value().clone()).collect()
    }

    fn subscribe_events(&self) -> Result<broadcast::Receiver<ServiceEvent>> {
        Ok(self.events_tx.subscribe())
    }

    #[instrument(skip(self))]
    async fn start_all(&self) -> Result<()> {
        // Send commands in parallel via JoinSet
        let mut set = JoinSet::new();
        for r in self.services.iter() {
            let h = r.value().clone();
            set.spawn(async move { h.send(ServiceCommand::Start).await });
        }
        while let Some(res) = set.join_next().await {
            // Propagate individual send errors upwards
            res.expect("task join").map(|_| ())?;
        }
        Ok(())
    }

    #[instrument(skip(self, names), fields(count = names.len()))]
    async fn start_selected(&self, names: &[String]) -> Result<()> {
        // Check that all names exist
        for n in names {
            if !self.services.contains_key(n) {
                return Err(anyhow!(format!("service not found: {}", n)));
            }
        }

        let mut set = JoinSet::new();
        for n in names {
            if let Some(h) = self.services.get(n) {
                let h = h.clone();
                set.spawn(async move { h.send(ServiceCommand::Start).await });
            }
        }
        while let Some(res) = set.join_next().await {
            res.expect("task join").map(|_| ())?;
        }
        Ok(())
    }

    #[instrument(skip(self))]
    async fn stop_all(&self) -> Result<()> {
        // Send Stop to all services
        let mut set = JoinSet::new();
        for r in self.services.iter() {
            let h = r.value().clone();
            set.spawn(async move { h.send(ServiceCommand::Stop).await });
        }
        while let Some(res) = set.join_next().await {
            res.expect("task join").map(|_| ())?;
        }

        // Wait until all services reach Stopped or timeout
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let statuses = self.list_statuses()?;
            if statuses.iter().all(|s| s.state == ServiceState::Stopped) {
                break;
            }
            if Instant::now() >= deadline {
                return Err(anyhow!("timeout waiting for services to stop"));
            }
            sleep(Duration::from_millis(200)).await;
        }
        Ok(())
    }

    #[instrument(skip(self))]
    async fn shutdown(&self) -> Result<()> {
        // First, request Stop and wait until services stop
        let _ = self.stop_all().await;

        // Then send Shutdown to all actors to terminate their loops
        let mut set = JoinSet::new();
        for r in self.services.iter() {
            let h = r.value().clone();
            set.spawn(async move { h.send(ServiceCommand::Shutdown).await });
        }
        while let Some(res) = set.join_next().await {
            let _ = res; // Ignore errors here, we are shutting down
        }

        // Ensure all services are stopped (should already be so) with a short grace
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // list_statuses fails if some actors already shut down, so we do it manually and safely here
            let mut statuses = Vec::with_capacity(self.services.len());
            for r in self.services.iter() {
                statuses.push(r.value().status());
            }

            if statuses.iter().all(|s| s.state == ServiceState::Stopped) {
                break;
            }
            if Instant::now() >= deadline {
                warn!("shutdown: not all services reached Stopped before deadline");
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    async fn start(&self, name: &str) -> Result<()> {
        self.services
            .get(name)
            .ok_or_else(|| anyhow!(format!("service not found: {}", name)))?
            .send(ServiceCommand::Start)
            .await
    }

    async fn stop(&self, name: &str) -> Result<()> {
        self.services
            .get(name)
            .ok_or_else(|| anyhow!(format!("service not found: {}", name)))?
            .send(ServiceCommand::Stop)
            .await
    }

    async fn reload(&self, name: &str) -> Result<()> {
        self.services
            .get(name)
            .ok_or_else(|| anyhow!(format!("service not found: {}", name)))?
            .send(ServiceCommand::Reload)
            .await
    }

    async fn kill(&self, name: &str) -> Result<()> {
        self.services
            .get(name)
            .ok_or_else(|| anyhow!(format!("service not found: {}", name)))?
            .send(ServiceCommand::Kill)
            .await
    }

    async fn update_config(&self, name: &str, config: ServiceSection) -> Result<()> {
        self.services
            .get(name)
            .ok_or_else(|| anyhow!(format!("service not found: {}", name)))?
            .send(ServiceCommand::UpdateConfig(Box::new(config)))
            .await
    }

    fn status(&self, name: &str) -> Result<Arc<ServiceStatus>> {
        Ok(self
            .services
            .get(name)
            .ok_or_else(|| anyhow!(format!("service not found: {}", name)))?
            .status())
    }

    fn list_statuses(&self) -> Result<Vec<Arc<ServiceStatus>>> {
        let mut out = Vec::with_capacity(self.services.len());
        for r in self.services.iter() {
            out.push(r.value().status());
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::service::RestartPolicy;
    use crate::orchestration::domain::{ServiceCommand, ServiceEvent};
    use arc_swap::ArcSwap;
    use tokio::time::{Duration, timeout};

    fn mk_handle(
        name: &str,
    ) -> (
        ServiceHandle,
        mpsc::Receiver<ServiceCommand>,
        mpsc::Receiver<ServiceEvent>,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::channel::<ServiceCommand>(8);
        let (_ev_tx, ev_rx) = mpsc::channel::<ServiceEvent>(8);
        let now = chrono::Utc::now();
        let initial_status = ServiceStatus {
            name: name.to_string(),
            state: ServiceState::Stopped,
            pid: None,
            restart_policy: RestartPolicy::No,
            pgid: None,
            last_known_pid: None,
            restarts: 0,
            last_state_change_at: now,
            running_since: None,
            down_since: Some(now),
            in_state_for: Duration::from_secs(0),
            uptime: None,
            downtime: Some(Duration::from_secs(0)),
            next_restart_in: None,
        };
        let status = Arc::new(ArcSwap::from_pointee(initial_status));
        (
            ServiceHandle::new(name.to_string(), cmd_tx, status),
            cmd_rx,
            ev_rx,
        )
    }

    #[tokio::test]
    async fn start_selected_should_start_only_chosen_services() {
        let sup = SimpleSupervisor::new();

        let (h1, mut rx1, ev1) = mk_handle("a");
        let (h2, mut rx2, ev2) = mk_handle("b");
        let (h3, mut rx3, ev3) = mk_handle("c");

        sup.register_with_events(h1, ev1).expect("reg a");
        sup.register_with_events(h2, ev2).expect("reg b");
        sup.register_with_events(h3, ev3).expect("reg c");

        // Start only a and c
        sup.start_selected(&["a".into(), "c".into()])
            .await
            .expect("start_selected");

        // a should receive Start
        let cmd_a = timeout(Duration::from_millis(100), rx1.recv())
            .await
            .expect("timeout a")
            .expect("cmd a");
        match cmd_a {
            ServiceCommand::Start => {}
            _ => panic!("unexpected command for a"),
        }

        // b should not receive anything in the short window
        let res_b = timeout(Duration::from_millis(100), rx2.recv()).await;
        assert!(res_b.is_err(), "b should not receive Start");

        // c should receive Start
        let cmd_c = timeout(Duration::from_millis(100), rx3.recv())
            .await
            .expect("timeout c")
            .expect("cmd c");
        match cmd_c {
            ServiceCommand::Start => {}
            _ => panic!("unexpected command for c"),
        }
    }
}
