use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use anyhow::Result;
use chrono::TimeDelta;
use tracing::{debug, error, info, warn};

// Constants for forking service timeouts and intervals
const PID_POLL_INTERVAL: Duration = Duration::from_millis(100);
const ALIVE_CHECK_INTERVAL: Duration = Duration::from_secs(1);

use crate::common::DEFAULT_TIMEOUT;
use crate::common::env::get_proc_root;
#[cfg(target_os = "linux")]
use crate::common::proc::find_pids_in_process_group;
use crate::common::proc::{read_proc_cmdline, read_proc_state};
use crate::config::service::{KillMode, LogSection, RestartPolicy, ServiceSection};
use crate::log_collector::prefix_sink::DynamicPrefixContext;
use crate::log_collector::service::log_section_to_config;
use crate::orchestration::actors::ServiceHandle;
use crate::orchestration::actors::common::{
    InternalMsg, cleanup_child_and_log, cleanup_child_and_log_with_kill_mode,
    compute_restart_decision, is_process_alive, read_pid_file, run_exec_start_pre, signal_process,
    spawn_forking_exec_start,
};
use crate::orchestration::actors::core::ServiceActorCore;
use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceState};
use crate::orchestration::process::runner::{
    ChildHandle, ExitStatus, ProcessRunner, ProcessSignal,
};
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
/// after the original process exits), we store the command line of the process
/// when it starts. During alive checks, we compare the current cmdline with
/// the expected one. If they differ, we know the PID has been reused.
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

    // Expected command line of the forked process (for PID reuse protection)
    // Stored when the process starts, compared during alive checks
    expected_cmdline: Option<String>,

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
            expected_cmdline: None,
            pgid: None,
            last_known_pid: None,
            cmd_rx,
            event_rx: Some(event_rx),
            internal_tx,
            internal_rx,
            child: None,
            log_handle: None,
            prefix_ctx: None,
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

        warn!(service=%self.core.name, state=?self.core.state, "starting forking service");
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

            warn!(service=%self.core.name, command=%cmd, ignore_errors=ignore_err, "running ExecStartPre");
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
        warn!(service=%self.core.name, command=?spec.argv, "spawning ExecStart for forking service");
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
        if !matches!(
            self.core.state,
            ServiceState::Running | ServiceState::Starting
        ) {
            return Ok(());
        }
        warn!(service=%self.core.name, state=?self.core.state, "stopping forking service");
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
                    warn!(service=%self.core.name, command=?spec.argv, "running ExecStop");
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

        // Send SIGTERM to the forked process or process group
        let kill_mode = self.core.service.kill_mode;
        if let Some(pid) = self.core.pid {
            // We have a specific PID (from PIDFile)
            // SIGTERM phase: depends on KillMode
            match kill_mode {
                KillMode::ControlGroup => {
                    // Signal the entire process group if we have PGID, otherwise just the PID
                    if let Some(pgid) = self.pgid {
                        warn!(service=%self.core.name, pgid=pgid, "sending SIGTERM to process group");
                        unsafe { libc::kill(-pgid, libc::SIGTERM) };
                    } else {
                        warn!(service=%self.core.name, pid=pid, "sending SIGTERM to forked process (no PGID)");
                        let _ = signal_process(pid, libc::SIGTERM);
                    }
                }
                KillMode::Mixed | KillMode::Process => {
                    warn!(service=%self.core.name, pid=pid, "sending SIGTERM to main process only");
                    let _ = signal_process(pid, libc::SIGTERM);
                }
                KillMode::None => {
                    warn!(service=%self.core.name, pid=pid, "KillMode=none, skipping SIGTERM");
                }
            }

            // Wait for process to exit with timeout
            let deadline = tokio::time::Instant::now() + self.core.kill_timeout;
            let mut exited = false;

            while tokio::time::Instant::now() < deadline {
                if !is_process_alive(pid) {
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
                            unsafe { libc::kill(-pgid, libc::SIGKILL) };
                        } else {
                            warn!(service=%self.core.name, pid=pid, "stop timeout reached, sending SIGKILL to forked process (no PGID)");
                            let _ = signal_process(pid, libc::SIGKILL);
                        }
                    }
                }
                // Wait a bit for SIGKILL to take effect
                tokio::time::sleep(PID_POLL_INTERVAL).await;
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
                    warn!(service=%self.core.name, pgid=pgid, "sending SIGTERM to process group");
                    unsafe { libc::kill(-pgid, libc::SIGTERM) };
                }
                KillMode::Mixed | KillMode::Process => {
                    // Try to signal only the main process via last_known_pid
                    if let Some(l_pid) = self.last_known_pid {
                        warn!(service=%self.core.name, pid=l_pid, "sending SIGTERM to last known PID");
                        let _ = signal_process(l_pid, libc::SIGTERM);
                    } else {
                        warn!(service=%self.core.name, pgid=pgid, "no last known PID, falling back to SIGTERM on process group");
                        unsafe { libc::kill(-pgid, libc::SIGTERM) };
                    }
                }
                KillMode::None => {
                    warn!(service=%self.core.name, pgid=pgid, "KillMode=none, skipping SIGTERM");
                }
            }

            // Wait for all processes in the group to exit with timeout
            let deadline = tokio::time::Instant::now() + self.core.kill_timeout;
            let mut exited = false;

            while tokio::time::Instant::now() < deadline {
                #[cfg(target_os = "linux")]
                {
                    let proc_root = get_proc_root();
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
                            unsafe { libc::kill(-pgid, libc::SIGKILL) };
                        }
                    }
                    _ => {
                        warn!(service=%self.core.name, pgid=pgid, "stop timeout reached, sending SIGKILL to process group");
                        unsafe { libc::kill(-pgid, libc::SIGKILL) };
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

        self.core.pid = None;
        self.pgid = None;
        self.last_known_pid = None;
        self.core.last_known_pid = None; // Clear on explicit stop
        self.core.publish_state(ServiceState::Stopped);
        Ok(())
    }

    /// Kills the forking service immediately with SIGKILL.
    async fn do_kill(&mut self) -> Result<()> {
        if self.core.state == ServiceState::Stopped {
            return Ok(());
        }
        warn!(service=%self.core.name, state=?self.core.state, "killing forking service (SIGKILL)");
        if self.core.state != ServiceState::Stopping {
            self.core.publish_state(ServiceState::Stopping);
        }

        let mut signal_sent = false;
        let mut target_pid = None;

        if let Some(pid) = self.core.pid {
            warn!(service=%self.core.name, pid=pid, "sending SIGKILL to forked process");
            let _ = signal_process(pid, libc::SIGKILL);
            target_pid = Some(pid);
            signal_sent = true;
        } else if let Some(pgid) = self.pgid {
            warn!(service=%self.core.name, pgid=pgid, "sending SIGKILL to process group");
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
            signal_sent = true;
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

        self.core.pid = None;
        cleanup_child_and_log(&mut self.child, &mut self.log_handle).await;
        self.core.publish_state(ServiceState::Stopped);
        Ok(())
    }

    /// Reloads the forking service configuration.
    /// Runs ExecReload if configured, otherwise sends SIGHUP to the forked process.
    pub async fn do_reload(&mut self) -> Result<()> {
        if self.core.state != ServiceState::Running {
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
                    warn!(service=%self.core.name, command=?spec.argv, "reloading forking service via ExecReload");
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
                warn!(service=%self.core.name, pid=pid, "reloading forking service via SIGHUP");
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
        self.core.pid = None;
        self.last_known_pid = None;
        // Don't clear self.core.last_known_pid here, it's used for the next ExecStart's LAST_PID

        // Clean up the initial child if it's still around
        cleanup_child_and_log(&mut self.child, &mut self.log_handle).await;

        // Handle restart policy using common function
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
            self.core.restarts = self.core.restarts.saturating_add(1);
            if let Some(ctx) = &self.prefix_ctx {
                ctx.restarts.store(self.core.restarts, Ordering::Relaxed);
            }
            self.core.publish_state(ServiceState::Backoff);
            let after = self.core.restart_sec;
            warn!(service=%self.core.name, status=?status, restarts=self.core.restarts, after=?after, policy=?self.core.restart_policy, "forking service exited, restarting");
            self.core.next_restart_at =
                Some(self.core.time.now_utc() + TimeDelta::milliseconds(after.as_millis() as i64));
            let _ = self
                .core
                .event_tx
                .send(ServiceEvent::RestartScheduled {
                    name: self.core.name.clone(),
                    after_ms: after.as_millis() as u64,
                })
                .await;
            tokio::time::sleep(after).await;
            self.core.next_restart_at = None;
            let _ = self.do_start().await;
        } else {
            warn!(service=%self.core.name, status=?status, new_state=?decision.new_state, policy=?self.core.restart_policy, "forking service exited, transitioning to new state");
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
                if let Err(e) = self.do_start().await {
                    error!(error=%e, "start failed");
                    self.core.publish_state(ServiceState::Failed);
                    let _ = self
                        .core
                        .event_tx
                        .send(ServiceEvent::Failed {
                            name: self.core.name.clone(),
                            error: e.to_string(),
                        })
                        .await;
                }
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
                self.do_kill().await.ok();
                CommandResult {
                    flow: ControlFlow::Continue(()),
                    reset_waiting: Some(false),
                }
            }
            ServiceCommand::UpdateConfig(new_config) => {
                let was_failed = self.core.state == ServiceState::Failed;
                self.core.update_config(*new_config);
                // If service was Failed and new restart policy allows restart,
                // schedule a restart so the updated config takes effect immediately
                if was_failed
                    && matches!(
                        self.core.restart_policy,
                        RestartPolicy::Always | RestartPolicy::OnFailure
                    )
                {
                    self.core.restarts = self.core.restarts.saturating_add(1);
                    if let Some(ctx) = &self.prefix_ctx {
                        ctx.restarts.store(self.core.restarts, Ordering::Relaxed);
                    }
                    self.core.publish_state(ServiceState::Backoff);
                    let after = self.core.restart_sec;
                    warn!(service=%self.core.name, restarts=self.core.restarts, after=?after, policy=?self.core.restart_policy, "config updated while Failed, restarting with new policy");
                    self.core.next_restart_at = Some(
                        self.core.time.now_utc()
                            + TimeDelta::milliseconds(after.as_millis() as i64),
                    );
                    let _ = self
                        .core
                        .event_tx
                        .send(ServiceEvent::RestartScheduled {
                            name: self.core.name.clone(),
                            after_ms: after.as_millis() as u64,
                        })
                        .await;
                    tokio::time::sleep(after).await;
                    self.core.next_restart_at = None;
                    let _ = self.do_start().await;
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
                                && let Err(e) = self.spawn_exec_start().await {
                                    error!(error=%e, "Failed to spawn ExecStart after ExecStartPre");
                                    self.core.publish_state(ServiceState::Failed);
                                    let _ = self.core.event_tx.send(ServiceEvent::Failed {
                                        name: self.core.name.clone(),
                                        error: e.to_string(),
                                    }).await;
                                }
                        }
                        Some(InternalMsg::ExecStartPreErr { error }) => {
                            if self.core.state == ServiceState::Starting {
                                error!(error=%error, "ExecStartPre failed");
                                let _ = self.core.event_tx.send(ServiceEvent::Failed {
                                    name: self.core.name.clone(),
                                    error,
                                }).await;
                                self.core.publish_state(ServiceState::Failed);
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
                                    error!(service=%self.core.name, "No PIDFile configured and no PGID available");
                                    self.core.publish_state(ServiceState::Failed);
                                    let _ = self.core.event_tx.send(ServiceEvent::Failed {
                                        name: self.core.name.clone(),
                                        error: "No PIDFile configured and no PGID available".to_string(),
                                    }).await;
                                }
                            }
                        }
                        Some(InternalMsg::SpawnErr { error }) => {
                            if self.core.state == ServiceState::Starting {
                                error!(error=%error, "ExecStart failed");
                                self.core.publish_state(ServiceState::Failed);
                                let _ = self.core.event_tx.send(ServiceEvent::Failed {
                                    name: self.core.name.clone(),
                                    error,
                                }).await;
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

                // Poll PID file when waiting for it
                _ = pid_poll_interval.tick(), if waiting_for_pid_file => {
                    // Check timeout first
                    if let Some(deadline) = pid_file_timeout
                        && tokio::time::Instant::now() >= deadline {
                            error!(service=%self.core.name, "Timeout waiting for PID file");
                            waiting_for_pid_file = false;
                            pid_file_timeout = None;
                            self.core.publish_state(ServiceState::Failed);
                            let _ = self.core.event_tx.send(ServiceEvent::Failed {
                                name: self.core.name.clone(),
                                error: "Timeout waiting for PID file".to_string(),
                            }).await;
                            continue;
                        }

                    match self.poll_pid_file() {
                        Ok(Some(pid)) => {
                            // Found PID and process is alive
                            info!(service=%self.core.name, pid=pid, "Found PID from PID file, service is running");
                            self.core.pid = Some(pid);
                            self.core.last_known_pid = Some(pid);
                            self.last_known_pid = Some(pid);
                            if let Some(ctx) = &self.prefix_ctx {
                                ctx.pid.store(pid, Ordering::Relaxed);
                            }

                            // Store the cmdline for PID reuse protection
                            // We read it from /proc/{pid}/cmdline and store it for later comparison
                            let proc_root = get_proc_root();
                            match read_proc_cmdline(pid, &proc_root) {
                                Ok(cmdline) => {
                                    if let Some(ref cmd) = cmdline {
                                        info!(service=%self.core.name, pid=pid, cmdline=%cmd, "Stored cmdline for PID reuse protection");
                                    }
                                    self.expected_cmdline = cmdline;
                                }
                                Err(e) => {
                                    // Non-fatal: we can still monitor the process, just without PID reuse protection
                                    warn!(service=%self.core.name, pid=pid, error=%e, "Failed to read cmdline for PID reuse protection");
                                    self.expected_cmdline = None;
                                }
                            }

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
                                self.core.publish_state(ServiceState::Failed);
                                let _ = self.core.event_tx.send(ServiceEvent::Failed {
                                    name: self.core.name.clone(),
                                    error: e.to_string(),
                                }).await;
                            }
                        }
                    }
                }

                // Periodically check if forked process is still alive
                _ = alive_check_interval.tick(), if self.core.state == ServiceState::Running && (self.core.pid.is_some() || self.pgid.is_some()) => {
                    if let Some(pid) = self.core.pid {
                        // We have a specific PID (from PIDFile) - check it directly
                        let proc_root = get_proc_root();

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
                                    self.core.pid = Some(new_pid);
                                    self.core.last_known_pid = Some(new_pid);
                                    self.last_known_pid = Some(new_pid);

                                    // Update expected cmdline for the new process
                                    match read_proc_cmdline(new_pid, &proc_root) {
                                        Ok(cmdline) => {
                                            if let Some(ref cmd) = cmdline {
                                                info!(service=%self.core.name, pid=new_pid, cmdline=%cmd, "Updated cmdline for new PID");
                                            }
                                            self.expected_cmdline = cmdline;
                                        }
                                        Err(e) => {
                                            warn!(service=%self.core.name, pid=new_pid, error=%e, "Failed to read cmdline for new PID");
                                            self.expected_cmdline = None;
                                        }
                                    }
                                    continue;
                                }

                            warn!(service=%self.core.name, pid=pid, "Forked process exited");

                            // Try to get exit status from /proc/{pid}/stat if process is zombie
                            // This is a best-effort attempt - zombies are usually reaped quickly
                            let status = match read_proc_state(pid, &proc_root) {
                                Ok(Some('Z')) => {
                                    // Process is zombie - we could potentially read exit status
                                    // but it's complex and unreliable, so we just note it
                                    info!(service=%self.core.name, pid=pid, "Process is zombie, exit status unavailable");
                                    ExitStatus { code: None, signal: None }
                                }
                                _ => {
                                    // Process is gone or in another state
                                    ExitStatus { code: None, signal: None }
                                }
                            };

                            self.expected_cmdline = None;
                            self.handle_forked_exit(status).await;
                            continue;
                        }

                        // Process exists - check for PID reuse by comparing cmdline
                        if let Some(ref expected) = self.expected_cmdline {
                            match read_proc_cmdline(pid, &proc_root) {
                                Ok(Some(current)) => {
                                    if &current != expected {
                                        // PID has been reused by a different process!
                                        warn!(
                                            service=%self.core.name,
                                            pid=pid,
                                            expected_cmdline=%expected,
                                            current_cmdline=%current,
                                            "PID reuse detected! Different process is using the same PID"
                                        );

                                        // Treat this as process exit - the original process is gone
                                        self.expected_cmdline = None;
                                        let status = ExitStatus { code: None, signal: None };
                                        self.handle_forked_exit(status).await;
                                    }
                                }
                                Ok(None) => {
                                    // cmdline is empty - process might be exiting or it's a kernel thread
                                    // This is suspicious for a user-space daemon, treat as exit
                                    warn!(service=%self.core.name, pid=pid, "Process cmdline is empty, treating as exited");
                                    self.expected_cmdline = None;
                                    let status = ExitStatus { code: None, signal: None };
                                    self.handle_forked_exit(status).await;
                                }
                                Err(e) => {
                                    // Error reading cmdline - might be permission issue or process exiting
                                    // Log but don't treat as fatal - fall back to basic alive check
                                    warn!(service=%self.core.name, pid=pid, error=%e, "Failed to read cmdline for PID validation");
                                }
                            }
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
                                let proc_root = get_proc_root();
                                let pids = find_pids_in_process_group(pgid, &proc_root);
                                if !pids.is_empty() {
                                    // Found living processes in the group - cache one of them
                                    self.last_known_pid = Some(pids[0]);
                                    self.core.last_known_pid = Some(pids[0]);
                                    warn!(service=%self.core.name, pgid=pgid, pids=?pids, "Found child PIDs in group via /proc");
                                    true
                                } else {
                                    warn!(service=%self.core.name, pgid=pgid, "No child PIDs found in group via /proc");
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
                            warn!(service=%self.core.name, pgid=pgid, "All processes in group exited");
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
