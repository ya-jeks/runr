use std::sync::Arc;

use anyhow::{Result, anyhow};
use dashmap::DashMap;
use futures::FutureExt;
use std::panic::AssertUnwindSafe;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, sleep};
use tracing::{debug, error, instrument, warn};

use crate::config::service::ServiceSection;
use crate::orchestration::actors::common::{LOG_COLLECTOR_GRACE_PERIOD, group_has_members};
use crate::orchestration::actors::{ServiceActor, ServiceHandle};
use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceState, ServiceStatus};

pub use crate::orchestration::domain::SupervisorCommand;

/// Shutdown budget used when there is nothing to derive it from.
const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(120);
/// Upper bound of the shutdown budget, whatever the services configure.
const MAX_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(366 * 24 * 60 * 60);

#[async_trait::async_trait]
pub trait Supervisor: Send + Sync {
    fn register(&self, handle: ServiceHandle) -> Result<()>;
    /// Register a dynamically created actor and spawn its run loop.
    /// Default implementation returns NotSupported; concrete supervisors may override.
    fn register_actor(&self, _actor: Box<dyn ServiceActor>) -> Result<()> {
        Err(anyhow!("register_actor not supported by this supervisor"))
    }
    /// Unregister the actor of `name`: it is removed from the supervisor and asked
    /// to stop its service and finish.
    fn unregister_actor(&self, _name: &str) -> Result<()> {
        Err(anyhow!("unregister_actor not supported by this supervisor"))
    }
    /// Waits until the actor unregistered before has finished (at most `timeout`).
    async fn wait_actor_finished(&self, _name: &str, _timeout: Duration) -> Result<()> {
        Ok(())
    }
    fn services(&self) -> Vec<ServiceHandle>;
    /// Returns a new subscriber to the event stream.
    /// Multiple subscribers are supported simultaneously.
    fn subscribe_events(&self) -> Result<broadcast::Receiver<ServiceEvent>>;

    async fn start_all(&self) -> Result<()>;
    async fn start_selected(&self, names: &[String]) -> Result<()>;
    async fn stop_all(&self) -> Result<()>;
    async fn shutdown(&self) -> Result<()>;

    /// Upper bound for stopping every service gracefully, derived from the
    /// services' `TimeoutStopSec`. A caller that gives up earlier would send
    /// `SIGKILL` to services that are still shutting down.
    fn shutdown_timeout(&self) -> Duration {
        DEFAULT_SHUTDOWN_TIMEOUT
    }

    async fn start(&self, name: &str) -> Result<()>;
    async fn stop(&self, name: &str) -> Result<()>;
    async fn reload(&self, name: &str) -> Result<()>;
    async fn kill(&self, name: &str) -> Result<()>;
    /// SIGKILL to the main process only; child processes are left alone.
    async fn kill_main(&self, _name: &str) -> Result<()> {
        Err(anyhow!("kill_main not supported by this supervisor"))
    }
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
    /// Run loops of the registered actors, to wait for them when they are unregistered.
    actor_tasks: DashMap<String, ActorTask>,
}

