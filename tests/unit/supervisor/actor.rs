#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result as AnyResult;
use runr::config::service::{KillMode, RestartPolicy, ServiceSection, ServiceType};
use runr::orchestration::actors::actor::ServiceActor;
use runr::orchestration::actors::simple::SimpleServiceActor;
use runr::orchestration::domain::commands::ServiceCommand;
use runr::orchestration::domain::events::ServiceEvent;
use runr::orchestration::domain::service_state::ServiceState;
use runr::orchestration::process::runner::ProcessSignal;
use runr::orchestration::process::runner::{ChildHandle, ExitStatus, ProcessRunner, SpawnSpec};
use runr::orchestration::process::runner_unix::RealProcessRunner;
use std::pin::Pin;
use std::sync::{Arc as StdArc, Mutex as StdMutex};
use tokio::sync::oneshot;

// Helper: minimal service
fn svc_with_exec(exec: &str) -> ServiceSection {
    ServiceSection {
        exec_start: exec.into(),
        ..Default::default()
    }
}

// -------- Test fakes for unit-like scenarios (no real OS process) --------

struct FakeSignals {
    signals: Vec<ProcessSignal>,
    group_signals: Vec<ProcessSignal>,
}

struct FakeChild {
    pid: i32,
    fake_signals: StdArc<StdMutex<FakeSignals>>,
    rx: tokio::sync::Mutex<oneshot::Receiver<ExitStatus>>,
}

impl FakeChild {
    fn new(
        pid: i32,
    ) -> (
        Self,
        oneshot::Sender<ExitStatus>,
        StdArc<StdMutex<FakeSignals>>,
    ) {
        let (tx, rx) = oneshot::channel();
        let fake_signals = StdArc::new(StdMutex::new(FakeSignals {
            signals: Vec::new(),
            group_signals: Vec::new(),
        }));
        (
            Self {
                pid,
                fake_signals: fake_signals.clone(),
                rx: tokio::sync::Mutex::new(rx),
            },
            tx,
            fake_signals,
        )
    }
}

impl ChildHandle for FakeChild {
    fn pid(&self) -> i32 {
        self.pid
    }
    fn take_stdout(&mut self) -> Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>> {
        None
    }
    fn take_stderr(&mut self) -> Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>> {
        None
    }
    fn wait<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn core::future::Future<Output = AnyResult<ExitStatus>> + Send + 'a>> {
        Box::pin(async move {
            // Take the receiver out to await it once
            let st = {
                let mut rx = self.rx.lock().await;
                // replace with a oneshot that will immediately resolve to default if polled (never used)
                let rx_taken = std::mem::replace(&mut *rx, oneshot::channel().1);
                rx_taken.await.unwrap_or(ExitStatus {
                    code: Some(0),
                    signal: None,
                })
            };
            Ok(st)
        })
    }
    fn signal(&self, sig: ProcessSignal) -> AnyResult<()> {
        if let Ok(mut v) = self.fake_signals.lock() {
            v.signals.push(sig);
        }
        Ok(())
    }
    fn signal_group(&self, sig: ProcessSignal) -> AnyResult<()> {
        if let Ok(mut v) = self.fake_signals.lock() {
            v.group_signals.push(sig);
        }
        Ok(())
    }
    fn clone_box(&self) -> Box<dyn ChildHandle> {
        unimplemented!("FakeChild does not support clone_box")
    }
    fn forget(&mut self) {
        // No-op for fake child
    }
}

struct FakeRunner {
    // next child to spawn
    child: StdMutex<Option<Box<dyn ChildHandle>>>,
}

impl FakeRunner {
    fn with_child(child: Box<dyn ChildHandle>) -> Self {
        Self {
            child: StdMutex::new(Some(child)),
        }
    }
}

