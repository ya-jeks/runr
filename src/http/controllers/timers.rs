use std::sync::Arc;

use chrono::{DateTime, Utc};

use crate::http::controllers::action_runner::ActionRunner;
use crate::http::controllers::{unit_file_error, unit_name};
use crate::http::dto::{
    ActionAck, ApiError, ApiResult, DisableTimerOptions, EnableTimerOptions, TimerRunRecordDto,
    TimerStatusDto, UnitKind, UnitName,
};
use crate::orchestration::UnitManager;
use crate::repository::{TimerRunOutcome, TimerRuntimeState, UnitRepository};

/// Marks the timer `Started` and, when the manager is known, gives it a task:
/// a timer with `Autostart=no` has none until then.
async fn activate_timer(
    repo: &Arc<dyn UnitRepository>,
    manager: &Option<Arc<UnitManager>>,
    name: &str,
) -> anyhow::Result<()> {
    match manager {
        Some(manager) => manager.start_timer(name).await,
        None => repo.start_timer(name).await,
    }
}

/// Controller for managing timers
#[derive(Clone)]
pub struct TimersController {
    repo: Arc<dyn UnitRepository>,
    action_runner: ActionRunner,
    /// Knows which timers have a task: with it `start` also schedules a timer
    /// that has none. `None` where only the repository is at hand (tests).
    manager: Option<Arc<UnitManager>>,
}

impl TimersController {
    pub fn new(repo: Arc<dyn UnitRepository>, action_runner: ActionRunner) -> Self {
        Self {
            repo,
            action_runner,
            manager: None,
        }
    }

    /// Lets `start` schedule a timer that is not scheduled (`Autostart=no`).
    pub fn with_manager(mut self, manager: Arc<UnitManager>) -> Self {
        self.manager = Some(manager);
        self
    }

    fn map_timer_status(
        name: String,
        state: TimerRuntimeState,
        next_run: Option<DateTime<Utc>>,
        last_run: Option<DateTime<Utc>>,
        target_service: String,
    ) -> TimerStatusDto {
        TimerStatusDto {
            name,
            state,
            next_run,
            last_run,
            target_service,
            enabled: None,
        }
    }

    pub async fn list_timers(&self) -> ApiResult<Vec<UnitName>> {
        self.repo.list_timers().await.map_err(ApiError::internal)
    }

    pub async fn timer_status(&self, name: &str, now: DateTime<Utc>) -> ApiResult<TimerStatusDto> {
        let name = unit_name(name, ".timer")?;
        let state = self
            .repo
            .timer_state(&name)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::NotFound {
                kind: UnitKind::Timer,
                name: name.to_string(),
            })?;
        let next = self
            .repo
            .next_timer_run(&name, now)
            .await
            .map_err(ApiError::internal)?;
        let target = self
            .repo
            .timer_target_service(&name)
            .await
            .map_err(ApiError::internal)?
            .unwrap_or_else(|| format!("{}.service", name));
        let history = self
            .repo
            .get_timer_history(&name)
            .await
            .map_err(ApiError::internal)?;
        // The last run that was started: a skipped firing is not one.
        let last_run = history
            .iter()
            .rev()
            .find(|r| r.outcome() == TimerRunOutcome::Started)
            .map(|r| r.fired_at);
        // "Enabled" is what `enable`/`disable` write into the unit file.
        let enabled = self
            .repo
            .get_timer(&name)
            .await
            .map_err(ApiError::internal)?
            .and_then(|t| t.timer.autostart)
            .unwrap_or(true);

