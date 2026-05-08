use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::Utc;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use tokio::time::{Duration, interval};
use tracing::{error, info, warn};

use crate::cgroup::apply::{RealFsOps, apply_cgroup_v2_from_config};
use crate::common::env::get_proc_root;
use crate::common::proc::proc_status_mem;
use crate::config::service::{RestartPolicy, Service};
use crate::config::timer::Timer;
use crate::orchestration::actors::create_service_actor;
use crate::orchestration::core::TimerScheduler;
use crate::orchestration::core::service_starter::{DynamicSupervisorStarter, ServiceStarter};
use crate::orchestration::core::supervisor::{SimpleSupervisor, Supervisor};
use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceState};
use crate::orchestration::process::runner::ProcessRunner;
use crate::orchestration::process::runner_unix::RealProcessRunner;
use crate::repository::UnitRepository;

/// Result of synchronization operation for metrics/logs
#[derive(Debug, Clone, Default)]
pub struct SyncSummary {
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
    pub timers_added: usize,
    pub timers_removed: usize,
    pub timers_changed: usize,
    pub cgroups_applied: usize,
    pub cgroups_failed: usize,
}

/// Service diff internal structure
#[derive(Debug, Clone, Default)]
struct ServiceDiff {
    added: Vec<String>,
    removed: Vec<String>,
    changed: Vec<String>,
}

fn compute_diff(
    old_cache: &BTreeMap<String, Service>,
    new_repo_state: &BTreeMap<String, Service>,
) -> ServiceDiff {
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();

    // removed
    for (name, old_svc) in old_cache.iter() {
        if let Some(new_svc) = new_repo_state.get(name) {
            if new_svc != old_svc {
                changed.push(name.clone());
            }
        } else {
            removed.push(name.clone());
        }
    }

    // added
    for (name, _svc) in new_repo_state.iter() {
        if !old_cache.contains_key(name) {
            added.push(name.clone());
        }
    }

    ServiceDiff {
        added,
        removed,
        changed,
    }
}

pub struct UnitManager {
    repo: Arc<dyn UnitRepository>,
    supervisor: Arc<Box<dyn Supervisor + Send>>,
    scheduler: Arc<dyn TimerScheduler>,
    cached_services: Arc<RwLock<BTreeMap<String, Service>>>,
    /// Active background timer tasks (key is the timer name)
    active_timers: Mutex<BTreeMap<String, JoinHandle<()>>>,
    /// Cache of timer configurations for diff calculation
    cached_timers: RwLock<BTreeMap<String, Timer>>,
}

impl UnitManager {
    pub fn new(
        repo: Arc<dyn UnitRepository>,
        supervisor: Box<dyn Supervisor + Send>,
        scheduler: Arc<dyn TimerScheduler>,
    ) -> Self {
        Self {
            repo,
            supervisor: Arc::new(supervisor),
            scheduler,
            cached_services: Arc::new(RwLock::new(BTreeMap::new())),
            active_timers: Mutex::new(BTreeMap::new()),
            cached_timers: RwLock::new(BTreeMap::new()),
        }
    }

    /// Create UnitManager with a pre-wrapped Arc supervisor.
    /// Used when the supervisor Arc needs to be shared with other components.
    pub fn new_with_arc(
        repo: Arc<dyn UnitRepository>,
        supervisor: Arc<Box<dyn Supervisor + Send>>,
        scheduler: Arc<dyn TimerScheduler>,
    ) -> Self {
        Self {
            repo,
            supervisor,
            scheduler,
            cached_services: Arc::new(RwLock::new(BTreeMap::new())),
            active_timers: Mutex::new(BTreeMap::new()),
            cached_timers: RwLock::new(BTreeMap::new()),
        }
    }

