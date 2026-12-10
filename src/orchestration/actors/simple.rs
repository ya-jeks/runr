use std::collections::BTreeMap;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{error, info, instrument, warn};

use crate::common::DEFAULT_TIMEOUT;
use crate::common::env::get_proc_root;
use crate::common::proc::ProcessMark;
use crate::config::service::{KillMode, LogSection, RestartPolicy, ServiceSection, ServiceType};
use crate::log_collector::prefix_sink::DynamicPrefixContext;
use crate::log_collector::service::{log_section_to_config, spawn_with_logging};
use crate::orchestration::actors::common::{
    InternalMsg, LOG_COLLECTOR_GRACE_PERIOD, RestartTimer, apply_start_failure, cancel_restart,
    cleanup_child_and_log, cleanup_child_and_log_with_kill_mode, compute_restart_decision,
    is_process_alive, run_exec_start_pre, schedule_restart, signal_process, signal_process_group,
    wait_for_group_exit,
};
use crate::orchestration::actors::core::ServiceActorCore;
use crate::orchestration::actors::{ServiceActor, ServiceHandle};
use crate::orchestration::domain::{ServiceCommand, ServiceEvent, ServiceState};
use crate::orchestration::process::runner::{
    ChildHandle, ExitStatus, ProcessRunner, ProcessSignal,
};
use crate::orchestration::time::{SystemTimeProvider, TimeProvider};

/// Simple service actor implementation (Type=simple/exec).
pub struct SimpleServiceActor {
    // Core fields shared with ForkingServiceActor
    core: ServiceActorCore,

    log: Option<LogSection>,

    // control (non-shared)
    cmd_rx: mpsc::Receiver<ServiceCommand>,
    event_rx: Option<mpsc::Receiver<ServiceEvent>>,

    // internal messages to self (for non-blocking operations)
    internal_tx: mpsc::Sender<InternalMsg>,
    internal_rx: mpsc::Receiver<InternalMsg>,

    // child process state
    child: Option<Box<dyn ChildHandle>>,
    log_handle: Option<JoinHandle<Result<()>>>,

    // dynamic prefix context for %p and %R placeholders
    prefix_ctx: Option<Arc<DynamicPrefixContext>>,

    // AdoptSurvivors: PGID of the process group and adopted PID after exec-upgrade
    pgid: Option<i32>,
    adopted_pid: Option<i32>,
    // What tells the adopted process apart from a later process with the same PID.
    adopted_mark: ProcessMark,

    // timer of a pending automatic restart (service is in Backoff meanwhile)
    restart_timer: RestartTimer,
}

