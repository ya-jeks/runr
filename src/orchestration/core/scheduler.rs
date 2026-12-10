use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::orchestration::core::service_starter::ServiceStarter;
use crate::orchestration::time::TimeProvider;
use crate::repository::{TimerRunOutcome, TimerRunRecord, TimerRuntimeState, UnitRepository};

/// Timer scheduler: activates timers and spawns background tasks which
/// send `Start` command to target services when time comes.
#[async_trait::async_trait]
pub trait TimerScheduler: Send + Sync {
    /// Activates all timers and starts background tasks (one per timer),
    /// returning named JoinHandles (key is the timer name).
    async fn activate_and_spawn(
        &self,
        repo: Arc<dyn UnitRepository>,
        starter: Arc<dyn ServiceStarter>,
    ) -> Result<BTreeMap<String, JoinHandle<()>>>;

    /// Starts one specific timer (without activating others).
    async fn spawn_timer(
        &self,
        name: &str,
        repo: Arc<dyn UnitRepository>,
        starter: Arc<dyn ServiceStarter>,
    ) -> Result<JoinHandle<()>>;
}

/// Default scheduler implementation: a background task is created per timer.
pub struct DefaultTimerScheduler {
    time: Arc<dyn TimeProvider>,
    retry_sleep: Duration,
    idle_sleep: Duration,
}

impl DefaultTimerScheduler {
    /// Create scheduler with a provided `TimeProvider` (DI for deterministic tests).
    /// Uses 1s retry/idle sleeps suitable for production.
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self {
            time,
            retry_sleep: Duration::from_secs(1),
            idle_sleep: Duration::from_millis(500),
        }
    }

    /// Create scheduler with custom sleeps (use shorter values in tests).
    pub fn with_config(
        time: Arc<dyn TimeProvider>,
        retry_sleep: Duration,
        idle_sleep: Duration,
    ) -> Self {
        Self {
            time,
            retry_sleep,
            idle_sleep,
        }
    }
}

#[async_trait::async_trait]
impl TimerScheduler for DefaultTimerScheduler {
    async fn activate_and_spawn(
        &self,
        repo: Arc<dyn UnitRepository>,
        starter: Arc<dyn ServiceStarter>,
    ) -> Result<BTreeMap<String, JoinHandle<()>>> {
        let timers = repo.list_timers().await?;
        let mut handles: BTreeMap<String, JoinHandle<()>> = BTreeMap::new();
        let mut activated = 0usize;

        for tname in timers {
            // Check if timer has autostart enabled (defaults to true if not specified)
            let should_autostart = match repo.get_timer(&tname).await? {
                Some(t) => t.timer.autostart.unwrap_or(true),
                None => continue,
            };
            if !should_autostart {
                continue;
            }
            // Set timer state to Started
            repo.start_timer(&tname).await?;
            let handle = self
                .spawn_timer(&tname, repo.clone(), starter.clone())
                .await?;
            handles.insert(tname, handle);
            activated += 1;
        }
        info!(
            activated = activated,
            "scheduler: timers activated and scheduled"
        );
        Ok(handles)
    }