    /// Full bootstrap: creates `SimpleSupervisor`, registers actors,
    /// starts autostarted services, and activates timers.
    pub async fn bootstrap(
        repo: Arc<dyn UnitRepository>,
        scheduler: Arc<dyn TimerScheduler>,
    ) -> Result<Self> {
        // Global cgroups before start
        let cgroups = repo.list_cgroups().await?;
        for (name, cfg) in cgroups {
            let fs = RealFsOps;
            apply_cgroup_v2_from_config(None, &cfg, &fs).with_context(|| {
                format!(
                    "failed to apply cgroup '{}': invalid config or environment",
                    name
                )
            })?;
        }

        let simple = SimpleSupervisor::new();

        let service_units = repo.list_services().await?;
        let mut autostart_names: Vec<String> = Vec::new();
        let mut services_map: BTreeMap<String, Service> = BTreeMap::new();
        let mut _skipped = 0usize;

        for name in service_units {
            if let Some(svc) = repo.get_service(&name).await? {
                let actor = create_service_actor(&name, &svc);
                simple.register_actor(actor)?;
                services_map.insert(name.clone(), svc.clone());

                if svc.service.autostart.unwrap_or(true) {
                    autostart_names.push(name);
                } else {
                    _skipped += 1;
                }
            }
        }

        info!(
            selected = autostart_names.len(),
            "bootstrap services selection"
        );

        // Wrap supervisor in Arc for sharing between manager and scheduler
        // NOTE: We need to wrap before starting services so that spawn_service_inactive_monitor
        // can subscribe to events before any service exits
        let supervisor_arc: Arc<Box<dyn Supervisor + Send>> = Arc::new(Box::new(simple));

        // Activate timers via scheduler
        // Use DynamicSupervisorStarter to support services added after bootstrap
        let starter: Arc<dyn ServiceStarter> =
            Arc::new(DynamicSupervisorStarter::new(supervisor_arc.clone()));
        let tasks = scheduler.activate_and_spawn(repo.clone(), starter).await?;

        // Build initial timer cache
        let mut timers_map: BTreeMap<String, Timer> = BTreeMap::new();
        for tname in repo.list_timers().await? {
            if let Some(t) = repo.get_timer(&tname).await? {
                timers_map.insert(tname, t);
            }
        }

        let mgr = Self::new_with_arc(repo, supervisor_arc, scheduler);
        {
            let mut at = mgr.active_timers.lock().await;
            *at = tasks;
        }
        {
            let mut cs = mgr.cached_services.write().await;
            *cs = services_map;
        }
        {
            let mut ct = mgr.cached_timers.write().await;
            *ct = timers_map;
        }

        // Spawn background task to monitor for HaltRequested events
        mgr.spawn_halt_monitor();

        // Spawn background task for RSS monitoring
        mgr.spawn_rss_monitor();

        // Spawn background task to retry Failed services periodically
        mgr.spawn_failed_retry_monitor();

        // Spawn background task to reap zombie processes periodically
        mgr.spawn_zombie_reaper();

        // Spawn background task to track service inactive state for OnUnitInactiveSec
        // NOTE: Must be spawned BEFORE starting services so it can capture Exited events
        mgr.spawn_service_inactive_monitor();

        // Now start autostart services - after all monitors are subscribed to events
        mgr.supervisor.start_selected(&autostart_names).await?;

        Ok(mgr)
    }

