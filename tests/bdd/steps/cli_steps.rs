use cucumber::{then, when};
use std::process::Command;
use std::time::Duration;

use super::constants::FAST_POLL_INTERVAL;
use super::world::SupervisorWorld;
use crate::helpers::common::runr_bin;

/// Extract a service/background ID from command output.
/// Looks for: UUID, "Running as unit: <id>", or "Reusing unit: <id>".
fn extract_id_from_output(output: &str) -> String {
    let re = cucumber::codegen::Regex::new(
        r"([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})|Running as unit: ([\w\-]+)|Reusing unit: ([\w\-]+)",
    )
    .expect("Invalid regex");
    let captures = re
        .captures(output)
        .expect("Could not find ID in command output");
    captures
        .get(1)
        .or(captures.get(2))
        .or(captures.get(3))
        .map(|m| m.as_str().to_string())
        .expect("Could not find ID in command output")
}

struct RunrOutput {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

/// Build and run a runr CLI command, storing output in world.
/// Substitutes {saved_id} and {short_id} placeholders in the command string.
async fn run_runr_cmd(world: &mut SupervisorWorld, command: &str, set_log_dir: bool) -> RunrOutput {
    let command = substitute_placeholders(world, command);

    let tester = world.get_tester().await;
    let parts: Vec<&str> = command.split_whitespace().collect();
    if parts.is_empty() || parts[0] != "runr" {
        panic!("Command must start with 'runr'");
    }

    let mut cmd = Command::new(runr_bin());
    cmd.arg("--http-listen-api")
        .arg(tester.get_http_listen_api());
    if set_log_dir {
        cmd.env("RUNR_LOG_DIR", tester.get_log_dir());
    }

    for part in &parts[1..] {
        cmd.arg(part);
    }

    let output = cmd.output().expect("Failed to execute runr command");

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    world.last_action_id = Some(format!("STDOUT: {}\nSTDERR: {}", stdout, stderr));

    RunrOutput {
        status: output.status,
        stdout,
        stderr,
    }
}

fn substitute_placeholders(world: &SupervisorWorld, command: &str) -> String {
    let command = if let Some(ref saved_id) = world.saved_background_id {
        command.replace("{saved_id}", saved_id)
    } else {
        command.to_string()
    };
    if let Some(ref short_id) = world.saved_short_id {
        command.replace("{short_id}", short_id)
    } else {
        command
    }
}

#[when(expr = "I run {string}")]
async fn when_run_command(world: &mut SupervisorWorld, command: String) {
    let output = run_runr_cmd(world, &command, true).await;
    assert!(
        output.status.success(),
        "Command '{}' failed with status {}.\nSTDOUT: {}\nSTDERR: {}",
        command,
        output.status,
        output.stdout,
        output.stderr
    );
}

#[when(expr = "I run {string} expecting exit code {int}")]
async fn when_run_command_expecting_exit_code(
    world: &mut SupervisorWorld,
    command: String,
    expected_code: i32,
) {
    let output = run_runr_cmd(world, &command, true).await;
    assert_eq!(
        output.status.code(),
        Some(expected_code),
        "Command '{}' exit code mismatch. Expected {}, got {:?}.\nSTDOUT: {}\nSTDERR: {}",
        command,
        expected_code,
        output.status.code(),
        output.stdout,
        output.stderr
    );
}

#[when(expr = "I run {string} expecting failure")]
async fn when_run_command_expecting_failure(world: &mut SupervisorWorld, command: String) {
    let output = run_runr_cmd(world, &command, false).await;
    assert!(
        !output.status.success(),
        "Command '{}' was expected to fail but succeeded.\nSTDOUT: {}\nSTDERR: {}",
        command,
        output.stdout,
        output.stderr
    );
}

#[when(expr = "I run {string} ignoring result")]
async fn when_run_command_ignoring_result(world: &mut SupervisorWorld, command: String) {
    run_runr_cmd(world, &command, false).await;
}

#[when("I save the background service id from output")]
async fn when_save_background_id(world: &mut SupervisorWorld) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");

    let id = extract_id_from_output(output);
    world.saved_background_id = Some(id);
}

#[then(expr = "the command output should contain {string}")]
async fn then_command_output_should_contain(world: &mut SupervisorWorld, content: String) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");
    assert!(
        output.contains(&content),
        "Command output does not contain '{}'. Output: {}",
        content,
        output
    );
}

#[then(expr = "the background service status should contain {string} with wait {int} seconds")]
async fn then_background_status_should_contain_with_wait(
    world: &mut SupervisorWorld,
    content: String,
    secs: u64,
) {
    let saved_id = world
        .saved_background_id
        .clone()
        .expect("No saved background id found");
    let tester = world.get_tester().await;
    let http_listen_api = tester.get_http_listen_api().to_string();

    let timeout = Duration::from_secs(secs);
    let start = std::time::Instant::now();
    let mut last_output = String::new();

    while start.elapsed() < timeout {
        let mut cmd = Command::new(runr_bin());
        cmd.arg("--http-listen-api")
            .arg(&http_listen_api)
            .arg("background")
            .arg("status")
            .arg(&saved_id);

        let output = cmd.output().expect("Failed to execute runr command");
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        last_output = format!("STDOUT: {}\nSTDERR: {}", stdout, stderr);

        if last_output.contains(&content) {
            world.last_action_id = Some(last_output);
            return;
        }

        tokio::time::sleep(FAST_POLL_INTERVAL).await;
    }

    panic!(
        "Background service status does not contain '{}' after {} seconds. Last output: {}",
        content, secs, last_output
    );
}