impl ProcessRunner for FakeRunner {
    fn spawn(&self, _spec: SpawnSpec) -> AnyResult<Box<dyn ChildHandle>> {
        let mut g = self.child.lock().unwrap();
        g.take()
            .ok_or_else(|| anyhow::anyhow!("no fake child available"))
    }
    fn reap_zombies(&self) -> AnyResult<Vec<(i32, ExitStatus)>> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn should_start_and_emit_started_then_exited_events() {
    let runner = Arc::new(RealProcessRunner::new());
    let service = svc_with_exec("/bin/sh -c 'echo ok; echo err 1>&2; exit 0'");
    let mut actor = SimpleServiceActor::new(
        "svc1".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::No,
        Duration::from_millis(100),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    // Start service
    handle.send(ServiceCommand::Start).await.unwrap();

    // Expect StateChanged -> Starting/Running and Started
    let mut saw_started = false;
    let mut saw_running = false;
    let mut saw_exited = false;

    // Wait up to 1 second for lifecycle (процесс короткий)
    let deadline = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => { break; }
            maybe = ev_rx.recv() => {
                if let Some(ev) = maybe {
                    match ev {
                        ServiceEvent::StateChanged { state, .. } => {
                            if state == ServiceState::Running { saw_running = true; }
                        }
                        ServiceEvent::Started { .. } => { saw_started = true; }
                        ServiceEvent::Exited { .. } => { saw_exited = true; }
                        _ => {}
                    }
                } else { break; }
            }
        }
        if saw_started && saw_running && saw_exited {
            break;
        }
    }
    assert!(saw_started, "should see Started event");
    assert!(saw_running, "should see Running state");
    assert!(saw_exited, "should see Exited event");

    // Shutdown actor
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_not_restart_when_oneshot_exits() {
    // Prepare fake child that will exit with code 0 upon signal
    let (child, tx_status, _signals) = FakeChild::new(1234);
    let runner = Arc::new(FakeRunner::with_child(Box::new(child)));

    // Prepare oneshot service section
    let mut svc = svc_with_exec("/bin/true");
    svc.r#type = ServiceType::Oneshot;

    // Pass restart policy Always intentionally — it must be ignored for oneshot
    let mut actor = SimpleServiceActor::new(
        "oneshot_svc".to_string(),
        svc,
        None,
        runner,
        Duration::from_millis(50),
        RestartPolicy::Always,
        Duration::from_millis(10),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    // Start service
    handle.send(ServiceCommand::Start).await.unwrap();

    // Expect it to go Running then simulate exit
    // Drain events until Running observed
    let mut saw_running = false;
    let mut _pid_started = None;
    let deadline = tokio::time::sleep(Duration::from_millis(200));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                match ev {
                    Some(ServiceEvent::Started { pid, .. }) => { _pid_started = Some(pid); }
                    Some(ServiceEvent::StateChanged { state: ServiceState::Running, .. }) => {
                        saw_running = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    assert!(saw_running, "service should reach Running state");

    // Now deliver exit status from the fake child
    let _ = tx_status.send(ExitStatus {
        code: Some(0),
        signal: None,
    });

    // Expect Exited and transition to Stopped (no Backoff, no restart)
    let mut saw_exited = false;
    let mut final_state_stopped = false;
    let deadline2 = tokio::time::sleep(Duration::from_millis(300));
    tokio::pin!(deadline2);
    loop {
        tokio::select! {
            _ = &mut deadline2 => break,
            ev = ev_rx.recv() => {
                match ev {
                    Some(ServiceEvent::Exited { .. }) => { saw_exited = true; }
                    Some(ServiceEvent::StateChanged { state: ServiceState::Stopped, .. }) => { final_state_stopped = true; break; }
                    Some(ServiceEvent::StateChanged { state: ServiceState::Backoff, .. }) => { panic!("oneshot must not go Backoff"); }
                    _ => {}
                }
            }
        }
    }
    assert!(saw_exited, "Exited should be published");
    assert!(final_state_stopped, "Oneshot should end in Stopped state");

    // Clean up actor task: oneshot процесс завершился, но актор живёт и ждёт команд — завершим его явно
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join)
        .await
        .expect("actor should shutdown promptly");
}

#[tokio::test]
async fn should_send_hup_on_reload_when_no_exec_reload() {
    // Start a long-lived shell that traps HUP to exit quickly
    let runner = Arc::new(RealProcessRunner::new());
    // The following trap will cause process to exit on HUP, making test deterministic
    let service = svc_with_exec("/bin/sh -c 'trap \'exit 0\' HUP; sleep 5'");
    let mut actor = SimpleServiceActor::new(
        "svc2".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(300),
        RestartPolicy::No,
        Duration::from_millis(100),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();

    // дождёмся Running
    let mut running = false;
    let deadline = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(deadline);
    while !running {
        tokio::select! {
            _ = &mut deadline => { break; }
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged{ state: ServiceState::Running, .. }) = maybe { running = true; }
            }
        }
    }
    assert!(running, "actor should reach Running state before reload");

    // Отправим Reload — должен отправиться HUP, процесс закончится
    handle.send(ServiceCommand::Reload).await.unwrap();

    // Ждём Exited
    let mut exited = false;
    let d2 = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(d2);
    while !exited {
        tokio::select! {
            _ = &mut d2 => { break; }
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::Exited { .. }) = maybe { exited = true; }
            }
        }
    }
    assert!(exited, "expected Exited after Reload(HUP)");