    /// High-level sync: refresh repository, compute diff, and apply changes.
    pub async fn sync(&self) -> Result<SyncSummary> {
        self.repo.refresh().await?;

        // Collect new state
        let mut new_state: BTreeMap<String, Service> = BTreeMap::new();
        for name in self.repo.list_services().await? {
            if let Some(cfg) = self.repo.get_service(&name).await? {
                new_state.insert(name, cfg);
            }
        }

        // Diff against cache (services)
        let old_cache = { self.cached_services.read().await.clone() };
        let diff = compute_diff(&old_cache, &new_state);

        // Apply changes to supervisor
        let mut added_n = 0usize;
        let mut removed_n = 0usize;
        let mut changed_n = 0usize;

        // Removals
        for name in &diff.removed {
            warn!(service=%name, "removing service");
            if let Err(e) = self.apply_service_removal(name).await {
                error!(service=%name, error=%e, "failed to remove service");
            } else {
                removed_n += 1;
            }
        }

        // Additions
        for name in &diff.added {
            warn!(service=%name, "adding new service");
            if let Some(cfg) = new_state.get(name) {
                if let Err(e) = self.apply_service_addition(name, cfg).await {
                    error!(service=%name, error=%e, "failed to add service");
                } else {
                    added_n += 1;
                    // Auto-start if requested
                    if cfg.service.autostart.unwrap_or(true) {
                        warn!(service=%name, "autostarting new service");
                        if let Err(e) = self.supervisor.start(name).await {
                            error!(service=%name, error=%e, "failed to autostart new service");
                        }
                    }
                }
            }
        }

        // Updates
        for name in &diff.changed {
            warn!(service=%name, "updating service configuration");
            if let Some(new_cfg) = new_state.get(name) {
                let old_cfg = old_cache.get(name);
                let type_changed = old_cfg
                    .map(|old| old.service.r#type != new_cfg.service.r#type)
                    .unwrap_or(false);

                if let Err(e) = self
                    .apply_service_update(name, old_cfg.unwrap_or(new_cfg), new_cfg)
                    .await
                {
                    error!(service=%name, error=%e, "failed to update service");
                } else {
                    changed_n += 1;
                    // Only auto-start if Type changed (service was stopped + re-registered).
                    // Hot-reloaded services keep their current state.
                    if type_changed && new_cfg.service.autostart.unwrap_or(true) {
                        warn!(service=%name, "autostarting updated service (type changed)");
                        if let Err(e) = self.supervisor.start(name).await {
                            error!(service=%name, error=%e, "failed to autostart updated service");
                        }
                    }
                }
            }
        }

        // Update cache
        {
            let mut w = self.cached_services.write().await;
            for name in &diff.removed {
                w.remove(name);
            }
            for name in diff.added.iter().chain(diff.changed.iter()) {
                if let Some(cfg) = new_state.get(name) {
                    w.insert(name.clone(), cfg.clone());
                }
            }
        }

        warn!(
            added = added_n,
            removed = removed_n,
            changed = changed_n,
            "services sync completed"
        );

        // ===== Timers: diff calculation and application =====
        let mut timers_state: BTreeMap<String, Timer> = BTreeMap::new();
        for tname in self.repo.list_timers().await? {
            if let Some(t) = self.repo.get_timer(&tname).await? {
                timers_state.insert(tname, t);
            }
        }
        // Build timers diff
        let timers_old = { self.cached_timers.read().await.clone() };
        let mut timers_added = Vec::new();
        let mut timers_removed = Vec::new();
        let mut timers_changed = Vec::new();
        for (name, old_t) in timers_old.iter() {
            match timers_state.get(name) {
                Some(new_t) => {
                    if new_t != old_t {
                        timers_changed.push(name.clone());
                    }
                }
                None => timers_removed.push(name.clone()),
            }
        }
        for (name, _) in timers_state.iter() {
            if !timers_old.contains_key(name) {
                timers_added.push(name.clone());
            }
        }

        let mut timers_added_n = 0usize;
        let mut timers_removed_n = 0usize;
        let mut timers_changed_n = 0usize;

        // Common dependencies for starting
        // Use DynamicSupervisorStarter to support services added during sync
        let starter: Arc<dyn ServiceStarter> =
            Arc::new(DynamicSupervisorStarter::new(self.supervisor.clone()));

        // removed: abort and remove (+ best-effort state stop in repo)
        {
            let mut active = self.active_timers.lock().await;
            for name in &timers_removed {
                warn!(timer=%name, "removing timer");
                if let Some(h) = active.remove(name) {
                    h.abort();
                    timers_removed_n += 1;
                }
                let _ = self.repo.stop_timer(name).await; // ignore errors on reload
            }
        }
        // changed: abort old and spawn new (only if autostart is enabled)
        for name in &timers_changed {
            warn!(timer=%name, "updating timer configuration");
            if let Some(cfg) = timers_state.get(name) {
                // stop old
                if let Some(old) = { self.active_timers.lock().await.remove(name) } {
                    old.abort();
                }
                // Check if timer has autostart enabled (same logic as for added timers)
                let should_autostart = cfg.timer.autostart.unwrap_or(true);
                if !should_autostart {
                    warn!(timer=%name, "updating timer (autostart=off, not starting)");
                    let _ = self.repo.stop_timer(name).await;
                    timers_changed_n += 1;
                    continue;
                }
                // Reset timer_startup_fired so OnStartupSec can fire again for updated timer
                let _ = self.repo.set_timer_startup_fired(name, false).await;
                // start new
                let _ = self.repo.start_timer(name).await; // ensure it is in Started state
                let handle = self
                    .scheduler
                    .spawn_timer(name, self.repo.clone(), starter.clone())
                    .await?;
                self.active_timers.lock().await.insert(name.clone(), handle);
                timers_changed_n += 1;
            }
        }
        // added: spawn (only if autostart is enabled, defaults to true)
        for name in &timers_added {
            // Check if timer has autostart enabled (defaults to true if not specified)
            let should_autostart = match timers_state.get(name) {
                Some(t) => t.timer.autostart.unwrap_or(true),
                None => continue,
            };
            if !should_autostart {
                warn!(timer=%name, "adding new timer (autostart=off, not starting)");
                timers_added_n += 1;
                continue;
            }
            warn!(timer=%name, "adding new timer");
            let _ = self.repo.start_timer(name).await; // ensure it is in Started state
            let handle = self
                .scheduler
                .spawn_timer(name, self.repo.clone(), starter.clone())
                .await?;
            self.active_timers.lock().await.insert(name.clone(), handle);
            timers_added_n += 1;
        }

        // Update timers cache
        {
            let mut w = self.cached_timers.write().await;
            for name in &timers_removed {
                w.remove(name);
            }
            for name in timers_added.iter().chain(timers_changed.iter()) {
                if let Some(cfg) = timers_state.get(name) {
                    w.insert(name.clone(), cfg.clone());
                }
            }
        }

        // Apply cgroups best-effort
        let (applied, failed) = self.apply_cgroups().await?;

        Ok(SyncSummary {
            added: added_n,
            removed: removed_n,
            changed: changed_n,
            timers_added: timers_added_n,
            timers_removed: timers_removed_n,
            timers_changed: timers_changed_n,
            cgroups_applied: applied,
            cgroups_failed: failed,
        })
    }

    async fn apply_cgroups(&self) -> Result<(usize, usize)> {
        let mut applied = 0usize;
        let mut failed = 0usize;
        let now = Utc::now();
        for (name, cfg) in self.repo.list_cgroups().await? {
            warn!(name=%name, "applying cgroup unit");
            let fs = RealFsOps;
            match apply_cgroup_v2_from_config(None, &cfg, &fs) {
                Ok(_p) => {
                    applied += 1;
                    if let Err(e) = self.repo.set_cgroup_applied_at(&name, now).await {
                        error!(name=%name, error=%e, "failed to update cgroup applied_at timestamp");
                    }
                }
                Err(e) => {
                    failed += 1;
                    error!(name=%name, error=%e, "failed to apply cgroup on reload");
                }
            }
        }
        Ok((applied, failed))
    }

    async fn apply_service_addition(&self, name: &str, cfg: &Service) -> Result<()> {
        // create new actor and register it in supervisor via abstraction
        let actor = create_service_actor(name, cfg);
        self.supervisor.register_actor(actor)?;
        Ok(())
    }

    async fn apply_service_removal(&self, name: &str) -> Result<()> {
        // 1. Send shutdown command to the actor
        let _ = self.supervisor.stop(name).await;
        // 2. Immediately unregister from supervisor to avoid further status polls
        self.supervisor.unregister_actor(name)?;
        Ok(())
    }

    async fn apply_service_update(
        &self,
        name: &str,
        old: &Service,
        new_cfg: &Service,
    ) -> Result<()> {
        if old.service.r#type != new_cfg.service.r#type {
            // Type changed (Simple ↔ Forking) — need different actor struct
            let _ = self.apply_service_removal(name).await;
            self.apply_service_addition(name, new_cfg).await
        } else {
            // Hot-reload: update config on running actor without restart
            self.supervisor
                .update_config(name, new_cfg.service.clone())
                .await
        }
    }

