use std::sync::Arc;

use anyhow::Result;
use chrono::{DateTime, Utc};
use tokio::sync::RwLock;
use tracing::{debug, warn};

use crate::config::cgroup::Cgroup;
use crate::config::service::Service;
use crate::config::timer::Timer;
use crate::orchestration::time::{SystemTimeProvider, TimeProvider};

use super::common::{generate_promises, resolve_timer_target};
use super::{
    DefaultNextRunCalculator, NextRunCalculator, RandomSource, RealRandomSource,
    ServiceStartPromise, TimerRuntimeState, TimerStatus, UnitName, UnitRepository, UnitSnapshot,
};

/// In-memory implementation of `UnitRepository` on top of `RwLock<UnitSnapshot>` (handy for tests).
#[derive(Clone)]
pub struct InMemoryUnitRepository {
    inner: Arc<RwLock<UnitSnapshot>>,
    calc: Arc<dyn NextRunCalculator>,
    rng: Arc<dyn RandomSource>,
    time: Arc<dyn TimeProvider>,
}

impl InMemoryUnitRepository {
    pub fn new(snapshot: UnitSnapshot) -> Self {
        Self {
            inner: Arc::new(RwLock::new(snapshot)),
            calc: Arc::new(DefaultNextRunCalculator),
            rng: Arc::new(RealRandomSource),
            time: Arc::new(SystemTimeProvider::new()),
        }
    }

    /// Constructor with injected time provider.
    pub fn new_with_time(snapshot: UnitSnapshot, time: Arc<dyn TimeProvider>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(snapshot)),
            calc: Arc::new(DefaultNextRunCalculator),
            rng: Arc::new(RealRandomSource),
            time,
        }
    }

    /// Constructor with injected next-run calculator (useful for tests/mocks).
    pub fn new_with_calculator(snapshot: UnitSnapshot, calc: Arc<dyn NextRunCalculator>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(snapshot)),
            calc,
            rng: Arc::new(RealRandomSource),
            time: Arc::new(SystemTimeProvider::new()),
        }
    }

    /// Constructor with injected randomness source (useful for tests/mocks).
    pub fn new_with_rng(snapshot: UnitSnapshot, rng: Arc<dyn RandomSource>) -> Self {
        Self {
            inner: Arc::new(RwLock::new(snapshot)),
            calc: Arc::new(DefaultNextRunCalculator),
            rng,
            time: Arc::new(SystemTimeProvider::new()),
        }
    }

    /// Constructor with injected calculator and randomness source.
    pub fn new_with_calc_and_rng(
        snapshot: UnitSnapshot,
        calc: Arc<dyn NextRunCalculator>,
        rng: Arc<dyn RandomSource>,
    ) -> Self {
        Self {
            inner: Arc::new(RwLock::new(snapshot)),
            calc,
            rng,
            time: Arc::new(SystemTimeProvider::new()),
        }
    }

    /// Constructor with all dependencies injected.
    pub fn new_with_all(
        snapshot: UnitSnapshot,
        calc: Arc<dyn NextRunCalculator>,
        rng: Arc<dyn RandomSource>,
        time: Arc<dyn TimeProvider>,
    ) -> Self {
        Self {
            inner: Arc::new(RwLock::new(snapshot)),
            calc,
            rng,
            time,
        }
    }
}

#[async_trait::async_trait]
impl UnitRepository for InMemoryUnitRepository {
    async fn refresh(&self) -> Result<()> {
        Ok(())
    }

    // -------------------------
    // Services
    // -------------------------

    async fn list_services(&self) -> Result<Vec<UnitName>> {
        let guard = self.inner.read().await;
        let mut names: Vec<_> = guard.services.keys().cloned().collect();
        names.sort();
        Ok(names)
    }

    async fn get_service(&self, name: &str) -> Result<Option<Service>> {
        let guard = self.inner.read().await;
        Ok(guard.services.get(name).cloned())
    }

    // -------------------------
    // Timers
    // -------------------------

    async fn list_timers(&self) -> Result<Vec<UnitName>> {
        let guard = self.inner.read().await;
        let mut names: Vec<_> = guard.timers.keys().cloned().collect();
        names.sort();
        Ok(names)
    }

    async fn get_timer(&self, name: &str) -> Result<Option<Timer>> {
        let guard = self.inner.read().await;
        Ok(guard.timers.get(name).cloned())
    }

