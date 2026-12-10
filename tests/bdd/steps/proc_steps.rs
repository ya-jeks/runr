use cucumber::{then, when};
use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use runr::orchestration::ServiceState;

use super::constants::{DEFAULT_TIMEOUT, FAST_POLL_INTERVAL, POLL_INTERVAL};
use super::world::SupervisorWorld;
use crate::bdd::helpers::{get_service_status, is_process_alive};

// TODO: count child processes group by statuses?
#[then(expr = "there should be no zombie processes with command {string}")]
async fn then_no_zombies_with_command(world: &mut SupervisorWorld, cmd: String) {
    let tester = world.get_tester().await;
    let start = std::time::Instant::now();
    let timeout = std::time::Duration::from_secs(5);
    while start.elapsed() < timeout {
        let zombies = tester.find_zombies(&cmd);
        if zombies.is_empty() {
            return;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    let zombies = tester.find_zombies(&cmd);
    assert!(
        zombies.is_empty(),
        "Found zombie processes for command {}: {:?}",
        cmd,
        zombies
    );
}

#[when(expr = "I mock proc file {string} with:")]
async fn when_write_proc_file_docstring(
    world: &mut SupervisorWorld,
    path: String,
    step: &cucumber::gherkin::Step,
) {
    let content = step.docstring().expect("content not found").to_string();
    write_proc_file_impl(world, content, path).await;
}

#[when(expr = "I write {string} to proc file {string}")]
async fn when_write_proc_file(world: &mut SupervisorWorld, content: String, path: String) {
    let actual_content = content.replace("\\t", "\t").replace("\\n", "\n");
    write_proc_file_impl(world, actual_content, path).await;
}

async fn write_proc_file_impl(world: &mut SupervisorWorld, content: String, path: String) {
    let mut content = content;
    let mut actual_path = path;
    // `{name}` stands for a PID that was saved before
    // (`I save the PID from artifact ... as name`), in the path and in the content.
    for (key, value) in &world.saved_pids {
        let placeholder = format!("{{{key}}}");
        let value = value.to_string();
        actual_path = actual_path.replace(&placeholder, &value);
        content = content.replace(&placeholder, &value);
    }

    let tester = world.get_tester().await;
    if actual_path.contains("{pid}") {
        // Find a running service to get its PID
        let client = tester.get_client();
        let statuses = client
            .list_service_statuses()
            .await
            .expect("Failed to list service statuses");
        let running_svc = statuses
            .iter()
            .find(|s| s.state == ServiceState::Running && s.pid.is_some())
            .expect("No running service found to substitute {pid}");
        actual_path = actual_path.replace(
            "{pid}",
            &running_svc.pid.expect("Service has no PID").to_string(),
        );
    }

    let full_path = tester
        .get_proc_dir()
        .join(actual_path.trim_start_matches('/'));

    let path_str = full_path.to_string_lossy();
    tester
        .artifact_write(&path_str, &content)
        .expect("Failed to write mock proc file");
}

#[when(expr = "I mock proc file {string} for service {string} with:")]
async fn when_mock_proc_file_for_service(
    world: &mut SupervisorWorld,
    path_template: String,
    service_name: String,
    step: &cucumber::gherkin::Step,
) {
    let tester = world.get_tester().await;
    let status = get_service_status(tester.get_client(), &service_name).await;
    let pid = status.pid.expect("Service has no PID");

    let mut content = step.docstring().expect("content not found").to_string();
    content = content.replace("{pid}", &pid.to_string());

    // Also replace other saved pids
    for (key, val) in &world.saved_pids {
        content = content.replace(&format!("{{{}}}", key), &val.to_string());
    }

    let path = path_template.replace("{pid}", &pid.to_string());
    when_write_proc_file(world, content, path).await;
}

#[when(expr = "I save the PID from artifact {string} as {string}")]
async fn when_save_pid_from_artifact(world: &mut SupervisorWorld, path: String, key: String) {
    let tester = world.get_tester().await;
    let start = std::time::Instant::now();
    while start.elapsed() < DEFAULT_TIMEOUT {
        if let Ok(content) = tester.artifact_read(&path) {
            let trimmed = content.trim();
            if !trimmed.is_empty()
                && let Ok(pid) = trimmed.parse::<i32>()
            {
                world.saved_pids.insert(key, pid);
                return;
            }
        }
        tokio::time::sleep(FAST_POLL_INTERVAL).await;
    }
    panic!("Failed to read PID from artifact {} within timeout", path);
}

#[then(expr = "the process with PID {string} should be alive")]
async fn then_pid_alive(world: &mut SupervisorWorld, key: String) {
    let pid = world.get_saved_pid(&key);

    let alive = is_process_alive(pid).await;

    assert!(
        alive,
        "Process with PID {} (key {}) should be alive",
        pid, key
    );
}

#[when(expr = "I kill the process with PID {string}")]
async fn when_kill_saved_pid(world: &mut SupervisorWorld, key: String) {
    let pid = world.get_saved_pid(&key);
    let _ = signal::kill(Pid::from_raw(pid), Signal::SIGKILL);
}

#[when(expr = "I write to proc file {string} with pids:")]
async fn when_write_proc_file_with_pids(
    world: &mut SupervisorWorld,
    path_template: String,
    step: &cucumber::gherkin::Step,
) {
    let mut content = step.docstring().expect("content not found").to_string();
    let mut path = path_template;

    for (key, val) in &world.saved_pids {
        content = content.replace(&format!("{{{}}}", key), &val.to_string());
        path = path.replace(&format!("{{{}}}", key), &val.to_string());
    }

    when_write_proc_file(world, content, path).await;
}