    // Завершаем актора
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_stop_via_pgid_term() {
    let runner = Arc::new(RealProcessRunner::new());
    let service = svc_with_exec("/bin/sh -c 'sleep 5'");
    let mut actor = SimpleServiceActor::new(
        "svc3".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(300),
        RestartPolicy::No,
        Duration::from_millis(100),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();

    // дождёмся Running
    let mut running = false;
    let deadline = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(deadline);
    while !running {
        tokio::select! {
            _ = &mut deadline => { break; }
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged{ state: ServiceState::Running, .. }) = maybe { running = true; }
            }
        }
    }
    assert!(running, "actor should reach Running state before stop");

    // Остановим
    handle.send(ServiceCommand::Stop).await.unwrap();

    // Ждём Exited
    let mut exited = false;
    let d2 = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(d2);
    while !exited {
        tokio::select! {
            _ = &mut d2 => { break; }
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::Exited { status, .. }) = maybe {
                    // На Unix при TERM статус.signal = SIGTERM
                    assert_eq!(status.code, None);
                    assert_eq!(status.signal, Some(nix::libc::SIGTERM));
                    exited = true;
                }
            }
        }
    }
    assert!(exited, "expected Exited after Stop");

    // Завершаем актора
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_stop_with_term_then_kill_on_timeout() {
    // Интеграционный сценарий: игнорируем TERM, чтобы дошло до KILL
    let runner = Arc::new(RealProcessRunner::new());
    // Игнорируем TERM в шеле и зацикливаемся, чтобы TERM не завершал процесс (sleep может умирать, но цикл продолжит работу)
    let service = svc_with_exec("/bin/sh -c 'trap \"\" TERM; while :; do sleep 1; done'");
    let mut actor = SimpleServiceActor::new(
        "svc4".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(50), // быстро эскалируем до KILL
        RestartPolicy::No,
        Duration::from_millis(10),
    );
    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();
    // дождёмся Running
    let mut running = false;
    let deadline = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(deadline);
    while !running {
        tokio::select! {
            _ = &mut deadline => break,
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged{ state: ServiceState::Running, ..}) = maybe { running = true; }
            }
        }
    }
    assert!(running);

    // Остановим → TERM будет проигнорирован, по таймауту придёт KILL
    handle.send(ServiceCommand::Stop).await.unwrap();

    // Ждём Exited (разные ОС/шеллы могут по-разному обрабатывать TERM; допускаем любой сигнал)
    let mut saw_signal_exit = false;
    let d2 = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(d2);
    while !saw_signal_exit {
        tokio::select! {
            _ = &mut d2 => break,
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::Exited{ status, ..}) = maybe
                    && status.code.is_none() && status.signal.is_some() { saw_signal_exit = true; }
            }
        }
    }
    assert!(
        saw_signal_exit,
        "expected signal-based exit on stop escalation"
    );

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_return_status_via_oneshot() {
    let runner = Arc::new(RealProcessRunner::new());
    let service = svc_with_exec("/bin/sh -c 'sleep 0.1'");
    let actor = SimpleServiceActor::new(
        "svc5".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::No,
        Duration::from_millis(50),
    );
    let handle = actor.handle();
    let join = tokio::spawn(async move { Box::new(actor).run().await });
    handle.send(ServiceCommand::Start).await.unwrap();
    // немного подождём запуска
    tokio::time::sleep(Duration::from_millis(50)).await;
    let st = handle.status();
    assert_eq!(st.name, "svc5");
    assert_eq!(st.state, ServiceState::Running);
    assert!(st.pid.is_some());
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_publish_exited_event_on_child_exit() {
    let runner = Arc::new(RealProcessRunner::new());
    let service = svc_with_exec("/bin/sh -c 'exit 7'");
    let mut actor = SimpleServiceActor::new(
        "svc6".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::No,
        Duration::from_millis(50),
    );
    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });
    handle.send(ServiceCommand::Start).await.unwrap();
    // Ждём Exited
    let mut exited = false;
    let d = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(d);
    while !exited {
        tokio::select! {
            _ = &mut d => break,
            maybe = ev_rx.recv() => { if let Some(ServiceEvent::Exited{ ..}) = maybe { exited = true; }}
        }
    }
    assert!(exited);
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