    async fn spawn_timer(
        &self,
        name: &str,
        repo: Arc<dyn UnitRepository>,
        starter: Arc<dyn ServiceStarter>,
    ) -> Result<JoinHandle<()>> {
        let tname = name.to_string();
        let repo_cloned = repo.clone();
        let starter_cloned = starter.clone();
        let time = self.time.clone();
        let retry_sleep = self.retry_sleep;
        let idle_sleep = self.idle_sleep;
        let handle = tokio::spawn(async move {
            loop {
                let now = time.now_utc();
                // Build promises and find the nearest one for this timer
                let promises = match repo_cloned.promises(now).await {
                    Ok(p) => p,
                    Err(e) => {
                        warn!(error=%e, timer=%tname, "promises() failed; retry later");
                        tokio::time::sleep(retry_sleep).await;
                        continue;
                    }
                };
                if let Some(p) = promises.into_iter().find(|p| p.source_timer == tname) {
                    // Re-check: is timer still in the repository?
                    match repo_cloned.get_timer(&tname).await {
                        Ok(Some(_)) => { /* exists */ }
                        _ => {
                            // If timer is deleted from repository, terminate this task
                            info!(timer=%tname, "timer removed from repository, terminating scheduler task");
                            return;
                        }
                    }
                    // Re-check runtime state: skip if timer is not started anymore
                    match repo_cloned.timer_state(&tname).await {
                        Ok(Some(TimerRuntimeState::Started)) => { /* proceed */ }
                        _ => {
                            tokio::time::sleep(idle_sleep).await;
                            continue;
                        }
                    }
                    // Sleep until the scheduled moment
                    let sleep_dur = match (p.when - now).to_std() {
                        Ok(d) => d,
                        Err(_) => Duration::from_secs(0),
                    };
                    if !sleep_dur.is_zero() {
                        tokio::time::sleep(sleep_dur).await;
                    }
                    // Re-check state again after sleep
                    match repo_cloned.timer_state(&tname).await {
                        Ok(Some(TimerRuntimeState::Started)) => { /* proceed */ }
                        _ => {
                            continue;
                        }
                    }
                    // A service that is still busy with its previous start is not
                    // started again: the command would be ignored anyway. The
                    // history says so instead of showing a run that did not
                    // happen.
                    let busy = starter_cloned.is_active(&p.service_name).await == Some(true);
                    let (outcome, error) = if busy {
                        info!(service=%p.service_name, timer=%tname, "timer fired, but the service is still running: start skipped");
                        (TimerRunOutcome::Skipped, None)
                    } else {
                        // The timestamp of the previous run has to go before the
                        // start, not after it: a service that exits at once gets
                        // a new one the moment it is done, and clearing that one
                        // left an OnUnitInactiveSec timer without a next run.
                        if let Err(e) = repo_cloned
                            .clear_service_inactive_since(&p.service_name)
                            .await
                        {
                            warn!(error=%e, service=%p.service_name, "failed to clear service_inactive_since");
                        }
                        match starter_cloned.start(&p.service_name).await {
                            Ok(()) => (TimerRunOutcome::Started, None),
                            Err(e) => (TimerRunOutcome::Failed, Some(e.to_string())),
                        }
                    };

                    let record = TimerRunRecord {
                        timer_name: tname.clone(),
                        service_name: p.service_name.clone(),
                        fired_at: time.now_utc(),
                        success: outcome != TimerRunOutcome::Failed,
                        error: error.clone(),
                        outcome: Some(outcome),
                    };

                    if let Err(e) = repo_cloned.record_timer_run(record).await {
                        warn!(error=%e, timer=%tname, "failed to record timer run history");
                    }

                    match outcome {
                        TimerRunOutcome::Failed => {
                            if let Some(e) = error {
                                warn!(error=%e, service=%p.service_name, timer=%p.source_timer, "failed to start service from scheduler");
                            }
                            // Nothing is running, so nothing will record an exit:
                            // try again after the usual delay. (The old timestamp
                            // used to stay due, and the start was retried in a
                            // tight loop.)
                            if let Err(e) = repo_cloned
                                .set_service_inactive_since(&p.service_name, time.now_utc())
                                .await
                            {
                                warn!(error=%e, service=%p.service_name, "failed to set service_inactive_since");
                            }
                        }
                        TimerRunOutcome::Skipped => {
                            // The service keeps running: nothing to book. Do not
                            // ask again right away.
                            tokio::time::sleep(retry_sleep).await;
                        }
                        TimerRunOutcome::Started => {
                            info!(service=%p.service_name, timer=%p.source_timer, when=%p.when.to_rfc3339(), "timer fired -> start service");
                            // Mark OnStartupSec as fired for this timer (enables OnUnitInactiveSec)
                            if let Err(e) = repo_cloned.set_timer_startup_fired(&tname, true).await
                            {
                                warn!(error=%e, timer=%tname, "failed to set timer_startup_fired");
                            }
                        }
                    }
                    // Continue to handle the next run
                } else {
                    tokio::time::sleep(idle_sleep).await;
                }
            }
        });
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::cgroup::Cgroup;
    use crate::config::service::Service;
    use crate::config::timer::{CalendarSpec, Timer, TimerSection};
    use crate::orchestration::time::{SystemTimeProvider, TimeProvider};
    use crate::repository::{ServiceStartPromise, TimerStatus};
    use anyhow::Result;
    use chrono::{TimeZone, Utc};
    use tokio::sync::Mutex;

    struct InMemRepo {
        timers: Vec<String>,
        // next promise controlled via mutex for test
        promise: Arc<Mutex<Option<ServiceStartPromise>>>,
        // what the scheduler wrote into the history
        records: Arc<Mutex<Vec<TimerRunRecord>>>,
        // when the target service last became inactive
        inactive_since: Arc<Mutex<Option<chrono::DateTime<Utc>>>>,
    }

    #[async_trait::async_trait]
    impl UnitRepository for InMemRepo {
        async fn refresh(&self) -> Result<()> {
            Ok(())
        }
        async fn list_services(&self) -> Result<Vec<String>> {
            Ok(vec![])
        }
        async fn get_service(&self, _name: &str) -> Result<Option<Service>> {
            Ok(None)
        }
        async fn list_timers(&self) -> Result<Vec<String>> {
            Ok(self.timers.clone())
        }
        async fn get_timer(&self, name: &str) -> Result<Option<Timer>> {
            if self.timers.contains(&name.to_string()) {
                Ok(Some(Timer {
                    timer: TimerSection {
                        on_calendar: Some(CalendarSpec {
                            weekdays: None,
                            day_range: None,
                            hour: None,
                            minute: None,
                            minute_interval: None,
                            second: 0,
                            second_interval: None,
                            months: None,
                            cron_every_minute: false,
                        }),
                        on_startup_sec: None,
                        on_unit_inactive_sec: None,
                        randomized_delay: None,
                        unit: None,
                        autostart: None,
                    },
                }))
            } else {
                Ok(None)
            }
        }
        async fn get_unit_config(&self, _name: &str) -> Result<Option<String>> {
            Ok(None)
        }
        async fn timer_target_service(&self, _timer_name: &str) -> Result<Option<String>> {
            Ok(None)
        }
        async fn timer_state(&self, _timer_name: &str) -> Result<Option<TimerRuntimeState>> {
            Ok(Some(TimerRuntimeState::Started))
        }
        async fn start_timer(&self, _timer_name: &str) -> Result<()> {
            Ok(())
        }
        async fn stop_timer(&self, _timer_name: &str) -> Result<()> {
            Ok(())
        }
        async fn next_timer_run(
            &self,
            _timer_name: &str,
            _now: chrono::DateTime<chrono::Utc>,
        ) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
            Ok(None)
        }
        async fn promises(
            &self,
            _now: chrono::DateTime<chrono::Utc>,
        ) -> Result<Vec<ServiceStartPromise>> {
            let mut v = Vec::new();
            if let Some(p) = self.promise.lock().await.take() {
                v.push(p);
            }
            Ok(v)
        }
        async fn list_timer_statuses(
            &self,
            _now: chrono::DateTime<chrono::Utc>,
        ) -> Result<Vec<TimerStatus>> {
            Ok(vec![])
        }
        async fn list_cgroups(&self) -> Result<Vec<(String, Cgroup)>> {
            Ok(vec![])
        }
        async fn record_timer_run(&self, record: TimerRunRecord) -> Result<()> {
            self.records.lock().await.push(record);
            Ok(())
        }
        async fn set_service_inactive_since(
            &self,
            _name: &str,
            at: chrono::DateTime<Utc>,
        ) -> Result<()> {
            *self.inactive_since.lock().await = Some(at);
            Ok(())
        }
        async fn get_service_inactive_since(
            &self,
            _name: &str,
        ) -> Result<Option<chrono::DateTime<Utc>>> {
            Ok(*self.inactive_since.lock().await)
        }
        async fn clear_service_inactive_since(&self, _name: &str) -> Result<()> {
            *self.inactive_since.lock().await = None;
            Ok(())
        }
    }