#[then("the command stdout should be empty")]
async fn then_command_stdout_should_be_empty(world: &mut SupervisorWorld) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");
    // Output format is "STDOUT: ...\nSTDERR: ..."
    let stdout = output
        .strip_prefix("STDOUT: ")
        .and_then(|s| s.split_once("\nSTDERR: "))
        .map(|(stdout, _)| stdout)
        .unwrap_or("");
    assert!(
        stdout.trim().is_empty(),
        "Expected empty stdout, but got: '{}'",
        stdout
    );
}

#[when(expr = "I save the first {int} chars of saved id as short id")]
async fn when_save_short_id(world: &mut SupervisorWorld, n: usize) {
    let saved_id = world
        .saved_background_id
        .as_ref()
        .expect("No saved background id found");
    let short = &saved_id[..n.min(saved_id.len())];
    world.saved_short_id = Some(short.to_string());
}

#[then(expr = "the command output should not contain {string}")]
async fn then_command_output_should_not_contain(world: &mut SupervisorWorld, content: String) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");
    assert!(
        !output.contains(&content),
        "Command output contains '{}', but it should not. Output: {}",
        content,
        output
    );
}

#[then(expr = "the command output should match {string}")]
async fn then_command_output_should_match(world: &mut SupervisorWorld, regex: String) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");
    let re = cucumber::codegen::Regex::new(&regex).expect("Invalid regex");
    assert!(
        re.is_match(output),
        "Command output does not match regex '{}'. Output: {}",
        regex,
        output
    );
}

#[then(expr = "the command output should not match {string}")]
async fn then_command_output_should_not_match(world: &mut SupervisorWorld, regex: String) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");
    let re = cucumber::codegen::Regex::new(&regex).expect("Invalid regex");
    assert!(
        !re.is_match(output),
        "Command output matches regex '{}' but it shouldn't. Output: {}",
        regex,
        output
    );
}

#[cfg(target_os = "linux")]
#[then("the background process should have its own session")]
async fn then_background_process_has_own_session(world: &mut SupervisorWorld) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");

    // Extract PID from the output (format: "UUID PID LOG_PATH")
    let re = cucumber::codegen::Regex::new(r"(\d+)\s+/").expect("Invalid regex");
    let pid_str = re
        .captures(output)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .expect("Could not find PID in command output");
    let pid: i32 = pid_str.parse().expect("Invalid PID");

    // Read /proc/<pid>/stat to get session ID (field 6, 1-indexed)
    // Format: pid (comm) state ppid pgrp session ...
    let stat_path = format!("/proc/{}/stat", pid);
    let stat_content = std::fs::read_to_string(&stat_path)
        .unwrap_or_else(|_| panic!("Failed to read {}", stat_path));

    // Parse stat: skip past (comm) which may contain spaces
    let comm_end = stat_content.rfind(')').expect("Invalid stat format");
    let fields_after_comm: Vec<&str> = stat_content[comm_end + 2..].split_whitespace().collect();
    // fields_after_comm[0] = state, [1] = ppid, [2] = pgrp, [3] = session
    let session_id: i32 = fields_after_comm[3].parse().expect("Invalid session ID");

    // For a process that called setsid(), its PID should equal its session ID
    assert_eq!(
        pid, session_id,
        "Background process PID ({}) should equal its session ID ({}) after setsid()",
        pid, session_id
    );
}

#[cfg(not(target_os = "linux"))]
#[then("the background process should have its own session")]
async fn then_background_process_has_own_session(_world: &mut SupervisorWorld) {
    // Skip on non-Linux platforms
}

#[when("I append the background service id from output to saved list")]
async fn when_append_background_id_to_list(world: &mut SupervisorWorld) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");

    let id = extract_id_from_output(output);
    world.saved_background_ids.push(id);
}

#[then("the background services should be listed in creation order")]
async fn then_services_in_creation_order(world: &mut SupervisorWorld) {
    let output = world
        .last_action_id
        .as_ref()
        .expect("No command output found");

    let saved_ids = &world.saved_background_ids;
    assert!(
        saved_ids.len() >= 2,
        "Need at least 2 saved IDs to verify order, got {}",
        saved_ids.len()
    );

    // Find positions of each saved ID in the output
    let mut positions: Vec<(usize, &String)> = Vec::new();
    for id in saved_ids {
        let pos = output.find(id.as_str()).unwrap_or_else(|| {
            panic!("Saved ID '{}' not found in output: {}", id, output);
        });
        positions.push((pos, id));
    }

    // Verify that IDs appear in the same order as they were saved (creation order)
    for i in 1..positions.len() {
        assert!(
            positions[i - 1].0 < positions[i].0,
            "Background services are not in creation order. '{}' (pos {}) should appear before '{}' (pos {}). Output: {}",
            positions[i - 1].1,
            positions[i - 1].0,
            positions[i].1,
            positions[i].0,
            output
        );
    }
}

