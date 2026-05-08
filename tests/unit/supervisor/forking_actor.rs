//! Unit tests for ForkingServiceActor.
//!
//! These tests verify the behavior of forking services:
//! - Transition to Running when PID file appears
//! - Detection of forked process death
//! - Failure when PID file is not created within timeout

#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;

use runr::config::service::{RestartPolicy, ServiceSection, ServiceType};
use runr::orchestration::actors::actor::ServiceActor;
use runr::orchestration::actors::forking::ForkingServiceActor;
use runr::orchestration::domain::commands::ServiceCommand;
use runr::orchestration::domain::events::ServiceEvent;
use runr::orchestration::domain::service_state::ServiceState;
use runr::orchestration::process::runner_unix::RealProcessRunner;

/// Helper: creates a minimal forking service section with given exec_start command.
fn forking_svc_with_exec(exec: &str) -> ServiceSection {
    ServiceSection {
        exec_start: exec.into(),
        r#type: ServiceType::Forking,
        ..Default::default()
    }
}

/// Test: Service should transition to Running state when PID file appears with valid PID.
///
/// Scenario:
/// 1. Create a forking service that writes its PID to a file and stays alive
/// 2. Start the service
/// 3. Verify that service transitions to Running state
/// 4. Verify that Started event is emitted with correct PID
#[tokio::test]
async fn should_transition_to_running_when_pid_file_appears() {
    let tmp = TempDir::new().expect("tmpdir");
    let pid_file = tmp.path().join("test.pid");
    let pid_file_str = pid_file.to_str().unwrap();

    // Script that forks a background process, writes PID to file, and exits
    // The background process sleeps for 30 seconds (long enough for test)
    let script = format!(
        r#"/bin/sh -c '(sleep 30 & echo $! > {}) && exit 0'"#,
        pid_file_str
    );

    let runner = Arc::new(RealProcessRunner::new());
    let service = forking_svc_with_exec(&script);

    let mut actor = ForkingServiceActor::new(
        "forking_svc".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(500),
        RestartPolicy::No,
        Duration::from_millis(100),
        Some(pid_file.clone()),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    // Start service
    handle.send(ServiceCommand::Start).await.unwrap();

    // Wait for events
    let mut saw_running = false;
    let mut saw_started = false;
    let mut started_pid: Option<i32> = None;

    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                match ev {
                    Some(ServiceEvent::StateChanged { state: ServiceState::Running, .. }) => {
                        saw_running = true;
                    }
                    Some(ServiceEvent::Started { pid, .. }) => {
                        saw_started = true;
                        started_pid = Some(pid);
                    }
                    _ => {}
                }
            }
        }
        if saw_running && saw_started {
            break;
        }
    }

    assert!(saw_running, "service should transition to Running state");
    assert!(saw_started, "service should emit Started event");
    assert!(started_pid.is_some(), "Started event should contain PID");

    // Verify PID file was created and contains valid PID
    let pid_content = std::fs::read_to_string(&pid_file).expect("read pid file");
    let file_pid: i32 = pid_content.trim().parse().expect("parse pid");
    assert_eq!(
        started_pid.unwrap(),
        file_pid,
        "Started PID should match PID file"
    );

    // Cleanup: stop the service
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = join.await;

    // Kill the background process
    unsafe { libc::kill(file_pid, libc::SIGKILL) };
}

