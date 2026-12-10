use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use arc_swap::ArcSwap;
use chrono::{DateTime, Utc};
use tokio::sync::mpsc;

use crate::config::service::{RestartPolicy, ServiceSection};
use crate::orchestration::actors::ServiceHandle;
use crate::orchestration::actors::common::mk_spawn_spec;
use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceState, ServiceStatus};
use crate::orchestration::process::runner::ProcessRunner;
use crate::orchestration::process::runner::SpawnSpec;
use crate::orchestration::time::math::{
    compute_downtime, compute_in_state_for, compute_next_restart_in, compute_uptime,
};
use crate::orchestration::time::{SystemTimeProvider, TimeProvider};

/// Core structure containing common fields shared between service actors.
///
/// This structure encapsulates the common state and dependencies used by both
/// SimpleServiceActor and ForkingServiceActor, reducing code duplication.
pub struct ServiceActorCore {
    pub name: String,
    pub service: ServiceSection,
    pub runner: Arc<dyn ProcessRunner>,
    pub kill_timeout: Duration,
    pub timeout_start: Option<Duration>,
    pub restart_policy: RestartPolicy,
    pub restart_sec: Duration,

    // control
    pub handle: ServiceHandle,
    pub event_tx: mpsc::Sender<ServiceEvent>,

    // state
    pub state: ServiceState,
    pub pid: Option<i32>,
    /// Process group ID (for forking services without PIDFile)
    pub pgid: Option<i32>,
    /// PID of the last known living process in the group (useful for environment variables)
    pub last_known_pid: Option<i32>,
    pub restarts: u64,

    // timestamps for extended status reporting
    pub last_state_change_at: DateTime<Utc>,
    pub running_since: Option<DateTime<Utc>>,
    pub down_since: Option<DateTime<Utc>>,
    pub next_restart_at: Option<DateTime<Utc>>,

    // time source (injected for testability)
    pub time: Arc<dyn TimeProvider>,
}