    async fn get_unit_config(&self, _name: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn timer_target_service(&self, timer_name: &str) -> Result<Option<UnitName>> {
        let guard = self.inner.read().await;
        Ok(resolve_timer_target(&guard, timer_name))
    }

    // -------------------------
    // Runtime state for timers
    // -------------------------

    async fn timer_state(&self, timer_name: &str) -> Result<Option<TimerRuntimeState>> {
        let guard = self.inner.read().await;
        Ok(guard.timer_state.get(timer_name).copied())
    }

    async fn start_timer(&self, timer_name: &str) -> Result<()> {
        let mut guard = self.inner.write().await;
        if guard.timers.contains_key(timer_name) {
            debug!(timer = timer_name, "starting timer");
            guard
                .timer_state
                .insert(timer_name.to_string(), TimerRuntimeState::Started);
        } else {
            warn!(timer = timer_name, "attempt to start non-existing timer");
        }
        Ok(())
    }

    async fn stop_timer(&self, timer_name: &str) -> Result<()> {
        let mut guard = self.inner.write().await;
        if guard.timers.contains_key(timer_name) {
            debug!(timer = timer_name, "stopping timer");
            guard
                .timer_state
                .insert(timer_name.to_string(), TimerRuntimeState::Stopped);
        } else {
            warn!(timer = timer_name, "attempt to stop non-existing timer");
        }
        Ok(())
    }

    // -------------------------
    // Scheduling (promise generation)
    // -------------------------

    async fn next_timer_run(
        &self,
        timer_name: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>> {
        let guard = self.inner.read().await;
        let state = guard
            .timer_state
            .get(timer_name)
            .copied()
            .unwrap_or(TimerRuntimeState::Stopped);
        if state != TimerRuntimeState::Started {
            return Ok(None);
        }
        let timer = match guard.timers.get(timer_name) {
            Some(t) => t,
            None => return Ok(None),
        };
        let process_started_at = self.time.started_at();
        Ok(self.calc.compute(timer, now, process_started_at).await)
    }

    async fn promises(&self, now: DateTime<Utc>) -> Result<Vec<ServiceStartPromise>> {
        let guard = self.inner.read().await;
        let process_started_at = self.time.started_at();
        generate_promises(&guard, now, process_started_at, &*self.calc, &*self.rng).await
    }

    async fn list_timer_statuses(&self, now: DateTime<Utc>) -> Result<Vec<TimerStatus>> {
        let guard = self.inner.read().await;
        let process_started_at = self.time.started_at();
        let mut out = Vec::with_capacity(guard.timers.len());
        for (name, timer) in guard.timers.iter() {
            let state = guard
                .timer_state
                .get(name)
                .copied()
                .unwrap_or(TimerRuntimeState::Stopped);
            let target_service =
                resolve_timer_target(&guard, name).unwrap_or_else(|| format!("{}.service", name));
            let next_run = match state {
                TimerRuntimeState::Started => {
                    self.calc.compute(timer, now, process_started_at).await
                }
                TimerRuntimeState::Stopped => None,
            };
            out.push(TimerStatus {
                name: name.clone(),
                state,
                next_run,
                last_run: None,
                target_service,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn list_cgroups(&self) -> Result<Vec<(UnitName, Cgroup)>> {
        let guard = self.inner.read().await;
        let mut v: Vec<(UnitName, Cgroup)> = guard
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::service::{RestartPolicy, Service, ServiceSection};
    use crate::config::timer::{CalendarSpec, Timer, TimerSection};
    use chrono::{TimeZone, Utc};
    use std::collections::BTreeMap;

    fn example_service(name: &str) -> (UnitName, Service) {
        (
            name.to_string(),
            Service {
                service: ServiceSection {
                    exec_start: "/bin/true".to_string(),
                    restart: RestartPolicy::Always,
                    ..Default::default()
                },
                log: None,
            },
        )
    }

    fn example_daily_timer(
        name: &str,
        randomized: Option<std::time::Duration>,
    ) -> (UnitName, Timer) {
        let spec = CalendarSpec {
            weekdays: None,
            day_range: None,
            hour: Some(10),
            minute: Some(0),
            minute_interval: None,
            second: 0,
            second_interval: None,
            months: None,
            cron_every_minute: false,
        };
        (
            name.to_string(),
            Timer {
                timer: TimerSection {
                    on_calendar: Some(spec),
                    on_startup_sec: None,
                    on_unit_inactive_sec: None,
                    randomized_delay: randomized,
                    unit: None,
                    autostart: None,
                },
            },
        )
    }

    fn base_snapshot() -> UnitSnapshot {
        let (sname, service) = example_service("cleanup");
        let (tname, timer) = example_daily_timer("cleanup", None);
        let mut services = BTreeMap::new();
        services.insert(format!("{sname}.service"), service);
        let mut timers = BTreeMap::new();
        timers.insert(tname.clone(), timer);
        let mut timer_state = BTreeMap::new();
        timer_state.insert(tname.clone(), TimerRuntimeState::Stopped);
        let mut timer_target = BTreeMap::new();
        timer_target.insert(tname.clone(), format!("{}.service", sname));
        UnitSnapshot {
            services,
            timers,
            timer_state,
            timer_target,
            cgroups: BTreeMap::new(),
            cgroups_applied_at: BTreeMap::new(),
            service_inactive_since: BTreeMap::new(),
            timer_startup_fired: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn should_list_and_get_services_and_timers() -> Result<()> {
        let repo = InMemoryUnitRepository::new(base_snapshot());
        let services = repo.list_services().await?;
        assert_eq!(services, vec!["cleanup.service".to_string()]);
        let timers = repo.list_timers().await?;
        assert_eq!(timers, vec!["cleanup".to_string()]);
        assert!(repo.get_service("cleanup.service").await?.is_some());
        assert!(repo.get_timer("cleanup").await?.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn should_start_and_stop_timer_and_reflect_state() -> Result<()> {
        let repo = InMemoryUnitRepository::new(base_snapshot());
        assert_eq!(
            repo.timer_state("cleanup").await?,
            Some(TimerRuntimeState::Stopped)
        );
        repo.start_timer("cleanup").await?;
        assert_eq!(
            repo.timer_state("cleanup").await?,
            Some(TimerRuntimeState::Started)
        );
        repo.stop_timer("cleanup").await?;
        assert_eq!(
            repo.timer_state("cleanup").await?,
            Some(TimerRuntimeState::Stopped)
        );
        Ok(())
    }

    #[tokio::test]
    async fn should_compute_next_timer_run_when_started_and_none_when_stopped() -> Result<()> {
        let repo = InMemoryUnitRepository::new(base_snapshot());
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 0, 0).unwrap();
        // Stopped → None
        assert!(repo.next_timer_run("cleanup", now).await?.is_none());
        // Start → Some(10:00)
        repo.start_timer("cleanup").await?;
        let next = repo.next_timer_run("cleanup", now).await?.unwrap();
        assert_eq!(next, Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap());
        Ok(())
    }

    #[tokio::test]
    async fn should_generate_promises_for_started_timers() -> Result<()> {
        let repo = InMemoryUnitRepository::new(base_snapshot());
        repo.start_timer("cleanup").await?;
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 30, 0).unwrap();
        let promises = repo.promises(now).await?;
        assert_eq!(promises.len(), 1);
        let p = &promises[0];
        assert_eq!(p.service_name, "cleanup.service");
        assert_eq!(p.source_timer, "cleanup");
        assert_eq!(p.when, Utc.with_ymd_and_hms(2024, 1, 1, 10, 0, 0).unwrap());
        Ok(())
    }

    #[tokio::test]
    async fn should_list_timer_statuses_snapshot() -> Result<()> {
        let repo = InMemoryUnitRepository::new(base_snapshot());
        let now = Utc.with_ymd_and_hms(2024, 1, 1, 9, 30, 0).unwrap();
        // Stopped → next_run None
        let statuses = repo.list_timer_statuses(now).await?;
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].name, "cleanup");
        assert_eq!(statuses[0].state, TimerRuntimeState::Stopped);
        assert!(statuses[0].next_run.is_none());
        assert_eq!(statuses[0].target_service, "cleanup.service");

        // Start → next_run Some
        repo.start_timer("cleanup").await?;
        let statuses = repo.list_timer_statuses(now).await?;
        assert!(statuses[0].next_run.is_some());
        Ok(())
    }
}
