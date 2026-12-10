use cucumber::{given, then, when};
use regex::Regex;
use std::time::Duration;

use super::constants::{DEFAULT_TIMEOUT, FAST_POLL_INTERVAL, POLL_INTERVAL};
use super::world::SupervisorWorld;
use crate::helpers::tester::SupervisorTester;

async fn wait_for_content(
    tester: &mut dyn SupervisorTester,
    path: &str,
    content: &str,
    label: &str,
) {
    let start = std::time::Instant::now();
    let mut last_error = String::new();

    while start.elapsed() < DEFAULT_TIMEOUT {
        match tester.artifact_read(path) {
            Ok(file_content) => {
                if file_content.contains(content) {
                    return;
                }
                last_error = format!("Content mismatch. Actual: {}", file_content);
            }
            Err(e) => {
                last_error = e.to_string();
            }
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    panic!(
        "{} '{}' does not contain '{}' after timeout. Last error: {}",
        label, path, content, last_error
    );
}

async fn wait_for_pattern(
    tester: &mut dyn SupervisorTester,
    path: &str,
    pattern: &str,
    label: &str,
) {
    let re = Regex::new(pattern).unwrap_or_else(|e| panic!("Invalid regex '{}': {}", pattern, e));
    let start = std::time::Instant::now();
    let mut last_error = String::new();

    while start.elapsed() < DEFAULT_TIMEOUT {
        match tester.artifact_read(path) {
            Ok(file_content) => {
                if re.is_match(&file_content) {
                    return;
                }
                last_error = format!("Pattern mismatch. Actual: {}", file_content);
            }
            Err(e) => {
                last_error = e.to_string();
            }
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    panic!(
        "{} '{}' does not match pattern '{}' after timeout. Last error: {}",
        label, path, pattern, last_error
    );
}

#[when(expr = "I add a file {string} with:")]
async fn when_add_file(world: &mut SupervisorWorld, path: String, step: &cucumber::gherkin::Step) {
    let tester = world.get_tester().await;
    let content = step.docstring().expect("content not found").to_string();
    tester
        .artifact_write(&path, &content)
        .expect("Failed to write artifact");
}

#[when(expr = "I delete the file {string}")]
async fn when_delete_file(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    tester.artifact_delete(&path);
}

#[when(expr = "I delete the directory {string}")]
async fn when_delete_directory(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    tester.artifact_delete(&path);
}

#[when(expr = "I change the permissions of the directory {string} to {int}")]
async fn when_chmod_directory(_world: &mut SupervisorWorld, _path: String, _mode: u32) {
    // Note: chmod is tricky in container, skipping for now as it's not used in cgroup tests
}

#[when(expr = "I delete the artifact {string}")]
async fn when_delete_artifact(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    tester.artifact_delete(&path);
}

#[given(expr = "I wait for {int} seconds")]
#[when(expr = "I wait for {int} seconds")]
#[then(expr = "I wait for {int} seconds")]
async fn when_wait_seconds(_world: &mut SupervisorWorld, secs: u64) {
    tokio::time::sleep(Duration::from_secs(secs)).await;
}

#[then(expr = "the file {string} should exist")]
async fn then_file_exists(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    let mut found = false;
    let start = std::time::Instant::now();
    while start.elapsed() < DEFAULT_TIMEOUT {
        if tester.artifact_exists(&path) {
            found = true;
            break;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    assert!(found, "File {} should exist (timed out after 5s)", path);
}

#[then(expr = "the file {string} should not exist")]
async fn then_file_not_exists(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    assert!(
        !tester.artifact_exists(&path),
        "File {} should NOT exist",
        path
    );
}

#[then(expr = "the file {string} should contain {string}")]
#[then(expr = "the log file {string} should contain {string}")]
async fn then_file_should_contain(world: &mut SupervisorWorld, path: String, content: String) {
    let tester = world.get_tester().await;
    wait_for_content(tester, &path, &content, "File").await;
}

#[then(expr = "the file {string} should not contain {string}")]
#[then(expr = "the log file {string} should not contain {string}")]
async fn then_file_should_not_contain(world: &mut SupervisorWorld, path: String, content: String) {
    let tester = world.get_tester().await;
    if let Ok(file_content) = tester.artifact_read(&path) {
        assert!(
            !file_content.contains(&content),
            "File {} should NOT contain '{}', but it does. Content: {}",
            path,
            content,
            file_content
        );
    }
}

#[then(expr = "the file {string} should match pattern {string}")]
async fn then_file_should_match_pattern(
    world: &mut SupervisorWorld,
    path: String,
    pattern: String,
) {
    let tester = world.get_tester().await;
    wait_for_pattern(tester, &path, &pattern, "File").await;
}

#[then(expr = "the artifact {string} should contain {string}")]
async fn then_artifact_should_contain(world: &mut SupervisorWorld, path: String, content: String) {
    let tester = world.get_tester().await;
    wait_for_content(tester, &path, &content, "Artifact").await;
}

#[then(expr = "the artifact {string} should exist with wait {int} seconds")]
async fn then_artifact_exists(world: &mut SupervisorWorld, path: String, secs: u64) {
    let tester = world.get_tester().await;
    let mut found = false;
    for _ in 0..secs * 10 {
        if tester.artifact_exists(&path) {
            found = true;
            break;
        }
        tokio::time::sleep(FAST_POLL_INTERVAL).await;
    }
    assert!(found, "Artifact {} should exist", path);
}

#[then(expr = "the artifact {string} should not exist")]
async fn then_artifact_not_exists(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    assert!(
        !tester.artifact_exists(&path),
        "Artifact {} should not exist",
        path
    );
}

#[then(expr = "the artifact {string} should contain at least {int} lines")]
async fn then_artifact_contain_at_least_lines(
    world: &mut SupervisorWorld,
    path: String,
    lines: usize,
) {
    let tester = world.get_tester().await;
    let content = tester
        .artifact_read(&path)
        .unwrap_or_else(|_| panic!("Failed to read artifact {}", path));
    let actual_lines = content.lines().count();
    assert!(
        actual_lines >= lines,
        "Artifact {} should contain at least {} lines, but has {}",
        path,
        lines,
        actual_lines
    );
}

#[then(expr = "the artifact {string} should contain at least {int} lines with wait {int} seconds")]
async fn then_artifact_contain_at_least_lines_with_wait(
    world: &mut SupervisorWorld,
    path: String,
    lines: usize,
    secs: u64,
) {
    let tester = world.get_tester().await;
    let timeout = Duration::from_secs(secs);
    let start = std::time::Instant::now();
    let mut actual_lines = 0;

    while start.elapsed() < timeout {
        if let Ok(content) = tester.artifact_read(&path) {
            actual_lines = content.lines().count();
            if actual_lines >= lines {
                return;
            }
        }
        tokio::time::sleep(FAST_POLL_INTERVAL).await;
    }

    panic!(
        "Artifact {} should contain at least {} lines, but has {} (timed out after {}s)",
        path, lines, actual_lines, secs
    );
}

#[then(expr = "the artifact {string} should contain exactly {int} line")]
#[then(expr = "the artifact {string} should contain exactly {int} lines")]
async fn then_artifact_contain_exactly_lines(
    world: &mut SupervisorWorld,
    path: String,
    lines: usize,
) {
    let tester = world.get_tester().await;
    let content = tester
        .artifact_read(&path)
        .unwrap_or_else(|_| panic!("Failed to read artifact {}", path));
    let actual_lines = content.lines().count();
    assert!(
        actual_lines == lines,
        "Artifact {} should contain exactly {} line(s), but has {}",
        path,
        lines,
        actual_lines
    );
}

#[then(expr = "the directory {string} should contain at least {int} files with wait {int} seconds")]
async fn then_directory_should_contain_at_least_files(
    world: &mut SupervisorWorld,
    path: String,
    count: usize,
    secs: u64,
) {
    let tester = world.get_tester().await;

    let start = std::time::Instant::now();
    let timeout = Duration::from_secs(secs);

    while start.elapsed() < timeout {
        if let Ok(entries) = tester.artifact_ls(&path).await {
            let actual_count = entries.len();
            if actual_count >= count {
                return;
            }
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    let actual_count = tester
        .artifact_ls(&path)
        .await
        .map(|e| e.len())
        .unwrap_or(0);
    assert!(
        actual_count >= count,
        "Directory {} contains {} files, but at least {} were expected",
        path,
        actual_count,
        count
    );
}

#[then(expr = "the supervisor output should contain {string}")]
async fn then_supervisor_output_should_contain(world: &mut SupervisorWorld, content: String) {
    let tester = world.get_tester().await;

    let start = std::time::Instant::now();
    while start.elapsed() < DEFAULT_TIMEOUT {
        let output = tester.get_output();
        if output.contains(&content) {
            return;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    let output = tester.get_output();
    assert!(
        output.contains(&content),
        "Supervisor output does not contain '{}'. Output: {}",
        content,
        output
    );
}

/// Polls the file until it contains a PID: a process that was just started writes
/// its file a few milliseconds after the service is reported `Running`.
#[then(expr = "the file {string} should match a PID with wait {int} seconds")]
async fn then_file_should_match_pid_with_wait(
    world: &mut SupervisorWorld,
    path: String,
    secs: u64,
) {
    let start = std::time::Instant::now();
    let mut last_error = String::new();
    while start.elapsed() < Duration::from_secs(secs) {
        match read_pid_from_file(world, &path).await {
            Ok(pid) => {
                assert!(pid > 0, "File {} contains invalid PID {}", path, pid);
                return;
            }
            Err(e) => last_error = e,
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    panic!(
        "File {} does not contain a PID within {} seconds: {}",
        path, secs, last_error
    );
}

async fn read_pid_from_file(
    world: &mut SupervisorWorld,
    path: &str,
) -> std::result::Result<i32, String> {
    let tester = world.get_tester().await;
    let content = tester
        .artifact_read(path)
        .map_err(|e| format!("failed to read file {path}: {e}"))?;
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(format!("file {path} is empty"));
    }
    trimmed
        .parse::<i32>()
        .map_err(|_| format!("file {path} does not contain a valid PID: '{trimmed}'"))
}

#[then(expr = "the file {string} should match a PID")]
async fn then_file_should_match_pid(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    let content = tester
        .artifact_read(&path)
        .unwrap_or_else(|_| panic!("Failed to read file {}", path));
    let trimmed = content.trim();
    assert!(
        !trimmed.is_empty(),
        "File {} is empty, expected a PID",
        path
    );
    let pid: i32 = trimmed.parse().unwrap_or_else(|_| {
        panic!(
            "File {} does not contain a valid PID. Content: '{}'",
            path, trimmed
        )
    });
    assert!(
        pid > 0,
        "File {} contains invalid PID {}. PID must be positive",
        path,
        pid
    );
}