        let mut status = Self::map_timer_status(name.to_string(), state, next, last_run, target);
        status.enabled = Some(enabled);
        Ok(status)
    }

    pub async fn list_timer_statuses(&self, now: DateTime<Utc>) -> ApiResult<Vec<TimerStatusDto>> {
        let list = self
            .repo
            .list_timer_statuses(now)
            .await
            .map_err(ApiError::internal)?;
        Ok(list
            .into_iter()
            .map(|t| {
                Self::map_timer_status(t.name, t.state, t.next_run, t.last_run, t.target_service)
            })
            .collect())
    }

    /// Starts the timer: sets its state and gives it a task, so that it fires.
    pub async fn start_timer(&self, name: &str) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".timer")?;
        let repo = self.repo.clone();
        let manager = self.manager.clone();
        self.action_runner
            .run("start_timer enqueued", move || async move {
                activate_timer(&repo, &manager, &name).await
            })
            .await
    }

    pub async fn stop_timer(&self, name: &str) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".timer")?;
        let repo = self.repo.clone();
        self.action_runner
            .run("stop_timer enqueued", move || async move {
                repo.stop_timer(&name).await
            })
            .await
    }

    /// Writes `Autostart=` into the unit file of the timer and reloads the
    /// repository. The change reaches the running timer with the next
    /// `daemon-reload`.
    async fn set_autostart(&self, name: &str, enabled: bool) -> ApiResult<()> {
        let unit_file = format!("{}.timer", name);
        self.repo
            .set_unit_autostart(&unit_file, enabled)
            .await
            .map_err(|e| unit_file_error(e, UnitKind::Timer, name))?;

        // Refresh repository to pick up the change
        self.repo.refresh().await.map_err(ApiError::internal)?;
        Ok(())
    }

    /// Enable a timer: set `Autostart=yes` on disk, optionally start it now.
    ///
    /// Without the unit file `enable` only started the timer with `--now` and did
    /// nothing otherwise, and `is-enabled` reported every timer as enabled.
    pub async fn enable_timer(&self, name: &str, opts: EnableTimerOptions) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".timer")?;
        self.set_autostart(&name, true).await?;

        let repo = self.repo.clone();
        let manager = self.manager.clone();
        self.action_runner
            .run("enable enqueued", move || async move {
                if opts.now {
                    activate_timer(&repo, &manager, &name).await?;
                }
                Ok(())
            })
            .await
    }

    pub async fn disable_timer(
        &self,
        name: &str,
        opts: DisableTimerOptions,
    ) -> ApiResult<ActionAck> {
        let name = unit_name(name, ".timer")?;
        self.set_autostart(&name, false).await?;

        let repo = self.repo.clone();
        self.action_runner
            .run("disable enqueued", move || async move {
                if opts.now {
                    repo.stop_timer(&name).await?;
                }
                Ok(())
            })
            .await
    }

    pub async fn timer_history(&self, name: &str) -> ApiResult<Vec<TimerRunRecordDto>> {
        let name = unit_name(name, ".timer")?;
        let history = self
            .repo
            .get_timer_history(&name)
            .await
            .map_err(ApiError::internal)?;
        Ok(history
            .into_iter()
            .map(|r| {
                let outcome = r.outcome();
                TimerRunRecordDto {
                    timer_name: r.timer_name,
                    service_name: r.service_name,
                    fired_at: r.fired_at,
                    success: r.success,
                    error: r.error,
                    outcome: Some(outcome),
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::cgroup::Cgroup;
    use crate::config::service::Service;
    use crate::config::timer::Timer;
    use crate::http::controllers::action_runner::ActionRegistry;
    use crate::orchestration::TimeProvider;
    use crate::repository::{ServiceStartPromise, TimerStatus};
    use async_trait::async_trait;

    #[derive(Clone)]
    struct DummyRepo;

    #[async_trait]
    impl UnitRepository for DummyRepo {
        async fn refresh(&self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn list_services(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec![])
        }
        async fn get_service(&self, _name: &str) -> anyhow::Result<Option<Service>> {
            Ok(None)
        }
        async fn list_timers(&self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["backup".into()])
        }
        async fn get_timer(&self, _name: &str) -> anyhow::Result<Option<Timer>> {
            Ok(None)
        }
        async fn timer_target_service(&self, _timer_name: &str) -> anyhow::Result<Option<String>> {
            Ok(Some("backup.service".into()))
        }
        async fn timer_state(
            &self,
            _timer_name: &str,
        ) -> anyhow::Result<Option<TimerRuntimeState>> {
            Ok(Some(TimerRuntimeState::Started))
        }
        async fn start_timer(&self, _timer_name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn stop_timer(&self, _timer_name: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn next_timer_run(
            &self,
            _timer_name: &str,
            _now: DateTime<Utc>,
        ) -> anyhow::Result<Option<DateTime<Utc>>> {
            Ok(None)
        }
        async fn promises(&self, _now: DateTime<Utc>) -> anyhow::Result<Vec<ServiceStartPromise>> {
            Ok(vec![])
        }
        async fn list_timer_statuses(
            &self,
            _now: DateTime<Utc>,
        ) -> anyhow::Result<Vec<TimerStatus>> {
            Ok(vec![])
        }
        async fn list_cgroups(&self) -> anyhow::Result<Vec<(String, Cgroup)>> {
            Ok(vec![])
        }
        async fn get_unit_config(&self, _name: &str) -> anyhow::Result<Option<String>> {
            Ok(None)
        }
    }

    #[derive(Clone)]
    struct FixedTime;
    impl TimeProvider for FixedTime {
        fn now_utc(&self) -> DateTime<Utc> {
            Utc::now()
        }
        fn started_at(&self) -> DateTime<Utc> {
            Utc::now()
        }
    }

    #[tokio::test]
    async fn should_list_timers() {
        let repo: Arc<dyn UnitRepository> = Arc::new(DummyRepo);
        let time = Arc::new(FixedTime);
        let runner = ActionRunner::new(ActionRegistry::new(), time);
        let controller = TimersController::new(repo, runner);

        let timers = controller.list_timers().await.unwrap();
        assert_eq!(timers, vec!["backup"]);
    }

    #[tokio::test]
    async fn should_reject_a_name_that_is_not_a_unit_name() {
        // axum decodes `%2F` into `/`: the router alone lets a path through as
        // the name of a unit.
        let repo: Arc<dyn UnitRepository> = Arc::new(DummyRepo);
        let time = Arc::new(FixedTime);
        let runner = ActionRunner::new(ActionRegistry::new(), time.clone());
        let controller = TimersController::new(repo, runner);

        for name in ["../x", "..", "", "a/b"] {
            let err = controller
                .timer_status(name, time.now_utc())
                .await
                .expect_err(name);
            assert!(
                matches!(err, ApiError::InvalidRequest { .. }),
                "{name:?}: {err}"
            );
            let err = controller.start_timer(name).await.expect_err(name);
            assert!(matches!(err, ApiError::InvalidRequest { .. }), "{name:?}");
        }
    }

    #[tokio::test]
    async fn should_get_timer_status() {
        let repo: Arc<dyn UnitRepository> = Arc::new(DummyRepo);
        let time = Arc::new(FixedTime);
        let runner = ActionRunner::new(ActionRegistry::new(), time.clone());
        let controller = TimersController::new(repo, runner);

        let status = controller
            .timer_status("backup", time.now_utc())
            .await
            .unwrap();
        assert_eq!(status.name, "backup");
        assert_eq!(status.state, TimerRuntimeState::Started);
    }
}
