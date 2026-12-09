use cucumber::{then, when};
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use std::time::Duration;

use super::constants::{LONG_TIMEOUT, POLL_INTERVAL};
use super::world::SupervisorWorld;
use crate::bdd::helpers::is_process_alive;

#[when("I shutdown the supervisor")]
async fn when_shutdown_supervisor(world: &mut SupervisorWorld) {
    let action_id = {
        let tester = world.get_tester().await;
        let client = tester.get_client();
        let ack = client.shutdown().await.expect("Shutdown request failed");
        ack.action_id
    };

    // Wait for the shutdown action to succeed
    let tester = world.get_tester().await;
    let start = std::time::Instant::now();
    while start.elapsed() < LONG_TIMEOUT {
        if let Ok(status) = tester.get_client().action_status(&action_id).await {
            match status.state {
                runr::http::dto::ActionState::Succeeded => break,
                runr::http::dto::ActionState::Failed => {
                    panic!("Shutdown action failed")
                }
                _ => {}
            }
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    world.stop_tester().await;
}

#[when(expr = "I send signal {string} to the supervisor")]
async fn when_send_signal_to_supervisor(world: &mut SupervisorWorld, sig: String) {
    let tester = world.get_tester().await;
    let pid = tester.get_pid().expect("Supervisor process not found");

    match sig.to_uppercase().as_str() {
        "SIGINT" | "INT" => {
            let _ = signal::kill(Pid::from_raw(pid as i32), Signal::SIGINT);
        }
        "SIGTERM" | "TERM" => {
            let _ = signal::kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
        }
        "SIGKILL" | "KILL" => {
            // If it's SIGKILL, we MUST use tokio's kill to be sure it's dead
            println!("Sending SIGKILL to supervisor (pid {}) via tokio", pid);
            tester.kill().await.expect("Failed to kill supervisor");
        }
        _ => panic!("Unsupported signal: {}", sig),
    };

    println!("Sent signal {} to pid {}", sig, pid);

    // Give it some time to process the signal and shut down
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[then("the supervisor process should be alive")]
async fn then_supervisor_alive(world: &mut SupervisorWorld) {
    let tester = world.get_tester().await;
    let pid = tester.get_pid().expect("Supervisor process not found");
    let alive = is_process_alive(pid as i32).await;
    assert!(alive, "Supervisor process {} should still be alive", pid);
}

#[then("the supervisor process should not be alive")]
async fn then_supervisor_not_alive(world: &mut SupervisorWorld) {
    let tester = world.get_tester().await;
    let pid = tester.get_pid();

    if let Some(pid) = pid {
        let alive = is_process_alive(pid as i32).await;

        if !alive {
            // Important: take the process handle so SupervisorTester::drop won't try to kill it again
            let _ = tester.stop().await;
        }

        assert!(!alive, "Supervisor process {} should not be alive", pid);
    }
    // If pid is None, the tester has already lost track of the process, meaning it was stopped/killed
}

#[then(expr = "the process with PID {string} should not be alive")]
async fn then_pid_not_alive(world: &mut SupervisorWorld, key: String) {
    let pid = world.get_saved_pid(&key);

    let alive = is_process_alive(pid).await;

    assert!(
        !alive,
        "Process with PID {} (key {}) should not be alive",
        pid, key
    );
}
