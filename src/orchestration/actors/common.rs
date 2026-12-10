use chrono::TimeDelta;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tracing::{debug, error, info, instrument, trace, warn};

use crate::log_collector::prefix_sink::DynamicPrefixContext;

/// Grace period for the log collector to flush remaining data after child exits.
/// If pipes are still held open by grandchild processes after this period, the
/// log collector task is forcefully aborted.
pub(crate) const LOG_COLLECTOR_GRACE_PERIOD: Duration = Duration::from_secs(5);

use anyhow::Result;
use tokio::task::JoinHandle;

use crate::common::cmdline::{expand_env_vars, parse_command_line};
use crate::config::service::{
    KillMode, RestartPolicy, ServiceSection, ServiceType, parse_env_file,
};
#[cfg(unix)]
use crate::config::service::{resolve_group_to_gid, resolve_user_info};
use crate::log_collector::LogConfig;
use crate::log_collector::service::spawn_with_logging;
use crate::orchestration::actors::core::ServiceActorCore;
use crate::orchestration::domain::{ServiceEvent, ServiceState};
use crate::orchestration::process::runner::{
    ChildHandle, ExitStatus, ProcessRunner, ProcessSignal, SpawnSpec, StdioMode,
};

/// Internal actor messages (not exposed outside).
/// Used by both SimpleServiceActor and ForkingServiceActor.
pub enum InternalMsg {
    SpawnOk {
        child: Box<dyn ChildHandle>,
        log_handle: Option<JoinHandle<Result<()>>>,
        dynamic_ctx: Option<Arc<DynamicPrefixContext>>,
    },
    /// ExecStart completed successfully for forking service (no child handle needed).
    /// Contains the process group ID (PGID) for tracking when PIDFile is not configured.
    ExecStartOk {
        pgid: Option<i32>,
    },
    ExecStartPreOk,
    ExecStartPreErr {
        error: String,
    },
    SpawnErr {
        error: String,
    },
}