#[tokio::test]
async fn restart_policy_always_should_restart_after_backoff() {
    let runner = Arc::new(RealProcessRunner::new());
    // Команда сразу выходит → actor должен уйти в Backoff и перезапуститься
    let service = svc_with_exec("/bin/sh -c 'exit 1'");
    let mut actor = SimpleServiceActor::new(
        "svc7".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::Always,
        Duration::from_millis(100),
    );
    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });
    handle.send(ServiceCommand::Start).await.unwrap();

    let mut saw_backoff = false;
    let mut saw_second_start = false;
    let d = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(d);
    while !(saw_backoff && saw_second_start) {
        tokio::select! {
            _ = &mut d => break,
            maybe = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged{ state: ServiceState::Backoff, ..}) = maybe { saw_backoff = true; }
                if let Some(ServiceEvent::Started{ ..}) = maybe && saw_backoff { saw_second_start = true; }
            }
        }
    }
    assert!(
        saw_backoff && saw_second_start,
        "actor should backoff then restart"
    );
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

#[tokio::test]
async fn restart_policy_on_failure_should_restart_only_on_nonzero_exit() {
    let runner = Arc::new(RealProcessRunner::new());
    // Успешное завершение: не должен перезапускать
    let service = svc_with_exec("/bin/sh -c 'exit 0'");
    let mut actor = SimpleServiceActor::new(
        "svc8".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::OnFailure,
        Duration::from_millis(100),
    );
    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });
    handle.send(ServiceCommand::Start).await.unwrap();

    let mut saw_exited = false;
    let mut saw_backoff = false;
    let d = tokio::time::sleep(Duration::from_secs(1));
    tokio::pin!(d);
    while !saw_exited {
        tokio::select! {
            _ = &mut d => break,
            maybe = ev_rx.recv() => {
                match maybe {
                    Some(ServiceEvent::Exited{ ..}) => saw_exited = true,
                    Some(ServiceEvent::StateChanged{ state: ServiceState::Backoff, ..}) => saw_backoff = true,
                    _ => {}
                }
            }
        }
    }
    assert!(saw_exited);
    assert!(!saw_backoff, "should not enter Backoff on code=0");
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

