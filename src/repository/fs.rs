use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use tokio::sync::RwLock;
use tracing::{error, info, warn};

use crate::common::env::get_log_dir;
use crate::common::fs_utils::replace_file;
use crate::common::ini_utils::set_ini_field;
use crate::common::unit_name::{unit_file_stem, validate_unit_file_name};
use crate::config::cgroup::Cgroup;
use crate::config::service::Service;
use crate::config::timer::Timer;
use crate::orchestration::time::{SystemTimeProvider, TimeProvider};

use super::DefaultNextRunCalculator;
use super::common::{generate_promises, resolve_timer_target};
use super::{
    NextRunCalculator, RandomSource, RealRandomSource, ServiceStartPromise, TimerRunOutcome,
    TimerRunRecord, TimerRuntimeState, TimerStatus, UnitLoadError, UnitName, UnitRepository,
    UnitSnapshot, compute_next_run,
};

/// Reads one unit file and parses it. The error always names the reason.
async fn load_unit_file<T, E>(
    path: &Path,
    what: &'static str,
    parse: impl FnOnce(&str) -> Result<T, E>,
) -> Result<T, String>
where
    E: std::fmt::Display,
{
    let content = tokio::fs::read_to_string(path)
        .await
        .map_err(|e| format!("failed to read {what} file: {e}"))?;
    parse(&content).map_err(|e| format!("failed to parse {what}: {e}"))
}

/// Keeps the last valid configuration of a unit whose file is now broken and
/// reports the problem. Returns the kept configuration, if there is one.
fn keep_or_report<T: Clone>(
    previous: &BTreeMap<String, T>,
    name: &str,
    path: &Path,
    kind: &'static str,
    error: String,
    load_errors: &mut Vec<UnitLoadError>,
) -> Option<T> {
    let previous_cfg = previous.get(name).cloned();
    if previous_cfg.is_some() {
        warn!(
            unit = %name,
            path = %path.display(),
            error = %error,
            "unit file is invalid; keeping the last loaded configuration"
        );
    } else {
        error!(
            unit = %name,
            path = %path.display(),
            error = %error,
            "unit file is invalid and was not loaded"
        );
    }
    load_errors.push(UnitLoadError {
        name: name.to_string(),
        kind,
        path: path.to_path_buf(),
        error,
        previous_kept: previous_cfg.is_some(),
    });
    previous_cfg
}

/// Filesystem-backed `UnitRepository` (MVP):
/// - `root` directory contains `.service` and `.timer` files (no subdirectories)
/// - `refresh()` rescans the filesystem and rebuilds an in-memory snapshot
/// - Other methods delegate to the current `UnitSnapshot`
pub struct FsUnitRepository {
    root: PathBuf,
    history_root: PathBuf,
    inner: Arc<RwLock<UnitSnapshot>>, // current snapshot
    /// Unit files that could not be loaded by the last refresh.
    load_errors: Arc<RwLock<Vec<UnitLoadError>>>,
    /// Serializes the read-modify-write of unit files (`enable`/`disable`).
    unit_write_lock: Arc<tokio::sync::Mutex<()>>,
    calc: Arc<dyn NextRunCalculator>,
    rng: Arc<dyn RandomSource>,
    time: Arc<dyn TimeProvider>,
}

impl FsUnitRepository {
    /// Create repository; initial snapshot remains empty until `refresh()`.
    pub async fn try_new(root: impl AsRef<Path>) -> Result<Self> {
        let history_root = get_log_dir();
        let this = Self {
            root: root.as_ref().to_path_buf(),
            history_root,
            inner: Arc::new(RwLock::new(UnitSnapshot::default())),
            load_errors: Arc::new(RwLock::new(Vec::new())),
            unit_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            calc: Arc::new(DefaultNextRunCalculator),
            rng: Arc::new(RealRandomSource),
            time: Arc::new(SystemTimeProvider::new()),
        };
        // Leave snapshot empty; it will be populated via `refresh()`
        Ok(this)
    }