/// Build a SpawnSpec from ServiceSection.
/// Pure function: no I/O, except resolving user/group via system DBs (on Unix) if needed.
///
/// # Arguments
/// * `service` - Service configuration section
/// * `exec_start` - The command to execute (ExecStart, ExecStartPre, etc.)
/// * `runtime_env` - Runtime environment variables (LAST_PID, PGID, MAINPID) that should have
///   highest priority and be available for variable expansion in exec_start
pub fn mk_spawn_spec(
    service: &ServiceSection,
    exec_start: &str,
    runtime_env: &BTreeMap<String, String>,
) -> Result<SpawnSpec> {
    // Environment files first (lowest priority)
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    for (optional, path) in &service.environment_files {
        match parse_env_file(path) {
            Ok(vars) => {
                for (k, v) in vars {
                    env.insert(k, v);
                }
            }
            Err(e) => {
                if !optional {
                    return Err(e);
                }
            }
        }
    }

    // Then env from pairs (KEY, VAL) - Environment has higher priority than EnvironmentFile
    for (k, v) in &service.environment {
        env.insert(k.clone(), v.clone());
    }

    // uid/gid may be resolved at config time or here (numeric or names)
    // Also set HOME environment variable based on user's home directory
    // We need user_home_dir for expanding ~ in WorkingDirectory
    #[cfg(unix)]
    let (user, user_home_dir): (Option<u32>, Option<PathBuf>) = match &service.user {
        Some(u) if !u.is_empty() => {
            let user_info = resolve_user_info(u)?;
            // Set HOME if not already set in environment and home_dir is not empty
            if !env.contains_key("HOME") && !user_info.home_dir.as_os_str().is_empty() {
                env.insert(
                    "HOME".to_string(),
                    user_info.home_dir.to_string_lossy().to_string(),
                );
            }
            let home = if user_info.home_dir.as_os_str().is_empty() {
                None
            } else {
                Some(user_info.home_dir)
            };
            (Some(user_info.uid), home)
        }
        _ => (None, None),
    };
    #[cfg(not(unix))]
    let (user, user_home_dir): (Option<u32>, Option<PathBuf>) = (None, None);
    #[cfg(unix)]
    let group = match &service.group {
        Some(g) if !g.is_empty() => Some(resolve_group_to_gid(g)?),
        _ => None,
    };
    #[cfg(not(unix))]
    let group = None;

    // Runtime env added LAST (highest priority) - overrides everything including Environment
    // This ensures LAST_PID, PGID, MAINPID cannot be overwritten by user config
    for (k, v) in runtime_env {
        env.insert(k.clone(), v.clone());
    }

    // Expand environment variables in exec_start before parsing
    // This matches systemd behavior where $VAR and ${VAR} are substituted
    // Now runtime_env variables (LAST_PID, PGID, MAINPID) are available for expansion
    let exec_start_expanded = expand_env_vars(exec_start, &env);

    // Parse exec_start via a common parser that supports quotes/escaping
    let argv: Vec<String> = if exec_start_expanded.is_empty() {
        Vec::new()
    } else {
        parse_command_line(&exec_start_expanded)?
    };

    // Expand ~ in WorkingDirectory to user's home directory
    // If User is specified, use their home directory; otherwise use $HOME from environment
    let working_directory = service.working_directory.as_ref().map(|wd| {
        if wd.to_string_lossy() == "~" {
            // First try user's home directory (if User is specified)
            if let Some(ref home) = user_home_dir {
                return home.clone();
            }
            // Fallback to $HOME environment variable
            match std::env::var("HOME") {
                Ok(home) => PathBuf::from(home),
                Err(_) => wd.clone(),
            }
        } else {
            wd.clone()
        }
    });

    // Use service-specific cgroup path if provided, otherwise use default runr cgroup
    // (only on Linux when running as PID 1 with cgroup v2 setup)
    #[cfg(target_os = "linux")]
    let cgroup_pids_file = service.cgroup_procs_path.clone().or_else(|| {
        if crate::cgroup::pid1::is_pid_one() {
            let cgroup_root = crate::common::env::get_cgroup_v2_root();
            let cgroup_procs_path = cgroup_root.join("runr/cgroup.procs");
            if cgroup_procs_path.exists() {
                Some(cgroup_procs_path)
            } else {
                warn!(
                    path = %cgroup_procs_path.display(),
                    "running as PID 1 but cgroup setup appears incomplete: file does not exist"
                );
                None
            }
        } else {
            None
        }
    });
    #[cfg(not(target_os = "linux"))]
    let cgroup_pids_file = service.cgroup_procs_path.clone();

    Ok(SpawnSpec {
        argv,
        working_directory,
        env,
        new_process_group: true,
        // Without a log sink nobody drains pipes: a child writing more than the pipe
        // buffer (64 KiB on Linux) would block in write(2) forever. The logging
        // layer switches to `Piped` itself when it attaches a collector.
        stdout: StdioMode::Inherit,
        stderr: StdioMode::Inherit,
        user,
        group,
        limit_nofile: service.limit_nofile,
        nice: service.nice,
        capability_bounding_set: service.capability_bounding_set.clone(),
        cgroup_pids_file,
        detached: false,
    })
}

/// Check if a process with given PID is alive.
/// Returns true if the process exists (even if we don't have permission to signal it).
#[cfg(unix)]
pub fn is_process_alive(pid: i32) -> bool {
    // kill(pid, 0) returns 0 if process exists and we have permission to signal it.
    // If it returns -1, we check errno: ESRCH means it doesn't exist, EPERM means it exists but we can't signal it.
    // SAFETY: kill with signal 0 is safe - it only checks if process exists
    unsafe {
        let res = libc::kill(pid, 0);
        res == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(not(unix))]
pub fn is_process_alive(_pid: i32) -> bool {
    // On non-Unix platforms, we cannot check process liveness this way
    false
}

/// Send a signal to a process by PID.
#[cfg(unix)]
pub fn signal_process(pid: i32, signal: i32) -> Result<()> {
    // SAFETY: sending signals is a standard Unix operation
    let result = unsafe { libc::kill(pid, signal) };
    if result == 0 {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "Failed to send signal {} to process {}: {}",
            signal,
            pid,
            std::io::Error::last_os_error()
        ))
    }
}

#[cfg(not(unix))]
pub fn signal_process(_pid: i32, _signal: i32) -> Result<()> {
    Err(anyhow::anyhow!(
        "signal_process not supported on this platform"
    ))
}

/// Cleanup helper for child process and log handle.
/// Kills the child process (if present) and awaits the log handle (if present).
/// This is a common pattern used in both SimpleServiceActor and ForkingServiceActor.
pub async fn cleanup_child_and_log(
    child: &mut Option<Box<dyn ChildHandle>>,
    log_handle: &mut Option<JoinHandle<Result<()>>>,
) {
    cleanup_child_and_log_with_kill_mode(child, log_handle, KillMode::ControlGroup).await
}