// -------- KillMode tests --------

/// Helper: creates a SimpleServiceActor with FakeChild and the specified KillMode.
/// Returns (handle, event_rx, join_handle, exit_tx, fake_signals).
async fn setup_kill_mode_test(
    kill_mode: KillMode,
) -> (
    runr::orchestration::actors::ServiceHandle,
    tokio::sync::mpsc::Receiver<ServiceEvent>,
    tokio::task::JoinHandle<anyhow::Result<()>>,
    oneshot::Sender<ExitStatus>,
    StdArc<StdMutex<FakeSignals>>,
) {
    let (child, tx_status, fake_signals) = FakeChild::new(4242);
    let runner = Arc::new(FakeRunner::with_child(Box::new(child)));

    let mut svc = svc_with_exec("/bin/true");
    svc.kill_mode = kill_mode;

    let mut actor = SimpleServiceActor::new(
        format!("kill_mode_{:?}", kill_mode),
        svc,
        None,
        runner,
        Duration::from_millis(50),
        RestartPolicy::No,
        Duration::from_millis(10),
    );

    let handle = actor.handle();
    let ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    // Start and wait for Running
    handle.send(ServiceCommand::Start).await.unwrap();
    (handle, ev_rx, join, tx_status, fake_signals)
}

/// Helper: waits for Running state from event_rx
async fn wait_for_running(ev_rx: &mut tokio::sync::mpsc::Receiver<ServiceEvent>) {
    let deadline = tokio::time::sleep(Duration::from_millis(200));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("timeout waiting for Running state"),
            ev = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged { state: ServiceState::Running, .. }) = ev {
                    return;
                }
            }
        }
    }
}

#[tokio::test]
async fn given_kill_mode_control_group_when_stop_then_sigterm_sent_to_group() {
    // Given: service with KillMode=control-group (default)
    let (handle, mut ev_rx, join, tx_status, fake_signals) =
        setup_kill_mode_test(KillMode::ControlGroup).await;
    wait_for_running(&mut ev_rx).await;

    // Arrange: send exit status after a short delay (simulating process exiting after SIGTERM)
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx_status.send(ExitStatus {
            code: Some(0),
            signal: None,
        });
    });

    // When: stop
    handle.send(ServiceCommand::Stop).await.unwrap();

    // Then: wait for Stopped
    let deadline = tokio::time::sleep(Duration::from_millis(500));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged { state: ServiceState::Stopped, .. }) = ev {
                    break;
                }
            }
        }
    }

    // Verify: signal_group(Term) was called, signal(Term) was NOT called
    {
        let sigs = fake_signals.lock().unwrap();
        assert!(
            sigs.group_signals.contains(&ProcessSignal::Term),
            "control-group mode should send SIGTERM via signal_group"
        );
        assert!(
            !sigs.signals.contains(&ProcessSignal::Term),
            "control-group mode should NOT send SIGTERM via signal (main only)"
        );
    }

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}

#[tokio::test]
async fn given_kill_mode_process_when_stop_then_sigterm_sent_to_main_only() {
    // Given: service with KillMode=process
    let (handle, mut ev_rx, join, tx_status, fake_signals) =
        setup_kill_mode_test(KillMode::Process).await;
    wait_for_running(&mut ev_rx).await;

    // Arrange: send exit status after a short delay (simulating process exiting after SIGTERM)
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx_status.send(ExitStatus {
            code: Some(0),
            signal: None,
        });
    });

    // When: stop
    handle.send(ServiceCommand::Stop).await.unwrap();

    // Then: wait for Stopped
    let deadline = tokio::time::sleep(Duration::from_millis(500));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged { state: ServiceState::Stopped, .. }) = ev {
                    break;
                }
            }
        }
    }

    // Verify: signal(Term) was called, signal_group(Term) was NOT called
    {
        let sigs = fake_signals.lock().unwrap();
        assert!(
            sigs.signals.contains(&ProcessSignal::Term),
            "process mode should send SIGTERM via signal (main only)"
        );
        assert!(
            !sigs.group_signals.contains(&ProcessSignal::Term),
            "process mode should NOT send SIGTERM via signal_group"
        );
    }

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}

