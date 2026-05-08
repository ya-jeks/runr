use crate::bdd::steps::constants::{POLL_INTERVAL, PROCESS_CHECK_RETRIES};

/// Checks if a process with the given PID is alive.
///
/// This function polls the process state multiple times to handle race conditions
/// where a process might be in the process of terminating.
///
/// # Arguments
/// * `pid` - The process ID to check
///
/// # Returns
/// * `true` if the process is alive and not a zombie
/// * `false` if the process is dead, a zombie, or doesn't exist
pub async fn is_process_alive(pid: i32) -> bool {
    for _ in 0..PROCESS_CHECK_RETRIES {
        let output = std::process::Command::new("ps")
            .args(["-o", "state=", "-p", &pid.to_string()])
            .output()
            .expect("Failed to run ps command");

        if !output.status.success() {
            return false;
        }

        let state = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if state.is_empty() || state.contains('Z') {
            return false;
        }

        tokio::time::sleep(POLL_INTERVAL).await;
    }
    true
}