pub async fn cleanup_child_and_log_with_kill_mode(
    child: &mut Option<Box<dyn ChildHandle>>,
    log_handle: &mut Option<JoinHandle<Result<()>>>,
    kill_mode: KillMode,
) {
    if let Some(mut c) = child.take() {
        match kill_mode {
            KillMode::Process => {
                let _ = c.signal(ProcessSignal::Kill);
            }
            _ => {
                let _ = c.signal_group(ProcessSignal::Kill);
            }
        }
        let _ = c.wait().await;
    }
    if let Some(h) = log_handle.take() {
        let abort = h.abort_handle();
        if tokio::time::timeout(LOG_COLLECTOR_GRACE_PERIOD, h)
            .await
            .is_err()
        {
            warn!("log collector did not finish within grace period after child exit, aborting");
            abort.abort();
        }
    }
}

/// Runs ExecStartPre command with timeout.
/// This is a common pattern used in both SimpleServiceActor and ForkingServiceActor.
///
/// Spawns the command asynchronously and sends the result via the provided channel:
/// - `InternalMsg::ExecStartPreOk` if the command succeeds (or fails but ignore_err is true)
/// - `InternalMsg::ExecStartPreErr` if the command fails and ignore_err is false
pub async fn run_exec_start_pre(
    spec: SpawnSpec,
    runner: Arc<dyn ProcessRunner>,
    tx: tokio::sync::mpsc::Sender<InternalMsg>,
    timeout: Duration,
    ignore_err: bool,
) {
    match runner.spawn(spec) {
        Ok(mut child) => {
            let wait_res = tokio::time::timeout(timeout, child.wait()).await;
            match wait_res {
                // Treat unknown status (ECHILD - already reaped) as success:
                // process completed before we could wait, which is fine for ExecStartPre
                Ok(Ok(status)) if status.success() || status.is_unknown() || ignore_err => {
                    let _ = tx.send(InternalMsg::ExecStartPreOk).await;
                }
                Ok(Ok(status)) => {
                    let _ = tx
                        .send(InternalMsg::ExecStartPreErr {
                            error: format!("ExecStartPre failed with status: {}", status),
                        })
                        .await;
                }
                Ok(Err(e)) => {
                    if ignore_err {
                        let _ = tx.send(InternalMsg::ExecStartPreOk).await;
                    } else {
                        let _ = tx
                            .send(InternalMsg::ExecStartPreErr {
                                error: format!("ExecStartPre wait failed: {}", e),
                            })
                            .await;
                    }
                }
                Err(_) => {
                    let _ = child.signal_group(ProcessSignal::Kill);
                    let _ = child.wait().await;
                    let _ = tx
                        .send(InternalMsg::ExecStartPreErr {
                            error: "ExecStartPre timed out".to_string(),
                        })
                        .await;
                }
            }
        }
        Err(e) => {
            if ignore_err {
                let _ = tx.send(InternalMsg::ExecStartPreOk).await;
            } else {
                let _ = tx
                    .send(InternalMsg::ExecStartPreErr {
                        error: format!("ExecStartPre spawn failed: {}", e),
                    })
                    .await;
            }
        }
    }
}