#[tokio::test]
async fn given_kill_mode_mixed_when_stop_timeout_then_sigterm_main_sigkill_group() {
    // Given: service with KillMode=mixed
    let (child, _tx_status, fake_signals) = FakeChild::new(4242);
    let runner = Arc::new(FakeRunner::with_child(Box::new(child)));

    let mut svc = svc_with_exec("/bin/true");
    svc.kill_mode = KillMode::Mixed;

    let mut actor = SimpleServiceActor::new(
        "kill_mode_mixed_timeout".to_string(),
        svc,
        None,
        runner,
        Duration::from_millis(50), // Short timeout to trigger SIGKILL
        RestartPolicy::No,
        Duration::from_millis(10),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();
    wait_for_running(&mut ev_rx).await;

    // NOTE: We do NOT send exit status, so the process won't exit on SIGTERM
    // This will trigger the SIGKILL phase after timeout

    // When: stop (process doesn't respond to SIGTERM, timeout triggers SIGKILL)
    handle.send(ServiceCommand::Stop).await.unwrap();

    // Then: wait for Stopped
    let deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged { state: ServiceState::Stopped, .. }) = ev {
                    break;
                }
            }
        }
    }

    // Verify: SIGTERM via signal() (main only), SIGKILL via signal_group() (entire group)
    {
        let sigs = fake_signals.lock().unwrap();
        assert!(
            sigs.signals.contains(&ProcessSignal::Term),
            "mixed mode should send SIGTERM via signal (main only)"
        );
        assert!(
            !sigs.group_signals.contains(&ProcessSignal::Term),
            "mixed mode should NOT send SIGTERM via signal_group"
        );
        assert!(
            sigs.group_signals.contains(&ProcessSignal::Kill),
            "mixed mode should send SIGKILL via signal_group (entire group)"
        );
    }

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}

#[tokio::test]
async fn given_kill_mode_none_when_stop_then_no_sigterm_sent() {
    // Given: service with KillMode=none
    let (child, _tx_status, fake_signals) = FakeChild::new(4242);
    let runner = Arc::new(FakeRunner::with_child(Box::new(child)));

    let mut svc = svc_with_exec("/bin/true");
    svc.kill_mode = KillMode::None;

    let mut actor = SimpleServiceActor::new(
        "kill_mode_none".to_string(),
        svc,
        None,
        runner,
        Duration::from_millis(50),
        RestartPolicy::No,
        Duration::from_millis(10),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();
    wait_for_running(&mut ev_rx).await;

    // When: stop (KillMode=none should not send SIGTERM, but SIGKILL on timeout as safety net)
    handle.send(ServiceCommand::Stop).await.unwrap();

    // Then: wait for Stopped
    let deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged { state: ServiceState::Stopped, .. }) = ev {
                    break;
                }
            }
        }
    }

    // Verify: no SIGTERM sent at all, SIGKILL sent via signal_group as safety net
    {
        let sigs = fake_signals.lock().unwrap();
        assert!(
            !sigs.signals.contains(&ProcessSignal::Term),
            "none mode should NOT send SIGTERM via signal"
        );
        assert!(
            !sigs.group_signals.contains(&ProcessSignal::Term),
            "none mode should NOT send SIGTERM via signal_group"
        );
        assert!(
            sigs.group_signals.contains(&ProcessSignal::Kill),
            "none mode should send SIGKILL via signal_group as safety net"
        );
    }

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}