    /// Periodic RSS memory monitoring
    fn spawn_rss_monitor(&self) {
        let supervisor = self.supervisor.clone();
        let cached_services = self.cached_services.clone();
        let proc_root = get_proc_root();

        tokio::spawn(async move {
            let mut interval = interval(Duration::from_secs(1));
            loop {
                interval.tick().await;

                let res = supervisor.list_statuses();

                let statuses = match res {
                    Ok(s) => s,
                    Err(e) => {
                        error!(error=%e, "RSS monitor failed to list statuses");
                        continue;
                    }
                };

                for status in statuses {
                    if status.state != ServiceState::Running {
                        continue;
                    }
                    let pid = match status.pid {
                        Some(p) => p,
                        None => continue,
                    };

                    let limit = {
                        let cache = cached_services.read().await;
                        cache
                            .get(&status.name)
                            .and_then(|s| s.service.max_memory_rss)
                    };

                    if let Some(max_rss) = limit {
                        match proc_status_mem(pid, &proc_root) {
                            Ok(mem) => {
                                let hwm = mem.vm_hwm_bytes;
                                if hwm > max_rss {
                                    warn!(
                                        service = %status.name,
                                        pid = pid,
                                        hwm = hwm,
                                        limit = max_rss,
                                        "Service exceeds MaxMemoryRSS (VmHWM) - killing"
                                    );

                                    if let Err(e) = nix::sys::signal::kill(
                                        nix::unistd::Pid::from_raw(pid),
                                        nix::sys::signal::Signal::SIGKILL,
                                    ) {
                                        error!(service=%status.name, pid=pid, error=%e, "Failed to send SIGKILL to service exceeding MaxMemoryRSS");
                                    }
                                }
                            }
                            Err(e) => {
                                error!(service=%status.name, pid=pid, error=%e, "Failed to read proc status for RSS monitor");
                            }
                        }
                    }
                }
            }
        });
    }