/// Spawns ExecStart for forking service with timeout.
///
/// For forking services, we wait for the process to exit (it should fork and exit quickly).
/// Sends InternalMsg::ExecStartOk on success (with PGID), InternalMsg::SpawnErr on failure.
/// The PGID is the PID of the initial process, which becomes the process group leader.
#[instrument(skip(runner, tx, log_cfg))]
pub async fn spawn_forking_exec_start(
    spec: SpawnSpec,
    runner: Arc<dyn ProcessRunner>,
    tx: tokio::sync::mpsc::Sender<InternalMsg>,
    timeout: Duration,
    has_pid_file: bool,
    log_cfg: Option<LogConfig>,
) {
    match spawn_with_logging(runner.as_ref(), spec, log_cfg).await {
        Ok((mut child, log_handle, dynamic_ctx)) => {
            // Get the PID of the initial process - this is also the PGID (process group leader)
            let pgid = Some(child.pid());

            // We send SpawnOk with a clone of the child handle immediately.
            // This ensures that the actor has a reference to the process group.
            // For forking services, the original ChildHandle will be dropped after ExecStart exits.
            let clone = child.clone_box();
            let _ = tx
                .send(InternalMsg::SpawnOk {
                    child: clone,
                    log_handle: None,
                    dynamic_ctx: dynamic_ctx.clone(),
                })
                .await;

            // If we don't have a PIDFile, we can transition to Running as soon as the process group has any processes.
            // Since child.pid() is definitely alive right now, we can notify the actor immediately if no PIDFile is expected.
            if !has_pid_file {
                trace!(service=?pgid, "No PIDFile, sending ExecStartOk immediately");
                let _ = tx.send(InternalMsg::ExecStartOk { pgid }).await;
            }

            // For forking services, we wait for the initial process to exit
            let wait_res = tokio::time::timeout(timeout, child.wait()).await;
            match wait_res {
                // Treat unknown status (ECHILD - already reaped) as success:
                // forking process exited before we could wait, which is expected behavior
                Ok(Ok(status)) if status.success() || status.is_unknown() => {
                    // ExecStart exited successfully, signal that we can now poll PID file (if any).
                    // We send the log_handle so the actor can keep the LogCollector alive.
                    // We also MUST forget the child if it's not a clone to avoid killing the process group on drop
                    // if it was configured to kill-on-drop (though we modified RealChildHandle's drop).
                    // Actually, wait() already reaped the initial process.
                    let _ = tx
                        .send(InternalMsg::SpawnOk {
                            child,
                            log_handle,
                            dynamic_ctx,
                        })
                        .await;
                    let _ = tx.send(InternalMsg::ExecStartOk { pgid }).await;
                }
                Ok(Ok(status)) => {
                    let _ = tx
                        .send(InternalMsg::SpawnErr {
                            error: format!("ExecStart failed with status: {}", status),
                        })
                        .await;
                }
                Ok(Err(e)) => {
                    let _ = tx
                        .send(InternalMsg::SpawnErr {
                            error: format!("ExecStart wait failed: {}", e),
                        })
                        .await;
                }
                Err(_) => {
                    let _ = child.signal_group(ProcessSignal::Kill);
                    let _ = child.wait().await;
                    let _ = tx
                        .send(InternalMsg::SpawnErr {
                            error: "ExecStart timed out".to_string(),
                        })
                        .await;
                }
            }
        }
        Err(e) => {
            let _ = tx
                .send(InternalMsg::SpawnErr {
                    error: format!("ExecStart spawn failed: {}", e),
                })
                .await;
        }
    }
}

/// Result of computing restart decision based on policy and exit status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartDecision {
    /// Whether the service should be restarted.
    pub should_restart: bool,
    /// The new state to transition to.
    pub new_state: ServiceState,
    /// Whether a system halt was requested (for Restart=halt policy).
    pub halt_requested: bool,
}