impl ServiceActorCore {
    /// Creates a new ServiceActorCore with default time provider.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        service: ServiceSection,
        runner: Arc<dyn ProcessRunner>,
        kill_timeout: Duration,
        restart_policy: RestartPolicy,
        restart_sec: Duration,
        cmd_tx: mpsc::Sender<ServiceCommand>,
        event_tx: mpsc::Sender<ServiceEvent>,
    ) -> Self {
        let timeout_start = service.timeout_start;
        Self::new_with_time(
            name,
            service,
            runner,
            kill_timeout,
            timeout_start,
            restart_policy,
            restart_sec,
            cmd_tx,
            event_tx,
            Arc::new(SystemTimeProvider::new()),
        )
    }

    /// Creates a new ServiceActorCore with custom time provider (for testing).
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_time(
        name: String,
        service: ServiceSection,
        runner: Arc<dyn ProcessRunner>,
        kill_timeout: Duration,
        timeout_start: Option<Duration>,
        restart_policy: RestartPolicy,
        restart_sec: Duration,
        cmd_tx: mpsc::Sender<ServiceCommand>,
        event_tx: mpsc::Sender<ServiceEvent>,
        time: Arc<dyn TimeProvider>,
    ) -> Self {
        let now = time.now_utc();
        let initial_status = ServiceStatus {
            name: name.clone(),
            state: ServiceState::Stopped,
            pid: None,
            restart_policy,
            pgid: None,
            last_known_pid: None,
            restarts: 0,
            stop_timeout: kill_timeout,
            last_state_change_at: now,
            running_since: None,
            down_since: None,
            uptime: None,
            downtime: None,
            in_state_for: Duration::ZERO,
            next_restart_in: None,
        };

        let shared_status = Arc::new(ArcSwap::from_pointee(initial_status));
        let handle = ServiceHandle::new(name.clone(), cmd_tx, shared_status);

        Self {
            name,
            service,
            runner,
            kill_timeout,
            timeout_start,
            restart_policy,
            restart_sec,
            handle,
            event_tx,
            state: ServiceState::Stopped,
            pid: None,
            pgid: None,
            last_known_pid: None,
            restarts: 0,
            last_state_change_at: now,
            running_since: None,
            down_since: Some(now),
            next_restart_at: None,
            time,
        }
    }

    /// Hot-reload: replace service config and update extracted fields.
    /// New settings take effect at the next relevant lifecycle event.
    pub fn update_config(&mut self, new: ServiceSection) {
        self.kill_timeout = new.timeout_stop.unwrap_or(Duration::from_secs(10));
        self.timeout_start = new.timeout_start;
        self.restart_policy = new.restart;
        self.restart_sec = new.restart_sec.unwrap_or(Duration::from_secs(2));
        self.service = new;
        self.sync_shared_status();
    }

    /// Publishes a state change and emits an event.
    pub fn publish_state(&mut self, st: ServiceState) {
        let now = self.time.now_utc();
        let was = self.state;
        self.state = st;
        // update timestamps
        self.last_state_change_at = now;
        match (was, st) {
            // entering Running
            (_, ServiceState::Running) if was != ServiceState::Running => {
                self.running_since = Some(now);
                self.down_since = None;
            }
            // leaving Running
            (ServiceState::Running, new_state) if new_state != ServiceState::Running => {
                self.running_since = None;
                self.down_since = Some(now);
            }
            _ => {}
        }
        self.sync_shared_status();
        let _ = self.event_tx.try_send(ServiceEvent::StateChanged {
            name: self.name.clone(),
            state: st,
        });
    }

    /// Synchronizes the shared status with the current state.
    pub fn sync_shared_status(&self) {
        let status = self.current_status();
        self.handle.shared_status().store(Arc::new(status));
    }

    /// Returns the current service status.
    pub fn current_status(&self) -> ServiceStatus {
        let now = self.time.now_utc();
        let in_state_for = compute_in_state_for(self.last_state_change_at, now);
        let uptime = compute_uptime(self.state == ServiceState::Running, self.running_since, now);
        let downtime = compute_downtime(self.state == ServiceState::Running, self.down_since, now);
        let next_restart_in = compute_next_restart_in(self.next_restart_at, now);
        ServiceStatus {
            name: self.name.clone(),
            state: self.state,
            pid: self.pid,
            restart_policy: self.restart_policy,
            pgid: self.pgid,
            last_known_pid: self.last_known_pid,
            restarts: self.restarts,
            stop_timeout: self.kill_timeout,
            last_state_change_at: self.last_state_change_at,
            running_since: self.running_since,
            down_since: self.down_since,
            in_state_for,
            uptime,
            downtime,
            next_restart_in,
        }
    }

    /// Build SpawnSpec with runtime environment variables.
    /// Runtime env (LAST_PID, PGID, MAINPID) has highest priority and is available for expansion.
    pub fn mk_spawn_spec_with_runtime_env(
        &self,
        exec_cmd: &str,
        runtime_env: &BTreeMap<String, String>,
    ) -> Result<SpawnSpec> {
        mk_spawn_spec(&self.service, exec_cmd, runtime_env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::service::{KillMode, RestartPolicy, ServiceSection};
    use crate::orchestration::process::runner::tests::FakeRunner;

    /// Helper: create a ServiceActorCore with given config for testing.
    fn make_core(service: ServiceSection) -> ServiceActorCore {
        let kill_timeout = service.timeout_stop.unwrap_or(Duration::from_secs(10));
        let timeout_start = service.timeout_start;
        let restart_policy = service.restart;
        let restart_sec = service.restart_sec.unwrap_or(Duration::from_secs(2));
        let (cmd_tx, _cmd_rx) = mpsc::channel(1);
        let (event_tx, _event_rx) = mpsc::channel(1);
        ServiceActorCore::new_with_time(
            "test-svc".to_string(),
            service,
            Arc::new(FakeRunner::default()),
            kill_timeout,
            timeout_start,
            restart_policy,
            restart_sec,
            cmd_tx,
            event_tx,
            Arc::new(SystemTimeProvider::new()),
        )
    }

    #[test]
    fn update_config_should_update_all_extracted_fields() {
        let initial = ServiceSection {
            exec_start: "/bin/old".to_string(),
            timeout_stop: Some(Duration::from_secs(5)),
            timeout_start: Some(Duration::from_secs(30)),
            restart: RestartPolicy::No,
            restart_sec: Some(Duration::from_secs(1)),
            kill_mode: KillMode::Process,
            ..Default::default()
        };
        let mut core = make_core(initial);

        // Verify initial values
        assert_eq!(core.kill_timeout, Duration::from_secs(5));
        assert_eq!(core.timeout_start, Some(Duration::from_secs(30)));
        assert_eq!(core.restart_policy, RestartPolicy::No);
        assert_eq!(core.restart_sec, Duration::from_secs(1));
        assert_eq!(core.service.exec_start, "/bin/old");
        assert_eq!(core.service.kill_mode, KillMode::Process);

        let new_config = ServiceSection {
            exec_start: "/bin/new".to_string(),
            timeout_stop: Some(Duration::from_secs(20)),
            timeout_start: Some(Duration::from_secs(60)),
            restart: RestartPolicy::Always,
            restart_sec: Some(Duration::from_secs(5)),
            kill_mode: KillMode::ControlGroup,
            ..Default::default()
        };
        core.update_config(new_config);

        assert_eq!(core.kill_timeout, Duration::from_secs(20));
        assert_eq!(core.timeout_start, Some(Duration::from_secs(60)));
        assert_eq!(core.restart_policy, RestartPolicy::Always);
        assert_eq!(core.restart_sec, Duration::from_secs(5));
        assert_eq!(core.service.exec_start, "/bin/new");
        assert_eq!(core.service.kill_mode, KillMode::ControlGroup);

        // Shared status should reflect new restart_policy
        let status = core.handle.status();
        assert_eq!(status.restart_policy, RestartPolicy::Always);
    }

    #[test]
    fn update_config_should_use_defaults_for_missing_optional_fields() {
        let initial = ServiceSection {
            exec_start: "/bin/app".to_string(),
            timeout_stop: Some(Duration::from_secs(30)),
            restart_sec: Some(Duration::from_secs(10)),
            ..Default::default()
        };
        let mut core = make_core(initial);

        assert_eq!(core.kill_timeout, Duration::from_secs(30));
        assert_eq!(core.restart_sec, Duration::from_secs(10));

        // New config with None for optional fields — defaults should apply
        let new_config = ServiceSection {
            exec_start: "/bin/app".to_string(),
            timeout_stop: None,
            restart_sec: None,
            ..Default::default()
        };
        core.update_config(new_config);

        // timeout_stop=None => default 10s
        assert_eq!(core.kill_timeout, Duration::from_secs(10));
        // restart_sec=None => default 2s
        assert_eq!(core.restart_sec, Duration::from_secs(2));
    }
}