impl SimpleServiceActor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        service: ServiceSection,
        log: Option<LogSection>,
        runner: Arc<dyn ProcessRunner>,
        kill_timeout: Duration,
        restart_policy: RestartPolicy,
        restart_sec: Duration,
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
            Arc::new(SystemTimeProvider::new()),
        )
    }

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
            cmd_rx,
            event_rx: Some(event_rx),
            internal_tx,
            internal_rx,
            child: None,
            log_handle: None,
            prefix_ctx: None,
            pgid: None,
            adopted_pid: None,
            adopted_mark: ProcessMark::default(),
            restart_timer: None,
        }
    }

    async fn do_start(&mut self) -> Result<()> {
        if !matches!(
            self.core.state,
            ServiceState::Stopped | ServiceState::Failed | ServiceState::Backoff
        ) {
            return Ok(());
        }
        // Starting now: a restart that was scheduled for later is no longer needed.
        cancel_restart(&mut self.core, &mut self.restart_timer);

        info!(service=%self.core.name, state=?self.core.state, "starting service");
        self.core.publish_state(ServiceState::Starting);

        // Build runtime env for ExecStartPre (LAST_PID from previous run if available)
        let mut runtime_env = BTreeMap::new();
        if let Some(pid) = self.core.pid {
            runtime_env.insert("LAST_PID".to_string(), pid.to_string());
        } else if let Some(lpid) = self.core.last_known_pid {
            runtime_env.insert("LAST_PID".to_string(), lpid.to_string());
        }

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

    async fn spawn_exec_start(&mut self) -> Result<()> {
        // Build runtime env with LAST_PID from previous run (for restart scenarios)
        let mut runtime_env = BTreeMap::new();
        if let Some(pid) = self.core.pid {
            runtime_env.insert("LAST_PID".to_string(), pid.to_string());
        } else if let Some(lpid) = self.core.last_known_pid {
            runtime_env.insert("LAST_PID".to_string(), lpid.to_string());
        }

        let spec = self
            .core
            .mk_spawn_spec_with_runtime_env(&self.core.service.exec_start, &runtime_env)?;
        info!(service=%self.core.name, command=?spec.argv, "spawning ExecStart");
        let log_cfg = match &self.log {
            Some(l) => Some(log_section_to_config(l, Some(&self.core.name))?),
            None => None,
        };
        let runner = self.core.runner.clone();
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            let res = spawn_with_logging(runner.as_ref(), spec, log_cfg).await;
            match res {
                Ok((child, log_handle, dynamic_ctx)) => {
                    let _ = tx
                        .send(InternalMsg::SpawnOk {
                            child,
                            log_handle,
                            dynamic_ctx,
                        })
                        .await;
                }
                Err(e) => {
                    let _ = tx
                        .send(InternalMsg::SpawnErr {
                            error: e.to_string(),
                        })
                        .await;
                }
            }
        });
        Ok(())
    }

    /// Clears the references to the process after it is gone.
    fn forget_process(&mut self) {
        self.core.pid = None;
        self.core.pgid = None;
        self.adopted_pid = None;
        self.pgid = None;
    }

    async fn do_stop(&mut self) -> Result<()> {
        // A stop always cancels a pending automatic restart.
        cancel_restart(&mut self.core, &mut self.restart_timer);
        match self.core.state {
            ServiceState::Running | ServiceState::Starting => {}
            ServiceState::Failed | ServiceState::Backoff => {
                // Nothing to signal. The stop resets the service so that it stays
                // down instead of being restarted or reported as failed.
                info!(service=%self.core.name, state=?self.core.state, "resetting service to Stopped");
                self.forget_process();
                self.core.publish_state(ServiceState::Stopped);
                return Ok(());
            }
            _ => return Ok(()),
        }
        info!(service=%self.core.name, state=?self.core.state, "stopping service");
        self.core.publish_state(ServiceState::Stopping);

        if let Some(exec_stop) = &self.core.service.exec_stop {
            // Build runtime env with MAINPID and LAST_PID for ExecStop
            let mut runtime_env = BTreeMap::new();
            if let Some(pid) = self.core.pid {
                runtime_env.insert("MAINPID".to_string(), pid.to_string());
                runtime_env.insert("LAST_PID".to_string(), pid.to_string());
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
                    // We run ExecStop and wait for it with timeout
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

        // Send SIGTERM phase
        if let Some(child) = &self.child {
            match self.core.service.kill_mode {
                KillMode::ControlGroup => {
                    info!(service=%self.core.name, pid=?self.core.pid, "sending SIGTERM to process group");
                    let _ = child.signal_group(ProcessSignal::Term);
                }
                KillMode::Mixed | KillMode::Process => {
                    info!(service=%self.core.name, pid=?self.core.pid, "sending SIGTERM to main process only");
                    let _ = child.signal(ProcessSignal::Term);
                }
                KillMode::None => {
                    info!(service=%self.core.name, pid=?self.core.pid, "KillMode=none, skipping SIGTERM");
                }
            }
        } else if let Some(adopted) = self.living_adopted_pid() {
            // Adopted mode: signal via signal_process() (negative PID = process group)
            match self.core.service.kill_mode {
                KillMode::ControlGroup => {
                    if let Some(pgid) = self.pgid {
                        info!(service=%self.core.name, pgid, "sending SIGTERM to process group (adopted)");
                        signal_process_group(pgid, adopted, libc::SIGTERM);
                    } else {
                        let _ = signal_process(adopted, libc::SIGTERM);
                    }
                }
                KillMode::Mixed | KillMode::Process => {
                    info!(service=%self.core.name, pid=adopted, "sending SIGTERM to adopted process");
                    let _ = signal_process(adopted, libc::SIGTERM);
                }
                KillMode::None => {
                    info!(service=%self.core.name, pid=adopted, "KillMode=none, skipping SIGTERM (adopted)");
                }
            }
        }

        // Wait for graceful exit with timeout
        let deadline = tokio::time::sleep(self.core.kill_timeout);
        tokio::pin!(deadline);
        let mut waited = false;
        let mut exit_status: Option<ExitStatus> = None;
        if let Some(child) = &mut self.child {
            tokio::select! {
                st = child.wait() => {
                    if let Ok(s) = st { exit_status = Some(s); }
                    waited = true;
                }
                _ = &mut deadline => { /* timeout */ }
            }
        } else if self.adopted_pid.is_some() {
            // Adopted mode: poll for death
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(100)) => {
                        if let Some(pid) = self.adopted_pid {
                            // A reused PID is "alive", but the adopted process is gone.
                            if !is_process_alive(pid) || self.adopted_pid_was_reused(pid) {
                                exit_status = Some(ExitStatus { code: None, signal: None });
                                waited = true;
                                break;
                            }
                        } else {
                            waited = true;
                            break;
                        }
                    }
                    _ = &mut deadline => { break; }
                }
            }
        }

        // SIGKILL fallback on timeout
        if !waited {
            if let Some(child) = &self.child {
                match self.core.service.kill_mode {
                    KillMode::Process => {
                        warn!(service=%self.core.name, pid=?self.core.pid, "stop timeout reached, sending SIGKILL to main process only");
                        let _ = child.signal(ProcessSignal::Kill);
                    }
                    _ => {
                        warn!(service=%self.core.name, pid=?self.core.pid, "stop timeout reached, sending SIGKILL to process group");
                        let _ = child.signal_group(ProcessSignal::Kill);
                    }
                }
            } else if let Some(adopted) = self.living_adopted_pid() {
                if let Some(pgid) = self.pgid {
                    warn!(service=%self.core.name, pgid, "stop timeout, sending SIGKILL to process group (adopted)");
                    signal_process_group(pgid, adopted, libc::SIGKILL);
                } else {
                    let _ = signal_process(adopted, libc::SIGKILL);
                }
            }
            if let Some(child) = &mut self.child
                && let Ok(s) = child.wait().await
            {
                exit_status = Some(s);
            }
        }
        // If we received the exit status — publish Exited
        if let Some(status) = exit_status.take() {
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
        }
        // The main process is gone, but the rest of the process group (workers of
        // a wrapper script, helper processes) may still be shutting down after
        // their SIGTERM: they get what is left of the stop timeout instead of a
        // SIGKILL the moment the main process exits.
        if waited
            && !matches!(self.core.service.kill_mode, KillMode::Process)
            && let Some(pgid) = self.pgid
        {
            let remaining = deadline
                .deadline()
                .saturating_duration_since(tokio::time::Instant::now());
            if !wait_for_group_exit(pgid, remaining).await {
                warn!(
                    service=%self.core.name,
                    pgid,
                    "processes of the group are still alive after the stop timeout"
                );
            }
        }
        self.forget_process();
        cleanup_child_and_log_with_kill_mode(
            &mut self.child,
            &mut self.log_handle,
            self.core.service.kill_mode,
        )
        .await;
        self.core.publish_state(ServiceState::Stopped);
        Ok(())
    }

    /// Stops the service immediately with SIGKILL; it is not restarted.
    ///
    /// With `main_only` the children of the service are left alone (like
    /// `KillMode=process`), otherwise the whole process group is killed.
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
            "killing service (SIGKILL)"
        );
        if self.core.state != ServiceState::Stopping {
            self.core.publish_state(ServiceState::Stopping);
        }

        if let Some(child) = &self.child {
            if main_only {
                let _ = child.signal(ProcessSignal::Kill);
            } else {
                let _ = child.signal_group(ProcessSignal::Kill);
            }
        } else if let Some(adopted) = self.living_adopted_pid() {
            match (main_only, self.pgid) {
                (false, Some(pgid)) => {
                    info!(service=%self.core.name, pgid, "sending SIGKILL to process group (adopted)");
                    signal_process_group(pgid, adopted, libc::SIGKILL);
                }
                _ => {
                    let _ = signal_process(adopted, libc::SIGKILL);
                }
            }
        }

        let mut exit_status: Option<ExitStatus> = None;
        if let Some(child) = &mut self.child
            && let Ok(s) = child.wait().await
        {
            exit_status = Some(s);
        }

        if let Some(status) = exit_status.take() {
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
        }
        self.forget_process();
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

    async fn do_reload(&mut self) -> Result<()> {
        if self.core.state != ServiceState::Running {
            return Ok(());
        }

        if let Some(exec_reload) = &self.core.service.exec_reload {
            // Build runtime env with MAINPID and LAST_PID for ExecReload
            let mut runtime_env = BTreeMap::new();
            if let Some(pid) = self.core.pid {
                runtime_env.insert("MAINPID".to_string(), pid.to_string());
                runtime_env.insert("LAST_PID".to_string(), pid.to_string());
            }

            // mk_spawn_spec_with_runtime_env handles expand_env_vars with runtime vars
            match self
                .core
                .mk_spawn_spec_with_runtime_env(exec_reload, &runtime_env)
            {
                Ok(spec) if !spec.argv.is_empty() => {
                    info!(service=%self.core.name, command=?spec.argv, "reloading service via ExecReload");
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
                    warn!(service=%self.core.name, error=%e, "ExecReload command failed to build; reload skipped");
                }
                _ => {}
            }
        } else {
            // Default behavior: send HUP to the process group
            if let Some(child) = &self.child {
                info!(service=%self.core.name, pid=?self.core.pid, "reloading service via SIGHUP");
                let _ = child.signal_group(ProcessSignal::Hup);
            } else if let Some(pgid) = self.pgid {
                info!(service=%self.core.name, pgid, "reloading adopted service via SIGHUP to group");
                signal_process_group(
                    pgid,
                    self.living_adopted_pid().unwrap_or(pgid),
                    libc::SIGHUP,
                );
            }
        }
        Ok(())
    }

    /// Whether the adopted process exited and its PID was given to a different
    /// process. That one is "alive", but it is not the process of the service.
    fn adopted_pid_was_reused(&self, pid: i32) -> bool {
        self.adopted_mark.matches(pid, get_proc_root()) == Some(false)
    }

    /// The adopted process, unless its PID belongs to a different process now:
    /// nothing may be sent to that one.
    fn living_adopted_pid(&self) -> Option<i32> {
        let adopted = self.adopted_pid?;
        if self.adopted_pid_was_reused(adopted) {
            warn!(service=%self.core.name, pid=adopted, "PID of the adopted process belongs to another process; it is not signalled");
            return None;
        }
        Some(adopted)
    }

    /// Scan the process group for surviving non-zombie processes.
    /// Returns the PID of the first survivor, or None.
    #[cfg(target_os = "linux")]
    fn try_adopt_survivors(&self) -> Option<i32> {
        let pgid = self.pgid?;
        let proc_root = crate::common::env::get_proc_root();
        let pids = crate::common::proc::find_pids_in_process_group(pgid, &proc_root);
        pids.into_iter().next()
    }

    #[cfg(not(target_os = "linux"))]
    fn try_adopt_survivors(&self) -> Option<i32> {
        None
    }

    async fn handle_child_exit(&mut self, status: ExitStatus) {
        // --- AdoptSurvivors intercept ---
        // If the process exited cleanly (code 0) and adopt_survivors is enabled,
        // check for surviving processes in the group before doing anything else.
        if self.core.service.adopt_survivors
            && status.code == Some(0)
            && self.core.state == ServiceState::Running
        {
            if let Some(new_pid) = self.try_adopt_survivors() {
                let old_pid = self.core.pid.unwrap_or(-1);
                info!(
                    service=%self.core.name, old_pid, new_pid,
                    "original process exited cleanly, adopting survivor in process group"
                );

                // forget() prevents kill-on-drop (std::mem::forget of inner tokio Child).
                // stdout/stderr pipes were already taken by spawn_with_logging,
                // so the child handle only has PID and signal capability.
                if let Some(mut child) = self.child.take() {
                    child.forget();
                }
                // DO NOT touch self.log_handle — LogCollector is still reading from
                // inherited pipe write-ends held open by the surviving process.

                self.adopted_pid = Some(new_pid);
                self.adopted_mark = ProcessMark::capture(new_pid, get_proc_root());
                self.core.pid = Some(new_pid);
                self.core.last_known_pid = Some(new_pid);
                if let Some(ctx) = &self.prefix_ctx {
                    ctx.pid.store(new_pid, Ordering::Relaxed);
                }
                self.core.sync_shared_status();

                let _ = self
                    .core
                    .event_tx
                    .send(ServiceEvent::Adopted {
                        name: self.core.name.clone(),
                        old_pid,
                        new_pid,
                    })
                    .await;
                let _ = self
                    .core
                    .event_tx
                    .send(ServiceEvent::Started {
                        name: self.core.name.clone(),
                        pid: new_pid,
                    })
                    .await;

                return; // Stay in Running state, skip restart logic
            }
            info!(
                service=%self.core.name,
                "adopt_survivors enabled but no survivors in process group, proceeding with normal exit"
            );
        }

        // --- Original handle_child_exit logic ---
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
        self.forget_process();
        cleanup_child_and_log(&mut self.child, &mut self.log_handle).await;
        self.finish_exit(status, "service exited").await;
    }

    /// Applies the restart policy to a process exit: schedules an automatic
    /// restart (the actor loop keeps processing commands meanwhile) or moves the
    /// service to its terminal state.
    async fn finish_exit(&mut self, status: ExitStatus, reason: &str) {
        let is_oneshot = matches!(self.core.service.r#type, ServiceType::Oneshot);
        let decision = compute_restart_decision(&self.core.restart_policy, &status, is_oneshot);

        // Handle halt request
        if decision.halt_requested {
            error!(service=%self.core.name, status=?status, "service crashed with Restart=halt, requesting system halt");
            let _ = self
                .core
                .event_tx
                .send(ServiceEvent::HaltRequested {
                    name: self.core.name.clone(),
                    status,
                })
                .await;
        }

        // For simple services with Restart=halt and clean exit (code 0), restart the service
        // This is different from forking services which just transition to Stopped
        let should_restart = decision.should_restart
            || (matches!(self.core.restart_policy, RestartPolicy::Halt)
                && !decision.halt_requested
                && status.code == Some(0)
                && !is_oneshot);

        if should_restart {
            schedule_restart(&mut self.core, &mut self.restart_timer, reason);
        } else {
            let log_msg = if is_oneshot {
                "oneshot service exited"
            } else {
                "service exited"
            };
            info!(service=%self.core.name, status=?status, new_state=?decision.new_state, policy=?self.core.restart_policy, "{}, transitioning to new state", log_msg);
            self.core.publish_state(decision.new_state);
        }
    }

    /// Called when the adopted survivor process is detected as dead via polling.
    async fn handle_adopted_exit(&mut self) {
        let Some(adopted) = self.adopted_pid.take() else {
            return;
        };
        self.adopted_mark = ProcessMark::default();
        info!(service=%self.core.name, pid=adopted, "adopted process exited");

        // The adopted process is not a child of runr: its exit status is unknown.
        let status = ExitStatus {
            code: None,
            signal: None,
        };

        let _ = self
            .core
            .event_tx
            .send(ServiceEvent::Exited {
                name: self.core.name.clone(),
                pid: adopted,
                status,
            })
            .await;

        self.forget_process();

        // Clean up log handle: pipe write-ends are closed, LogCollector should get EOF.
        if let Some(h) = self.log_handle.take() {
            let abort = h.abort_handle();
            if tokio::time::timeout(LOG_COLLECTOR_GRACE_PERIOD, h)
                .await
                .is_err()
            {
                abort.abort();
            }
        }

        self.finish_exit(status, "adopted process exited").await;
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

    /// Handles a command from the supervisor.
    /// Returns ControlFlow::Break(()) to exit the run loop, Continue(()) otherwise.
    async fn handle_command(&mut self, cmd: ServiceCommand) -> ControlFlow<()> {
        match cmd {
            ServiceCommand::Start => {
                self.start().await;
                ControlFlow::Continue(())
            }
            ServiceCommand::Stop => {
                if let Err(e) = self.do_stop().await {
                    warn!(service=%self.core.name, error=%e, "stop command failed; service may remain in inconsistent state");
                }
                ControlFlow::Continue(())
            }
            ServiceCommand::Kill => {
                self.do_kill(false).await.ok();
                ControlFlow::Continue(())
            }
            ServiceCommand::KillMain => {
                self.do_kill(true).await.ok();
                ControlFlow::Continue(())
            }
            ServiceCommand::Reload => {
                if let Err(e) = self.do_reload().await {
                    warn!(service=%self.core.name, error=%e, "reload command failed; service continues with old configuration");
                }
                ControlFlow::Continue(())
            }
            ServiceCommand::Shutdown => {
                if let Err(e) = self.do_stop().await {
                    warn!(service=%self.core.name, error=%e, "stop during shutdown failed; forcing actor termination");
                }
                ControlFlow::Break(())
            }
            ServiceCommand::UpdateConfig(new_config) => {
                let was_failed = self.core.state == ServiceState::Failed;
                let is_oneshot = matches!(new_config.r#type, ServiceType::Oneshot);
                self.core.update_config(*new_config);
                // A Failed service whose new restart policy allows it is started again
                // on reload. Oneshots are never restarted automatically.
                if was_failed
                    && !is_oneshot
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
                ControlFlow::Continue(())
            }
        }
    }
}

#[async_trait::async_trait]
impl ServiceActor for SimpleServiceActor {
    fn name(&self) -> &str {
        &self.core.name
    }
    fn handle(&self) -> ServiceHandle {
        self.core.handle.clone()
    }
    fn take_event_rx(&mut self) -> Option<mpsc::Receiver<ServiceEvent>> {
        self.event_rx.take()
    }

    #[instrument(name = "service_actor", skip(self), fields(name = %self.core.name))]
    async fn run(mut self: Box<Self>) -> Result<()> {
        self.core.publish_state(ServiceState::Stopped);
        let mut start_timeout: Option<Pin<Box<tokio::time::Sleep>>> = None;

        // Alive check interval for adopted process polling (1s, same as forking actor)
        let mut alive_check = tokio::time::interval(Duration::from_secs(1));
        alive_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            // For oneshot services, start the timeout timer as soon as we enter Starting state
            // (not when child appears) to ensure consistent timeout behavior
            if matches!(
                self.core.state,
                ServiceState::Starting | ServiceState::Running
            ) && matches!(self.core.service.r#type, ServiceType::Oneshot)
                && start_timeout.is_none()
                && let Some(timeout) = self.core.timeout_start
            {
                start_timeout = Some(Box::pin(tokio::time::sleep(timeout)));
            }

            // Wait for a command or (if present) child process exit
            tokio::select! {
                maybe_cmd = self.cmd_rx.recv() => {
                    match maybe_cmd {
                        None => {
                            // All senders dropped - terminate
                            if let Err(e) = self.do_stop().await {
                                warn!(service=%self.core.name, error=%e, "stop on supervisor channel close failed; actor terminating");
                            }
                            break;
                        }
                        Some(cmd) => {
                            if self.handle_command(cmd).await.is_break() {
                                break;
                            }
                        }
                    }
                }
                // internal events (e.g., completion of non-blocking spawn)
                maybe_internal = self.internal_rx.recv() => {
                    match maybe_internal {
                        Some(InternalMsg::SpawnOk { mut child, log_handle, dynamic_ctx }) => {
                            let pid = child.pid();
                            if self.core.state == ServiceState::Starting {
                                self.core.pid = Some(pid);
                                self.core.last_known_pid = Some(pid);
                                // Record PGID: child PID = PGID because new_process_group=true
                                self.pgid = Some(pid);
                                self.core.pgid = Some(pid);
                                self.child = Some(child);
                                self.log_handle = log_handle;
                                // Store and update dynamic prefix context
                                if let Some(ctx) = dynamic_ctx {
                                    ctx.pid.store(pid, Ordering::Relaxed);
                                    ctx.restarts.store(self.core.restarts, Ordering::Relaxed);
                                    self.prefix_ctx = Some(ctx);
                                }
                                self.core.publish_state(ServiceState::Running);
                                let _ = self.core.event_tx.send(ServiceEvent::Started { name: self.core.name.clone(), pid }).await;
                            } else {
                                // We are no longer starting (e.g., Stop was received) — terminate the just-spawned child safely
                                let _ = child.signal_group(ProcessSignal::Kill);
                                if let Ok(st) = child.wait().await {
                                    let _ = self.core.event_tx.send(ServiceEvent::Exited { name: self.core.name.clone(), pid, status: st }).await;
                                }
                                if let Some(h) = log_handle {
                                    let abort = h.abort_handle();
                                    if tokio::time::timeout(
                                        LOG_COLLECTOR_GRACE_PERIOD,
                                        h,
                                    ).await.is_err() {
                                        warn!("log collector did not finish within grace period after child exit, aborting");
                                        abort.abort();
                                    }
                                }
                            }
                        }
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
                        Some(InternalMsg::SpawnErr { error }) => {
                            if self.core.state == ServiceState::Starting {
                                apply_start_failure(&mut self.core, &mut self.restart_timer, error)
                                    .await;
                            }
                        }
                        Some(InternalMsg::ExecStartOk { .. }) => {
                            // ExecStartOk is used by forking services only, ignore for simple services
                        }
                        None => { /* internal channel closed — ignore */ }
                    }
                }
                _ = async { start_timeout.as_mut().unwrap().await }, if start_timeout.is_some() => {
                    if let Some(child) = self.child.as_ref() {
                        info!(service=%self.core.name, "oneshot service timed out");
                        let _ = child.signal_group(ProcessSignal::Kill);
                    }
                    start_timeout = None;
                }
                // The delay of a pending automatic restart (state Backoff) has elapsed
                _ = async { self.restart_timer.as_mut().unwrap().await }, if self.restart_timer.is_some() => {
                    self.restart_timer = None;
                    self.core.next_restart_at = None;
                    info!(service=%self.core.name, "restart delay elapsed, starting service");
                    self.start().await;
                }
                // Enable the child wait branch only when a child exists
                // to avoid a ready future that would block command handling.
                child_res = async {
                    self.child.as_mut().unwrap().wait().await
                }, if self.child.is_some() => {
                    start_timeout = None;
                    match child_res {
                        Ok(status) => { self.handle_child_exit(status).await; }
                        Err(e) => {
                            error!(error=%e, "child wait failed");
                            self.core.pid = None;
                            cleanup_child_and_log(&mut self.child, &mut self.log_handle).await;
                            self.core.publish_state(ServiceState::Stopped);
                        }
                    }
                }
                // AdoptSurvivors: poll adopted process liveness (mutually exclusive with child.wait)
                _ = alive_check.tick(), if self.adopted_pid.is_some() && self.core.state == ServiceState::Running => {
                    // The adopted process may have been replaced by a new process
                    // that got its PID: that one is alive, the service is not.
                    if let Some(adopted) = self.adopted_pid
                        && (!is_process_alive(adopted)
                            || self.adopted_pid_was_reused(adopted))
                    {
                        // Check for chain upgrade (A→B→C)
                        if let Some(next) = self.try_adopt_survivors()
                            && next != adopted
                        {
                            info!(
                                service=%self.core.name, old_pid=adopted, new_pid=next,
                                "chain adoption: adopted process exited, new survivor found"
                            );
                            self.adopted_pid = Some(next);
                            self.adopted_mark = ProcessMark::capture(next, get_proc_root());
                            self.core.pid = Some(next);
                            self.core.last_known_pid = Some(next);
                            if let Some(ctx) = &self.prefix_ctx {
                                ctx.pid.store(next, Ordering::Relaxed);
                            }
                            self.core.sync_shared_status();
                            let _ = self.core.event_tx.send(ServiceEvent::Adopted {
                                name: self.core.name.clone(),
                                old_pid: adopted,
                                new_pid: next,
                            }).await;
                            let _ = self.core.event_tx.send(ServiceEvent::Started {
                                name: self.core.name.clone(),
                                pid: next,
                            }).await;
                            continue;
                        }
                        // No survivors — handle as process exit
                        self.handle_adopted_exit().await;
                    }
                }
            }
        }
        Ok(())
    }
}