// --- Symlinked binary runners ---

/// Run a symlinked binary (systemd-run, systemctl, journalctl) with common setup.
/// - `expected_code`: None = assert success, Some(code) = assert that exit code
/// - `timeout`: Some(dur) = async spawn + kill after timeout (no exit code assertion)
async fn run_symlinked_bin(
    world: &mut SupervisorWorld,
    bin_name: &str,
    args: String,
    unit: Option<String>,
    expected_code: Option<i32>,
    timeout: Option<Duration>,
) {
    use std::os::unix::fs::symlink;

    let tester = world.get_tester().await;
    let temp_dir =
        std::env::temp_dir().join(format!("runr-test-{}-{}", bin_name, uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir).expect("Failed to create temp dir");

    let symlink_path = temp_dir.join(bin_name);
    symlink(runr_bin(), &symlink_path).expect("Failed to create symlink");

    let http_listen_api = tester.get_http_listen_api().to_string();

    let resolved_unit = unit.map(|u| {
        if u.contains("{saved_id}") {
            u.replace(
                "{saved_id}",
                world
                    .saved_background_id
                    .as_ref()
                    .expect("No saved background id"),
            )
        } else {
            u
        }
    });

    if let Some(dur) = timeout {
        // Async execution with timeout and kill
        use std::process::Stdio;

        let mut cmd = tokio::process::Command::new(&symlink_path);
        cmd.env("NO_COLOR", "1");
        cmd.arg("--http-listen-api").arg(&http_listen_api);

        if let Some(ref unit_val) = resolved_unit {
            cmd.arg("--unit").arg(unit_val);
        }

        let parts: Vec<&str> = args.split_whitespace().collect();
        for part in parts {
            cmd.arg(part);
        }

        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = cmd.spawn().expect("Failed to spawn command");

        tokio::time::sleep(dur).await;
        let _ = child.kill().await;

        let output = child
            .wait_with_output()
            .await
            .expect("Failed to wait for child");

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        world.last_action_id = Some(format!("STDOUT: {}\nSTDERR: {}", stdout, stderr));
    } else {
        // Sync execution with exit code assertion
        let mut cmd = Command::new(&symlink_path);
        cmd.env("NO_COLOR", "1");
        cmd.arg("--http-listen-api").arg(&http_listen_api);

        if let Some(ref unit_val) = resolved_unit {
            cmd.arg("--unit").arg(unit_val);
        }

        let parts: Vec<&str> = args.split_whitespace().collect();
        for part in parts {
            cmd.arg(part);
        }

        let output = cmd
            .output()
            .unwrap_or_else(|_| panic!("Failed to execute {}", bin_name));

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        world.last_action_id = Some(format!("STDOUT: {}\nSTDERR: {}", stdout, stderr));

        match expected_code {
            Some(code) => assert_eq!(
                output.status.code(),
                Some(code),
                "{} exit code mismatch. Expected {}, got {:?}.\nSTDOUT: {}\nSTDERR: {}",
                bin_name,
                code,
                output.status.code(),
                stdout,
                stderr
            ),
            None => assert!(
                output.status.success(),
                "{} failed with status {}.\nSTDOUT: {}\nSTDERR: {}",
                bin_name,
                output.status,
                stdout,
                stderr
            ),
        }
    }

    // Cleanup symlink and temp dir
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[when(expr = "I run systemd-run with arguments {string}")]
async fn when_run_systemd_run(world: &mut SupervisorWorld, args: String) {
    run_symlinked_bin(world, "systemd-run", args, None, None, None).await;
}

#[when(expr = "I run systemd-run as unit {string} with arguments {string}")]
async fn when_run_systemd_run_as_unit(world: &mut SupervisorWorld, unit: String, args: String) {
    run_symlinked_bin(world, "systemd-run", args, Some(unit), None, None).await;
}

#[when(expr = "I run systemd-run with arguments {string} expecting exit code {int}")]
async fn when_run_systemd_run_expecting_exit_code(
    world: &mut SupervisorWorld,
    args: String,
    expected_code: i32,
) {
    run_symlinked_bin(world, "systemd-run", args, None, Some(expected_code), None).await;
}

#[when(expr = "I run systemctl command {string}")]
async fn when_run_systemctl(world: &mut SupervisorWorld, args: String) {
    run_symlinked_bin(world, "systemctl", args, None, None, None).await;
}

#[when(expr = "I run journalctl command {string}")]
async fn when_run_journalctl(world: &mut SupervisorWorld, args: String) {
    run_symlinked_bin(world, "journalctl", args, None, None, None).await;
}

#[when(expr = "I run journalctl command with timeout {string}")]
async fn when_run_journalctl_with_timeout(world: &mut SupervisorWorld, args: String) {
    run_symlinked_bin(
        world,
        "journalctl",
        args,
        None,
        None,
        Some(Duration::from_secs(3)),
    )
    .await;
}
