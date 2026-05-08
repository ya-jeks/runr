use chrono::TimeDelta;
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
use crate::config::service::{KillMode, LogSection, RestartPolicy, ServiceSection, ServiceType};
use crate::log_collector::prefix_sink::DynamicPrefixContext;
use crate::log_collector::service::{log_section_to_config, spawn_with_logging};
use crate::orchestration::actors::common::{
    InternalMsg, LOG_COLLECTOR_GRACE_PERIOD, cleanup_child_and_log,
    cleanup_child_and_log_with_kill_mode, compute_restart_decision, is_process_alive,
    run_exec_start_pre, signal_process,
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
        }
    }

    async fn do_start(&mut self) -> Result<()> {
        if !matches!(
            self.core.state,
            ServiceState::Stopped | ServiceState::Failed | ServiceState::Backoff
        ) {
            return Ok(());
        }

        warn!(service=%self.core.name, state=?self.core.state, "starting service");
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
        warn!(service=%self.core.name, command=?spec.argv, "spawning ExecStart");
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

    async fn do_stop(&mut self) -> Result<()> {
        if !matches!(
            self.core.state,
            ServiceState::Running | ServiceState::Starting
        ) {
            return Ok(());
        }
        warn!(service=%self.core.name, state=?self.core.state, "stopping service");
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
                    warn!(service=%self.core.name, command=?spec.argv, "running ExecStop");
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
                    warn!(service=%self.core.name, pid=?self.core.pid, "sending SIGTERM to process group");
                    let _ = child.signal_group(ProcessSignal::Term);
                }
                KillMode::Mixed | KillMode::Process => {
                    warn!(service=%self.core.name, pid=?self.core.pid, "sending SIGTERM to main process only");
                    let _ = child.signal(ProcessSignal::Term);
                }
                KillMode::None => {
                    warn!(service=%self.core.name, pid=?self.core.pid, "KillMode=none, skipping SIGTERM");
                }
            }
        } else if let Some(adopted) = self.adopted_pid {
            // Adopted mode: signal via signal_process() (negative PID = process group)
            match self.core.service.kill_mode {
                KillMode::ControlGroup => {
                    if let Some(pgid) = self.pgid {
                        warn!(service=%self.core.name, pgid, "sending SIGTERM to process group (adopted)");
                        let _ = signal_process(-pgid, libc::SIGTERM);
                    } else {
                        let _ = signal_process(adopted, libc::SIGTERM);
                    }
                }
                KillMode::Mixed | KillMode::Process => {
                    warn!(service=%self.core.name, pid=adopted, "sending SIGTERM to adopted process");
                    let _ = signal_process(adopted, libc::SIGTERM);
                }
                KillMode::None => {
                    warn!(service=%self.core.name, pid=adopted, "KillMode=none, skipping SIGTERM (adopted)");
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
                            if !is_process_alive(pid) {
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
            } else if let Some(adopted) = self.adopted_pid {
                if let Some(pgid) = self.pgid {
                    warn!(service=%self.core.name, pgid, "stop timeout, sending SIGKILL to process group (adopted)");
                    let _ = signal_process(-pgid, libc::SIGKILL);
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
        self.core.pid = None;
        self.adopted_pid = None;
        self.pgid = None;
        cleanup_child_and_log_with_kill_mode(
            &mut self.child,
            &mut self.log_handle,
            self.core.service.kill_mode,
        )
        .await;
        self.core.publish_state(ServiceState::Stopped);
        Ok(())
    }

    async fn do_kill(&mut self) -> Result<()> {
        if self.core.state == ServiceState::Stopped {
            return Ok(());
        }
        warn!(service=%self.core.name, state=?self.core.state, "killing service (SIGKILL)");
        if self.core.state != ServiceState::Stopping {
            self.core.publish_state(ServiceState::Stopping);
        }

        if let Some(child) = &self.child {
            let _ = child.signal_group(ProcessSignal::Kill);
        } else if let Some(pgid) = self.pgid {
            warn!(service=%self.core.name, pgid, "sending SIGKILL to process group (adopted)");
            let _ = signal_process(-pgid, libc::SIGKILL);
        } else if let Some(adopted) = self.adopted_pid {
            let _ = signal_process(adopted, libc::SIGKILL);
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
        self.core.pid = None;
        self.adopted_pid = None;
        self.pgid = None;
        cleanup_child_and_log(&mut self.child, &mut self.log_handle).await;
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
                    warn!(service=%self.core.name, command=?spec.argv, "reloading service via ExecReload");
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
                warn!(service=%self.core.name, pid=?self.core.pid, "reloading service via SIGHUP");
                let _ = child.signal_group(ProcessSignal::Hup);
            } else if let Some(pgid) = self.pgid {
                warn!(service=%self.core.name, pgid, "reloading adopted service via SIGHUP to group");
                let _ = signal_process(-pgid, libc::SIGHUP);
            }
        }
        Ok(())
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
                warn!(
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
            warn!(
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
        self.core.pid = None;
        cleanup_child_and_log(&mut self.child, &mut self.log_handle).await;

        // Handle restart policy using common function
        let is_oneshot = matches!(self.core.service.r#type, ServiceType::Oneshot);
        let decision = compute_restart_decision(&self.core.restart_policy, &status, is_oneshot);

        // Handle halt request
        if decision.halt_requested {
            warn!(service=%self.core.name, status=?status, "service crashed with Restart=halt, requesting system halt");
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
            self.core.restarts = self.core.restarts.saturating_add(1);
            if let Some(ctx) = &self.prefix_ctx {
                ctx.restarts.store(self.core.restarts, Ordering::Relaxed);
            }
            self.core.publish_state(ServiceState::Backoff);
            let after = self.core.restart_sec;
            warn!(service=%self.core.name, status=?status, restarts=self.core.restarts, after=?after, policy=?self.core.restart_policy, "service exited, restarting");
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
        warn!(service=%self.core.name, pid=adopted, "adopted process exited");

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

        self.core.pid = None;
        self.pgid = None;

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

        let is_oneshot = matches!(self.core.service.r#type, ServiceType::Oneshot);
        let decision = compute_restart_decision(&self.core.restart_policy, &status, is_oneshot);

        if decision.halt_requested {
            warn!(service=%self.core.name, "adopted process exited with Restart=halt, requesting system halt");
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
            warn!(service=%self.core.name, restarts=self.core.restarts, after=?after, "adopted process exited, restarting");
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
            info!(service=%self.core.name, new_state=?decision.new_state, "adopted process exited, transitioning");
            self.core.publish_state(decision.new_state);
        }
    }

    /// Handles a command from the supervisor.
    /// Returns ControlFlow::Break(()) to exit the run loop, Continue(()) otherwise.
    async fn handle_command(&mut self, cmd: ServiceCommand) -> ControlFlow<()> {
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
                ControlFlow::Continue(())
            }
            ServiceCommand::Stop => {
                if let Err(e) = self.do_stop().await {
                    warn!(service=%self.core.name, error=%e, "stop command failed; service may remain in inconsistent state");
                }
                ControlFlow::Continue(())
            }
            ServiceCommand::Kill => {
                self.do_kill().await.ok();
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
                                && let Err(e) = self.spawn_exec_start().await {
                                    error!(error=%e, "Failed to spawn ExecStart after ExecStartPre");
                                    self.core.publish_state(ServiceState::Failed);
                                }
                        }
                        Some(InternalMsg::ExecStartPreErr { error }) => {
                            if self.core.state == ServiceState::Starting {
                                error!(error=%error, "ExecStartPre failed");
                                let _ = self.core.event_tx.send(ServiceEvent::Failed { name: self.core.name.clone(), error }).await;

                                // If ExecStartPre fails, transition to Failed or Backoff based on Restart policy
                                if matches!(self.core.service.r#type, ServiceType::Oneshot) {
                                    self.core.publish_state(ServiceState::Failed);
                                } else {
                                    match self.core.restart_policy {
                                        RestartPolicy::No => {
                                            self.core.publish_state(ServiceState::Failed);
                                        }
                                        RestartPolicy::Always | RestartPolicy::OnFailure => {
                                            self.core.restarts = self.core.restarts.saturating_add(1);
                                            if let Some(ctx) = &self.prefix_ctx {
                                                ctx.restarts.store(self.core.restarts, Ordering::Relaxed);
                                            }
                                            self.core.publish_state(ServiceState::Backoff);
                                            let after = self.core.restart_sec;
                                            self.core.next_restart_at = Some(self.core.time.now_utc() + TimeDelta::milliseconds(after.as_millis() as i64));
                                            let _ = self.core.event_tx.send(ServiceEvent::RestartScheduled { name: self.core.name.clone(), after_ms: after.as_millis() as u64 }).await;
                                        }
                                        RestartPolicy::Halt => {
                                            // ExecStartPre failure with Restart=halt - trigger system halt
                                            info!(service=%self.core.name, "ExecStartPre failed with Restart=halt, requesting system halt");
                                            // Create a fake exit status to indicate failure
                                            let fake_status = ExitStatus { code: Some(1), signal: None };
                                            let _ = self.core.event_tx.send(ServiceEvent::HaltRequested { name: self.core.name.clone(), status: fake_status }).await;
                                            self.core.publish_state(ServiceState::Failed);
                                        }
                                    }
                                }
                            }
                        }
                        Some(InternalMsg::SpawnErr { error }) => {
                            if self.core.state == ServiceState::Starting {
                                error!(error=%error, "start failed");
                                self.core.publish_state(ServiceState::Failed);
                                let _ = self.core.event_tx.send(ServiceEvent::Failed { name: self.core.name.clone(), error }).await;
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
                    if let Some(adopted) = self.adopted_pid
                        && !is_process_alive(adopted)
                    {
                        // Check for chain upgrade (A→B→C)
                        if let Some(next) = self.try_adopt_survivors()
                            && next != adopted
                        {
                            warn!(
                                service=%self.core.name, old_pid=adopted, new_pid=next,
                                "chain adoption: adopted process exited, new survivor found"
                            );
                            self.adopted_pid = Some(next);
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