    /// Constructor with explicit history root.
    pub async fn try_new_with_history(
        root: impl AsRef<Path>,
        history_root: impl AsRef<Path>,
    ) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let history_root = history_root.as_ref().to_path_buf();
        let this = Self {
            root,
            history_root,
            inner: Arc::new(RwLock::new(UnitSnapshot::default())),
            load_errors: Arc::new(RwLock::new(Vec::new())),
            unit_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            calc: Arc::new(DefaultNextRunCalculator),
            rng: Arc::new(RealRandomSource),
            time: Arc::new(SystemTimeProvider::new()),
        };
        Ok(this)
    }

    /// Constructor with injected time provider.
    pub async fn try_new_with_time(
        root: impl AsRef<Path>,
        time: Arc<dyn TimeProvider>,
    ) -> Result<Self> {
        let history_root = get_log_dir();
        let this = Self {
            root: root.as_ref().to_path_buf(),
            history_root,
            inner: Arc::new(RwLock::new(UnitSnapshot::default())),
            load_errors: Arc::new(RwLock::new(Vec::new())),
            unit_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            calc: Arc::new(DefaultNextRunCalculator),
            rng: Arc::new(RealRandomSource),
            time,
        };
        Ok(this)
    }

    /// Constructor with injected randomness source (for tests).
    pub fn with_rng(root: impl AsRef<Path>, rng: Arc<dyn RandomSource>) -> Self {
        let history_root = get_log_dir();
        Self {
            root: root.as_ref().to_path_buf(),
            history_root,
            inner: Arc::new(RwLock::new(UnitSnapshot::default())),
            load_errors: Arc::new(RwLock::new(Vec::new())),
            unit_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            calc: Arc::new(DefaultNextRunCalculator),
            rng,
            time: Arc::new(SystemTimeProvider::new()),
        }
    }

    /// Full rescan of `root` and atomic snapshot update.
    ///
    /// A unit file that cannot be read or parsed does not make its unit
    /// disappear: the last successfully loaded configuration stays in effect and
    /// the problem is reported through [`UnitRepository::load_errors`]. A typo in
    /// the file of a running service must not stop it on the next reload.
    pub async fn refresh(&self) -> Result<()> {
        let mut snapshot = UnitSnapshot::default();
        let mut load_errors: Vec<UnitLoadError> = Vec::new();
        // One consistent copy of the previous state (configurations and runtime flags).
        let previous = self.inner.read().await.clone();

        let mut rd = tokio::fs::read_dir(&self.root)
            .await
            .with_context(|| format!("read_dir failed: {}", self.root.display()))?;

        let mut svc_cnt = 0usize;
        let mut tmr_cnt = 0usize;
        let mut skipped = 0usize;
        let mut cgrp_cnt = 0usize;

        while let Some(entry) = rd
            .next_entry()
            .await
            .with_context(|| "read_dir.next_entry failed")?
        {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string);
            match ext {
                "service" => {
                    let Some(name) = name else {
                        skipped += 1;
                        warn!(path=%path.display().to_string(), "skip service: bad filename");
                        continue;
                    };
                    match load_unit_file(&path, "service", Service::parse_from_str).await {
                        Ok(svc) => {
                            info!(name=%name, path=%path.display().to_string(), "loaded service");
                            snapshot.services.insert(name, svc);
                            svc_cnt += 1;
                        }
                        Err(error) => {
                            skipped += 1;
                            if let Some(previous_cfg) = keep_or_report(
                                &previous.services,
                                &name,
                                &path,
                                "service",
                                error,
                                &mut load_errors,
                            ) {
                                snapshot.services.insert(name, previous_cfg);
                            }
                        }
                    }
                }
                "timer" => {
                    let Some(name) = name else {
                        skipped += 1;
                        warn!(path=%path.display().to_string(), "skip timer: bad filename");
                        continue;
                    };
                    match load_unit_file(&path, "timer", Timer::parse_from_str).await {
                        Ok(tmr) => {
                            // Store timer temporarily for validation after all units are loaded
                            let target = tmr.timer.unit.clone().unwrap_or_else(|| name.clone());
                            snapshot.timers.insert(name.clone(), tmr.clone());
                            snapshot.timer_target.insert(name.clone(), target);

                            // Preserve existing state if present, otherwise default to Stopped
                            let existing_state = previous.timer_state.get(&name).cloned();
                            snapshot.timer_state.insert(
                                name.clone(),
                                existing_state.unwrap_or(TimerRuntimeState::Stopped),
                            );

                            info!(name=%name, path=%path.display().to_string(), "loaded timer");
                            tmr_cnt += 1;
                        }
                        Err(error) => {
                            skipped += 1;
                            // The last valid timer keeps its target and runtime state as well.
                            if let Some(old) = keep_or_report(
                                &previous.timers,
                                &name,
                                &path,
                                "timer",
                                error,
                                &mut load_errors,
                            ) {
                                snapshot.timers.insert(name.clone(), old);
                                if let Some(target) = previous.timer_target.get(&name) {
                                    snapshot.timer_target.insert(name.clone(), target.clone());
                                }
                                if let Some(state) = previous.timer_state.get(&name) {
                                    snapshot.timer_state.insert(name.clone(), *state);
                                }
                            }
                        }
                    }
                }
                "cgroup" => {
                    let Some(name) = name else {
                        skipped += 1;
                        warn!(path=%path.display().to_string(), "skip cgroup: bad filename");
                        continue;
                    };
                    match load_unit_file(&path, "cgroup", Cgroup::parse_from_str).await {
                        Ok(cfg) => {
                            info!(name=%name, path=%path.display().to_string(), "loaded cgroup");
                            snapshot.cgroups.insert(name.clone(), cfg);

                            // Preserve existing applied_at if present, otherwise set to now (loaded time)
                            let applied_at = previous
                                .cgroups_applied_at
                                .get(&name)
                                .cloned()
                                .unwrap_or_else(Utc::now);
                            snapshot.cgroups_applied_at.insert(name.clone(), applied_at);

                            cgrp_cnt += 1;
                        }
                        Err(error) => {
                            skipped += 1;
                            if let Some(old) = keep_or_report(
                                &previous.cgroups,
                                &name,
                                &path,
                                "cgroup",
                                error,
                                &mut load_errors,
                            ) {
                                snapshot.cgroups.insert(name.clone(), old);
                                if let Some(at) = previous.cgroups_applied_at.get(&name) {
                                    snapshot.cgroups_applied_at.insert(name.clone(), *at);
                                }
                            }
                        }
                    }
                }
                _ => { /* Ignore other file extensions */ }
            }
        }

        // Validate OnUnitInactiveSec timers: target service must have Type=oneshot.
        // The restart policy of the target is irrelevant: oneshots are never
        // restarted automatically.
        let timers_to_remove: Vec<(String, String)> = snapshot
            .timers
            .iter()
            .filter_map(|(timer_name, timer)| {
                timer.timer.on_unit_inactive_sec?;
                let target_service_name = snapshot
                    .timer_target
                    .get(timer_name)
                    .cloned()
                    .unwrap_or_else(|| timer_name.clone());

                match snapshot.services.get(&target_service_name) {
                    Some(service) => {
                        use crate::config::service::ServiceType;
                        if service.service.r#type != ServiceType::Oneshot {
                            return Some((
                                timer_name.clone(),
                                format!(
                                    "OnUnitInactiveSec requires the target service {target_service_name} to be Type=oneshot"
                                ),
                            ));
                        }
                        None
                    }
                    None => Some((
                        timer_name.clone(),
                        format!(
                            "OnUnitInactiveSec target service {target_service_name} not found"
                        ),
                    )),
                }
            })
            .collect();

        for (name, reason) in &timers_to_remove {
            warn!(timer=%name, error=%reason, "timer is not loaded");
            load_errors.push(UnitLoadError {
                name: name.clone(),
                kind: "timer",
                path: self.root.join(format!("{}.timer", name)),
                error: reason.clone(),
                previous_kept: false,
            });
            snapshot.timers.remove(name);
            snapshot.timer_state.remove(name);
            snapshot.timer_target.remove(name);
            skipped += 1;
            tmr_cnt = tmr_cnt.saturating_sub(1);
        }

        // Validate OnStartupSec timers: target service must NOT have Autostart=yes
        let timers_to_remove_startup: Vec<(String, String)> = snapshot
            .timers
            .iter()
            .filter_map(|(timer_name, timer)| {
                timer.timer.on_startup_sec?;
                let target_service_name = snapshot
                    .timer_target
                    .get(timer_name)
                    .cloned()
                    .unwrap_or_else(|| timer_name.clone());

                match snapshot.services.get(&target_service_name) {
                    Some(service) => {
                        if service.service.autostart.unwrap_or(true) {
                            return Some((
                                timer_name.clone(),
                                format!(
                                    "OnStartupSec cannot be combined with Autostart=yes of service {target_service_name}"
                                ),
                            ));
                        }
                        None
                    }
                    None => None, // Service not found is handled elsewhere
                }
            })
            .collect();

        for (name, reason) in &timers_to_remove_startup {
            warn!(timer=%name, error=%reason, "timer is not loaded");
            load_errors.push(UnitLoadError {
                name: name.clone(),
                kind: "timer",
                path: self.root.join(format!("{}.timer", name)),
                error: reason.clone(),
                previous_kept: false,
            });
            snapshot.timers.remove(name);
            snapshot.timer_state.remove(name);
            snapshot.timer_target.remove(name);
            skipped += 1;
            tmr_cnt = tmr_cnt.saturating_sub(1);
        }

        // Preserve runtime state from the old snapshot (timer_startup_fired, service_inactive_since)
        for (name, fired) in &previous.timer_startup_fired {
            if snapshot.timers.contains_key(name) {
                snapshot.timer_startup_fired.insert(name.clone(), *fired);
            }
        }
        for (name, since) in &previous.service_inactive_since {
            if snapshot.services.contains_key(name) {
                snapshot.service_inactive_since.insert(name.clone(), *since);
            }
        }

        {
            let mut guard = self.inner.write().await;
            *guard = snapshot;
        }
        *self.load_errors.write().await = load_errors;
        info!(services=svc_cnt, timers=tmr_cnt, cgroups=cgrp_cnt, skipped=skipped, root=%self.root.display(), "repository FS snapshot refreshed");
        Ok(())
    }
}