/// Compute restart decision based on restart policy and exit status.
///
/// This is a pure function that encapsulates the restart logic used by both
/// SimpleServiceActor and ForkingServiceActor.
///
/// An *unknown* exit status (neither code nor signal known: the daemon was not a
/// waitable child, or an adopted survivor died) proves neither a clean exit nor
/// a crash. It is treated as a failure for `on-failure` (a disappeared daemon has
/// to be brought back) and never triggers `halt`.
///
/// # Arguments
/// * `policy` - The restart policy configured for the service
/// * `status` - The exit status of the process
/// * `is_oneshot` - Whether this is a oneshot service (ignores restart policy)
pub fn compute_restart_decision(
    policy: &RestartPolicy,
    status: &ExitStatus,
    is_oneshot: bool,
) -> RestartDecision {
    // For Type=oneshot — ignore restart policy: transition to Stopped (if success) or Failed (if failure)
    if is_oneshot {
        let is_failure = status.code != Some(0);
        return RestartDecision {
            should_restart: false,
            new_state: if is_failure {
                ServiceState::Failed
            } else {
                ServiceState::Stopped
            },
            halt_requested: false,
        };
    }

    let unknown = status.is_unknown();

    match policy {
        RestartPolicy::No => {
            let is_failure = status.code != Some(0);
            RestartDecision {
                should_restart: false,
                new_state: if is_failure {
                    ServiceState::Failed
                } else {
                    ServiceState::Stopped
                },
                halt_requested: false,
            }
        }
        RestartPolicy::Always => RestartDecision {
            should_restart: true,
            new_state: ServiceState::Backoff,
            halt_requested: false,
        },
        RestartPolicy::OnFailure => {
            if unknown {
                return RestartDecision {
                    should_restart: true,
                    new_state: ServiceState::Backoff,
                    halt_requested: false,
                };
            }
            // systemd on-failure:
            // - exit code is non-zero
            // - terminated by signal (excluding SIGHUP, SIGINT, SIGTERM, SIGPIPE)
            let should_restart = if let Some(code) = status.code {
                code != 0
            } else if let Some(sig) = status.signal {
                // SIGHUP(1), SIGINT(2), SIGTERM(15), SIGPIPE(13)
                !matches!(sig, 1 | 2 | 15 | 13)
            } else {
                false
            };

            if should_restart {
                RestartDecision {
                    should_restart: true,
                    new_state: ServiceState::Backoff,
                    halt_requested: false,
                }
            } else if status.code == Some(0) {
                RestartDecision {
                    should_restart: false,
                    new_state: ServiceState::Stopped,
                    halt_requested: false,
                }
            } else {
                // Killed by a signal (HUP, INT, TERM, PIPE) or something else non-restartable
                RestartDecision {
                    should_restart: false,
                    new_state: ServiceState::Failed,
                    halt_requested: false,
                }
            }
        }
        RestartPolicy::Halt => {
            if unknown {
                // Tearing down the whole container must never be based on a guess.
                return RestartDecision {
                    should_restart: false,
                    new_state: ServiceState::Failed,
                    halt_requested: false,
                };
            }
            // Check if this is an actual crash (non-zero exit or killed by signal)
            let is_crash = status.code != Some(0) || status.signal.is_some();
            if is_crash {
                RestartDecision {
                    should_restart: false,
                    new_state: ServiceState::Failed,
                    halt_requested: true,
                }
            } else {
                // Normal exit (code 0) - transition to Stopped for forking, restart for simple
                // Note: The caller decides whether to restart based on service type
                RestartDecision {
                    should_restart: false,
                    new_state: ServiceState::Stopped,
                    halt_requested: false,
                }
            }
        }
    }
}

/// What to do when a service fails to start (ExecStartPre or ExecStart failure,
/// spawn error, PID file timeout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartFailureAction {
    /// Stay in `Failed` until a manual start or a config reload.
    Failed,
    /// Restart after `RestartSec`.
    Restart,
    /// `Restart=halt`: a critical service that cannot start needs a fresh node.
    Halt,
}

/// Applies the restart policy to a failed start.
///
/// The restart policy of a `Type=oneshot` service is ignored: oneshots are never
/// restarted automatically, they end up in `Failed`.
pub fn start_failure_action(policy: &RestartPolicy, is_oneshot: bool) -> StartFailureAction {
    if is_oneshot {
        return StartFailureAction::Failed;
    }
    match policy {
        RestartPolicy::No => StartFailureAction::Failed,
        RestartPolicy::Always | RestartPolicy::OnFailure => StartFailureAction::Restart,
        RestartPolicy::Halt => StartFailureAction::Halt,
    }
}

/// Timer that wakes the actor loop when a delayed automatic restart is due.
///
/// The restart is a branch of the actor's `select!` loop, so commands (Stop,
/// Shutdown, ...) keep being processed while the service waits in `Backoff`.
pub type RestartTimer = Option<Pin<Box<tokio::time::Sleep>>>;

/// Moves the service to `Backoff` and schedules an automatic restart after `RestartSec`.
pub fn schedule_restart(core: &mut ServiceActorCore, timer: &mut RestartTimer, reason: &str) {
    let after = core.restart_sec;
    core.restarts = core.restarts.saturating_add(1);
    core.next_restart_at =
        Some(core.time.now_utc() + TimeDelta::milliseconds(after.as_millis() as i64));
    core.publish_state(ServiceState::Backoff);
    let _ = core.event_tx.try_send(ServiceEvent::RestartScheduled {
        name: core.name.clone(),
        after_ms: after.as_millis() as u64,
    });
    *timer = Some(Box::pin(tokio::time::sleep(after)));
    info!(
        service = %core.name,
        restarts = core.restarts,
        after = ?after,
        policy = ?core.restart_policy,
        reason,
        "restart scheduled"
    );
}