/// The run loop of an actor and what is needed to end it.
struct ActorTask {
    run: JoinHandle<()>,
    /// Where to reach the actor when the queued `Shutdown` did not get through.
    cmd_tx: mpsc::Sender<ServiceCommand>,
    /// Status of its service: what to kill when the actor got stuck.
    status: Arc<arc_swap::ArcSwap<ServiceStatus>>,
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
            actor_tasks: DashMap::new(),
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

/// Kills what is left of the service of an actor that had to be aborted.
///
/// Only the process group is signalled, and only while it has members: the ID
/// of an empty group may already have been given to a different one.
fn kill_what_is_left(status: &arc_swap::ArcSwap<ServiceStatus>, name: &str) {
    let Some(pgid) = status.load().pgid else {
        error!(service = %name, "no process group of the service is known; its processes are left alone");
        return;
    };
    if !group_has_members(pgid) {
        debug!(service = %name, pgid, "nothing is left of the service to kill");
        return;
    }
    // SAFETY: kill(2) only delivers a signal; a negative pid addresses the group.
    let killed = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    if killed != 0 {
        error!(
            service = %name,
            pgid,
            error = %std::io::Error::last_os_error(),
            "could not kill what is left of the service"
        );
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

        let name = actor.name().to_string();
        let shared_status = actor.handle().shared_status();
        let status_of_task = shared_status.clone();
        let cmd_tx = actor.handle().command_tx().clone();
        let task_name = name.clone();
        let task = tokio::spawn(async move {
            // A panic must stay confined to this actor: the supervisor (PID 1)
            // keeps running the other services.
            let outcome = AssertUnwindSafe(actor.run()).catch_unwind().await;
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    warn!(service = %task_name, error = %e, "service actor finished with error");
                }
                Err(_) => {
                    error!(service = %task_name, "service actor panicked; marking the service as Failed");
                    let mut status = (*shared_status.load_full()).clone();
                    if let Some(pgid) = status.pgid {
                        // The process group is no longer managed: ask it to terminate
                        // so that a later start does not launch a second instance.
                        // SAFETY: kill(2) only delivers a signal.
                        unsafe {
                            libc::kill(-pgid, libc::SIGTERM);
                        }
                    }
                    status.state = ServiceState::Failed;
                    status.pid = None;
                    status.next_restart_in = None;
                    shared_status.store(Arc::new(status));
                }
            }
        });
        // The handle of a previous actor with this name (a unit that was removed
        // and added again) is already finished and can simply be replaced.
        self.actor_tasks.insert(
            name,
            ActorTask {
                run: task,
                cmd_tx,
                status: status_of_task,
            },
        );
        Ok(())
    }

    fn unregister_actor(&self, name: &str) -> Result<()> {
        let Some((_, handle)) = self.services.remove(name) else {
            return Err(anyhow!(format!("service not registered: {}", name)));
        };
        // The actor holds its own command sender, so dropping the handle would
        // never end its loop: ask it explicitly to stop its service and finish.
        // The events of that final stop still reach the subscribers through the
        // fan-in task, which is aborted once the actor is gone.
        if let Err(e) = handle.command_tx().try_send(ServiceCommand::Shutdown) {
            debug!(
                service = %name,
                error = %e,
                "could not queue Shutdown for the removed service"
            );
        }
        Ok(())
    }

    async fn wait_actor_finished(&self, name: &str, timeout: Duration) -> Result<()> {
        let Some((_, mut task)) = self.actor_tasks.remove(name) else {
            if let Some((_, fan_in)) = self.fan_in.remove(name) {
                fan_in.abort();
            }
            return Ok(());
        };

        // The `Shutdown` queued by `unregister_actor` may not have fitted into
        // the channel of the actor. It has to get one: without it the actor keeps
        // running its service, untracked.
        let _ = tokio::time::timeout(timeout, task.cmd_tx.send(ServiceCommand::Shutdown)).await;

        let outcome = tokio::time::timeout(timeout, &mut task.run).await;
        if let Some((_, fan_in)) = self.fan_in.remove(name) {
            fan_in.abort();
        }

        match outcome {
            Ok(Ok(())) => Ok(()),
            Ok(Err(join_err)) => {
                // The panic itself was already reported and the service marked as
                // failed by the actor task; a panic is not an ordinary stop error.
                warn!(service = %name, error = %join_err, "service actor task ended with a panic");
                Ok(())
            }
            Err(_) => {
                // The stop sequence of the actor escalates to SIGKILL on its own,
                // so getting here means the actor is stuck. Its service must not
                // stay alive with nobody watching it.
                task.run.abort();
                kill_what_is_left(&task.status, name);
                error!(service = %name, "timeout waiting for the actor of a removed service: it was aborted and its processes killed");
                Ok(())
            }
        }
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
            match res {
                Ok(Ok(())) => {}
                // Propagate individual send errors upwards
                Ok(Err(e)) => return Err(e),
                Err(join_err) => return Err(anyhow!("start task failed: {join_err}")),
            }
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
            match res {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(join_err) => return Err(anyhow!("start task failed: {join_err}")),
            }
        }
        Ok(())
    }

    #[instrument(skip(self))]
    async fn stop_all(&self) -> Result<()> {
        // Send Stop to all services
        let mut set = JoinSet::new();
        for r in self.services.iter() {
            let h = r.value().clone();
            set.spawn(async move {
                let name = h.name().to_string();
                h.send(ServiceCommand::Stop).await.map_err(|e| (name, e))
            });
        }
        // Services whose actor is gone (closed channel): there is nothing left to stop.
        let mut unreachable = std::collections::HashSet::new();
        while let Some(res) = set.join_next().await {
            match res {
                Ok(Ok(())) => {}
                Ok(Err((name, e))) => {
                    warn!(service = %name, error = %e, "could not send Stop: the service actor is not running");
                    unreachable.insert(name);
                }
                Err(join_err) => {
                    warn!(error = %join_err, "stop task failed");
                }
            }
        }

        // Wait until all services reach Stopped or timeout. The budget follows the
        // configured TimeoutStopSec of the slowest service: giving up earlier would
        // cut off a service that is still shutting down gracefully.
        let deadline = Instant::now()
            .checked_add(self.shutdown_timeout())
            // An absurd TimeoutStopSec must not overflow the clock arithmetic.
            .unwrap_or_else(|| Instant::now() + MAX_SHUTDOWN_TIMEOUT);
        loop {
            let statuses = self.list_statuses()?;
            if statuses
                .iter()
                .all(|s| s.state == ServiceState::Stopped || unreachable.contains(&s.name))
            {
                break;
            }
            if Instant::now() >= deadline {
                let stuck: Vec<String> = statuses
                    .iter()
                    .filter(|s| s.state != ServiceState::Stopped)
                    .map(|s| format!("{} ({:?})", s.name, s.state))
                    .collect();
                return Err(anyhow!(
                    "timeout waiting for services to stop: {}",
                    stuck.join(", ")
                ));
            }
            sleep(Duration::from_millis(200)).await;
        }
        Ok(())
    }

    fn shutdown_timeout(&self) -> Duration {
        // Largest stop budget of all services. A service may spend `TimeoutStopSec`
        // in `ExecStop` and another `TimeoutStopSec` waiting for the process to
        // exit, plus the log flush grace period.
        let longest = self
            .services
            .iter()
            .map(|r| r.value().status().stop_timeout)
            .max()
            .unwrap_or(DEFAULT_SHUTDOWN_TIMEOUT);
        longest
            .saturating_mul(2)
            .saturating_add(LOG_COLLECTOR_GRACE_PERIOD)
            .saturating_add(Duration::from_secs(5))
            .min(MAX_SHUTDOWN_TIMEOUT)
    }

    #[instrument(skip(self))]
    async fn shutdown(&self) -> Result<()> {
        // First, request Stop and wait until services stop
        let mut stop_error = None;
        if let Err(e) = self.stop_all().await {
            error!(error = %e, "shutdown: not all services stopped within the timeout");
            stop_error = Some(e);
        }

        // Then send Shutdown to all actors to terminate their loops
        let mut set = JoinSet::new();
        for r in self.services.iter() {
            let h = r.value().clone();
            set.spawn(async move { h.send(ServiceCommand::Shutdown).await });
        }
        while let Some(res) = set.join_next().await {
            // Errors are expected here: services that already stopped have a closed channel.
            let _ = res;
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
        match stop_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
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

    async fn kill_main(&self, name: &str) -> Result<()> {
        self.services
            .get(name)
            .ok_or_else(|| anyhow!(format!("service not found: {}", name)))?
            .send(ServiceCommand::KillMain)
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
            stop_timeout: std::time::Duration::from_secs(10),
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

    /// An actor that ends as soon as it is asked to, like the real ones.
    struct ObedientActor {
        handle: ServiceHandle,
        cmd_rx: mpsc::Receiver<ServiceCommand>,
        event_rx: Option<mpsc::Receiver<ServiceEvent>>,
    }

    #[async_trait::async_trait]
    impl ServiceActor for ObedientActor {
        fn name(&self) -> &str {
            self.handle.name()
        }
        fn handle(&self) -> ServiceHandle {
            self.handle.clone()
        }
        fn take_event_rx(&mut self) -> Option<mpsc::Receiver<ServiceEvent>> {
            self.event_rx.take()
        }
        async fn run(mut self: Box<Self>) -> Result<()> {
            while let Some(cmd) = self.cmd_rx.recv().await {
                if matches!(cmd, ServiceCommand::Shutdown) {
                    return Ok(());
                }
            }
            Ok(())
        }
    }

    /// An actor that never reacts to anything.
    struct StuckActor {
        handle: ServiceHandle,
        event_rx: Option<mpsc::Receiver<ServiceEvent>>,
    }

    #[async_trait::async_trait]
    impl ServiceActor for StuckActor {
        fn name(&self) -> &str {
            self.handle.name()
        }
        fn handle(&self) -> ServiceHandle {
            self.handle.clone()
        }
        fn take_event_rx(&mut self) -> Option<mpsc::Receiver<ServiceEvent>> {
            self.event_rx.take()
        }
        async fn run(self: Box<Self>) -> Result<()> {
            std::future::pending::<()>().await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn unregistering_an_actor_ends_it_and_its_task_is_awaited() {
        let sup = SimpleSupervisor::new();
        let (handle, cmd_rx, ev_rx) = mk_handle("obedient");
        sup.register_actor(Box::new(ObedientActor {
            handle,
            cmd_rx,
            event_rx: Some(ev_rx),
        }))
        .expect("register");

        sup.unregister_actor("obedient").expect("unregister");

        // The actor used to be dropped from the supervisor only: its run loop
        // went on running the service.
        tokio::time::timeout(
            Duration::from_secs(2),
            sup.wait_actor_finished("obedient", Duration::from_secs(5)),
        )
        .await
        .expect("the actor ends on Shutdown")
        .expect("finished");
        assert!(sup.services().is_empty());
        assert!(sup.actor_tasks.is_empty());
        assert!(sup.fan_in.is_empty());
    }

    #[tokio::test]
    async fn a_stuck_actor_is_aborted_and_its_processes_are_killed() {
        // A process in a process group of its own, like the processes of a service.
        let mut child = tokio::process::Command::new("sleep")
            .arg("300")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .expect("start a process");
        let pgid = child.id().expect("pid") as i32;

        let sup = SimpleSupervisor::new();
        let (handle, _cmd_rx, ev_rx) = mk_handle("stuck");
        let mut status = (*handle.status()).clone();
        status.pgid = Some(pgid);
        handle.shared_status().store(Arc::new(status));
        sup.register_actor(Box::new(StuckActor {
            handle,
            event_rx: Some(ev_rx),
        }))
        .expect("register");

        sup.unregister_actor("stuck").expect("unregister");
        // The actor ignores the `Shutdown`: after the budget it is aborted, and
        // its processes must not stay alive with nobody watching them.
        sup.wait_actor_finished("stuck", Duration::from_millis(300))
            .await
            .expect("the removal is complete");

        let status = tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .expect("the process must have been killed")
            .expect("wait");
        assert!(!status.success(), "the process was killed by a signal");
        assert!(sup.actor_tasks.is_empty());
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