#[async_trait::async_trait]
impl UnitRepository for FsUnitRepository {
    async fn refresh(&self) -> Result<()> {
        FsUnitRepository::refresh(self).await
    }

    async fn list_services(&self) -> Result<Vec<UnitName>> {
        let g = self.inner.read().await;
        let mut v: Vec<_> = g.services.keys().cloned().collect();
        v.sort();
        Ok(v)
    }

    async fn get_service(&self, name: &str) -> Result<Option<Service>> {
        let g = self.inner.read().await;
        Ok(g.services.get(name).cloned())
    }

    async fn load_errors(&self) -> Result<Vec<UnitLoadError>> {
        Ok(self.load_errors.read().await.clone())
    }

    async fn list_timers(&self) -> Result<Vec<UnitName>> {
        let g = self.inner.read().await;
        let mut v: Vec<_> = g.timers.keys().cloned().collect();
        v.sort();
        Ok(v)
    }

    async fn get_timer(&self, name: &str) -> Result<Option<Timer>> {
        let g = self.inner.read().await;
        Ok(g.timers.get(name).cloned())
    }

    async fn get_unit_config(&self, name: &str) -> Result<Option<String>> {
        // The name comes from an API path. `../x` must not read outside the units
        // directory.
        unit_file_stem(name.trim()).map_err(|e| anyhow!("{e}"))?;
        let service_name = name.strip_suffix(".service").unwrap_or(name);
        let timer_name = name.strip_suffix(".timer").unwrap_or(name);

        let paths = vec![
            self.root.join(format!("{}.service", service_name)),
            self.root
                .join("services")
                .join(format!("{}.service", service_name)),
            self.root.join(format!("{}.timer", timer_name)),
            self.root
                .join("timers")
                .join(format!("{}.timer", timer_name)),
        ];

        for path in paths {
            if path.exists() {
                let content = tokio::fs::read_to_string(&path)
                    .await
                    .with_context(|| format!("failed to read unit file: {}", path.display()))?;
                return Ok(Some(content));
            }
        }
        Ok(None)
    }