    struct CapturingStarter {
        pub started: Arc<Mutex<Vec<String>>>,
    }
    #[async_trait::async_trait]
    impl ServiceStarter for CapturingStarter {
        async fn start(&self, name: &str) -> Result<()> {
            self.started.lock().await.push(name.to_string());
            Ok(())
        }
    }

    #[tokio::test]
    async fn default_scheduler_should_trigger_start_from_promise() {
        let repo = Arc::new(InMemRepo {
            timers: vec!["a".to_string()],
            promise: Arc::new(Mutex::new(Some(ServiceStartPromise {
                service_name: "a.service".to_string(),
                when: Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap(),
                source_timer: "a".to_string(),
            }))),
            records: Arc::new(Mutex::new(Vec::new())),
            inactive_since: Arc::new(Mutex::new(None)),
        });
        let started = Arc::new(Mutex::new(Vec::new()));
        let starter = Arc::new(CapturingStarter {
            started: started.clone(),
        });

        let scheduler = DefaultTimerScheduler::new(Arc::new(SystemTimeProvider::new()));
        let tasks = scheduler
            .activate_and_spawn(repo.clone(), starter.clone())
            .await
            .unwrap();

        // Wait a bit so that background task handles the promise
        let mut success = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let got = started.lock().await.clone();
            if got.contains(&"a.service".to_string()) {
                success = true;
                break;
            }
        }
        assert!(
            success,
            "Service 'a.service' should have been started from promise"
        );

