//! Controller for background on demand services.
//!
//! Background services are long-running oneshot processes that:
//! - Do not require a name (UUID is generated)
//! - Survive runr restarts (state persisted to disk)
//! - Process is not killed when runr exits (no PR_SET_PDEATHSIG)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use dashmap::DashMap;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::common::env::get_proc_root;
use crate::common::proc::read_proc_cmdline;
use crate::config::service::{resolve_group_to_gid, resolve_user_to_uid};
use crate::http::dto::{
    ActionAck, ApiError, ApiResult, BackgroundServiceResponse, BackgroundServiceStatus,
    RunBackgroundRequest,
};
use crate::log_collector::error_throttle::ErrorThrottle;
use crate::orchestration::actors::common::{is_process_alive, signal_process};
use crate::orchestration::process::runner::{ProcessRunner, SpawnSpec, StdioMode};
use crate::orchestration::time::TimeProvider;
use crate::repository::background_store::{
    BackgroundEntry, BackgroundState, BackgroundStore, BackgroundUpdate,
};

/// Default log directory for background services
const BACKGROUND_LOG_DIR: &str = "/var/log/runr/background";

/// Seconds between SIGTERM and SIGKILL when nothing is configured.
const DEFAULT_KILL_TIMEOUT_SECS: u64 = 90;
/// Upper bound for `kill_timeout_sec`. `Instant + Duration` overflows (and panics)
/// for huge values; with `panic = "abort"` that used to take the whole container down.
const MAX_KILL_TIMEOUT_SECS: u64 = 365 * 24 * 60 * 60;

/// Kill timeout of a background service, clamped to a safe range.
fn kill_timeout_of(entry: &BackgroundEntry) -> Duration {
    Duration::from_secs(
        entry
            .kill_timeout_sec
            .unwrap_or(DEFAULT_KILL_TIMEOUT_SECS)
            .clamp(1, MAX_KILL_TIMEOUT_SECS),
    )
}

/// Entry for a service that is currently starting (in-memory only)
#[derive(Debug, Clone)]
struct StartingEntry {
    id: String,
    created_at: chrono::DateTime<chrono::Utc>,
    log_path: PathBuf,
}

/// Controller for background on demand services
pub struct BackgroundController {
    store: Arc<BackgroundStore>,
    runner: Arc<dyn ProcessRunner>,
    time: Arc<dyn TimeProvider>,
    log_dir: PathBuf,
    /// In-memory cache for services that are currently starting
    starting: DashMap<String, StartingEntry>,
}

impl BackgroundController {
    /// Create a new BackgroundController
    pub fn new(
        store: Arc<BackgroundStore>,
        runner: Arc<dyn ProcessRunner>,
        time: Arc<dyn TimeProvider>,
    ) -> Self {
        Self {
            store,
            runner,
            time,
            log_dir: PathBuf::from(BACKGROUND_LOG_DIR),
            starting: DashMap::new(),
        }
    }

    /// Create a new BackgroundController with custom log directory
    pub fn with_log_dir(
        store: Arc<BackgroundStore>,
        runner: Arc<dyn ProcessRunner>,
        time: Arc<dyn TimeProvider>,
        log_dir: PathBuf,
    ) -> Self {
        Self {
            store,
            runner,
            time,
            log_dir,
            starting: DashMap::new(),
        }
    }

    /// Get the log path for a background service
    fn log_path(&self, id: &str) -> PathBuf {
        self.log_dir.join(format!("{}.log", id))
    }