/// Cancels a pending automatic restart, if any. Returns whether one was pending.
pub fn cancel_restart(core: &mut ServiceActorCore, timer: &mut RestartTimer) -> bool {
    let was_pending = timer.take().is_some();
    core.next_restart_at = None;
    was_pending
}

/// Publishes a failed start and applies the restart policy to it.
pub async fn apply_start_failure(
    core: &mut ServiceActorCore,
    timer: &mut RestartTimer,
    error: String,
) {
    let is_oneshot = matches!(core.service.r#type, ServiceType::Oneshot);
    error!(service = %core.name, error = %error, "start failed");
    let _ = core
        .event_tx
        .send(ServiceEvent::Failed {
            name: core.name.clone(),
            error,
        })
        .await;
    match start_failure_action(&core.restart_policy, is_oneshot) {
        StartFailureAction::Failed => core.publish_state(ServiceState::Failed),
        StartFailureAction::Restart => schedule_restart(core, timer, "start failed"),
        StartFailureAction::Halt => {
            core.publish_state(ServiceState::Failed);
            let _ = core
                .event_tx
                .send(ServiceEvent::HaltRequested {
                    name: core.name.clone(),
                    status: ExitStatus {
                        code: Some(1),
                        signal: None,
                    },
                })
                .await;
        }
    }
}

/// Whether at least one process still belongs to process group `pgid`.
/// `kill(-pgid, 0)` answers `ESRCH` once the group is empty.
#[cfg(unix)]
pub fn group_has_members(pgid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence and permissions.
    let result = unsafe { libc::kill(-pgid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Waits (at most `budget`) until no process is left in process group `pgid`.
///
/// Used after the main process has already exited during a stop: the rest of the
/// group (workers started by a wrapper, helper processes) may still be shutting
/// down gracefully and must not be SIGKILLed the moment the main process is gone.
/// Returns `true` when the group is empty.
pub async fn wait_for_group_exit(pgid: i32, budget: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if !group_has_members(pgid) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Sends `sig` to process group `pgid` and to the descendants of `leader_pid`
/// that left the group (see `signal_group_escapees`).
pub fn signal_process_group(pgid: i32, leader_pid: i32, sig: i32) {
    // SAFETY: kill(2) only delivers a signal; a negative pid addresses the group.
    unsafe {
        libc::kill(-pgid, sig);
    }
    #[cfg(target_os = "linux")]
    {
        let escapees = crate::common::proc::signal_group_escapees(
            leader_pid,
            pgid,
            sig,
            crate::common::env::get_proc_root(),
        );
        if !escapees.is_empty() {
            info!(pgid, pids = ?escapees, sig, "signalled processes that left the process group");
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = leader_pid;
}

/// Read PID from a PID file.
/// Returns Ok(Some(pid)) if file exists and contains valid PID.
/// Returns Ok(None) if file doesn't exist.
/// Returns Err if file exists but cannot be read or parsed.
pub fn read_pid_file(path: &Path) -> Result<Option<i32>> {
    match std::fs::read_to_string(path) {
        Ok(content) => {
            let trimmed = content.trim();
            if trimmed.is_empty() {
                debug!(file=%path.display(), "PID file is empty");
                return Ok(None);
            }
            let pid: i32 = match trimmed.parse() {
                Ok(p) => p,
                Err(e) => {
                    error!(file=%path.display(), content=trimmed, error=%e, "Failed to parse PID from file");
                    return Err(anyhow::anyhow!(
                        "Invalid PID in file {}: '{}'",
                        path.display(),
                        trimmed
                    ));
                }
            };
            if pid <= 0 {
                return Err(anyhow::anyhow!(
                    "Invalid PID value in file {}: {}",
                    path.display(),
                    pid
                ));
            }
            Ok(Some(pid))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            debug!(file=%path.display(), "PID file not found");
            Ok(None)
        }
        Err(e) => {
            warn!(file=%path.display(), error=%e, "Failed to read PID file");
            Err(anyhow::anyhow!(
                "Failed to read PID file {}: {}",
                path.display(),
                e
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unknown() -> ExitStatus {
        ExitStatus {
            code: None,
            signal: None,
        }
    }

    #[test]
    fn unknown_exit_status_restarts_under_on_failure_but_never_halts() {
        // A disappeared daemon has to be brought back.
        let d = compute_restart_decision(&RestartPolicy::OnFailure, &unknown(), false);
        assert!(d.should_restart);
        assert!(!d.halt_requested);

        // Taking the container down must not be based on a guess.
        let d = compute_restart_decision(&RestartPolicy::Halt, &unknown(), false);
        assert!(!d.should_restart);
        assert!(!d.halt_requested);
        assert_eq!(d.new_state, ServiceState::Failed);

        // Known statuses keep their meaning.
        let d = compute_restart_decision(
            &RestartPolicy::OnFailure,
            &ExitStatus {
                code: Some(0),
                signal: None,
            },
            false,
        );
        assert!(!d.should_restart);
        assert_eq!(d.new_state, ServiceState::Stopped);
        let d = compute_restart_decision(
            &RestartPolicy::Halt,
            &ExitStatus {
                code: Some(1),
                signal: None,
            },
            false,
        );
        assert!(d.halt_requested);
    }

    #[test]
    fn oneshot_never_restarts_on_start_failure() {
        for policy in [
            RestartPolicy::No,
            RestartPolicy::Always,
            RestartPolicy::OnFailure,
            RestartPolicy::Halt,
        ] {
            assert_eq!(
                start_failure_action(&policy, true),
                StartFailureAction::Failed
            );
        }
    }

    #[test]
    fn start_failure_follows_restart_policy() {
        assert_eq!(
            start_failure_action(&RestartPolicy::No, false),
            StartFailureAction::Failed
        );
        assert_eq!(
            start_failure_action(&RestartPolicy::Always, false),
            StartFailureAction::Restart
        );
        assert_eq!(
            start_failure_action(&RestartPolicy::OnFailure, false),
            StartFailureAction::Restart
        );
        assert_eq!(
            start_failure_action(&RestartPolicy::Halt, false),
            StartFailureAction::Halt
        );
    }

    #[test]
    fn should_return_none_when_pid_file_not_exists() {
        let result = read_pid_file(std::path::Path::new("/nonexistent/path/to/pidfile"));
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn should_read_valid_pid_from_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pid");
        std::fs::write(&path, "12345\n").unwrap();

        let result = read_pid_file(&path);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some(12345));
    }

    #[test]
    fn should_read_pid_without_newline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pid");
        std::fs::write(&path, "54321").unwrap();

        let result = read_pid_file(&path);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), Some(54321));
    }

    #[test]
    fn should_return_error_for_invalid_pid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pid");
        std::fs::write(&path, "not_a_number").unwrap();

        let result = read_pid_file(&path);
        assert!(result.is_err());
    }

    #[test]
    fn should_return_error_for_negative_pid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pid");
        std::fs::write(&path, "-1").unwrap();

        let result = read_pid_file(&path);
        assert!(result.is_err());
    }

    #[test]
    fn should_return_none_for_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pid");
        std::fs::write(&path, "").unwrap();

        let result = read_pid_file(&path);
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn should_return_none_for_whitespace_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pid");
        std::fs::write(&path, "   \n  \n").unwrap();

        let result = read_pid_file(&path);
        assert!(result.is_ok());
        assert!(result.unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn should_detect_current_process_as_alive() {
        let pid = std::process::id() as i32;
        assert!(is_process_alive(pid));
    }

    #[cfg(unix)]
    #[test]
    fn should_detect_nonexistent_process_as_dead() {
        // PID 999999999 is unlikely to exist
        assert!(!is_process_alive(999999999));
    }

    #[tokio::test]
    async fn should_complete_cleanup_when_log_handle_hangs() {
        // Simulate a log handle that never resolves (pipe held open by grandchild)
        let hanging_handle: JoinHandle<Result<()>> = tokio::spawn(async {
            tokio::time::sleep(Duration::MAX).await;
            Ok(())
        });
        let mut log_handle: Option<JoinHandle<Result<()>>> = Some(hanging_handle);
        let mut child: Option<Box<dyn ChildHandle>> = None;

        // cleanup must complete within grace period + small margin, not hang forever
        let result = tokio::time::timeout(
            LOG_COLLECTOR_GRACE_PERIOD + Duration::from_secs(2),
            cleanup_child_and_log_with_kill_mode(
                &mut child,
                &mut log_handle,
                KillMode::ControlGroup,
            ),
        )
        .await;

        assert!(
            result.is_ok(),
            "cleanup_child_and_log_with_kill_mode should not hang"
        );
        assert!(log_handle.is_none(), "log_handle should be taken");
    }
}
