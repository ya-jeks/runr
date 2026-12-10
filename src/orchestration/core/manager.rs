use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use chrono::Utc;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinHandle;
use tokio::time::{Duration, interval};
use tracing::{debug, error, info, warn};

use crate::cgroup::apply::{RealFsOps, apply_cgroup_v2_from_config};
use crate::common::env::get_proc_root;
use crate::common::proc::proc_tree_rss;
use crate::config::service::{RestartPolicy, Service, ServiceType};
use crate::config::timer::Timer;
use crate::orchestration::actors::create_service_actor;
use crate::orchestration::core::TimerScheduler;
use crate::orchestration::core::service_starter::{DynamicSupervisorStarter, ServiceStarter};
use crate::orchestration::core::supervisor::{SimpleSupervisor, Supervisor};
use crate::orchestration::domain::{HALT_EXIT_CODE, ServiceEvent, ServiceState, ShutdownSignal};
use crate::orchestration::process::runner::ProcessRunner;
use crate::orchestration::process::runner_unix::RealProcessRunner;
use crate::repository::{UnitLoadError, UnitRepository};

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
    /// Unit files that could not be loaded. A unit that was loaded before keeps
    /// its last valid configuration.
    pub load_errors: Vec<UnitLoadError>,
    /// Changes that could not be applied to running services. They are retried
    /// on the next reload.
    pub apply_errors: Vec<String>,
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
    for name in new_repo_state.keys() {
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
    /// Serializes `sync()`: two concurrent reloads would otherwise compute their
    /// diffs against the same cache and both apply the same changes.
    sync_lock: Mutex<()>,
    /// Raised by `Restart=halt`. The manager never exits the process itself:
    /// `main` performs the regular graceful shutdown and then exits with `HALT_EXIT_CODE`.
    shutdown: ShutdownSignal,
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
            sync_lock: Mutex::new(()),
            shutdown: ShutdownSignal::default(),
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
            sync_lock: Mutex::new(()),
            shutdown: ShutdownSignal::default(),
        }
    }

    /// Full bootstrap: creates `SimpleSupervisor`, registers actors,
    /// starts autostarted services, and activates timers.
    pub async fn bootstrap(
        repo: Arc<dyn UnitRepository>,
        scheduler: Arc<dyn TimerScheduler>,
    ) -> Result<Self> {
        // Global cgroups before start. A cgroup that cannot be applied (missing
        // controller, read-only cgroupfs, ...) must not keep the supervisor from
        // starting the services: run without the limit and report it loudly.
        let cgroups = repo.list_cgroups().await?;
        for (name, cfg) in cgroups {
            if let Err(e) = apply_cgroup_v2_from_config(None, &cfg, &RealFsOps) {
                error!(
                    cgroup = %name,
                    error = %format!("{e:#}"),
                    "failed to apply cgroup at startup; continuing without it"
                );
            }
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

        // Spawn background task to reap zombie processes periodically
        mgr.spawn_zombie_reaper();

        // Spawn background task to track service inactive state for OnUnitInactiveSec
        // NOTE: Must be spawned BEFORE starting services so it can capture Exited events
        mgr.spawn_service_inactive_monitor();

        // Now start autostart services - after all monitors are subscribed to events
        mgr.supervisor.start_selected(&autostart_names).await?;

        Ok(mgr)
    }

    /// Starts the timer now, whether it is scheduled at the moment or not.
    ///
    /// A timer with `Autostart=no` has no task until it is started: setting its
    /// state to `Started` alone, which is all `runr start` used to do, did not
    /// make it fire.
    pub async fn start_timer(&self, name: &str) -> Result<()> {
        if self.repo.get_timer(name).await?.is_none() {
            return Err(anyhow::anyhow!("timer not found: {name}"));
        }
        self.repo.start_timer(name).await?;
        // The lock is held from the check to the insert: a reload that replaces
        // the task at the same time waits for it, so a timer never has two tasks.
        let mut active = self.active_timers.lock().await;
        if !active.contains_key(name) {
            let starter: Arc<dyn ServiceStarter> =
                Arc::new(DynamicSupervisorStarter::new(self.supervisor.clone()));
            let handle = self
                .scheduler
                .spawn_timer(name, self.repo.clone(), starter)
                .await?;
            active.insert(name.to_string(), handle);
        }
        Ok(())
    }

    /// Stops the task of the timer, if it has one.
    async fn abort_timer_task(&self, name: &str) {
        if let Some(old) = self.active_timers.lock().await.remove(name) {
            old.abort();
        }
    }

    /// Gives the timer a new task in place of its old one. The lock is held from
    /// removing the old task to inserting the new one, so that a concurrent
    /// `start_timer` cannot add a second task for the same timer.
    async fn respawn_timer_task(
        &self,
        name: &str,
        starter: &Arc<dyn ServiceStarter>,
    ) -> Result<()> {
        let mut active = self.active_timers.lock().await;
        if let Some(old) = active.remove(name) {
            old.abort();
        }
        let handle = self
            .scheduler
            .spawn_timer(name, self.repo.clone(), starter.clone())
            .await?;
        active.insert(name.to_string(), handle);
        Ok(())
    }

    /// High-level sync: refresh repository, compute diff, and apply changes.
    pub async fn sync(&self) -> Result<SyncSummary> {
        let _sync = self.sync_lock.lock().await;

        self.repo.refresh().await?;
        let load_errors = self.repo.load_errors().await?;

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
        let mut apply_errors: Vec<String> = Vec::new();
        // Only changes that were applied go into the cache: whatever failed stays
        // different from the cache and is retried by the next reload.
        let mut applied_removed: Vec<&String> = Vec::new();
        let mut applied_added: Vec<&String> = Vec::new();
        let mut applied_changed: Vec<&String> = Vec::new();

        // Removals
        for name in &diff.removed {
            info!(service=%name, "removing service");
            match self.apply_service_removal(name).await {
                Ok(()) => {
                    removed_n += 1;
                    applied_removed.push(name);
                }
                Err(e) => {
                    error!(service=%name, error=%e, "failed to remove service");
                    apply_errors.push(format!("remove {name}: {e:#}"));
                }
            }
        }

        // Additions
        for name in &diff.added {
            info!(service=%name, "adding new service");
            if let Some(cfg) = new_state.get(name) {
                if let Err(e) = self.apply_service_addition(name, cfg).await {
                    error!(service=%name, error=%e, "failed to add service");
                    apply_errors.push(format!("add {name}: {e:#}"));
                } else {
                    added_n += 1;
                    applied_added.push(name);
                    // Auto-start if requested
                    if cfg.service.autostart.unwrap_or(true) {
                        info!(service=%name, "autostarting new service");
                        if let Err(e) = self.supervisor.start(name).await {
                            error!(service=%name, error=%e, "failed to autostart new service");
                        }
                    }
                }
            }
        }

        // Updates
        for name in &diff.changed {
            info!(service=%name, "updating service configuration");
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
                    apply_errors.push(format!("update {name}: {e:#}"));
                } else {
                    changed_n += 1;
                    applied_changed.push(name);
                    // Only auto-start if Type changed (service was stopped + re-registered).
                    // Hot-reloaded services keep their current state.
                    if type_changed && new_cfg.service.autostart.unwrap_or(true) {
                        info!(service=%name, "autostarting updated service (type changed)");
                        if let Err(e) = self.supervisor.start(name).await {
                            error!(service=%name, error=%e, "failed to autostart updated service");
                        }
                    }
                }
            }
        }

        // Update cache with what was applied
        {
            let mut w = self.cached_services.write().await;
            for name in applied_removed {
                w.remove(name);
            }
            for name in applied_added
                .iter()
                .copied()
                .chain(applied_changed.iter().copied())
            {
                if let Some(cfg) = new_state.get(name) {
                    w.insert(name.clone(), cfg.clone());
                }
            }
        }

        // README: "Services in Failed state with Restart=always or on-failure get
        // restarted automatically on reload." Services whose unit changed are
        // handled by their actor (UpdateConfig); oneshots are never restarted
        // automatically.
        for status in self.supervisor.list_statuses()? {
            if status.state != ServiceState::Failed
                || diff.changed.iter().any(|n| n == &status.name)
                || diff.added.iter().any(|n| n == &status.name)
            {
                continue;
            }
            let is_oneshot = new_state
                .get(&status.name)
                .map(|svc| matches!(svc.service.r#type, ServiceType::Oneshot))
                .unwrap_or(false);
            if is_oneshot
                || !matches!(
                    status.restart_policy,
                    RestartPolicy::Always | RestartPolicy::OnFailure
                )
            {
                continue;
            }
            info!(service = %status.name, "restarting Failed service on reload");
            if let Err(e) = self.supervisor.start(&status.name).await {
                error!(service = %status.name, error = %e, "failed to restart Failed service on reload");
            }
        }

        info!(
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
        for name in timers_state.keys() {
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
                info!(timer=%name, "removing timer");
                if let Some(h) = active.remove(name) {
                    h.abort();
                    timers_removed_n += 1;
                }
                let _ = self.repo.stop_timer(name).await; // ignore errors on reload
            }
        }
        // changed: abort old and spawn new (only if autostart is enabled)
        for name in &timers_changed {
            info!(timer=%name, "updating timer configuration");
            if let Some(cfg) = timers_state.get(name) {
                // stop old
                self.abort_timer_task(name).await;
                // Check if timer has autostart enabled (same logic as for added timers)
                let should_autostart = cfg.timer.autostart.unwrap_or(true);
                if !should_autostart {
                    info!(timer=%name, "updating timer (autostart=off, not starting)");
                    let _ = self.repo.stop_timer(name).await;
                    timers_changed_n += 1;
                    continue;
                }
                // Reset timer_startup_fired so OnStartupSec can fire again for updated timer
                let _ = self.repo.set_timer_startup_fired(name, false).await;
                // start new
                let _ = self.repo.start_timer(name).await; // ensure it is in Started state
                self.respawn_timer_task(name, &starter).await?;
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
                info!(timer=%name, "adding new timer (autostart=off, not starting)");
                timers_added_n += 1;
                continue;
            }
            info!(timer=%name, "adding new timer");
            let _ = self.repo.start_timer(name).await; // ensure it is in Started state
            self.respawn_timer_task(name, &starter).await?;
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
            load_errors,
            apply_errors,
        })
    }

    async fn apply_cgroups(&self) -> Result<(usize, usize)> {
        let mut applied = 0usize;
        let mut failed = 0usize;
        let now = Utc::now();
        for (name, cfg) in self.repo.list_cgroups().await? {
            info!(name=%name, "applying cgroup unit");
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
        // How long the service may need to stop: ExecStop plus waiting for the
        // process, like the shutdown budget of the supervisor.
        let stop_timeout = self
            .cached_services
            .read()
            .await
            .get(name)
            .and_then(|svc| svc.service.timeout_stop)
            .unwrap_or(Duration::from_secs(90));
        let budget = stop_timeout
            .saturating_mul(2)
            .saturating_add(Duration::from_secs(15));

        // 1. Queue the regular stop (ExecStop, signals, timeouts)
        if let Err(e) = self.supervisor.stop(name).await {
            // The actor is already gone (for example after a panic): nothing to stop.
            debug!(service=%name, error=%e, "service could not be stopped before removal");
        }
        // 2. Take it out of the supervisor; the actor is asked to finish
        self.supervisor.unregister_actor(name)?;
        // 3. Wait for the actor: a unit that is added again must not meet the old
        //    process of the same service still shutting down.
        self.supervisor.wait_actor_finished(name, budget).await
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

    /// Once a second: `SIGKILL` to every running service whose resident memory
    /// is above its `MaxMemoryRSS` right now.
    ///
    /// The memory is the current one of the service and all its children, with
    /// shared memory counted once. It used to be the sum of the peak values
    /// (`VmHWM`): a service that had been over the limit once was killed on the
    /// next check whatever it used by then.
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
                        // Reading /proc is blocking file I/O: keep it off the
                        // threads of the runtime.
                        let root = proc_root.clone();
                        let used =
                            tokio::task::spawn_blocking(move || proc_tree_rss(pid, &root)).await;
                        let used = match used {
                            Ok(used) => used,
                            Err(e) => {
                                error!(service=%status.name, pid=pid, error=%e, "RSS monitor could not read the memory of the service");
                                continue;
                            }
                        };

                        if used > max_rss {
                            warn!(
                                service = %status.name,
                                pid = pid,
                                rss = used,
                                limit = max_rss,
                                "service exceeds MaxMemoryRSS, killing it (SIGKILL)"
                            );

                            if let Err(e) = nix::sys::signal::kill(
                                nix::unistd::Pid::from_raw(pid),
                                nix::sys::signal::Signal::SIGKILL,
                            ) {
                                error!(service=%status.name, pid=pid, error=%e, "Failed to send SIGKILL to service exceeding MaxMemoryRSS");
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
        let shutdown = self.shutdown.clone();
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

                        // Do not exit the process here. `main` owns the shutdown:
                        // it stops every other service with its own TimeoutStopSec
                        // (a database may need minutes to flush) and then exits
                        // with the halt code.
                        error!(
                            exit_code = HALT_EXIT_CODE,
                            "Restart=halt: requesting supervisor shutdown"
                        );
                        shutdown.request(HALT_EXIT_CODE);
                        return;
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

    /// Signal raised on `Restart=halt`; `main` subscribes to it to shut down.
    pub fn shutdown_signal(&self) -> &ShutdownSignal {
        &self.shutdown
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::timer::Timer;
    use crate::orchestration::core::scheduler::DefaultTimerScheduler;
    use crate::orchestration::time::SystemTimeProvider;
    use crate::repository::in_memory::InMemoryUnitRepository;
    use crate::repository::{TimerRuntimeState, UnitSnapshot};

    fn manager_with_timer(autostart: &str) -> (Arc<UnitManager>, Arc<InMemoryUnitRepository>) {
        let mut snapshot = UnitSnapshot::default();
        snapshot.timers.insert(
            "t".to_string(),
            Timer::parse_from_str(&format!(
                "[Timer]\nOnCalendar=daily\nAutostart={autostart}\n"
            ))
            .expect("a valid timer"),
        );
        snapshot
            .timer_target
            .insert("t".to_string(), "t.service".to_string());
        snapshot
            .timer_state
            .insert("t".to_string(), TimerRuntimeState::Stopped);
        let repo = Arc::new(InMemoryUnitRepository::new(snapshot));
        let scheduler = Arc::new(DefaultTimerScheduler::with_config(
            Arc::new(SystemTimeProvider::new()),
            Duration::from_millis(5),
            Duration::from_millis(5),
        ));
        (
            Arc::new(UnitManager::new(
                repo.clone(),
                Box::new(SimpleSupervisor::new()),
                scheduler,
            )),
            repo,
        )
    }

    #[tokio::test]
    async fn start_timer_should_give_a_timer_without_a_task_one() {
        let (manager, repo) = manager_with_timer("no");

        manager.start_timer("t").await.unwrap();

        let mut active = manager.active_timers.lock().await;
        assert_eq!(active.len(), 1, "the timer must be scheduled now");
        active.remove("t").expect("the task").abort();
        drop(active);
        assert_eq!(
            repo.timer_state("t").await.unwrap(),
            Some(TimerRuntimeState::Started)
        );
    }

    #[tokio::test]
    async fn start_timer_should_not_add_a_second_task() {
        let (manager, _) = manager_with_timer("yes");

        manager.start_timer("t").await.unwrap();
        manager.start_timer("t").await.unwrap();

        let mut active = manager.active_timers.lock().await;
        assert_eq!(active.len(), 1, "two tasks would fire the timer twice");
        active.remove("t").expect("the task").abort();
    }

    #[tokio::test]
    async fn start_timer_should_name_an_unknown_timer() {
        let (manager, _) = manager_with_timer("no");

        let err = manager.start_timer("no-such-timer").await.unwrap_err();

        assert!(err.to_string().contains("timer not found"), "{err}");
        assert!(manager.active_timers.lock().await.is_empty());
    }
}