    /// Spawn a background task that monitors for HaltRequested events
    /// and triggers system shutdown when such an event is received
    fn spawn_halt_monitor(&self) {
        let supervisor = self.supervisor.clone();
        tokio::spawn(async move {
            // Subscribe to events
            let mut events_rx = match supervisor.subscribe_events() {
                Ok(rx) => rx,
                Err(e) => {
                    error!(error=%e, "failed to subscribe to events for halt monitor");
                    return;
                }
            };

            // Listen for HaltRequested events
            loop {
                match events_rx.recv().await {
                    Ok(ServiceEvent::HaltRequested { name, status }) => {
                        error!(
                            service=%name,
                            exit_code=?status.code,
                            signal=?status.signal,
                            "Service with Restart=halt crashed - initiating emergency shutdown"
                        );

                        // Get all service handles and send SIGKILL to them
                        let handles = supervisor.services();

                        warn!(count=%handles.len(), "Sending SIGKILL to all running services");

                        // Try to kill all services (best effort)
                        for handle in handles {
                            // We can't directly access PIDs here, but stop will send signals
                            let _ = handle.send(ServiceCommand::Stop).await;
                        }

                        // Give services a brief moment to die
                        tokio::time::sleep(Duration::from_millis(100)).await;

                        // Exit with code 9
                        warn!("Exiting runr with code 9 due to halt policy");
                        std::process::exit(9);
                    }
                    Ok(_) => {
                        // Ignore other events
                    }
                    Err(e) => {
                        // Channel error (lagged or closed)
                        warn!(error=?e, "Event channel error in halt monitor");
                        // On Lagged, continue; on closed, exit loop
                        if matches!(e, tokio::sync::broadcast::error::RecvError::Closed) {
                            break;
                        }
                    }
                }
            }
        });
    }