    async fn timer_target_service(&self, timer_name: &str) -> Result<Option<UnitName>> {
        let g = self.inner.read().await;
        Ok(resolve_timer_target(&g, timer_name))
    }

    async fn timer_state(&self, timer_name: &str) -> Result<Option<TimerRuntimeState>> {
        let g = self.inner.read().await;
        Ok(g.timer_state.get(timer_name).cloned())
    }

    async fn start_timer(&self, timer_name: &str) -> Result<()> {
        let mut g = self.inner.write().await;
        if g.timers.contains_key(timer_name) {
            g.timer_state
                .insert(timer_name.to_string(), TimerRuntimeState::Started);
        }
        Ok(())
    }

    async fn stop_timer(&self, timer_name: &str) -> Result<()> {
        let mut g = self.inner.write().await;
        if g.timers.contains_key(timer_name) {
            g.timer_state
                .insert(timer_name.to_string(), TimerRuntimeState::Stopped);
        }
        Ok(())
    }

    async fn next_timer_run(
        &self,
        timer_name: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
        // Return base calendar time (without randomized delay)
        let g = self.inner.read().await;
        let st = matches!(
            g.timer_state.get(timer_name),
            Some(TimerRuntimeState::Started)
        );
        if !st {
            return Ok(None);
        }
        Ok(compute_next_run(
            match g.timers.get(timer_name) {
                Some(t) => t,
                None => return Ok(None),
            },
            now,
        ))
    }