/// Helper: waits for a specific ServiceState from event_rx with a timeout
async fn wait_for_state(
    ev_rx: &mut tokio::sync::mpsc::Receiver<ServiceEvent>,
    target: ServiceState,
) {
    let deadline = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => panic!("timeout waiting for {:?} state", target),
            ev = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged { state, .. }) = ev
                    && state == target
                {
                    return;
                }
            }
        }
    }
}

#[tokio::test]
async fn should_stop_even_when_exec_stop_env_file_missing() {
    // Create a temp file for EnvironmentFile, then delete it before stop
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let env_path: PathBuf = tmp.path().to_path_buf();
    // Write some content so the file is valid during start
    std::fs::write(&env_path, "FOO=bar\n").unwrap();

    let mut service = svc_with_exec("echo start");
    service.exec_stop = Some("echo stop".to_string());
    // (false, path) = mandatory EnvironmentFile
    service.environment_files = vec![(false, env_path.clone())];

    let (child, _tx_status, signals) = FakeChild::new(42);
    let runner = Arc::new(FakeRunner::with_child(Box::new(child)));
    let mut actor = SimpleServiceActor::new(
        "env-stop-test".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(50),
        RestartPolicy::No,
        Duration::from_millis(100),
    );
    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().unwrap();
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();
    // Wait for Running
    wait_for_state(&mut ev_rx, ServiceState::Running).await;

    // Delete env file -> ExecStop build will fail
    std::fs::remove_file(&env_path).unwrap();

    // Stop: ExecStop spec build will fail due to missing env file,
    // but do_stop() should proceed with SIGTERM/SIGKILL and reach Stopped.
    // We intentionally do NOT send exit status via tx_status — the select
    // loop's child_res branch steals the real receiver, so do_stop() gets
    // a dummy receiver that resolves immediately.
    handle.send(ServiceCommand::Stop).await.unwrap();

    // Verify: reached Stopped, not stuck in Stopping
    wait_for_state(&mut ev_rx, ServiceState::Stopped).await;

    // Verify: SIGTERM was sent despite ExecStop failure
    {
        let sigs = signals.lock().unwrap();
        assert!(
            sigs.group_signals.contains(&ProcessSignal::Term),
            "expected SIGTERM group signal even when ExecStop build failed"
        );
    }

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    join.await.unwrap().unwrap();
}

// -------- Restart scheduling: Backoff must not block commands --------

/// Collects events until `pred` returns true or `timeout` elapses.
async fn saw_event<F>(
    ev_rx: &mut tokio::sync::mpsc::Receiver<ServiceEvent>,
    timeout: Duration,
    mut pred: F,
) -> bool
where
    F: FnMut(&ServiceEvent) -> bool,
{
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => return false,
            ev = ev_rx.recv() => {
                match ev {
                    Some(ev) => {
                        if pred(&ev) {
                            return true;
                        }
                    }
                    None => return false,
                }
            }
        }
    }
}

fn crashing_service() -> ServiceSection {
    svc_with_exec("/bin/sh -c 'exit 1'")
}

#[tokio::test]
async fn stop_during_backoff_cancels_pending_restart() {
    let runner = Arc::new(RealProcessRunner::new());
    let restart_sec = Duration::from_millis(300);
    let mut actor = SimpleServiceActor::new(
        "backoff-stop".to_string(),
        crashing_service(),
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::Always,
        restart_sec,
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();
    wait_for_state(&mut ev_rx, ServiceState::Backoff).await;

    // Stop must be processed immediately, not after RestartSec.
    handle.send(ServiceCommand::Stop).await.unwrap();
    wait_for_state(&mut ev_rx, ServiceState::Stopped).await;

    // The cancelled restart must not fire later.
    let restarted = saw_event(&mut ev_rx, restart_sec + Duration::from_millis(400), |ev| {
        matches!(ev, ServiceEvent::Started { .. })
    })
    .await;
    assert!(
        !restarted,
        "service must stay stopped after Stop in Backoff"
    );
    assert_eq!(handle.status().state, ServiceState::Stopped);

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}

#[tokio::test]
async fn shutdown_during_backoff_does_not_wait_for_restart_delay() {
    let runner = Arc::new(RealProcessRunner::new());
    let mut actor = SimpleServiceActor::new(
        "backoff-shutdown".to_string(),
        crashing_service(),
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::Always,
        Duration::from_secs(30),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();
    wait_for_state(&mut ev_rx, ServiceState::Backoff).await;

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), join)
        .await
        .expect("shutdown must not wait for the 30s restart delay")
        .expect("join")
        .expect("actor finishes cleanly");
}