    /// Periodic retry monitor for Failed services.
    /// Attempts to restart services in Failed state every 2 seconds.
    fn spawn_failed_retry_monitor(&self) {
        let supervisor = self.supervisor.clone();

        tokio::spawn(async move {
            let mut interval = interval(Duration::from_secs(2));
            loop {
                interval.tick().await;

                let statuses = match supervisor.list_statuses() {
                    Ok(s) => s,
                    Err(e) => {
                        error!(error=%e, "Failed retry monitor failed to list statuses");
                        continue;
                    }
                };

                for status in statuses {
                    if status.state != ServiceState::Failed {
                        continue;
                    }

                    if status.restart_policy == RestartPolicy::No {
                        continue;
                    }

                    info!(service=%status.name, "Attempting to restart Failed service");
                    if let Err(e) = supervisor.start(&status.name).await {
                        warn!(service=%status.name, error=%e, "Failed to restart service");
                    }
                }
            }
        });
    }

    // Public access for HTTP layer (for now):
    pub fn supervisor(&self) -> Arc<Box<dyn Supervisor + Send>> {
        self.supervisor.clone()
    }
    pub fn repo(&self) -> Arc<dyn UnitRepository> {
        self.repo.clone()
    }

    /// Spawn a background task to periodically reap zombie processes.
    /// This is important when runr is running as PID 1 to clean up orphans.
    fn spawn_zombie_reaper(&self) {
        tokio::spawn(async move {
            let mut interval = interval(Duration::from_millis(200));
            let runner = RealProcessRunner::new();
            loop {
                interval.tick().await;
                if let Err(e) = runner.reap_zombies() {
                    error!(error=%e, "zombie reaper failed");
                }
            }
        });
    }

    /// Spawn a background task that monitors for service Exited/StateChanged events
    /// and updates service_inactive_since timestamp for OnUnitInactiveSec timer support.
    fn spawn_service_inactive_monitor(&self) {
        let supervisor = self.supervisor.clone();
        let repo = self.repo.clone();

        tokio::spawn(async move {
            // Subscribe to events
            let mut events_rx = match supervisor.subscribe_events() {
                Ok(rx) => rx,
                Err(e) => {
                    error!(error=%e, "failed to subscribe to events for service inactive monitor");
                    return;
                }
            };

            // Listen for Exited and StateChanged events
            loop {
                match events_rx.recv().await {
                    Ok(ServiceEvent::Exited { name, .. }) => {
                        // Service exited - update inactive_since timestamp
                        let now = Utc::now();
                        if let Err(e) = repo.set_service_inactive_since(&name, now).await {
                            warn!(service=%name, error=%e, "failed to set service_inactive_since");
                        } else {
                            info!(service=%name, "service became inactive (Exited)");
                        }
                    }
                    Ok(ServiceEvent::StateChanged { name, state }) => {
                        // Service state changed to Stopped - update inactive_since timestamp
                        if state == ServiceState::Stopped {
                            let now = Utc::now();
                            if let Err(e) = repo.set_service_inactive_since(&name, now).await {
                                warn!(service=%name, error=%e, "failed to set service_inactive_since");
                            } else {
                                info!(service=%name, "service became inactive (Stopped)");
                            }
                        }
                    }
                    Ok(_) => {
                        // Ignore other events
                    }
                    Err(e) => {
                        // Channel error (lagged or closed)
                        if matches!(e, tokio::sync::broadcast::error::RecvError::Closed) {
                            break;
                        }
                        // On Lagged, continue
                    }
                }
            }
        });
    }
}
