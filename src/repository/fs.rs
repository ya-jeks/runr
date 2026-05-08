use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use tokio::sync::RwLock;
use tracing::{error, info, warn};

use crate::common::env::get_log_dir;
use crate::common::ini_utils::set_ini_field;
use crate::config::cgroup::Cgroup;
use crate::config::service::Service;
use crate::config::timer::Timer;
use crate::orchestration::time::{SystemTimeProvider, TimeProvider};

use super::DefaultNextRunCalculator;
use super::common::{generate_promises, resolve_timer_target};
use super::{
    NextRunCalculator, RandomSource, RealRandomSource, ServiceStartPromise, TimerRunRecord,
    TimerRuntimeState, TimerStatus, UnitName, UnitRepository, UnitSnapshot, compute_next_run,
};

/// Filesystem-backed `UnitRepository` (MVP):
/// - `root` directory contains `.service` and `.timer` files (no subdirectories)
/// - `refresh()` rescans the filesystem and rebuilds an in-memory snapshot
/// - Other methods delegate to the current `UnitSnapshot`
pub struct FsUnitRepository {
    root: PathBuf,
    history_root: PathBuf,
    inner: Arc<RwLock<UnitSnapshot>>, // current snapshot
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
            calc: Arc::new(DefaultNextRunCalculator),
            rng,
            time: Arc::new(SystemTimeProvider::new()),
        }
    }

    /// Full rescan of `root` and atomic snapshot update.
    pub async fn refresh(&self) -> Result<()> {
        let mut snapshot = UnitSnapshot::default();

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
            match ext {
                "service" => {
                    let name = match path.file_stem().and_then(|s| s.to_str()) {
                        Some(n) => n.to_string(),
                        None => {
                            skipped += 1;
                            warn!(path=%path.display().to_string(), "skip service: bad filename");
                            continue;
                        }
                    };
                    let content = match tokio::fs::read_to_string(&path).await {
                        Ok(c) => c,
                        Err(e) => {
                            skipped += 1;
                            warn!(error=%e, path=%path.display().to_string(), "failed to read service file");
                            continue;
                        }
                    };
                    match Service::parse_from_str(&content) {
                        Ok(svc) => {
                            info!(name=%name, path=%path.display().to_string(), "loaded service");
                            snapshot.services.insert(name, svc);
                            svc_cnt += 1;
                        }
                        Err(e) => {
                            skipped += 1;
                            warn!(error=%e, path=%path.display().to_string(), "failed to parse service");
                        }
                    }
                }
                "timer" => {
                    let name = match path.file_stem().and_then(|s| s.to_str()) {
                        Some(n) => n.to_string(),
                        None => {
                            skipped += 1;
                            warn!(path=%path.display().to_string(), "skip timer: bad filename");
                            continue;
                        }
                    };
                    let content = match tokio::fs::read_to_string(&path).await {
                        Ok(c) => c,
                        Err(e) => {
                            skipped += 1;
                            warn!(error=%e, path=%path.display().to_string(), "failed to read timer file");
                            continue;
                        }
                    };
                    match Timer::parse_from_str(&content) {
                        Ok(tmr) => {
                            // Store timer temporarily for validation after all units are loaded
                            let target = tmr.timer.unit.clone().unwrap_or_else(|| name.clone());
                            snapshot.timers.insert(name.clone(), tmr.clone());
                            snapshot.timer_target.insert(name.clone(), target);

                            // Preserve existing state if present, otherwise default to Stopped
                            let existing_state = {
                                let g = self.inner.read().await;
                                g.timer_state.get(&name).cloned()
                            };
                            snapshot.timer_state.insert(
                                name.clone(),
                                existing_state.unwrap_or(TimerRuntimeState::Stopped),
                            );

                            info!(name=%name, path=%path.display().to_string(), "loaded timer");
                            tmr_cnt += 1;
                        }
                        Err(e) => {
                            skipped += 1;
                            error!(error=%e, path=%path.display().to_string(), "failed to parse timer");
                        }
                    }
                }
                "cgroup" => {
                    let name = match path.file_stem().and_then(|s| s.to_str()) {
                        Some(n) => n.to_string(),
                        None => {
                            skipped += 1;
                            warn!(path=%path.display().to_string(), "skip cgroup: bad filename");
                            continue;
                        }
                    };
                    let content = match tokio::fs::read_to_string(&path).await {
                        Ok(c) => c,
                        Err(e) => {
                            skipped += 1;
                            warn!(error=%e, path=%path.display().to_string(), "failed to read cgroup file");
                            continue;
                        }
                    };
                    match Cgroup::parse_from_str(&content) {
                        Ok(cfg) => {
                            info!(name=%name, path=%path.display().to_string(), "loaded cgroup");
                            snapshot.cgroups.insert(name.clone(), cfg);

                            // Preserve existing applied_at if present, otherwise set to now (loaded time)
                            let existing_applied_at = {
                                let g = self.inner.read().await;
                                g.cgroups_applied_at.get(&name).cloned()
                            };
                            let applied_at = existing_applied_at.unwrap_or_else(Utc::now);
                            snapshot.cgroups_applied_at.insert(name.clone(), applied_at);

                            cgrp_cnt += 1;
                        }
                        Err(e) => {
                            skipped += 1;
                            warn!(error=%e, path=%path.display().to_string(), "failed to parse cgroup");
                        }
                    }
                }
                _ => { /* Ignore other file extensions */ }
            }
        }

        // Validate OnUnitInactiveSec timers: target service must have Type=oneshot and Restart=no
        let timers_to_remove: Vec<String> = snapshot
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
                        use crate::config::service::{RestartPolicy, ServiceType};
                        if service.service.r#type != ServiceType::Oneshot {
                            warn!(
                                timer=%timer_name,
                                service=%target_service_name,
                                "OnUnitInactiveSec requires Type=oneshot, skipping timer"
                            );
                            return Some(timer_name.clone());
                        }
                        if service.service.restart != RestartPolicy::No {
                            warn!(
                                timer=%timer_name,
                                service=%target_service_name,
                                "OnUnitInactiveSec requires Restart=no, skipping timer"
                            );
                            return Some(timer_name.clone());
                        }
                        None
                    }
                    None => {
                        warn!(
                            timer=%timer_name,
                            service=%target_service_name,
                            "target service not found for OnUnitInactiveSec timer, skipping"
                        );
                        Some(timer_name.clone())
                    }
                }
            })
            .collect();

        for name in &timers_to_remove {
            snapshot.timers.remove(name);
            snapshot.timer_state.remove(name);
            snapshot.timer_target.remove(name);
            skipped += 1;
            tmr_cnt = tmr_cnt.saturating_sub(1);
        }

        // Validate OnStartupSec timers: target service must NOT have Autostart=yes
        let timers_to_remove_startup: Vec<String> = snapshot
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
                            warn!(
                                timer=%timer_name,
                                service=%target_service_name,
                                "OnStartupSec is incompatible with Autostart=yes, skipping timer"
                            );
                            return Some(timer_name.clone());
                        }
                        None
                    }
                    None => None, // Service not found is handled elsewhere
                }
            })
            .collect();

        for name in &timers_to_remove_startup {
            snapshot.timers.remove(name);
            snapshot.timer_state.remove(name);
            snapshot.timer_target.remove(name);
            skipped += 1;
            tmr_cnt = tmr_cnt.saturating_sub(1);
        }

        // Preserve runtime state from old snapshot (timer_startup_fired, service_inactive_since)
        {
            let old_guard = self.inner.read().await;

            // Preserve timer_startup_fired for timers that still exist
            for (name, fired) in &old_guard.timer_startup_fired {
                if snapshot.timers.contains_key(name) {
                    snapshot.timer_startup_fired.insert(name.clone(), *fired);
                }
            }

            // Preserve service_inactive_since for services that still exist
            for (name, since) in &old_guard.service_inactive_since {
                if snapshot.services.contains_key(name) {
                    snapshot.service_inactive_since.insert(name.clone(), *since);
                }
            }
        }

        {
            let mut guard = self.inner.write().await;
            *guard = snapshot;
        }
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
                    content.lines().last().and_then(|line| {
                        serde_json::from_str::<TimerRunRecord>(line)
                            .ok()
                            .map(|r| r.fired_at)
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
        use tokio::io::AsyncWriteExt;
        let mut content = String::new();
        for rec in &history {
            content.push_str(&serde_json::to_string(rec)?);
            content.push('\n');
        }

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&file_path)
            .await?;
        file.write_all(content.as_bytes()).await?;
        tracing::info!(file=%file_path.display(), timer=%record.timer_name, success=%record.success, history_size=%history.len(), "timer run recorded");
        Ok(())
    }

    async fn set_unit_autostart(&self, unit_name: &str, enabled: bool) -> Result<()> {
        let path = self.root.join(unit_name);
        let content = tokio::fs::read_to_string(&path)
            .await
            .with_context(|| format!("failed to read unit file: {}", path.display()))?;

        // Determine section name from extension
        let section = if unit_name.ends_with(".timer") {
            "Timer"
        } else {
            "Service"
        };

        let value = if enabled { "yes" } else { "no" };
        let updated = set_ini_field(&content, section, "Autostart", value);

        tokio::fs::write(&path, &updated)
            .await
            .with_context(|| format!("failed to write unit file: {}", path.display()))?;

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
        let mut history = Vec::new();
        for line in content.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let record: TimerRunRecord = serde_json::from_str(line)?;
            history.push(record);
        }
        tracing::info!(file=%file_path.display(), timer=%timer_name, count=%history.len(), "timer history loaded");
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
        };

        repo.record_timer_run(record.clone()).await.unwrap();

        let history = repo.get_timer_history("test-timer").await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].timer_name, record.timer_name);
        assert_eq!(history[0].service_name, record.service_name);
        assert_eq!(history[0].success, record.success);
    }
}

// (удалён дублирующий модуль tests)
