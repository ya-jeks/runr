use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use anyhow::Result;
use tracing::{debug, error, info, warn};

// Constants for forking service timeouts and intervals
const PID_POLL_INTERVAL: Duration = Duration::from_millis(100);
const ALIVE_CHECK_INTERVAL: Duration = Duration::from_secs(1);

use crate::common::DEFAULT_TIMEOUT;
use crate::common::env::get_proc_root;
use crate::common::proc::ProcessMark;
#[cfg(target_os = "linux")]
use crate::common::proc::find_pids_in_process_group;
use crate::config::service::{KillMode, LogSection, RestartPolicy, ServiceSection};
use crate::log_collector::prefix_sink::DynamicPrefixContext;
use crate::log_collector::service::log_section_to_config;
use crate::orchestration::actors::ServiceHandle;
use crate::orchestration::actors::common::{
    InternalMsg, RestartTimer, apply_start_failure, cancel_restart, cleanup_child_and_log,
    cleanup_child_and_log_with_kill_mode, compute_restart_decision, is_process_alive,
    read_pid_file, run_exec_start_pre, schedule_restart, signal_process, signal_process_group,
    spawn_forking_exec_start, wait_for_group_exit,
};
use crate::orchestration::actors::core::ServiceActorCore;
use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceState};
use crate::orchestration::process::runner::{
    ChildHandle, ExitStatus, ProcessRunner, ProcessSignal,
};
use crate::orchestration::process::runner_unix::ReaperRegistry;
use crate::orchestration::time::{SystemTimeProvider, TimeProvider};

/// Forking service actor implementation (Type=forking).
///
/// This actor handles services that fork a child process and then exit,
/// leaving the forked child as the main service process. The PID of the
/// actual service is typically read from a PID file.
///
/// ## PID Reuse Protection
///
/// To protect against PID reuse (where a different process gets the same PID
/// after the original process exits), we take the mark of the daemon
/// ([`ProcessMark`]: its start time) when it is found. During alive checks, and
/// before anything is sent to its PID, we check that the PID still belongs to
/// that process.
///
/// ## Exit Status Limitations
///
/// For forking services, we cannot use waitpid() to get the exit status because
/// the daemon process is not our direct child - it was forked by ExecStart.
/// We detect process exit via polling /proc/{pid}, but the actual exit code
/// is typically unavailable. The exit status will have code=None and signal=None
/// unless we catch the process in zombie state (which is rare as zombies are
/// usually reaped quickly by their parent).
pub struct ForkingServiceActor {
    // Core fields shared with SimpleServiceActor
    core: ServiceActorCore,

    log: Option<LogSection>,

    // PID file path for forking services
    pid_file: Option<PathBuf>,

    // What tells the daemon apart from a later process with the same PID.
    // Taken when the daemon is found, checked during alive checks and before a
    // signal is sent to its PID.
    daemon_mark: ProcessMark,

    // Where to look for the daemon instead of `/proc` (see `set_proc_root`).
    proc_root_override: Option<Arc<Path>>,

    // Process group ID for tracking when PIDFile is not configured
    // The PGID is the PID of the initial ExecStart process (process group leader)
    pgid: Option<i32>,

    /// Cached PID of a known living process in the group (when leader is dead)
    /// Used to optimize liveness checks without full /proc scans.
    last_known_pid: Option<i32>,

    // control (non-shared)
    cmd_rx: mpsc::Receiver<ServiceCommand>,
    event_rx: Option<mpsc::Receiver<ServiceEvent>>,

    // internal messages to self (for non-blocking operations)
    internal_tx: mpsc::Sender<InternalMsg>,
    internal_rx: mpsc::Receiver<InternalMsg>,

    // child process state (forking-specific)
    child: Option<Box<dyn ChildHandle>>,
    log_handle: Option<JoinHandle<Result<()>>>,

    // dynamic prefix context for %p and %R placeholders
    prefix_ctx: Option<Arc<DynamicPrefixContext>>,

    // timer of a pending automatic restart (service is in Backoff meanwhile)
    restart_timer: RestartTimer,
}

