use cucumber::{given, then, when};
use std::path::Path;
use std::time::Duration;

use super::constants::{DEFAULT_TIMEOUT, POLL_INTERVAL};
use super::world::SupervisorWorld;
use crate::helpers::tester::SupervisorTester;

/// Poll a syslog directory for a log file containing the expected content.
async fn find_in_syslog_dir(
    tester: &mut dyn SupervisorTester,
    log_dir: &Path,
    expected_content: &str,
    label: &str,
) {
    let dir_str = log_dir.to_str().unwrap();
    let start = std::time::Instant::now();
    while start.elapsed() < DEFAULT_TIMEOUT {
        if let Ok(entries) = tester.artifact_ls(dir_str).await {
            for entry in entries {
                let file_path = format!("{}/{}", log_dir.display(), entry);
                if let Ok(content) = tester.artifact_read(&file_path)
                    && content.contains(expected_content)
                {
                    return;
                }
            }
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    // Collect actual content for error message
    let mut actual_content = String::new();
    if let Ok(entries) = tester.artifact_ls(dir_str).await {
        for entry in entries {
            let file_path = format!("{}/{}", log_dir.display(), entry);
            if let Ok(content) = tester.artifact_read(&file_path) {
                actual_content.push_str(&format!("--- {} ---\n{}\n", file_path, content));
            }
        }
    }

    panic!(
        "Syslog log for '{}' in {} does not contain '{}'. Actual content:\n{}",
        label,
        log_dir.display(),
        expected_content,
        actual_content
    );
}

#[given("a syslog config file with:")]
async fn given_syslog_config(world: &mut SupervisorWorld, step: &cucumber::gherkin::Step) {
    let content = step.docstring().expect("syslog config content not found");
    // Use get_or_create_tester to avoid auto-starting supervisor
    let tester = world.get_or_create_tester().await;
    tester
        .start_with_syslog(content)
        .await
        .expect("Failed to start with syslog");
}

#[given("a running supervisor with syslog enabled")]
async fn given_running_supervisor_with_syslog(_world: &mut SupervisorWorld) {
    // Already started in the previous step
}

#[when(expr = "I send a syslog message {string}")]
async fn when_send_syslog_message(world: &mut SupervisorWorld, message: String) {
    let tester = world.get_tester().await;

    // Send message via tester
    tester
        .send_syslog_message(&message)
        .await
        .expect("Failed to send syslog message");

    // Give the server time to process the message
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[then(expr = "the syslog log for {string} should contain {string}")]
async fn then_syslog_log_should_contain(
    world: &mut SupervisorWorld,
    app_name: String,
    expected_content: String,
) {
    let tester = world.get_tester().await;
    let log_dir = tester
        .syslog_app_dir(&app_name)
        .expect("Syslog app log dir not available")
        .to_path_buf();
    find_in_syslog_dir(tester, &log_dir, &expected_content, &app_name).await;
}

#[then(expr = "the syslog default log should contain {string}")]
async fn then_syslog_default_log_should_contain(
    world: &mut SupervisorWorld,
    expected_content: String,
) {
    let tester = world.get_tester().await;
    let log_dir = tester
        .syslog_default_dir()
        .expect("Syslog default log dir not available")
        .to_path_buf();
    find_in_syslog_dir(tester, &log_dir, &expected_content, "default").await;
}

#[then(expr = "the syslog log for {string} should not contain {string}")]
async fn then_syslog_log_should_not_contain(
    world: &mut SupervisorWorld,
    app_name: String,
    unexpected_content: String,
) {
    let tester = world.get_tester().await;
    let log_dir = tester
        .syslog_app_dir(&app_name)
        .expect("Syslog app log dir not available");

    // Check if directory exists
    if !tester.artifact_exists(log_dir.to_str().unwrap()) {
        // Directory doesn't exist, so content is definitely not there
        return;
    }

    // Check all log files in the directory
    if let Ok(entries) = tester.artifact_ls(log_dir.to_str().unwrap()).await {
        for entry in entries {
            let file_path = format!("{}/{}", log_dir.display(), entry);
            if let Ok(content) = tester.artifact_read(&file_path)
                && content.contains(&unexpected_content)
            {
                panic!(
                    "Syslog log for '{}' in {} should NOT contain '{}', but it does.\nFile: {}\nContent:\n{}",
                    app_name,
                    log_dir.display(),
                    unexpected_content,
                    file_path,
                    content
                );
            }
        }
    }
}