    /// Run a new background on demand service
    pub async fn run(&self, req: RunBackgroundRequest) -> ApiResult<BackgroundServiceResponse> {
        // Validate request
        if req.exec.is_empty() || req.exec[0].trim().is_empty() {
            return Err(ApiError::InvalidRequest {
                message: "exec must have at least one element (program)".into(),
            });
        }

        // Generate UUID or use provided ID
        let id = req.id.clone().unwrap_or_else(|| Uuid::new_v4().to_string());
        let log_path = self.log_path(&id);

        // Check if ID already exists in store and is Running
        if let Ok(Some(existing)) = self.store.get(&id)
            && existing.state == BackgroundState::Running
        {
            return Err(ApiError::Conflict {
                message: format!("Background service with ID {} is already running", id),
            });
        }

        // Ensure log directory exists
        if let Some(parent) = log_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| ApiError::Internal {
                    message: format!("failed to create log directory: {}", e),
                })?;
        }

        // Build SpawnSpec
        let mut env = BTreeMap::new();
        for (k, v) in &req.env {
            env.insert(k.clone(), v.clone());
        }

        // Resolve user/group
        #[cfg(unix)]
        let user = match &req.user {
            Some(u) if !u.is_empty() => {
                Some(
                    resolve_user_to_uid(u).map_err(|e| ApiError::InvalidRequest {
                        message: format!("invalid user '{}': {}", u, e),
                    })?,
                )
            }
            _ => None,
        };
        #[cfg(not(unix))]
        let user = None;

        #[cfg(unix)]
        let group = match &req.group {
            Some(g) if !g.is_empty() => {
                Some(
                    resolve_group_to_gid(g).map_err(|e| ApiError::InvalidRequest {
                        message: format!("invalid group '{}': {}", g, e),
                    })?,
                )
            }
            _ => None,
        };
        #[cfg(not(unix))]
        let group = None;

        // Use request-specific cgroup path if provided, otherwise use default runr cgroup
        // (only on Linux when running as PID 1 with cgroup v2 setup)
        #[cfg(target_os = "linux")]
        let cgroup_pids_file = req
            .cgroup_procs_path
            .as_ref()
            .map(PathBuf::from)
            .or_else(|| {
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
        let cgroup_pids_file = req.cgroup_procs_path.as_ref().map(PathBuf::from);

        let spec = SpawnSpec {
            argv: req.exec.clone(),
            working_directory: req.cwd.as_ref().map(PathBuf::from),
            env,
            new_process_group: true,
            stdout: StdioMode::Piped,
            stderr: StdioMode::Piped,
            user,
            group,
            limit_nofile: None,
            nice: None,
            capability_bounding_set: vec![],
            cgroup_pids_file,
            detached: true, // Key difference: process survives runr restart
        };

        let created_at = self.time.now_utc();

        // Add to starting cache before spawn so status is available immediately
        let starting_entry = StartingEntry {
            id: id.clone(),
            created_at,
            log_path: log_path.clone(),
        };
        self.starting.insert(id.clone(), starting_entry);

        // Spawn process
        let mut child = match self.runner.spawn(spec) {
            Ok(c) => c,
            Err(e) => {
                // Remove from starting cache on spawn failure
                self.starting.remove(&id);
                return Err(ApiError::Internal {
                    message: format!("failed to spawn process: {}", e),
                });
            }
        };

        let pid = child.pid();

        // Get cmdline for PID reuse detection
        let proc_root = get_proc_root();
        let cmdline = read_proc_cmdline(pid, &proc_root)
            .ok()
            .flatten()
            .unwrap_or_else(|| req.exec.join(" "));

        // Start log collection task
        let log_path_clone = log_path.clone();
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();

        if stdout.is_some() || stderr.is_some() {
            tokio::spawn(async move {
                if let Err(e) = collect_logs_to_file(stdout, stderr, &log_path_clone).await {
                    error!(id = %log_path_clone.display(), error = %e, "failed to collect logs");
                }
            });
        }

        // Register in store
        let entry = BackgroundEntry {
            id: id.clone(),
            pid,
            cmdline,
            exec: req.exec,
            user: req.user,
            group: req.group,
            env: req.env,
            cwd: req.cwd,
            cgroup_procs_path: req.cgroup_procs_path,
            kill_timeout_sec: req.kill_timeout_sec,
            state: BackgroundState::Running,
            created_at,
            finished_at: None,
            exit_code: None,
            exit_signal: None,
        };

        self.store.register(entry).map_err(|e| ApiError::Internal {
            message: format!("failed to register service: {}", e),
        })?;

        // Remove from starting cache after successful registration in store
        self.starting.remove(&id);

        info!(id = %id, pid = pid, "started background service");

        // Start exit status monitoring task
        // This task waits for the child process to exit and captures the exit code
        let store_clone = Arc::clone(&self.store);
        let time_clone = Arc::clone(&self.time);
        let id_clone = id.clone();
        tokio::spawn(async move {
            match child.wait().await {
                Ok(exit_status) => {
                    let state = if exit_status.code == Some(0) {
                        BackgroundState::Exited
                    } else {
                        BackgroundState::Failed
                    };
                    info!(
                        id = %id_clone,
                        exit_code = ?exit_status.code,
                        exit_signal = ?exit_status.signal,
                        "background service exited"
                    );
                    if let Err(e) = store_clone.update(
                        &id_clone,
                        BackgroundUpdate {
                            state: Some(state),
                            finished_at: Some(time_clone.now_utc()),
                            exit_code: Some(exit_status.code),
                            exit_signal: Some(exit_status.signal),
                            ..Default::default()
                        },
                    ) {
                        error!(id = %id_clone, error = %e, "failed to update background service state in store");
                    }
                }
                Err(e) => {
                    warn!(id = %id_clone, error = %e, "failed to wait for background service");
                }
            }
        });

        Ok(BackgroundServiceResponse {
            id,
            pid,
            created_at,
            log_path: log_path.to_string_lossy().to_string(),
        })
    }

    /// Get status of a background service
    ///
    /// Note: This method does NOT change state to Orphaned. State transitions are handled by:
    /// - Exit monitoring task (child.wait()) -> Exited/Failed with exit_code
    /// - monitor_tick() -> Exited (fallback if exit task fails)
    /// - reconcile() -> Orphaned (only on runr restart when process state is unknown)
    pub async fn status(&self, id: &str) -> ApiResult<BackgroundServiceStatus> {
        // Check starting cache first (for services that are currently starting)
        if let Some(starting_entry) = self.starting.get(id) {
            return Ok(BackgroundServiceStatus {
                id: starting_entry.id.clone(),
                state: BackgroundState::Starting,
                pid: None, // PID not yet known
                exit_code: None,
                exit_signal: None,
                log_path: starting_entry.log_path.to_string_lossy().to_string(),
                created_at: starting_entry.created_at,
                finished_at: None,
            });
        }

        // Then check persistent store
        let entry = self.store.get(id).map_err(|e| ApiError::Internal {
            message: format!("failed to load service: {}", e),
        })?;

        let mut entry = entry.ok_or_else(|| ApiError::BackgroundNotFound { id: id.to_string() })?;

        // Fallback: if state is Running but process is dead, try to mark as Failed.
        // Uses CAS (expected_state=Running) to avoid overwriting exit monitor's update.
        if entry.state == BackgroundState::Running && !is_process_alive(entry.pid) {
            info!(id = %id, pid = entry.pid, "process found dead during status check, updating state");
            let now = self.time.now_utc();
            let updated = self.store.update(
                id,
                BackgroundUpdate {
                    expected_state: Some(BackgroundState::Running),
                    state: Some(BackgroundState::Failed),
                    finished_at: Some(now),
                    ..Default::default()
                },
            );
            match updated {
                Ok(true) => {
                    // CAS succeeded — we wrote Failed
                    entry.state = BackgroundState::Failed;
                    entry.finished_at = Some(now);
                }
                _ => {
                    // CAS failed or error — exit monitor already set correct state, re-read
                    if let Ok(Some(fresh)) = self.store.get(id) {
                        entry = fresh;
                    }
                }
            }
        }

        Ok(BackgroundServiceStatus {
            id: entry.id.clone(),
            state: entry.state,
            pid: if entry.state == BackgroundState::Running {
                Some(entry.pid)
            } else {
                None
            },
            exit_code: entry.exit_code,
            exit_signal: entry.exit_signal,
            log_path: self.log_path(&entry.id).to_string_lossy().to_string(),
            created_at: entry.created_at,
            finished_at: entry.finished_at,
        })
    }

    /// Remove a background service (stops if running, deletes logs)
    pub async fn remove(&self, id: &str) -> ApiResult<ActionAck> {
        let entry = self.store.get(id).map_err(|e| ApiError::Internal {
            message: format!("failed to load service: {}", e),
        })?;

        let entry = entry.ok_or_else(|| ApiError::BackgroundNotFound { id: id.to_string() })?;

        // If running, kill the process
        if entry.state == BackgroundState::Running && is_process_alive(entry.pid) {
            info!(id = %id, pid = entry.pid, "killing background service");

            // Send SIGTERM first
            let _ = signal_process(entry.pid, libc::SIGTERM);

            // Wait a bit for graceful shutdown
            tokio::time::sleep(Duration::from_millis(500)).await;

            // If still alive, send SIGKILL
            if is_process_alive(entry.pid) {
                let _ = signal_process(entry.pid, libc::SIGKILL);
            }
        }

        // Remove from store
        self.store.remove(id).map_err(|e| ApiError::Internal {
            message: format!("failed to remove service: {}", e),
        })?;

        // Delete log file
        let log_path = self.log_path(id);
        if log_path.exists()
            && let Err(e) = tokio::fs::remove_file(&log_path).await
        {
            warn!(id = %id, path = %log_path.display(), error = %e, "failed to delete log file");
        }

        info!(id = %id, "removed background service");

        Ok(ActionAck {
            action_id: Uuid::new_v4().to_string(),
            accepted_at: self.time.now_utc(),
            message: Some(format!("background service '{}' removed", id)),
        })
    }

    /// Stop a running background service (kill and mark as Failed)
    pub async fn stop(&self, id: &str) -> ApiResult<ActionAck> {
        let entry = self.store.get(id).map_err(|e| ApiError::Internal {
            message: format!("failed to load service: {}", e),
        })?;

        let entry = entry.ok_or_else(|| ApiError::BackgroundNotFound { id: id.to_string() })?;

        // Check if already stopped
        if entry.state != BackgroundState::Running {
            return Ok(ActionAck {
                action_id: Uuid::new_v4().to_string(),
                accepted_at: self.time.now_utc(),
                message: Some(format!(
                    "background service '{}' is not running (state: {:?})",
                    id, entry.state
                )),
            });
        }

        // Check if process is still alive
        if !is_process_alive(entry.pid) {
            // Process already dead, just update state
            let _ = self.store.update(
                id,
                BackgroundUpdate {
                    state: Some(BackgroundState::Orphaned),
                    finished_at: Some(self.time.now_utc()),
                    ..Default::default()
                },
            );
            return Ok(ActionAck {
                action_id: Uuid::new_v4().to_string(),
                accepted_at: self.time.now_utc(),
                message: Some(format!(
                    "background service '{}' process already dead, marked as Orphaned",
                    id
                )),
            });
        }

        info!(id = %id, pid = entry.pid, "stopping background service");

        let pid = entry.pid;
        let kill_timeout = kill_timeout_of(&entry);
        let store = Arc::clone(&self.store);
        let time = Arc::clone(&self.time);
        let id_task = id.to_string();

        // Start background task to handle SIGTERM -> wait -> SIGKILL
        tokio::spawn(async move {
            // Send SIGTERM to process group
            info!(id = %id_task, pid = pid, "sending SIGTERM to process group");
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }

            // Wait for process to exit
            let deadline = tokio::time::Instant::now() + kill_timeout;
            let poll_interval = Duration::from_millis(200);
            let mut exited = false;

            while tokio::time::Instant::now() < deadline {
                if !is_process_alive(pid) {
                    exited = true;
                    break;
                }
                tokio::time::sleep(poll_interval).await;
            }

            if !exited {
                warn!(
                    id = %id_task,
                    pid = pid,
                    "stop timeout reached, sending SIGKILL to process group"
                );
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
                // Small sleep to allow process to be reaped
                tokio::time::sleep(poll_interval).await;
            }

            // Final state update, only if the exit monitor task has not recorded
            // the real outcome meanwhile: a job that handled SIGTERM and exited 0
            // is `Exited`, not `Failed` with exit code 0.
            let _ = store.update(
                &id_task,
                BackgroundUpdate {
                    expected_state: Some(BackgroundState::Running),
                    state: Some(BackgroundState::Failed),
                    finished_at: Some(time.now_utc()),
                    exit_signal: Some(Some(if exited { libc::SIGTERM } else { libc::SIGKILL })),
                    ..Default::default()
                },
            );
            info!(id = %id_task, "background service stop sequence completed");
        });

        Ok(ActionAck {
            action_id: Uuid::new_v4().to_string(),
            accepted_at: self.time.now_utc(),
            message: Some(format!(
                "background service '{}' stop sequence initiated",
                id
            )),
        })
    }

    /// List all background services
    ///
    /// Note: This method does NOT change state to Orphaned. State transitions are handled by:
    /// - Exit monitoring task (child.wait()) -> Exited/Failed with exit_code
    /// - monitor_tick() -> Exited (fallback if exit task fails)
    /// - reconcile() -> Orphaned (only on runr restart when process state is unknown)
    pub async fn list(&self) -> ApiResult<Vec<BackgroundServiceStatus>> {
        let entries = self.store.list().map_err(|e| ApiError::Internal {
            message: format!("failed to list services: {}", e),
        })?;

        let mut result = Vec::with_capacity(entries.len() + self.starting.len());

        // Add starting services from in-memory cache
        for entry in self.starting.iter() {
            result.push(BackgroundServiceStatus {
                id: entry.id.clone(),
                state: BackgroundState::Starting,
                pid: None,
                exit_code: None,
                exit_signal: None,
                log_path: entry.log_path.to_string_lossy().to_string(),
                created_at: entry.created_at,
                finished_at: None,
            });
        }

        // Add services from persistent store
        for mut entry in entries {
            // Fallback: if state is Running but process is dead, try to mark as Failed.
            // Uses CAS (expected_state=Running) to avoid overwriting exit monitor's update.
            if entry.state == BackgroundState::Running && !is_process_alive(entry.pid) {
                info!(id = %entry.id, pid = entry.pid, "process found dead during list, updating state");
                let now = self.time.now_utc();
                let entry_id = entry.id.clone();
                let updated = self.store.update(
                    &entry_id,
                    BackgroundUpdate {
                        expected_state: Some(BackgroundState::Running),
                        state: Some(BackgroundState::Failed),
                        finished_at: Some(now),
                        ..Default::default()
                    },
                );
                match updated {
                    Ok(true) => {
                        entry.state = BackgroundState::Failed;
                        entry.finished_at = Some(now);
                    }
                    _ => {
                        // CAS failed or error — exit monitor already set correct state, re-read
                        if let Ok(Some(fresh)) = self.store.get(&entry_id) {
                            entry = fresh;
                        }
                    }
                }
            }

            result.push(BackgroundServiceStatus {
                id: entry.id.clone(),
                state: entry.state,
                pid: if entry.state == BackgroundState::Running {
                    Some(entry.pid)
                } else {
                    None
                },
                exit_code: entry.exit_code,
                exit_signal: entry.exit_signal,
                log_path: self.log_path(&entry.id).to_string_lossy().to_string(),
                created_at: entry.created_at,
                finished_at: entry.finished_at,
            });
        }

        // Sort by created_at (oldest first)
        result.sort_by_key(|a| a.created_at);

        Ok(result)
    }

    /// Download log file for a background service
    pub async fn download_log(&self, id: &str) -> ApiResult<Vec<u8>> {
        // Check if service exists
        let _ = self
            .store
            .get(id)
            .map_err(|e| ApiError::Internal {
                message: format!("failed to load service: {}", e),
            })?
            .ok_or_else(|| ApiError::BackgroundNotFound { id: id.to_string() })?;

        let log_path = self.log_path(id);

        if !log_path.exists() {
            return Ok(Vec::new());
        }

        tokio::fs::read(&log_path)
            .await
            .map_err(|e| ApiError::Internal {
                message: format!("failed to read log file: {}", e),
            })
    }

    /// Reconcile state on runr startup
    /// Checks all Running entries and updates state if process is dead or cmdline mismatches
    pub async fn reconcile(&self) -> Result<()> {
        let entries = self.store.list_running()?;
        let proc_root = get_proc_root();

        for entry in entries {
            // Check if process is alive
            if !is_process_alive(entry.pid) {
                info!(
                    id = %entry.id,
                    pid = entry.pid,
                    "background service process not found, marking as orphaned"
                );
                let _ = self.store.update(
                    &entry.id,
                    BackgroundUpdate {
                        state: Some(BackgroundState::Orphaned),
                        finished_at: Some(self.time.now_utc()),
                        ..Default::default()
                    },
                );
                continue;
            }

            // Check cmdline matches
            if let Ok(Some(current_cmdline)) = read_proc_cmdline(entry.pid, &proc_root)
                && current_cmdline != entry.cmdline
            {
                info!(
                    id = %entry.id,
                    pid = entry.pid,
                    expected = %entry.cmdline,
                    actual = %current_cmdline,
                    "background service PID reused by different process, marking as orphaned"
                );
                let _ = self.store.update(
                    &entry.id,
                    BackgroundUpdate {
                        state: Some(BackgroundState::Orphaned),
                        finished_at: Some(self.time.now_utc()),
                        ..Default::default()
                    },
                );
            }
        }

        Ok(())
    }
}