impl ForkingServiceActor {
    /// Creates a new ForkingServiceActor with default time provider.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        service: ServiceSection,
        log: Option<LogSection>,
        runner: Arc<dyn ProcessRunner>,
        kill_timeout: Duration,
        restart_policy: RestartPolicy,
        restart_sec: Duration,
        pid_file: Option<PathBuf>,
    ) -> Self {
        let timeout_start = service.timeout_start;
        Self::new_with_time(
            name,
            service,
            log,
            runner,
            kill_timeout,
            timeout_start,
            restart_policy,
            restart_sec,
            pid_file,
            Arc::new(SystemTimeProvider::new()),
        )
    }

    /// Creates a new ForkingServiceActor with custom time provider (for testing).
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_time(
        name: String,
        service: ServiceSection,
        log: Option<LogSection>,
        runner: Arc<dyn ProcessRunner>,
        kill_timeout: Duration,
        timeout_start: Option<Duration>,
        restart_policy: RestartPolicy,
        restart_sec: Duration,
        pid_file: Option<PathBuf>,
        time: Arc<dyn TimeProvider>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let (event_tx, event_rx) = mpsc::channel(128);
        let (internal_tx, internal_rx) = mpsc::channel(16);

        let core = ServiceActorCore::new_with_time(
            name,
            service,
            runner,
            kill_timeout,
            timeout_start,
            restart_policy,
            restart_sec,
            cmd_tx,
            event_tx,
            time,
        );

        Self {
            core,
            log,
            pid_file,
            daemon_mark: ProcessMark::default(),
            proc_root_override: None,
            pgid: None,
            last_known_pid: None,
            cmd_rx,
            event_rx: Some(event_rx),
            internal_tx,
            internal_rx,
            child: None,
            log_handle: None,
            prefix_ctx: None,
            restart_timer: None,
        }
    }

    /// Exit status of the daemon process. When runr is the daemon's parent (it is
    /// a subreaper, so orphans are reparented to it) the status is recovered from
    /// the zombie reaper; otherwise it is unknown.
    fn daemon_exit_status(pid: i32) -> ExitStatus {
        ReaperRegistry::global()
            .reap_or_take(pid)
            .unwrap_or(ExitStatus {
                code: None,
                signal: None,
            })
    }

    /// Whether the PID of the daemon belongs to a different process now: the
    /// daemon exited and its PID was given out again. `false` when it cannot be
    /// told (there is no `/proc`).
    fn pid_was_reused(&self, pid: i32) -> bool {
        self.daemon_mark.matches(pid, self.proc_root()) == Some(false)
    }

    /// Looks for the daemon in `root` instead of `/proc` (`RUNR_PROC_DIR`).
    ///
    /// For tests: this is how a daemon gets a start time and a command line of
    /// the test's choice, also where there is no `/proc` (macOS).
    pub fn set_proc_root(&mut self, root: impl Into<PathBuf>) {
        self.proc_root_override = Some(Arc::from(root.into().as_path()));
    }

    fn proc_root(&self) -> Arc<Path> {
        self.proc_root_override
            .clone()
            .unwrap_or_else(|| Arc::from(get_proc_root().as_path()))
    }

    /// Forgets the daemon when its PID belongs to a different process now.
    ///
    /// The daemon exited and its PID was given out again. That process must not
    /// get the signals meant for the daemon, and it is not an ancestor to look
    /// for processes of the service that left their group either.
    fn forget_reused_daemon_pid(&mut self) {
        if let Some(pid) = self.core.pid
            && self.pid_was_reused(pid)
        {
            warn!(service=%self.core.name, pid, "PID of the daemon belongs to another process; nothing is sent to it");
            self.forget_daemon_pid();
            self.daemon_mark = ProcessMark::default();
            if self.last_known_pid == Some(pid) {
                self.last_known_pid = None;
            }
        }
    }

    /// Starts the service and applies the restart policy when the start command
    /// itself cannot be built (bad environment file, unknown user, ...).
    async fn start(&mut self) {
        if let Err(e) = self.do_start().await {
            apply_start_failure(
                &mut self.core,
                &mut self.restart_timer,
                format!("cannot start service: {e}"),
            )
            .await;
        }
    }

    /// Stops tracking the daemon PID: its exit status is no longer needed.
    fn forget_daemon_pid(&mut self) {
        if let Some(pid) = self.core.pid.take() {
            ReaperRegistry::global().unregister(pid);
        }
    }

    /// Starts the forking service: runs ExecStartPre (if any), then ExecStart.
    /// For forking services, ExecStart is expected to fork and exit quickly,
    /// leaving the actual service running as a daemon. The PID is read from PIDFile.
    pub async fn do_start(&mut self) -> Result<()> {
        if !matches!(
            self.core.state,
            ServiceState::Stopped | ServiceState::Failed | ServiceState::Backoff
        ) {
            return Ok(());
        }
        // Starting now: a restart that was scheduled for later is no longer needed.
        cancel_restart(&mut self.core, &mut self.restart_timer);

        info!(service=%self.core.name, state=?self.core.state, "starting forking service");
        self.core.publish_state(ServiceState::Starting);

        // Build runtime env for ExecStartPre (LAST_PID from previous run if available)
        let mut runtime_env = BTreeMap::new();
        if let Some(lpid) = self.last_known_pid {
            runtime_env.insert("LAST_PID".to_string(), lpid.to_string());
        }

        // Run ExecStartPre if configured
        if let Some(exec_start_pre) = &self.core.service.exec_start_pre {
            let (ignore_err, cmd) = if let Some(rest) = exec_start_pre.strip_prefix('-') {
                (true, rest)
            } else {
                (false, exec_start_pre.as_str())
            };

            info!(service=%self.core.name, command=%cmd, ignore_errors=ignore_err, "running ExecStartPre");
            // mk_spawn_spec_with_runtime_env now handles expand_env_vars internally
            let spec = self
                .core
                .mk_spawn_spec_with_runtime_env(cmd, &runtime_env)?;
            if !spec.argv.is_empty() {
                let runner = self.core.runner.clone();
                let tx = self.internal_tx.clone();
                let timeout = self.core.timeout_start.unwrap_or(DEFAULT_TIMEOUT);
                tokio::spawn(async move {
                    run_exec_start_pre(spec, runner, tx, timeout, ignore_err).await;
                });
                return Ok(());
            }
        }

        self.spawn_exec_start().await
    }

    /// Spawns ExecStart for forking service.
    /// For forking services, we wait for the process to exit (it should fork and exit quickly).
    async fn spawn_exec_start(&mut self) -> Result<()> {
        // Build runtime env with LAST_PID from previous run (for restart scenarios)
        let mut runtime_env = BTreeMap::new();
        if let Some(lpid) = self.last_known_pid {
            runtime_env.insert("LAST_PID".to_string(), lpid.to_string());
        }

        let spec = self
            .core
            .mk_spawn_spec_with_runtime_env(&self.core.service.exec_start, &runtime_env)?;
        info!(service=%self.core.name, command=?spec.argv, "spawning ExecStart for forking service");
        let runner = self.core.runner.clone();
        let tx = self.internal_tx.clone();
        let timeout = self.core.timeout_start.unwrap_or(DEFAULT_TIMEOUT);
        let has_pid_file = self.pid_file.is_some();
        let log_cfg = match &self.log {
            Some(l) => Some(log_section_to_config(l, Some(&self.core.name))?),
            None => None,
        };

        tokio::spawn(async move {
            spawn_forking_exec_start(spec, runner, tx, timeout, has_pid_file, log_cfg).await;
        });
        Ok(())
    }

    /// Polls the PID file to read the daemon's PID and verify the process is alive.
    /// Returns Ok(Some(pid)) if PID file exists and process is alive.
    /// Returns Ok(None) if PID file doesn't exist yet.
    /// Returns Err if PID file exists but process is not alive or other error.
    pub fn poll_pid_file(&self) -> Result<Option<i32>> {
        let pid_file = match &self.pid_file {
            Some(p) => p,
            None => {
                return Err(anyhow::anyhow!(
                    "No PIDFile configured for forking service {}",
                    self.core.name
                ));
            }
        };

        match read_pid_file(pid_file)? {
            Some(pid) => {
                if is_process_alive(pid) {
                    Ok(Some(pid))
                } else {
                    warn!(service=%self.core.name, pid, "PID from file is not alive");
                    Err(anyhow::anyhow!(
                        "PID {} from file {} is not alive",
                        pid,
                        pid_file.display()
                    ))
                }
            }
            None => Ok(None),
        }
    }

    /// Stops the forking service by sending a signal to the forked process.
    /// First runs ExecStop if configured, then sends SIGTERM to the forked PID.
    /// If the process doesn't exit within kill_timeout, sends SIGKILL.
    pub async fn do_stop(&mut self) -> Result<()> {
        // A stop always cancels a pending automatic restart.
        cancel_restart(&mut self.core, &mut self.restart_timer);
        match self.core.state {
            ServiceState::Running | ServiceState::Starting => {}
            ServiceState::Failed | ServiceState::Backoff => {
                // Nothing to signal. The stop resets the service so that it stays
                // down instead of being restarted or reported as failed.
                info!(service=%self.core.name, state=?self.core.state, "resetting service to Stopped");
                self.forget_daemon_pid();
                self.pgid = None;
                self.core.publish_state(ServiceState::Stopped);
                return Ok(());
            }
            _ => return Ok(()),
        }
        info!(service=%self.core.name, state=?self.core.state, "stopping forking service");
        self.core.publish_state(ServiceState::Stopping);

        // Run ExecStop if configured
        if let Some(exec_stop) = &self.core.service.exec_stop {
            // Build runtime env with MAINPID, LAST_PID, PGID for ExecStop
            let mut runtime_env = BTreeMap::new();
            if let Some(pid) = self.core.pid {
                runtime_env.insert("MAINPID".to_string(), pid.to_string());
            }
            if let Some(lpid) = self.last_known_pid {
                runtime_env.insert("LAST_PID".to_string(), lpid.to_string());
            }
            if let Some(pgid) = self.pgid {
                runtime_env.insert("PGID".to_string(), pgid.to_string());
            }

            // mk_spawn_spec_with_runtime_env handles expand_env_vars with runtime vars
            match self
                .core
                .mk_spawn_spec_with_runtime_env(exec_stop, &runtime_env)
            {
                Ok(spec) if !spec.argv.is_empty() => {
                    info!(service=%self.core.name, command=?spec.argv, "running ExecStop");
                    let runner = self.core.runner.clone();
                    let timeout = self.core.kill_timeout;
                    match runner.spawn(spec) {
                        Ok(mut child) => {
                            let wait_res = tokio::time::timeout(timeout, child.wait()).await;
                            if wait_res.is_err() {
                                warn!(service=%self.core.name, "ExecStop timed out, killing");
                                let _ = child.signal_group(ProcessSignal::Kill);
                                let _ = child.wait().await;
                            }
                        }
                        Err(e) => {
                            error!(error=%e, "ExecStop spawn failed");
                        }
                    }
                }
                Err(e) => {
                    warn!(service=%self.core.name, error=%e, "ExecStop command failed to build; proceeding with signal-based stop");
                }
                _ => {}
            }
        }

        // The daemon may have exited a moment ago and its PID may belong to a
        // different process now. That one must not get the signals meant for the
        // daemon: the rest of the process group (if any) is still stopped.
        self.forget_reused_daemon_pid();

        // Send SIGTERM to the forked process or process group
        let kill_mode = self.core.service.kill_mode;
        if let Some(pid) = self.core.pid {
            // We have a specific PID (from PIDFile)
            // SIGTERM phase: depends on KillMode
            match kill_mode {
                KillMode::ControlGroup => {
                    // Signal the entire process group if we have PGID, otherwise just the PID
                    if let Some(pgid) = self.pgid {
                        info!(service=%self.core.name, pgid=pgid, "sending SIGTERM to process group");
                        signal_process_group(pgid, pid, libc::SIGTERM);
                    } else {
                        info!(service=%self.core.name, pid=pid, "sending SIGTERM to forked process (no PGID)");
                        let _ = signal_process(pid, libc::SIGTERM);
                    }
                }
                KillMode::Mixed | KillMode::Process => {
                    info!(service=%self.core.name, pid=pid, "sending SIGTERM to main process only");
                    let _ = signal_process(pid, libc::SIGTERM);
                }
                KillMode::None => {
                    info!(service=%self.core.name, pid=pid, "KillMode=none, skipping SIGTERM");
                }
            }

            // Wait for process to exit with timeout
            let deadline = tokio::time::Instant::now() + self.core.kill_timeout;
            let mut exited = false;

            while tokio::time::Instant::now() < deadline {
                // A reused PID keeps the process "alive": the daemon is gone all
                // the same, and must not get a SIGKILL meant for it.
                if !is_process_alive(pid) || self.pid_was_reused(pid) {
                    exited = true;
                    break;
                }
                tokio::time::sleep(PID_POLL_INTERVAL).await;
            }

            // SIGKILL phase: depends on KillMode
            if !exited {
                match kill_mode {
                    KillMode::Process => {
                        warn!(service=%self.core.name, pid=pid, "stop timeout reached, sending SIGKILL to main process only");
                        let _ = signal_process(pid, libc::SIGKILL);
                    }
                    _ => {
                        // ControlGroup, Mixed, None — SIGKILL the entire group as safety net
                        if let Some(pgid) = self.pgid {
                            warn!(service=%self.core.name, pgid=pgid, "stop timeout reached, sending SIGKILL to process group");
                            signal_process_group(pgid, pid, libc::SIGKILL);
                        } else {
                            warn!(service=%self.core.name, pid=pid, "stop timeout reached, sending SIGKILL to forked process (no PGID)");
                            let _ = signal_process(pid, libc::SIGKILL);
                        }
                    }
                }
                // Wait a bit for SIGKILL to take effect
                tokio::time::sleep(PID_POLL_INTERVAL).await;
            }

            // The daemon is gone, but the rest of its process group (backends,
            // helper processes) may still be shutting down after their SIGTERM:
            // they get what is left of the stop timeout instead of a SIGKILL the
            // moment the main PID disappears.
            if exited
                && !matches!(kill_mode, KillMode::Process)
                && let Some(pgid) = self.pgid
            {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if !wait_for_group_exit(pgid, remaining).await {
                    warn!(
                        service=%self.core.name,
                        pgid,
                        "processes of the group are still alive after the stop timeout"
                    );
                }
            }

            // Emit Exited event
            let exit_status = ExitStatus {
                code: None,
                signal: if exited {
                    Some(libc::SIGTERM)
                } else {
                    Some(libc::SIGKILL)
                },
            };
            let _ = self
                .core
                .event_tx
                .send(ServiceEvent::Exited {
                    name: self.core.name.clone(),
                    pid,
                    status: exit_status,
                })
                .await;
        } else if let Some(pgid) = self.pgid {
            // No specific PID, but we have PGID
            // SIGTERM phase: depends on KillMode
            match kill_mode {
                KillMode::ControlGroup => {
                    info!(service=%self.core.name, pgid=pgid, "sending SIGTERM to process group");
                    signal_process_group(pgid, self.last_known_pid.unwrap_or(pgid), libc::SIGTERM);
                }
                KillMode::Mixed | KillMode::Process => {
                    // Try to signal only the main process via last_known_pid
                    if let Some(l_pid) = self.last_known_pid {
                        info!(service=%self.core.name, pid=l_pid, "sending SIGTERM to last known PID");
                        let _ = signal_process(l_pid, libc::SIGTERM);
                    } else {
                        info!(service=%self.core.name, pgid=pgid, "no last known PID, falling back to SIGTERM on process group");
                        signal_process_group(
                            pgid,
                            self.last_known_pid.unwrap_or(pgid),
                            libc::SIGTERM,
                        );
                    }
                }
                KillMode::None => {
                    info!(service=%self.core.name, pgid=pgid, "KillMode=none, skipping SIGTERM");
                }
            }

            // Wait for all processes in the group to exit with timeout
            let deadline = tokio::time::Instant::now() + self.core.kill_timeout;
            let mut exited = false;

            while tokio::time::Instant::now() < deadline {
                #[cfg(target_os = "linux")]
                {
                    let proc_root = self.proc_root();
                    if find_pids_in_process_group(pgid, &proc_root).is_empty() {
                        exited = true;
                        break;
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    // Fallback for non-linux: use signal 0
                    if unsafe {
                        let res = libc::kill(-pgid, 0);
                        res != 0
                            && std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM)
                    } {
                        exited = true;
                        break;
                    }
                }
                tokio::time::sleep(PID_POLL_INTERVAL).await;
            }

            // SIGKILL phase: depends on KillMode
            if !exited {
                match kill_mode {
                    KillMode::Process => {
                        if let Some(l_pid) = self.last_known_pid {
                            warn!(service=%self.core.name, pid=l_pid, "stop timeout reached, sending SIGKILL to last known PID");
                            let _ = signal_process(l_pid, libc::SIGKILL);
                        } else {
                            warn!(service=%self.core.name, pgid=pgid, "stop timeout reached, no last known PID, sending SIGKILL to process group");
                            signal_process_group(
                                pgid,
                                self.last_known_pid.unwrap_or(pgid),
                                libc::SIGKILL,
                            );
                        }
                    }
                    _ => {
                        warn!(service=%self.core.name, pgid=pgid, "stop timeout reached, sending SIGKILL to process group");
                        signal_process_group(
                            pgid,
                            self.last_known_pid.unwrap_or(pgid),
                            libc::SIGKILL,
                        );
                    }
                }
                // Wait a bit for SIGKILL to take effect
                tokio::time::sleep(PID_POLL_INTERVAL).await;
            }

            // Emit Exited event (use PGID as the "pid" for the event)
            let exit_status = ExitStatus {
                code: None,
                signal: if exited {
                    Some(libc::SIGTERM)
                } else {
                    Some(libc::SIGKILL)
                },
            };
            let _ = self
                .core
                .event_tx
                .send(ServiceEvent::Exited {
                    name: self.core.name.clone(),
                    pid: pgid,
                    status: exit_status,
                })
                .await;
        }

        // Clean up the initial child if it's still around
        cleanup_child_and_log_with_kill_mode(
            &mut self.child,
            &mut self.log_handle,
            self.core.service.kill_mode,
        )
        .await;

        self.forget_daemon_pid();
        self.pgid = None;
        self.last_known_pid = None;
        self.core.last_known_pid = None; // Clear on explicit stop
        self.core.publish_state(ServiceState::Stopped);
        Ok(())
    }

    /// Kills the forking service immediately with SIGKILL.
    /// Stops the daemon immediately with SIGKILL; it is not restarted.
    ///
    /// With `main_only` only the daemon itself is killed and its child processes
    /// are left alone, otherwise the whole process group goes.
    async fn do_kill(&mut self, main_only: bool) -> Result<()> {
        if self.core.state == ServiceState::Stopped {
            return Ok(());
        }
        // Killing a service also cancels a pending automatic restart.
        cancel_restart(&mut self.core, &mut self.restart_timer);
        info!(
            service = %self.core.name,
            state = ?self.core.state,
            main_only,
            "killing forking service (SIGKILL)"
        );
        if self.core.state != ServiceState::Stopping {
            self.core.publish_state(ServiceState::Stopping);
        }

        let mut signal_sent = false;
        let mut target_pid = None;

        // The PID of the daemon must not have been given to another process.
        self.forget_reused_daemon_pid();
        let daemon_pid = self.core.pid;
        if let Some(pid) = daemon_pid {
            info!(service=%self.core.name, pid=pid, "sending SIGKILL to forked process");
            let _ = signal_process(pid, libc::SIGKILL);
            target_pid = Some(pid);
            signal_sent = true;
        } else if let Some(pgid) = self.pgid {
            if main_only {
                // Without a PID file the group is all we know about: the best
                // approximation of "main" is the last known living process.
                if let Some(l_pid) = self.last_known_pid {
                    info!(service=%self.core.name, pid=l_pid, "sending SIGKILL to last known PID");
                    let _ = signal_process(l_pid, libc::SIGKILL);
                    signal_sent = true;
                }
            } else {
                info!(service=%self.core.name, pgid=pgid, "sending SIGKILL to process group");
                signal_process_group(pgid, self.last_known_pid.unwrap_or(pgid), libc::SIGKILL);
                signal_sent = true;
            }
        }

        if signal_sent {
            // Wait a bit for SIGKILL to take effect
            tokio::time::sleep(PID_POLL_INTERVAL).await;

            // Emit Exited event
            let exit_status = ExitStatus {
                code: None,
                signal: Some(libc::SIGKILL),
            };
            let pid = target_pid.unwrap_or_default();
            let _ = self
                .core
                .event_tx
                .send(ServiceEvent::Exited {
                    name: self.core.name.clone(),
                    pid,
                    status: exit_status,
                })
                .await;
        }

        self.forget_daemon_pid();
        self.pgid = None;
        cleanup_child_and_log_with_kill_mode(
            &mut self.child,
            &mut self.log_handle,
            if main_only {
                KillMode::Process
            } else {
                KillMode::ControlGroup
            },
        )
        .await;
        self.core.publish_state(ServiceState::Stopped);
        Ok(())
    }

    /// Reloads the forking service configuration.
    /// Runs ExecReload if configured, otherwise sends SIGHUP to the forked process.
    pub async fn do_reload(&mut self) -> Result<()> {
        if self.core.state != ServiceState::Running {
            return Ok(());
        }
        if let Some(pid) = self.core.pid
            && self.pid_was_reused(pid)
        {
            // Nothing is left to reload, and the PID is somebody else's now.
            warn!(service=%self.core.name, pid=pid, "PID of the daemon belongs to another process; reload skipped");
            return Ok(());
        }

        if let Some(exec_reload) = &self.core.service.exec_reload {
            // Build runtime env with MAINPID and LAST_PID for ExecReload
            let mut runtime_env = BTreeMap::new();
            if let Some(pid) = self.core.pid {
                runtime_env.insert("MAINPID".to_string(), pid.to_string());
            }
            if let Some(lpid) = self.last_known_pid {
                runtime_env.insert("LAST_PID".to_string(), lpid.to_string());
            }

            // mk_spawn_spec_with_runtime_env handles expand_env_vars with runtime vars
            match self
                .core
                .mk_spawn_spec_with_runtime_env(exec_reload, &runtime_env)
            {
                Ok(spec) if !spec.argv.is_empty() => {
                    info!(service=%self.core.name, command=?spec.argv, "reloading forking service via ExecReload");
                    let runner = self.core.runner.clone();
                    tokio::spawn(async move {
                        match runner.spawn(spec) {
                            Ok(mut child) => {
                                let _ = child.wait().await;
                            }
                            Err(e) => {
                                error!(error=%e, "ExecReload spawn failed");
                            }
                        }
                    });
                }
                Err(e) => {
                    warn!(service=%self.core.name, error=%e, "ExecReload command failed to build for forking service; reload skipped");
                }
                _ => {}
            }
        } else {
            // Default behavior: send SIGHUP to the forked process
            if let Some(pid) = self.core.pid {
                info!(service=%self.core.name, pid=pid, "reloading forking service via SIGHUP");
                let _ = signal_process(pid, libc::SIGHUP);
            }
        }
        Ok(())
    }

    /// Handles the exit of the forked process.
    /// This is called when we detect that the forked process has exited (via polling).
    pub async fn handle_forked_exit(&mut self, status: ExitStatus) {
        let pid = self.core.pid.unwrap_or_default();
        let _ = self
            .core
            .event_tx
            .send(ServiceEvent::Exited {
                name: self.core.name.clone(),
                pid,
                status,
            })
            .await;
        self.forget_daemon_pid();
        self.daemon_mark = ProcessMark::default();
        self.last_known_pid = None;
        self.pgid = None;
        // Don't clear self.core.last_known_pid here, it's used for the next ExecStart's LAST_PID

        // Clean up the initial child if it's still around
        cleanup_child_and_log(&mut self.child, &mut self.log_handle).await;
        self.finish_exit(status, "forking service exited").await;
    }

    /// Applies the restart policy to a daemon exit: schedules an automatic
    /// restart (the actor loop keeps processing commands meanwhile) or moves the
    /// service to its terminal state.
    async fn finish_exit(&mut self, status: ExitStatus, reason: &str) {
        let decision = compute_restart_decision(&self.core.restart_policy, &status, false);

        // Handle halt request
        if decision.halt_requested {
            info!(service=%self.core.name, status=?status, "forking service crashed with Restart=halt, requesting system halt");
            let _ = self
                .core
                .event_tx
                .send(ServiceEvent::HaltRequested {
                    name: self.core.name.clone(),
                    status,
                })
                .await;
        }

        if decision.should_restart {
            schedule_restart(&mut self.core, &mut self.restart_timer, reason);
        } else {
            info!(service=%self.core.name, status=?status, new_state=?decision.new_state, policy=?self.core.restart_policy, "forking service exited, transitioning to new state");
            self.core.publish_state(decision.new_state);
        }
    }
}