        // Stop tasks (infinite loops) — cancel via abort
        for (_name, t) in tasks {
            t.abort();
        }
    }

    #[tokio::test]
    async fn should_skip_a_service_that_is_still_running_and_say_so() {
        struct BusyStarter;
        #[async_trait::async_trait]
        impl ServiceStarter for BusyStarter {
            async fn start(&self, name: &str) -> Result<()> {
                panic!("the service is still running and must not be started again: {name}")
            }
            async fn is_active(&self, _name: &str) -> Option<bool> {
                Some(true)
            }
        }

        let repo = Arc::new(InMemRepo {
            timers: vec!["busy".to_string()],
            promise: Arc::new(Mutex::new(Some(ServiceStartPromise {
                service_name: "busy.service".to_string(),
                when: Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap(),
                source_timer: "busy".to_string(),
            }))),
            records: Arc::new(Mutex::new(Vec::new())),
            inactive_since: Arc::new(Mutex::new(None)),
        });
        let scheduler = DefaultTimerScheduler::with_config(
            Arc::new(SystemTimeProvider::new()),
            Duration::from_millis(5),
            Duration::from_millis(5),
        );
        let tasks = scheduler
            .activate_and_spawn(repo.clone(), Arc::new(BusyStarter))
            .await
            .unwrap();

        let mut record = None;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            record = repo.records.lock().await.first().cloned();
            if record.is_some() {
                break;
            }
        }
        for (_, task) in tasks {
            task.abort();
        }

        // It used to be recorded as a successful start.
        let record = record.expect("the firing must be recorded");
        assert_eq!(record.outcome(), TimerRunOutcome::Skipped);
        assert!(record.success, "a skipped start is not an error");
        assert!(record.error.is_none());
    }

    #[tokio::test]
    async fn should_keep_the_exit_of_a_run_that_ends_at_once() {
        // `OnUnitInactiveSec` needs the time the last run ended. A service that
        // exits at once has recorded it by the time `start` returns: it used to
        // be cleared afterwards, and the timer never fired again.
        struct FastExitStarter {
            repo: Arc<InMemRepo>,
            started: Arc<Mutex<Vec<String>>>,
        }
        #[async_trait::async_trait]
        impl ServiceStarter for FastExitStarter {
            async fn start(&self, name: &str) -> Result<()> {
                self.started.lock().await.push(name.to_string());
                self.repo.set_service_inactive_since(name, Utc::now()).await
            }
        }

        let repo = Arc::new(InMemRepo {
            timers: vec!["t".to_string()],
            promise: Arc::new(Mutex::new(Some(ServiceStartPromise {
                service_name: "t.service".to_string(),
                when: Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap(),
                source_timer: "t".to_string(),
            }))),
            records: Arc::new(Mutex::new(Vec::new())),
            inactive_since: Arc::new(Mutex::new(None)),
        });
        let started = Arc::new(Mutex::new(Vec::new()));
        let starter = Arc::new(FastExitStarter {
            repo: repo.clone(),
            started: started.clone(),
        });
        let scheduler = DefaultTimerScheduler::with_config(
            Arc::new(SystemTimeProvider::new()),
            Duration::from_millis(5),
            Duration::from_millis(5),
        );
        let tasks = scheduler
            .activate_and_spawn(repo.clone(), starter)
            .await
            .unwrap();

        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if !started.lock().await.is_empty() {
                break;
            }
        }
        for (_, task) in tasks {
            task.abort();
        }

        assert_eq!(started.lock().await.len(), 1, "the service was started");
        assert!(
            repo.inactive_since.lock().await.is_some(),
            "the end of the run must stay recorded: it is what the next run waits for"
        );
    }

    #[derive(Clone)]
    struct FakeTimeProvider {
        now: Arc<std::sync::Mutex<chrono::DateTime<chrono::Utc>>>,
    }
    impl FakeTimeProvider {
        fn new(initial: chrono::DateTime<chrono::Utc>) -> Self {
            Self {
                now: Arc::new(std::sync::Mutex::new(initial)),
            }
        }
        fn set_now(&self, val: chrono::DateTime<chrono::Utc>) {
            *self.now.lock().unwrap() = val;
        }
    }
    impl TimeProvider for FakeTimeProvider {
        fn now_utc(&self) -> chrono::DateTime<chrono::Utc> {
            *self.now.lock().unwrap()
        }
        fn started_at(&self) -> chrono::DateTime<chrono::Utc> {
            *self.now.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn should_retry_when_promises_fail_once_and_then_start() {
        // Arrange repo that fails first, then returns a ready promise
        struct FailingOnceRepo {
            timers: Vec<String>,
            failed: Arc<Mutex<bool>>,
            promise: Arc<Mutex<Option<ServiceStartPromise>>>,
        }
        #[async_trait::async_trait]
        impl UnitRepository for FailingOnceRepo {
            async fn refresh(&self) -> Result<()> {
                Ok(())
            }
            async fn list_services(&self) -> Result<Vec<String>> {
                Ok(vec![])
            }
            async fn get_service(&self, _name: &str) -> Result<Option<Service>> {
                Ok(None)
            }
            async fn list_timers(&self) -> Result<Vec<String>> {
                Ok(self.timers.clone())
            }
            async fn get_timer(&self, name: &str) -> Result<Option<Timer>> {
                if self.timers.contains(&name.to_string()) {
                    Ok(Some(Timer {
                        timer: TimerSection {
                            on_calendar: Some(CalendarSpec {
                                weekdays: None,
                                day_range: None,
                                hour: None,
                                minute: None,
                                minute_interval: None,
                                second: 0,
                                second_interval: None,
                                months: None,
                                cron_every_minute: false,
                            }),
                            on_startup_sec: None,
                            on_unit_inactive_sec: None,
                            randomized_delay: None,
                            unit: None,
                            autostart: None,
                        },
                    }))
                } else {
                    Ok(None)
                }
            }
            async fn get_unit_config(&self, _name: &str) -> Result<Option<String>> {
                Ok(None)
            }
            async fn timer_target_service(&self, _timer_name: &str) -> Result<Option<String>> {
                Ok(None)
            }
            async fn timer_state(&self, _timer_name: &str) -> Result<Option<TimerRuntimeState>> {
                Ok(Some(TimerRuntimeState::Started))
            }
            async fn start_timer(&self, _timer_name: &str) -> Result<()> {
                Ok(())
            }
            async fn stop_timer(&self, _timer_name: &str) -> Result<()> {
                Ok(())
            }
            async fn next_timer_run(
                &self,
                _timer_name: &str,
                _now: chrono::DateTime<chrono::Utc>,
            ) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
                Ok(None)
            }
            async fn promises(
                &self,
                _now: chrono::DateTime<chrono::Utc>,
            ) -> Result<Vec<ServiceStartPromise>> {
                let mut v = Vec::new();
                let mut failed = self.failed.lock().await;
                if !*failed {
                    *failed = true;
                    anyhow::bail!("injected failure")
                }
                if let Some(p) = self.promise.lock().await.take() {
                    v.push(p)
                }
                Ok(v)
            }
            async fn list_timer_statuses(
                &self,
                _now: chrono::DateTime<chrono::Utc>,
            ) -> Result<Vec<TimerStatus>> {
                Ok(vec![])
            }
            async fn list_cgroups(&self) -> Result<Vec<(String, Cgroup)>> {
                Ok(vec![])
            }
        }

        let init_now = Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap();
        let time = FakeTimeProvider::new(init_now);
        let repo = Arc::new(FailingOnceRepo {
            timers: vec!["b".to_string()],
            failed: Arc::new(Mutex::new(false)),
            promise: Arc::new(Mutex::new(Some(ServiceStartPromise {
                service_name: "b.service".to_string(),
                when: init_now,
                source_timer: "b".to_string(),
            }))),
        });
        let started = Arc::new(Mutex::new(Vec::new()));
        let starter = Arc::new(CapturingStarter {
            started: started.clone(),
        });
        let scheduler = DefaultTimerScheduler::with_config(
            Arc::new(time.clone()),
            Duration::from_millis(5),
            Duration::from_millis(5),
        );
        let tasks = scheduler.activate_and_spawn(repo, starter).await.unwrap();

        // First iteration fails, short retry sleep should elapse quickly
        let mut success = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let got = started.lock().await.clone();
            if got.contains(&"b.service".to_string()) {
                success = true;
                break;
            }
        }
        assert!(
            success,
            "Service 'b.service' should have been started after retries"
        );

        // Keep FakeTimeProvider in sync (not strictly required for when==init_now)
        time.set_now(init_now + chrono::Duration::milliseconds(20));
        for (_name, t) in tasks {
            t.abort();
        }
    }

    #[tokio::test]
    async fn should_do_nothing_when_no_promises() {
        struct EmptyPromisesRepo {
            timers: Vec<String>,
        }
        #[async_trait::async_trait]
        impl UnitRepository for EmptyPromisesRepo {
            async fn refresh(&self) -> Result<()> {
                Ok(())
            }
            async fn list_services(&self) -> Result<Vec<String>> {
                Ok(vec![])
            }
            async fn get_service(&self, _name: &str) -> Result<Option<Service>> {
                Ok(None)
            }
            async fn list_timers(&self) -> Result<Vec<String>> {
                Ok(self.timers.clone())
            }
            async fn get_timer(&self, _name: &str) -> Result<Option<Timer>> {
                Ok(None)
            }
            async fn timer_target_service(&self, _timer_name: &str) -> Result<Option<String>> {
                Ok(None)
            }
            async fn timer_state(&self, _timer_name: &str) -> Result<Option<TimerRuntimeState>> {
                Ok(Some(TimerRuntimeState::Started))
            }
            async fn start_timer(&self, _timer_name: &str) -> Result<()> {
                Ok(())
            }
            async fn stop_timer(&self, _timer_name: &str) -> Result<()> {
                Ok(())
            }
            async fn next_timer_run(
                &self,
                _timer_name: &str,
                _now: chrono::DateTime<chrono::Utc>,
            ) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
                Ok(None)
            }
            async fn promises(
                &self,
                _now: chrono::DateTime<chrono::Utc>,
            ) -> Result<Vec<ServiceStartPromise>> {
                Ok(vec![])
            }
            async fn list_timer_statuses(
                &self,
                _now: chrono::DateTime<chrono::Utc>,
            ) -> Result<Vec<TimerStatus>> {
                Ok(vec![])
            }
            async fn list_cgroups(&self) -> Result<Vec<(String, Cgroup)>> {
                Ok(vec![])
            }
            async fn get_unit_config(&self, _name: &str) -> Result<Option<String>> {
                Ok(None)
            }
        }

        let scheduler = DefaultTimerScheduler::with_config(
            Arc::new(SystemTimeProvider::new()),
            Duration::from_millis(5),
            Duration::from_millis(5),
        );
        let repo: Arc<dyn UnitRepository> = Arc::new(EmptyPromisesRepo {
            timers: vec!["t".into()],
        });
        let started = Arc::new(Mutex::new(Vec::new()));
        let starter = Arc::new(CapturingStarter {
            started: started.clone(),
        });
        let tasks = scheduler.activate_and_spawn(repo, starter).await.unwrap();

        // Let background task loop a bit
        tokio::time::sleep(Duration::from_millis(30)).await;
        for (_name, t) in tasks {
            t.abort();
        }

        assert!(started.lock().await.is_empty());
    }
}