#[tokio::test]
async fn stop_resets_failed_service_to_stopped() {
    let runner = Arc::new(RealProcessRunner::new());
    let mut actor = SimpleServiceActor::new(
        "failed-stop".to_string(),
        crashing_service(),
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::No,
        Duration::from_millis(100),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();
    wait_for_state(&mut ev_rx, ServiceState::Failed).await;

    // `runr stop` on a failed service has to stick (systemd: inactive).
    handle.send(ServiceCommand::Stop).await.unwrap();
    wait_for_state(&mut ev_rx, ServiceState::Stopped).await;
    assert_eq!(handle.status().state, ServiceState::Stopped);

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}

#[tokio::test]
async fn failed_exec_start_pre_is_retried_after_restart_sec() {
    let mut service = svc_with_exec("/bin/sleep 30");
    service.exec_start_pre = Some("/bin/sh -c 'exit 1'".to_string());

    let runner = Arc::new(RealProcessRunner::new());
    let mut actor = SimpleServiceActor::new(
        "pre-retry".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::Always,
        Duration::from_millis(100),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    handle.send(ServiceCommand::Start).await.unwrap();

    // ExecStartPre keeps failing: the service must keep retrying instead of
    // getting stuck in Backoff forever.
    let mut scheduled = 0;
    let enough = saw_event(&mut ev_rx, Duration::from_secs(3), |ev| {
        if matches!(ev, ServiceEvent::RestartScheduled { .. }) {
            scheduled += 1;
        }
        scheduled >= 3
    })
    .await;
    assert!(
        enough,
        "expected at least 3 scheduled restarts, got {scheduled}"
    );
    assert!(scheduled >= 3);

    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}

#[tokio::test]
async fn failed_start_command_is_retried_or_not_depending_on_policy() {
    // The start command itself cannot be built (mandatory EnvironmentFile is missing).
    fn service_with_missing_env() -> ServiceSection {
        let mut svc = svc_with_exec("/bin/sleep 30");
        svc.environment_files = vec![(false, PathBuf::from("/nonexistent/runr-test.env"))];
        svc
    }

    // Restart=no: stays Failed, no retry.
    let runner = Arc::new(RealProcessRunner::new());
    let mut actor = SimpleServiceActor::new(
        "env-no".to_string(),
        service_with_missing_env(),
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::No,
        Duration::from_millis(100),
    );
    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });
    handle.send(ServiceCommand::Start).await.unwrap();
    wait_for_state(&mut ev_rx, ServiceState::Failed).await;
    assert_eq!(handle.status().restarts, 0);
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;

    // Restart=always: retried after RestartSec.
    let runner = Arc::new(RealProcessRunner::new());
    let mut actor = SimpleServiceActor::new(
        "env-always".to_string(),
        service_with_missing_env(),
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::Always,
        Duration::from_millis(100),
    );
    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });
    handle.send(ServiceCommand::Start).await.unwrap();
    let enough = saw_event(&mut ev_rx, Duration::from_secs(3), |ev| {
        matches!(ev, ServiceEvent::RestartScheduled { .. })
    })
    .await;
    assert!(
        enough,
        "a failed start command must be retried with Restart=always"
    );
    assert!(handle.status().restarts >= 1);
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), join).await;
}