    async fn promises(
        &self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<ServiceStartPromise>> {
        let g = self.inner.read().await;
        let process_started_at = self.time.started_at();
        generate_promises(&g, now, process_started_at, &*self.calc, &*self.rng).await
    }

    async fn list_timer_statuses(
        &self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<TimerStatus>> {
        let g = self.inner.read().await;
        let mut v = Vec::with_capacity(g.timers.len());

        let history_root = self.history_root.clone();

        for (name, timer) in g.timers.iter() {
            let state = g
                .timer_state
                .get(name)
                .cloned()
                .unwrap_or(TimerRuntimeState::Stopped);
            let target =
                resolve_timer_target(&g, name).unwrap_or_else(|| format!("{}.service", name));
            let next_run = match state {
                TimerRuntimeState::Started => compute_next_run(timer, now),
                TimerRuntimeState::Stopped => None,
            };

            // Optimization: avoid full history loading for list
            let last_run = {
                let file_path = history_root
                    .join("history")
                    .join("timers")
                    .join(format!("{}.jsonl", name));

                if file_path.exists() {
                    let content = tokio::fs::read_to_string(&file_path)
                        .await
                        .unwrap_or_default();
                    // The last run that was started: a skipped firing is not one.
                    content.lines().rev().find_map(|line| {
                        match serde_json::from_str::<TimerRunRecord>(line) {
                            Ok(record) if record.outcome() == TimerRunOutcome::Started => {
                                Some(record.fired_at)
                            }
                            _ => None,
                        }
                    })
                } else {
                    None
                }
            };

            v.push(TimerStatus {
                name: name.clone(),
                state,
                next_run,
                last_run,
                target_service: target,
            });
        }
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    async fn list_cgroups(&self) -> Result<Vec<(UnitName, Cgroup)>> {
        let g = self.inner.read().await;
        let mut v: Vec<(UnitName, Cgroup)> = g
            .cgroups
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(v)
    }

    async fn set_cgroup_applied_at(&self, name: &str, at: DateTime<Utc>) -> Result<()> {
        let mut guard = self.inner.write().await;
        guard.cgroups_applied_at.insert(name.to_string(), at);
        Ok(())
    }

    async fn get_cgroup_applied_at(&self, name: &str) -> Result<Option<DateTime<Utc>>> {
        let guard = self.inner.read().await;
        Ok(guard.cgroups_applied_at.get(name).cloned())
    }

    async fn get_service_inactive_since(
        &self,
        service_name: &str,
    ) -> Result<Option<DateTime<Utc>>> {
        let guard = self.inner.read().await;
        Ok(guard.service_inactive_since.get(service_name).cloned())
    }

    async fn set_service_inactive_since(
        &self,
        service_name: &str,
        at: DateTime<Utc>,
    ) -> Result<()> {
        let mut guard = self.inner.write().await;
        guard
            .service_inactive_since
            .insert(service_name.to_string(), at);
        Ok(())
    }

    async fn clear_service_inactive_since(&self, service_name: &str) -> Result<()> {
        let mut guard = self.inner.write().await;
        guard.service_inactive_since.remove(service_name);
        Ok(())
    }

    async fn get_timer_startup_fired(&self, timer_name: &str) -> Result<bool> {
        let guard = self.inner.read().await;
        Ok(guard
            .timer_startup_fired
            .get(timer_name)
            .copied()
            .unwrap_or(false))
    }

    async fn set_timer_startup_fired(&self, timer_name: &str, fired: bool) -> Result<()> {
        let mut guard = self.inner.write().await;
        guard
            .timer_startup_fired
            .insert(timer_name.to_string(), fired);
        Ok(())
    }

    async fn record_timer_run(&self, record: TimerRunRecord) -> Result<()> {
        const MAX_HISTORY_ENTRIES: usize = 25;

        let history_dir = self.history_root.join("history").join("timers");
        tracing::debug!(history_dir=%history_dir.display(), timer=%record.timer_name, "recording timer run");
        tokio::fs::create_dir_all(&history_dir).await?;

        let file_path = history_dir.join(format!("{}.jsonl", record.timer_name));

        // Читаем существующую историю
        let mut history = if file_path.exists() {
            let content = tokio::fs::read_to_string(&file_path).await?;
            content
                .lines()
                .filter(|line| !line.trim().is_empty())
                .filter_map(|line| serde_json::from_str::<TimerRunRecord>(line).ok())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        // Добавляем новую запись
        history.push(record.clone());

        // Оставляем только последние MAX_HISTORY_ENTRIES записей
        if history.len() > MAX_HISTORY_ENTRIES {
            history = history.split_off(history.len() - MAX_HISTORY_ENTRIES);
        }

        // Перезаписываем файл
        let mut content = String::new();
        for rec in &history {
            content.push_str(&serde_json::to_string(rec)?);
            content.push('\n');
        }

        // All records at once, or none: writing in place truncated the history
        // first, and what was interrupted that way was lost.
        replace_file(&file_path, content.as_bytes())?;
        tracing::info!(file=%file_path.display(), timer=%record.timer_name, success=%record.success, history_size=%history.len(), "timer run recorded");
        Ok(())
    }

    async fn set_unit_autostart(&self, unit_name: &str, enabled: bool) -> Result<()> {
        // `unit_name` is joined onto the units directory: only a plain unit file
        // name may get there.
        validate_unit_file_name(unit_name).map_err(|e| anyhow!("{e}"))?;

        // Read, modify and write as one step: two concurrent changes to the same
        // unit file must not overwrite each other.
        let _write = self.unit_write_lock.lock().await;

        let path = self.root.join(unit_name);
        let content = tokio::fs::read_to_string(&path)
            .await
            .with_context(|| format!("failed to read unit file: {}", path.display()))?;

        // Determine section name from extension
        let is_timer = unit_name.ends_with(".timer");
        let section = if is_timer { "Timer" } else { "Service" };

        let value = if enabled { "yes" } else { "no" };
        // `StartOnBoot=` is another name for `Autostart=` of a service. A line
        // that still says `yes` would win over the new value.
        let aliases: &[&str] = if is_timer { &[] } else { &["StartOnBoot"] };
        let updated = set_ini_field(&content, section, "Autostart", aliases, value);

        // A failed write (full disk, read-only file system) leaves the unit file
        // as it was. Writing in place truncated it first and lost the unit.
        replace_file(&path, updated.as_bytes())?;

        Ok(())
    }

    async fn get_timer_history(&self, timer_name: &str) -> Result<Vec<TimerRunRecord>> {
        let file_path = self
            .history_root
            .join("history")
            .join("timers")
            .join(format!("{}.jsonl", timer_name));

        tracing::debug!(file=%file_path.display(), timer=%timer_name, history_root=%self.history_root.display(), "getting timer history");

        if !file_path.exists() {
            tracing::debug!(file=%file_path.display(), "timer history file does not exist");
            return Ok(vec![]);
        }

        let content = tokio::fs::read_to_string(&file_path).await?;
        let mut history: Vec<TimerRunRecord> = Vec::new();
        for (number, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            // One unreadable line (the last one, when runr was killed while
            // writing it) must not hide the whole history.
            match serde_json::from_str::<TimerRunRecord>(line) {
                Ok(record) => history.push(record),
                Err(e) => {
                    warn!(file=%file_path.display(), line=number + 1, error=%e, "skipping an unreadable line of the timer history")
                }
            }
        }
        tracing::debug!(file=%file_path.display(), timer=%timer_name, count=%history.len(), "timer history loaded");
        Ok(history)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    async fn write_file(p: &Path, content: &str) {
        if let Some(parent) = p.parent() {
            tokio::fs::create_dir_all(parent).await.unwrap();
        }
        tokio::fs::write(p, content).await.unwrap();
    }

    fn service_contents() -> String {
        // Minimally valid service according to parser
        "[Service]\nExecStart=/bin/true\nRestart=always\n".to_string()
    }

    fn timer_contents() -> String {
        // Daily at 10:00, no randomization
        "[Timer]\nOnCalendar=Mon..Sun 10:00:00\nRandomizedDelaySec=0s\n".to_string()
    }

    #[tokio::test]
    async fn should_load_services_and_timers_from_fs_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let svc_path = root.join("alpha.service");
        let tmr_path = root.join("alpha.timer");
        write_file(&svc_path, &service_contents()).await;
        write_file(&tmr_path, &timer_contents()).await;

        let repo = FsUnitRepository::try_new(root).await.unwrap();
        repo.refresh().await.unwrap();

        let svcs = repo.list_services().await.unwrap();
        assert!(svcs.contains(&"alpha".to_string()));

        let tms = repo.list_timers().await.unwrap();
        assert!(tms.contains(&"alpha".to_string()));

        assert!(repo.get_service("alpha").await.unwrap().is_some());
        assert!(repo.get_timer("alpha").await.unwrap().is_some());
        assert_eq!(
            repo.timer_target_service("alpha").await.unwrap(),
            Some("alpha".to_string())
        );
    }

    #[tokio::test]
    async fn refresh_should_reflect_added_removed_units() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // initial a,b
        write_file(&root.join("a.service"), &service_contents()).await;
        write_file(&root.join("a.timer"), &timer_contents()).await;
        write_file(&root.join("b.service"), &service_contents()).await;
        write_file(&root.join("b.timer"), &timer_contents()).await;

        let repo = FsUnitRepository::try_new(root).await.unwrap();
        repo.refresh().await.unwrap();
        let mut svcs = repo.list_services().await.unwrap();
        svcs.sort();
        assert_eq!(svcs, vec!["a".to_string(), "b".to_string()]);

        // Mutate FS: remove b, add c
        tokio::fs::remove_file(root.join("b.service"))
            .await
            .unwrap();
        tokio::fs::remove_file(root.join("b.timer")).await.unwrap();
        write_file(&root.join("c.service"), &service_contents()).await;
        write_file(&root.join("c.timer"), &timer_contents()).await;

        repo.refresh().await.unwrap();

        let mut svcs = repo.list_services().await.unwrap();
        svcs.sort();
        assert_eq!(svcs, vec!["a".to_string(), "c".to_string()]);
        let mut tms = repo.list_timers().await.unwrap();
        tms.sort();
        assert_eq!(tms, vec!["a".to_string(), "c".to_string()]);
        assert_eq!(
            repo.timer_target_service("c").await.unwrap(),
            Some("c".to_string())
        );
        assert!(repo.get_service("b.service").await.unwrap().is_none());
        assert!(repo.get_timer("b").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn should_default_timer_state_to_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join("t1.service"), &service_contents()).await;
        write_file(&root.join("t1.timer"), &timer_contents()).await;

        let repo = FsUnitRepository::try_new(root).await.unwrap();
        repo.refresh().await.unwrap();

        // For a freshly loaded timer, state should be Stopped → next_run(None)
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 0, 0).unwrap();
        let next = repo.next_timer_run("t1", now).await.unwrap();
        assert!(next.is_none());

        // And status reflects Stopped
        let statuses = repo.list_timer_statuses(now).await.unwrap();
        let st = statuses
            .into_iter()
            .find(|s| s.name == "t1")
            .expect("t1 status");
        assert_eq!(st.state, TimerRuntimeState::Stopped);
        assert_eq!(st.target_service, "t1".to_string());
    }

    #[tokio::test]
    async fn refresh_should_fail_on_missing_root() {
        // Point to a non-existing directory
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("does-not-exist");
        let repo = FsUnitRepository::try_new(&root).await.unwrap();
        let err = repo.refresh().await.expect_err("should error");
        let msg = format!("{}", err);
        assert!(msg.contains("read_dir failed"));
    }

    #[tokio::test]
    async fn should_skip_invalid_files_and_continue() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Invalid service (missing [Service] header)
        write_file(&root.join("bad.service"), "ExecStart=/bin/true").await;
        // Valid timer to ensure repository still loads something
        write_file(&root.join("ok.timer"), &timer_contents()).await;

        let repo = FsUnitRepository::try_new(root).await.unwrap();
        repo.refresh().await.unwrap();

        // bad.service should be skipped, ok.timer should appear
        let svcs = repo.list_services().await.unwrap();
        assert!(!svcs.contains(&"bad.service".to_string()));
        let timers = repo.list_timers().await.unwrap();
        assert!(timers.contains(&"ok".to_string()));
    }

    #[tokio::test]
    async fn set_unit_autostart_should_change_the_file_and_keep_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(
            &root.join("app.service"),
            "[Unit]\nDescription=app\n\n[Service]\nExecStart=/bin/true\nAutostart=yes\n",
        )
        .await;
        let repo = FsUnitRepository::try_new(root).await.unwrap();

        repo.set_unit_autostart("app.service", false).await.unwrap();

        assert_eq!(
            tokio::fs::read_to_string(root.join("app.service"))
                .await
                .unwrap(),
            "[Unit]\nDescription=app\n\n[Service]\nExecStart=/bin/true\nAutostart=no\n"
        );
        // Nothing is left next to the unit file (a `.tmp` file would be ignored,
        // but it would still be litter in the units directory).
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);