use crate::orchestration::actors::ServiceActor;
use std::ops::ControlFlow;
use tracing::instrument;

/// Result of handling a command that may affect PID file waiting state.
pub struct CommandResult {
    /// Control flow: Continue to keep running, Break to exit the loop.
    pub flow: ControlFlow<()>,
    /// If Some, reset waiting_for_pid_file to this value.
    pub reset_waiting: Option<bool>,
}

impl ForkingServiceActor {
    /// Handles a command from the supervisor.
    /// Returns CommandResult indicating whether to continue and any state changes.
    async fn handle_command(&mut self, cmd: ServiceCommand) -> CommandResult {
        match cmd {
            ServiceCommand::Start => {
                self.start().await;
                CommandResult {
                    flow: ControlFlow::Continue(()),
                    reset_waiting: None,
                }
            }
            ServiceCommand::Stop => {
                if let Err(e) = self.do_stop().await {
                    warn!(service=%self.core.name, error=%e, "stop command failed for forking service; process group may remain alive");
                }
                CommandResult {
                    flow: ControlFlow::Continue(()),
                    reset_waiting: Some(false),
                }
            }
            ServiceCommand::Reload => {
                if let Err(e) = self.do_reload().await {
                    warn!(service=%self.core.name, error=%e, "reload command failed for forking service; service continues with old configuration");
                }
                CommandResult {
                    flow: ControlFlow::Continue(()),
                    reset_waiting: None,
                }
            }
            ServiceCommand::Shutdown => {
                if let Err(e) = self.do_stop().await {
                    warn!(service=%self.core.name, error=%e, "stop during shutdown failed for forking service; forcing actor termination");
                }
                CommandResult {
                    flow: ControlFlow::Break(()),
                    reset_waiting: None,
                }
            }
            ServiceCommand::Kill => {
                self.do_kill(false).await.ok();
                CommandResult {
                    flow: ControlFlow::Continue(()),
                    reset_waiting: Some(false),
                }
            }
            ServiceCommand::KillMain => {
                self.do_kill(true).await.ok();
                CommandResult {
                    flow: ControlFlow::Continue(()),
                    reset_waiting: Some(false),
                }
            }
            ServiceCommand::UpdateConfig(new_config) => {
                let was_failed = self.core.state == ServiceState::Failed;
                self.core.update_config(*new_config);
                // A Failed service whose new restart policy allows it is started again
                // on reload.
                if was_failed
                    && matches!(
                        self.core.restart_policy,
                        RestartPolicy::Always | RestartPolicy::OnFailure
                    )
                {
                    schedule_restart(
                        &mut self.core,
                        &mut self.restart_timer,
                        "config updated while Failed",
                    );
                }
                CommandResult {
                    flow: ControlFlow::Continue(()),
                    reset_waiting: None,
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl ServiceActor for ForkingServiceActor {
    fn name(&self) -> &str {
        &self.core.name
    }

    fn handle(&self) -> ServiceHandle {
        self.core.handle.clone()
    }

    fn take_event_rx(&mut self) -> Option<mpsc::Receiver<ServiceEvent>> {
        self.event_rx.take()
    }

    #[instrument(name = "forking_service_actor", skip(self), fields(name = %self.core.name))]
    async fn run(mut self: Box<Self>) -> Result<()> {
        self.core.publish_state(ServiceState::Stopped);

        // Flag to indicate we're waiting for PID file after ExecStart completed
        let mut waiting_for_pid_file = false;
        // Interval for polling PID file
        let mut pid_poll_interval = tokio::time::interval(PID_POLL_INTERVAL);
        pid_poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Interval for checking if forked process is still alive
        let mut alive_check_interval = tokio::time::interval(ALIVE_CHECK_INTERVAL);
        alive_check_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Timeout for waiting for PID file
        let mut pid_file_timeout: Option<tokio::time::Instant> = None;

        loop {
            tokio::select! {
                // Handle commands from supervisor
                maybe_cmd = self.cmd_rx.recv() => {
                    match maybe_cmd {
                        None => {
                            // All senders dropped - terminate
                            if let Err(e) = self.do_stop().await {
                                warn!(service=%self.core.name, error=%e, "stop on supervisor channel close failed for forking service; actor terminating");
                            }
                            break;
                        }
                        Some(cmd) => {
                            let result = self.handle_command(cmd).await;
                            if let Some(reset) = result.reset_waiting {
                                waiting_for_pid_file = reset;
                                if !reset {
                                    pid_file_timeout = None;
                                }
                            }
                            if result.flow.is_break() {
                                break;
                            }
                        }
                    }
                }

                // Handle internal messages (from spawned tasks)
                maybe_internal = self.internal_rx.recv() => {
                    match maybe_internal {
                        Some(InternalMsg::ExecStartPreOk) => {
                            if self.core.state == ServiceState::Starting
                                && let Err(e) = self.spawn_exec_start().await
                            {
                                apply_start_failure(
                                    &mut self.core,
                                    &mut self.restart_timer,
                                    format!("cannot spawn ExecStart: {e}"),
                                )
                                .await;
                            }
                        }
                        Some(InternalMsg::ExecStartPreErr { error }) => {
                            if self.core.state == ServiceState::Starting {
                                // Failed, restarted after RestartSec or halted, depending on Restart=
                                apply_start_failure(
                                    &mut self.core,
                                    &mut self.restart_timer,
                                    format!("ExecStartPre failed: {error}"),
                                )
                                .await;
                            }
                        }
                        Some(InternalMsg::ExecStartOk { pgid }) => {
                            // ExecStart completed successfully (forked and exited)
                            if self.core.state == ServiceState::Starting {
                                self.pgid = pgid;  // Save PGID for process group tracking
                                self.core.pgid = pgid;  // Sync to core for status reporting
                                self.last_known_pid = pgid; // Initialize with leader PID
                                self.core.last_known_pid = pgid; // Sync to core for environment variables

                                if self.pid_file.is_some() {
                                    // PIDFile is configured - wait for it as before
                                    waiting_for_pid_file = true;
                                    let timeout = self.core.timeout_start.unwrap_or(DEFAULT_TIMEOUT);
                                    pid_file_timeout = Some(tokio::time::Instant::now() + timeout);
                                    info!(service=%self.core.name, "ExecStart completed, waiting for PID file");
                                } else if let Some(pgid_val) = pgid {
                                    // No PIDFile, but we have PGID - transition to Running
                                    // and monitor via process group
                                    if let Some(ctx) = &self.prefix_ctx {
                                        ctx.pid.store(pgid_val, Ordering::Relaxed);
                                    }
                                    info!(service=%self.core.name, pgid=pgid_val, "No PIDFile configured, monitoring via process group");
                                    self.core.publish_state(ServiceState::Running);
                                    let _ = self.core.event_tx.send(ServiceEvent::Started {
                                        name: self.core.name.clone(),
                                        pid: pgid_val,  // Use PGID as the "main" PID for events
                                    }).await;
                                } else {
                                    // No PIDFile and no PGID - error
                                    apply_start_failure(
                                        &mut self.core,
                                        &mut self.restart_timer,
                                        "No PIDFile configured and no PGID available".to_string(),
                                    )
                                    .await;
                                }
                            }
                        }
                        Some(InternalMsg::SpawnErr { error }) => {
                            if self.core.state == ServiceState::Starting {
                                apply_start_failure(&mut self.core, &mut self.restart_timer, error)
                                    .await;
                            }
                        }
                        Some(InternalMsg::SpawnOk { child, log_handle, dynamic_ctx }) => {
                            // For forking services, SpawnOk is received when ExecStart exits successfully
                            // OR immediately if no PIDFile is configured.
                            // We save the child handle and log handle to keep the LogCollector alive
                            // and to ensure proper cleanup.
                            debug!(service=%self.core.name, has_log_handle=log_handle.is_some(), "SpawnOk received");
                            self.child = Some(child);
                            if log_handle.is_some() {
                                self.log_handle = log_handle;
                            }
                            // Store dynamic prefix context
                            if let Some(ctx) = dynamic_ctx {
                                ctx.restarts.store(self.core.restarts, Ordering::Relaxed);
                                self.prefix_ctx = Some(ctx);
                            }
                        }
                        None => {
                            // Internal channel closed - ignore
                        }
                    }
                }

                // The delay of a pending automatic restart (state Backoff) has elapsed
                _ = async { self.restart_timer.as_mut().unwrap().await }, if self.restart_timer.is_some() => {
                    self.restart_timer = None;
                    self.core.next_restart_at = None;
                    info!(service=%self.core.name, "restart delay elapsed, starting service");
                    self.start().await;
                }

                // Poll PID file when waiting for it
                _ = pid_poll_interval.tick(), if waiting_for_pid_file => {
                    // Check timeout first
                    if let Some(deadline) = pid_file_timeout
                        && tokio::time::Instant::now() >= deadline {
                            error!(service=%self.core.name, "Timeout waiting for PID file");
                            waiting_for_pid_file = false;
                            pid_file_timeout = None;
                            apply_start_failure(
                                &mut self.core,
                                &mut self.restart_timer,
                                "Timeout waiting for PID file".to_string(),
                            )
                            .await;
                            continue;
                        }

                    match self.poll_pid_file() {
                        Ok(Some(pid)) => {
                            // Found PID and process is alive
                            info!(service=%self.core.name, pid=pid, "Found PID from PID file, service is running");
                            self.core.pid = Some(pid);
                            // When runr is the daemon's parent (subreaper), remember its
                            // exit status: it is reparented to us when ExecStart exits.
                            ReaperRegistry::global().register(pid);
                            self.core.last_known_pid = Some(pid);
                            self.last_known_pid = Some(pid);
                            if let Some(ctx) = &self.prefix_ctx {
                                ctx.pid.store(pid, Ordering::Relaxed);
                            }

                            // Remember what tells the daemon apart from a later
                            // process that gets the same PID.
                            self.daemon_mark = ProcessMark::capture(pid, self.proc_root());

                            waiting_for_pid_file = false;
                            pid_file_timeout = None;
                            self.core.publish_state(ServiceState::Running);
                            let _ = self.core.event_tx.send(ServiceEvent::Started {
                                name: self.core.name.clone(),
                                pid,
                            }).await;
                        }
                        Ok(None) => {
                            // PID file doesn't exist yet, keep waiting
                        }
                        Err(e) => {
                            // Error reading PID file or process not alive
                            // We give it a 1-second grace period after ExecStart exits
                            // because some daemons might write the PID file but the process
                            // is not immediately visible/active in /proc.
                            let timeout = self.core.timeout_start.unwrap_or(DEFAULT_TIMEOUT);
                            let start_time = pid_file_timeout.map(|d| d - timeout);
                            let elapsed = start_time.map(|st| tokio::time::Instant::now().duration_since(st)).unwrap_or(Duration::from_secs(0));

                            if elapsed > Duration::from_secs(1) {
                                error!(service=%self.core.name, error=%e, "Failed to poll PID file after grace period");
                                waiting_for_pid_file = false;
                                pid_file_timeout = None;
                                apply_start_failure(&mut self.core, &mut self.restart_timer, e.to_string())
                                    .await;
                            }
                        }
                    }
                }

                // Periodically check if forked process is still alive
                _ = alive_check_interval.tick(), if self.core.state == ServiceState::Running && (self.core.pid.is_some() || self.pgid.is_some()) => {
                    if let Some(pid) = self.core.pid {
                        // We have a specific PID (from PIDFile) - check it directly
                        let proc_root = self.proc_root();

                        // First check if process exists at all
                        if !is_process_alive(pid) {
                            // Process with current PID is not alive
                            // Before treating as exit, check if PIDFile has a new PID
                            // (daemon might have restarted and written a new PID)
                            if let Ok(Some(new_pid)) = self.poll_pid_file()
                                && new_pid != pid {
                                    // PIDFile contains a different PID - daemon restarted
                                    info!(
                                        service=%self.core.name,
                                        old_pid=pid,
                                        new_pid=new_pid,
                                        "Daemon restarted with new PID (detected via PIDFile)"
                                    );
                                    ReaperRegistry::global().unregister(pid);
                                    ReaperRegistry::global().register(new_pid);
                                    self.core.pid = Some(new_pid);
                                    self.core.last_known_pid = Some(new_pid);
                                    self.last_known_pid = Some(new_pid);

                                    self.daemon_mark = ProcessMark::capture(new_pid, &proc_root);
                                    continue;
                                }

                            info!(service=%self.core.name, pid=pid, "Forked process exited");

                            // Reap the daemon (runr is its parent when it is a subreaper)
                            // to learn how it exited; otherwise the status is unknown.
                            let status = Self::daemon_exit_status(pid);

                            self.daemon_mark = ProcessMark::default();
                            self.handle_forked_exit(status).await;
                            continue;
                        }

                        // The process exists, but it may be another one: the daemon
                        // may have exited and its PID may have been given to a new
                        // process since the last check. (The command line used to be
                        // compared here: a daemon that changes it with setproctitle()
                        // was taken for exited.)
                        if self.pid_was_reused(pid) {
                            warn!(
                                service=%self.core.name,
                                pid=pid,
                                "PID of the daemon belongs to another process now; the daemon has exited"
                            );
                            self.daemon_mark = ProcessMark::default();
                            let status = Self::daemon_exit_status(pid);
                            self.handle_forked_exit(status).await;
                        }
                    } else if let Some(pgid) = self.pgid {
                        // No specific PID, but we have PGID - check if any process in the group is alive

                        // 1. Try last known PID (most efficient)
                        let is_alive_check = if let Some(l_pid) = self.last_known_pid {
                            if is_process_alive(l_pid) {
                                true
                            } else {
                                self.last_known_pid = None;
                                false
                            }
                        } else {
                            false
                        };

                        // 2. Fallback to /proc scan (expensive)
                        let is_alive = if !is_alive_check {
                            #[cfg(target_os = "linux")]
                            {
                                let proc_root = self.proc_root();
                                let pids = find_pids_in_process_group(pgid, &proc_root);
                                if !pids.is_empty() {
                                    // Found living processes in the group - cache one of them
                                    self.last_known_pid = Some(pids[0]);
                                    self.core.last_known_pid = Some(pids[0]);
                                    info!(service=%self.core.name, pgid=pgid, pids=?pids, "Found child PIDs in group via /proc");
                                    true
                                } else {
                                    debug!(service=%self.core.name, pgid=pgid, "No child PIDs found in group via /proc");
                                    false
                                }
                            }
                            #[cfg(not(target_os = "linux"))]
                            {
                                false
                            }
                        } else {
                            true
                        };

                        if !is_alive {
                            info!(service=%self.core.name, pgid=pgid, "All processes in group exited");
                            self.last_known_pid = None;
                            self.core.last_known_pid = None;
                            let status = ExitStatus { code: None, signal: None };
                            self.handle_forked_exit(status).await;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
