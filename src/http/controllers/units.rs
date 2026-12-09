use std::sync::Arc;

use crate::common::human::human_bytes;
use crate::common::metrics::MetricsProvider;
use crate::common::unit_name::unit_file_stem;
use crate::http::controllers::action_runner::ActionRunner;
use crate::http::controllers::services::ServicesController;
use crate::http::dto::{ActionAck, ApiError, ApiResult, UnitConfigText, UnitKind, UnitListItem};
use crate::orchestration::UnitManager;
use crate::repository::TimerRuntimeState;

/// Controller for working with units (services + timers + cgroups) as a unified list
#[derive(Clone)]
pub struct UnitsController {
    manager: Arc<UnitManager>,
    metrics: Arc<MetricsProvider>,
    action_runner: ActionRunner,
    services_ctrl: ServicesController,
}

impl UnitsController {
    pub fn new(
        manager: Arc<UnitManager>,
        metrics: Arc<MetricsProvider>,
        action_runner: ActionRunner,
        services_ctrl: ServicesController,
    ) -> Self {
        Self {
            manager,
            metrics,
            action_runner,
            services_ctrl,
        }
    }

    pub async fn list_units(&self) -> ApiResult<Vec<UnitListItem>> {
        let mut items = Vec::new();
        let now = chrono::Utc::now();

        // Get state map for services
        let service_state_map = self.services_ctrl.get_service_state_map().await?;

        // Services
        let svcs = self
            .manager
            .repo()
            .list_services()
            .await
            .map_err(ApiError::internal)?;
        for name in svcs {
            let state = service_state_map
                .get(&name)
                .cloned()
                .unwrap_or_else(|| "Unknown".to_string());

            let mut active_at = None;
            // Get metrics if PID exists
            let mut summary: Option<String> = None;
            if let Ok(st) = self.manager.supervisor().status(&name) {
                // For running services show running_since, for stopped - show down_since (last run time)
                active_at = st.running_since.or(st.down_since);
                if let Some(pid) = st.pid {
                    let (anon, file, _ticks, cpu) = self.metrics.get_process_metrics(pid).await;
                    summary = Some(format!(
                        "cpu: {:.0}%, mem: {}/{}",
                        cpu,
                        human_bytes(anon),
                        human_bytes(file)
                    ));
                }
            }

            items.push(UnitListItem {
                name,
                kind: UnitKind::Service,
                state,
                active_at,
                summary,
                metrics: None,
            });
        }

        // Timers
        let timers = self
            .manager
            .repo()
            .list_timers()
            .await
            .map_err(ApiError::internal)?;
        for name in timers {
            let state = self
                .manager
                .repo()
                .timer_state(&name)
                .await
                .map_err(ApiError::internal)?
                .unwrap_or(TimerRuntimeState::Stopped)
                .to_string();

            let next_run = self
                .manager
                .repo()
                .next_timer_run(&name, now)
                .await
                .map_err(ApiError::internal)?;

            items.push(UnitListItem {
                name,
                kind: UnitKind::Timer,
                state,
                active_at: next_run,
                summary: None,
                metrics: None,
            });
        }

        // Cgroups
        let cgroups = self
            .manager
            .repo()
            .list_cgroups()
            .await
            .map_err(ApiError::internal)?;
        for (name, cfg) in cgroups {
            let applied_at = self
                .manager
                .repo()
                .get_cgroup_applied_at(&name)
                .await
                .map_err(ApiError::internal)?;

            if let Some(path) = cfg.path.as_ref() {
                let path_str = path.display().to_string();
                let (metrics, summary) = self.metrics.get_cgroup_metrics(&path_str).await;
                items.push(UnitListItem {
                    name,
                    kind: UnitKind::Cgroup,
                    state: "Loaded".to_string(),
                    active_at: applied_at,
                    summary: Some(summary),
                    metrics: Some(metrics),
                });
            } else {
                items.push(UnitListItem {
                    name,
                    kind: UnitKind::Cgroup,
                    state: "Loaded".to_string(),
                    active_at: applied_at,
                    summary: None,
                    metrics: None,
                });
            }
        }

        // Unit files that could not be loaded. Units that keep their last valid
        // configuration are already listed above with their live state.
        let load_errors = self
            .manager
            .repo()
            .load_errors()
            .await
            .map_err(ApiError::internal)?;
        for err in load_errors {
            if let Some(item) = items.iter_mut().find(|item| item.name == err.name) {
                item.summary = Some(format!(
                    "CONFIG ERROR, last loaded configuration kept: {}",
                    err.error
                ));
                continue;
            }
            items.push(UnitListItem {
                name: err.name,
                kind: match err.kind {
                    "timer" => UnitKind::Timer,
                    "cgroup" => UnitKind::Cgroup,
                    _ => UnitKind::Service,
                },
                state: "Failed".to_string(),
                active_at: None,
                summary: Some(err.error),
                metrics: None,
            });
        }

        Ok(items)
    }

    pub async fn get_unit_config(&self, name: &str) -> ApiResult<UnitConfigText> {
        // `name` keeps its suffix here (`nginx.service`). It is used as a file
        // name, so a path like `../x` is rejected before anything is read.
        let name = name.trim();
        let kind = if name.ends_with(".timer") {
            UnitKind::Timer
        } else {
            UnitKind::Service
        };
        unit_file_stem(name).map_err(|message| ApiError::InvalidRequest { message })?;

        let content = self
            .manager
            .repo()
            .get_unit_config(name)
            .await
            .map_err(ApiError::internal)?
            .ok_or_else(|| ApiError::NotFound {
                kind: UnitKind::Service, // Default to service for error reporting
                name: name.to_string(),
            })?;

        Ok(UnitConfigText {
            name: name.to_string(),
            kind,
            source_path: None,
            etag: None,
            content_type: "text/plain".into(),
            body: content,
        })
    }

    pub async fn reload_units(&self) -> ApiResult<ActionAck> {
        let manager = self.manager.clone();
        self.action_runner
            .run("reload enqueued", move || async move {
                let result = manager.sync().await?;
                tracing::info!(
                    added = result.added,
                    removed = result.removed,
                    changed = result.changed,
                    cgroups_applied = result.cgroups_applied,
                    cgroups_failed = result.cgroups_failed,
                    "units reload completed"
                );
                let mut problems: Vec<String> = Vec::new();
                if !result.load_errors.is_empty() {
                    let details: Vec<String> = result
                        .load_errors
                        .iter()
                        .map(|e| {
                            let kept = if e.previous_kept {
                                " (last loaded configuration kept)"
                            } else {
                                ""
                            };
                            format!("{}: {}{}", e.path.display(), e.error, kept)
                        })
                        .collect();
                    problems.push(format!(
                        "{} unit file(s) could not be loaded: {}",
                        details.len(),
                        details.join("; ")
                    ));
                }
                if !result.apply_errors.is_empty() {
                    problems.push(format!(
                        "{} change(s) could not be applied (retried on the next reload): {}",
                        result.apply_errors.len(),
                        result.apply_errors.join("; ")
                    ));
                }
                if problems.is_empty() {
                    Ok(())
                } else {
                    // Everything else was applied, but the operator has to learn
                    // that something was rejected.
                    Err(anyhow::anyhow!(
                        "daemon-reload completed with problems: {}",
                        problems.join(". ")
                    ))
                }
            })
            .await
    }
}