        repo.set_unit_autostart("app.service", true).await.unwrap();
        assert!(
            tokio::fs::read_to_string(root.join("app.service"))
                .await
                .unwrap()
                .contains("Autostart=yes")
        );
    }

    #[tokio::test]
    async fn set_unit_autostart_should_override_the_start_on_boot_alias() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Before the fix `Autostart=no` was inserted above this line and the
        // service stayed enabled: the last assignment in the section wins.
        write_file(
            &root.join("app.service"),
            "[Service]\nExecStart=/bin/true\nStartOnBoot=true\n",
        )
        .await;
        let repo = FsUnitRepository::try_new(root).await.unwrap();

        repo.set_unit_autostart("app.service", false).await.unwrap();

        let content = tokio::fs::read_to_string(root.join("app.service"))
            .await
            .unwrap();
        assert_eq!(content, "[Service]\nExecStart=/bin/true\nStartOnBoot=no\n");
        repo.refresh().await.unwrap();
        let svc = repo.get_service("app").await.unwrap().unwrap();
        assert_eq!(svc.service.autostart, Some(false));
    }

    #[tokio::test]
    async fn set_unit_autostart_should_write_the_timer_section() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(&root.join("job.timer"), "[Timer]\nOnCalendar=daily\n").await;
        let repo = FsUnitRepository::try_new(root).await.unwrap();

        repo.set_unit_autostart("job.timer", false).await.unwrap();

        assert_eq!(
            tokio::fs::read_to_string(root.join("job.timer"))
                .await
                .unwrap(),
            "[Timer]\nAutostart=no\nOnCalendar=daily\n"
        );
    }

    #[tokio::test]
    async fn set_unit_autostart_should_keep_the_unit_file_when_the_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let original = "[Service]\nExecStart=/bin/true\nAutostart=yes\n";
        write_file(&root.join("app.service"), original).await;
        // Nothing can be written next to the unit file.
        std::fs::create_dir(root.join("app.service.tmp")).unwrap();
        let repo = FsUnitRepository::try_new(root).await.unwrap();

        let err = repo
            .set_unit_autostart("app.service", false)
            .await
            .expect_err("the write must fail");

        // The unit file is neither truncated nor changed.
        assert_eq!(
            tokio::fs::read_to_string(root.join("app.service"))
                .await
                .unwrap(),
            original
        );
        let msg = format!("{err:#}");
        assert!(msg.contains("cannot update"), "{msg}");
        assert!(msg.contains("app.service"), "{msg}");
    }

    #[tokio::test]
    async fn set_unit_autostart_should_report_a_missing_unit_as_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repo = FsUnitRepository::try_new(root).await.unwrap();

        let err = repo
            .set_unit_autostart("missing.service", true)
            .await
            .expect_err("the unit does not exist");

        // Callers map this to "not found" instead of an internal error.
        let io = err.downcast_ref::<std::io::Error>().expect("io error");
        assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
    }

    #[tokio::test]
    async fn set_unit_autostart_should_not_write_outside_the_units_directory() {
        let dir = tempfile::tempdir().unwrap();
        // `../outside/x.service` escapes from the units directory, but stays
        // inside the temporary directory of the test.
        let root = dir.path().join("units");
        std::fs::create_dir(&root).unwrap();
        let victim = dir.path().join("outside").join("victim.service");
        std::fs::create_dir(dir.path().join("outside")).unwrap();
        let original = "[Service]\nExecStart=/bin/true\nAutostart=yes\n";
        write_file(&victim, original).await;
        let repo = FsUnitRepository::try_new(&root).await.unwrap();

        let err = repo
            .set_unit_autostart("../outside/victim.service", false)
            .await
            .expect_err("a path must not be accepted as a unit name");

        assert!(format!("{err:#}").contains("invalid unit name"), "{err:#}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), original);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn get_unit_config_should_not_read_outside_the_units_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("units");
        std::fs::create_dir(&root).unwrap();
        let secret = dir.path().join("outside").join("secret.service");
        std::fs::create_dir(dir.path().join("outside")).unwrap();
        write_file(&secret, "[Service]\nExecStart=/bin/true\n").await;
        let repo = FsUnitRepository::try_new(&root).await.unwrap();

        let err = repo
            .get_unit_config("../outside/secret.service")
            .await
            .expect_err("a path must not be accepted as a unit name");

        assert!(format!("{err:#}").contains("invalid unit name"), "{err:#}");
        assert!(repo.get_unit_config("nginx").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn should_record_and_get_timer_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let history_dir = tempfile::tempdir().unwrap();
        let history_root = history_dir.path();

        let repo = FsUnitRepository::try_new_with_history(root, history_root)
            .await
            .unwrap();

        let record = TimerRunRecord {
            timer_name: "test-timer".to_string(),
            service_name: "test-service".to_string(),
            fired_at: Utc::now(),
            success: true,
            error: None,
            outcome: Some(TimerRunOutcome::Started),
        };

        repo.record_timer_run(record.clone()).await.unwrap();

        let history = repo.get_timer_history("test-timer").await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].timer_name, record.timer_name);
        assert_eq!(history[0].service_name, record.service_name);
        assert_eq!(history[0].success, record.success);
        assert_eq!(history[0].outcome, record.outcome);
    }

    #[tokio::test]
    async fn timer_history_should_tell_a_skipped_start_from_a_started_one() {
        let dir = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let repo = FsUnitRepository::try_new_with_history(dir.path(), history_dir.path())
            .await
            .unwrap();
        let mk = |service: &str, outcome, success| TimerRunRecord {
            timer_name: "t".to_string(),
            service_name: service.to_string(),
            fired_at: Utc::now(),
            success,
            error: None,
            outcome: Some(outcome),
        };
        for (service, outcome, success) in [
            ("first", TimerRunOutcome::Started, true),
            ("busy", TimerRunOutcome::Skipped, true),
            ("again", TimerRunOutcome::Started, true),
        ] {
            repo.record_timer_run(mk(service, outcome, success))
                .await
                .unwrap();
        }

        let history = repo.get_timer_history("t").await.unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[1].service_name, "busy");
        assert_eq!(history[1].outcome(), TimerRunOutcome::Skipped);
        assert_eq!(history[2].outcome(), TimerRunOutcome::Started);
    }

    #[tokio::test]
    async fn timer_history_should_survive_an_unreadable_line() {
        let dir = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let repo = FsUnitRepository::try_new_with_history(dir.path(), history_dir.path())
            .await
            .unwrap();
        repo.record_timer_run(TimerRunRecord {
            timer_name: "cut".to_string(),
            service_name: "svc".to_string(),
            fired_at: Utc::now(),
            success: true,
            error: None,
            outcome: Some(TimerRunOutcome::Started),
        })
        .await
        .unwrap();
        // A line cut in the middle by a crash, and one of an older version.
        let file = history_dir
            .path()
            .join("history")
            .join("timers")
            .join("cut.jsonl");
        let complete = std::fs::read_to_string(&file).unwrap();
        std::fs::write(
            &file,
            format!(
                "{{\"timer_name\":\"cut\",\"service_name\":\"old\",\"fired_at\":\"2026-01-01T00:00:00Z\",\"success\":false,\"error\":\"boom\"}}\n{{\"timer_name\":\"cut\",\"servi\n{complete}"
            ),
        )
        .unwrap();

        let history = repo.get_timer_history("cut").await.unwrap();
        // The old record is read without its missing `outcome`.
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].outcome(), TimerRunOutcome::Failed);
        assert_eq!(history[1].outcome(), TimerRunOutcome::Started);

        // The next record is written without the unreadable line.
        repo.record_timer_run(TimerRunRecord {
            timer_name: "cut".to_string(),
            service_name: "next".to_string(),
            fired_at: Utc::now(),
            success: true,
            error: None,
            outcome: Some(TimerRunOutcome::Started),
        })
        .await
        .unwrap();
        let history = repo.get_timer_history("cut").await.unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[2].service_name, "next");
    }
}

// (удалён дублирующий модуль tests)