/// Test: Service should detect when forked process dies and handle it appropriately.
///
/// Scenario:
/// 1. Create a forking service with a short-lived background process
/// 2. Start the service and wait for Running state
/// 3. Wait for the background process to exit
/// 4. Verify that service detects the exit and transitions to appropriate state
#[tokio::test]
async fn should_detect_forked_process_death() {
    let tmp = TempDir::new().expect("tmpdir");
    let pid_file = tmp.path().join("test.pid");
    let pid_file_str = pid_file.to_str().unwrap();

    // Script that forks a background process that exits after 1 second
    let script = format!(
        r#"/bin/sh -c '(sleep 1 & echo $! > {}) && exit 0'"#,
        pid_file_str
    );

    let runner = Arc::new(RealProcessRunner::new());
    let service = forking_svc_with_exec(&script);

    let mut actor = ForkingServiceActor::new(
        "forking_svc_death".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(500),
        RestartPolicy::No,
        Duration::from_millis(100),
        Some(pid_file.clone()),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    // Start service
    handle.send(ServiceCommand::Start).await.unwrap();

    // Wait for Running state first
    let mut saw_running = false;
    let deadline = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                if let Some(ServiceEvent::StateChanged { state: ServiceState::Running, .. }) = ev {
                    saw_running = true;
                    break;
                }
            }
        }
    }
    assert!(saw_running, "service should reach Running state");

    // Now wait for the process to die (sleep 1 second) and service to detect it
    let mut saw_stopped_or_failed = false;
    let mut saw_exited = false;

    let deadline2 = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline2);

    loop {
        tokio::select! {
            _ = &mut deadline2 => break,
            ev = ev_rx.recv() => {
                match ev {
                    Some(ServiceEvent::StateChanged { state, .. }) => {
                        if state == ServiceState::Stopped || state == ServiceState::Failed {
                            saw_stopped_or_failed = true;
                        }
                    }
                    Some(ServiceEvent::Exited { .. }) => {
                        saw_exited = true;
                    }
                    _ => {}
                }
            }
        }
        if saw_stopped_or_failed && saw_exited {
            break;
        }
    }

    assert!(
        saw_exited,
        "service should emit Exited event when forked process dies"
    );
    assert!(
        saw_stopped_or_failed,
        "service should transition to Stopped or Failed state"
    );

    // Cleanup
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = join.await;
}

/// Test: Service should fail when PID file is not created within timeout.
///
/// Scenario:
/// 1. Create a forking service that exits without creating PID file
/// 2. Configure a short timeout
/// 3. Start the service
/// 4. Verify that service transitions to Failed state with timeout error
#[tokio::test]
async fn should_fail_when_pid_file_not_created_within_timeout() {
    let tmp = TempDir::new().expect("tmpdir");
    let pid_file = tmp.path().join("nonexistent.pid");

    // Script that exits immediately without creating PID file
    let script = "/bin/sh -c 'exit 0'".to_string();

    let runner = Arc::new(RealProcessRunner::new());
    let mut service = forking_svc_with_exec(&script);
    // Set a very short timeout for PID file
    service.timeout_start = Some(Duration::from_millis(500));

    let mut actor = ForkingServiceActor::new(
        "forking_svc_timeout".to_string(),
        service,
        None,
        runner,
        Duration::from_millis(200),
        RestartPolicy::No,
        Duration::from_millis(100),
        Some(pid_file),
    );

    let handle = actor.handle();
    let mut ev_rx = actor.take_event_rx().expect("event rx");
    let join = tokio::spawn(async move { Box::new(actor).run().await });

    // Start service
    handle.send(ServiceCommand::Start).await.unwrap();

    // Wait for Failed state
    let mut saw_failed = false;
    let mut saw_failed_event = false;
    let mut error_message: Option<String> = None;

    let deadline = tokio::time::sleep(Duration::from_secs(3));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => break,
            ev = ev_rx.recv() => {
                match ev {
                    Some(ServiceEvent::StateChanged { state: ServiceState::Failed, .. }) => {
                        saw_failed = true;
                    }
                    Some(ServiceEvent::Failed { error, .. }) => {
                        saw_failed_event = true;
                        error_message = Some(error);
                    }
                    _ => {}
                }
            }
        }
        if saw_failed && saw_failed_event {
            break;
        }
    }

    assert!(saw_failed, "service should transition to Failed state");
    assert!(saw_failed_event, "service should emit Failed event");
    assert!(
        error_message
            .as_ref()
            .is_some_and(|e| e.contains("Timeout") || e.contains("timeout") || e.contains("PID")),
        "error message should mention timeout or PID file: {:?}",
        error_message
    );

    // Cleanup
    handle.send(ServiceCommand::Shutdown).await.unwrap();
    let _ = join.await;
}