/// Copies the job's stdout and stderr into `log_path` as raw bytes.
///
/// Deliberately not line- or UTF-8-based: a job may emit arbitrary bytes, and a
/// reader that gives up would make the job's next write fail with EPIPE/SIGPIPE.
async fn collect_logs_to_file(
    stdout: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    stderr: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    log_path: &Path,
) -> Result<()> {
    let mut handles = Vec::new();
    for stream in [stdout, stderr].into_iter().flatten() {
        let log_path = log_path.to_path_buf();
        handles.push(tokio::spawn(async move {
            if let Err(e) = copy_stream_to_file(stream, &log_path).await {
                error!(path = %log_path.display(), error = %e, "failed to collect logs of a background service");
            }
        }));
    }
    for handle in handles {
        let _ = handle.await;
    }
    Ok(())
}

/// Size of the copy buffer for one stream.
const LOG_COPY_BUFFER_SIZE: usize = 16 * 1024;

async fn copy_stream_to_file(
    mut stream: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
    log_path: &Path,
) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut file = match tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .await
    {
        Ok(file) => Some(file),
        Err(e) => {
            error!(path = %log_path.display(), error = %e, "cannot open the log of a background service; its output is discarded");
            None
        }
    };
    let mut throttle = ErrorThrottle::new(Duration::from_secs(5));
    let mut buf = vec![0u8; LOG_COPY_BUFFER_SIZE];

    // Keep draining the stream even when the log cannot be written (disk full):
    // a reader that stops would block the job itself once the pipe fills up.
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let write_failed = match file.as_mut() {
            Some(file) => match file.write_all(&buf[..n]).await {
                Ok(()) => false,
                Err(e) => {
                    throttle.record_dropped(n as u64);
                    if throttle.should_log() {
                        error!(
                            path = %log_path.display(),
                            error = %e,
                            dropped_bytes = throttle.take_dropped(),
                            "cannot write the log of a background service; discarding output (throttled)"
                        );
                    }
                    true
                }
            },
            None => false,
        };
        // `tokio::fs::File` returns from `write_all` before write(2) has
        // happened: wait for it, so that the output is in the file before the
        // job's exit is reported (`systemd-run --wait` prints it right then).
        let flush_failed = match file.as_mut() {
            Some(file) => file.flush().await.is_err(),
            None => false,
        };
        if write_failed || flush_failed {
            file = None;
        }
    }
    if let Some(file) = file.as_mut() {
        let _ = file.flush().await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    fn entry_with_kill_timeout(kill_timeout_sec: Option<u64>) -> BackgroundEntry {
        BackgroundEntry {
            id: "test".to_string(),
            pid: 1234,
            cmdline: "sleep".to_string(),
            exec: vec!["sleep".to_string()],
            user: None,
            group: None,
            env: vec![],
            cwd: None,
            cgroup_procs_path: None,
            kill_timeout_sec,
            state: BackgroundState::Running,
            created_at: chrono::Utc::now(),
            finished_at: None,
            exit_code: None,
            exit_signal: None,
        }
    }

    #[test]
    fn kill_timeout_is_clamped_to_a_range_that_cannot_overflow() {
        assert_eq!(
            kill_timeout_of(&entry_with_kill_timeout(None)),
            Duration::from_secs(90)
        );
        assert_eq!(
            kill_timeout_of(&entry_with_kill_timeout(Some(0))),
            Duration::from_secs(1)
        );
        assert_eq!(
            kill_timeout_of(&entry_with_kill_timeout(Some(600))),
            Duration::from_secs(600)
        );
        // `Instant::now() + Duration::from_secs(u64::MAX)` panics with an overflow.
        let huge = kill_timeout_of(&entry_with_kill_timeout(Some(u64::MAX)));
        let _deadline = tokio::time::Instant::now() + huge;
        assert!(huge <= Duration::from_secs(MAX_KILL_TIMEOUT_SECS));
    }

    #[tokio::test]
    async fn log_collection_keeps_non_utf8_output_and_continues() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("job.log");
        let (reader, mut writer) = tokio::io::duplex(64);
        let target = log_path.clone();
        let copy =
            tokio::spawn(async move { copy_stream_to_file(Box::new(reader), &target).await });

        // A line decoder would fail on the first invalid byte and drop the reader.
        writer.write_all(&[0xff, 0xfe, b'\n']).await.unwrap();
        writer
            .write_all(b"after the invalid bytes\n")
            .await
            .unwrap();
        drop(writer);

        tokio::time::timeout(Duration::from_secs(5), copy)
            .await
            .expect("log collection must finish")
            .unwrap()
            .unwrap();

        let mut expected = vec![0xff, 0xfe, b'\n'];
        expected.extend_from_slice(b"after the invalid bytes\n");
        assert_eq!(std::fs::read(&log_path).unwrap(), expected);
    }

    #[tokio::test]
    async fn log_collection_keeps_draining_when_the_log_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        // The log path is a directory: it can never be opened for writing.
        let log_path = dir.path().to_path_buf();
        let (reader, mut writer) = tokio::io::duplex(16);
        let copy =
            tokio::spawn(async move { copy_stream_to_file(Box::new(reader), &log_path).await });

        // Much more than the pipe buffer: a reader that stopped here would block
        // the job forever.
        let chunk = [b'x'; 4096];
        for _ in 0..8 {
            writer.write_all(&chunk).await.unwrap();
        }
        drop(writer);

        tokio::time::timeout(Duration::from_secs(5), copy)
            .await
            .expect("the reader must keep draining the pipe")
            .unwrap()
            .unwrap();
    }
}
