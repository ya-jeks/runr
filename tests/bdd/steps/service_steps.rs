use cucumber::{given, then, when};

use super::constants::{DEFAULT_TIMEOUT, FAST_POLL_INTERVAL};
use super::world::SupervisorWorld;
use crate::bdd::helpers::get_service_status;

enum ServiceAction {
    Start,
    Stop,
    Restart,
    Reload,
}

async fn service_action(world: &mut SupervisorWorld, name: &str, action: ServiceAction) {
    let tester = world.get_tester().await;
    let client = tester.get_client();
    let (ack, label) = match action {
        ServiceAction::Start => (client.start_service(name).await, "start"),
        ServiceAction::Stop => (client.stop_service(name).await, "stop"),
        ServiceAction::Restart => (client.restart_service(name).await, "restart"),
        ServiceAction::Reload => (client.reload_service(name).await, "reload"),
    };
    let ack = ack.unwrap_or_else(|_| panic!("Failed to {} service {}", label, name));
    client
        .wait_action(&ack.action_id)
        .await
        .unwrap_or_else(|_| panic!("Failed to wait for {} action for service {}", label, name));
}

/// Poll restart count until `check(restarts)` returns true.
async fn poll_restart_count(
    world: &mut SupervisorWorld,
    name: &str,
    check: impl Fn(u64) -> bool,
    expected_label: &str,
) {
    let tester = world.get_tester().await;
    let start = std::time::Instant::now();
    while start.elapsed() < DEFAULT_TIMEOUT {
        let status = tester.get_client().service_status(name).await;
        if let Ok(st) = status
            && check(st.restarts)
        {
            return;
        }
        tokio::time::sleep(FAST_POLL_INTERVAL).await;
    }
    let status = tester
        .get_client()
        .service_status(name)
        .await
        .unwrap_or_else(|_| panic!("Failed to get status for service {}", name));
    assert!(
        check(status.restarts),
        "Service {} restart count {} does not satisfy: {}",
        name,
        status.restarts,
        expected_label
    );
}

#[given("a running supervisor")]
async fn given_running_supervisor(world: &mut SupervisorWorld) {
    let _ = world.get_tester().await;
}

#[given(expr = "a running supervisor with a service {string}")]
async fn given_supervisor_with_service(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    let content = "[Service]\nExecStart=/bin/sh -c \"sleep 100\"\nAutostart=yes";
    tester.write_unit(&name, content);
    tester
        .refresh_units()
        .await
        .expect("Failed to refresh units");

    let svc_name = name.replace(".service", "");
    // Explicitly start it as Autostart might only work at bootstrap
    let _ = tester.get_client().start_service(&svc_name).await;

    tester
        .wait_for_service_state(&svc_name, "Running", DEFAULT_TIMEOUT)
        .await
        .expect("Service failed to start");
}

#[given("an unstarted supervisor")]
async fn given_unstarted_supervisor(world: &mut SupervisorWorld) {
    let _ = world.get_or_create_tester().await;
}

#[given(expr = "a service {string} with config:")]
#[when(expr = "a service {string} with config:")]
#[when(expr = "I add a service file {string} with:")]
async fn when_add_service_file(
    world: &mut SupervisorWorld,
    name: String,
    step: &cucumber::gherkin::Step,
) {
    let tester = world.get_tester().await;
    let mut content = step.docstring().expect("content not found").to_string();
    if content.contains("{cgroup_dir}") {
        content = content.replace(
            "{cgroup_dir}",
            tester
                .get_cgroup_dir()
                .to_str()
                .expect("Failed to get cgroup_dir path"),
        );
    }
    tester.write_unit(&name, &content);
    tester
        .refresh_units()
        .await
        .expect("Failed to refresh units");
}

#[when(expr = "I add a pre-prepared service file {string} with:")]
async fn when_add_pre_prepared_service_file(
    world: &mut SupervisorWorld,
    name: String,
    step: &cucumber::gherkin::Step,
) {
    let tester = world.get_or_create_tester().await;
    let content = step.docstring().expect("content not found").to_string();
    tester.write_unit(&name, &content);
}

#[given("I trigger a units refresh")]
#[when("I trigger a units refresh")]
async fn when_trigger_refresh(world: &mut SupervisorWorld) {
    let tester = world.get_tester().await;
    tester
        .refresh_units()
        .await
        .expect("Failed to refresh units");
}

/// Writes a unit file that is known to be invalid. The reload that follows
/// applies everything else and reports the broken file as a failure.
#[when(expr = "I add an invalid service file {string} with:")]
async fn when_add_invalid_service_file(
    world: &mut SupervisorWorld,
    name: String,
    step: &cucumber::gherkin::Step,
) {
    let tester = world.get_tester().await;
    let content = step.docstring().expect("content not found").to_string();
    tester.write_unit(&name, &content);
    tester
        .refresh_units_ignoring_config_errors()
        .await
        .expect("Failed to refresh units");
}

/// Used by scenarios that deliberately add an invalid unit file: the reload
/// applies everything else and reports the broken file as a failure.
#[when("I trigger a units refresh ignoring config errors")]
async fn when_trigger_refresh_ignoring_config_errors(world: &mut SupervisorWorld) {
    let tester = world.get_tester().await;
    tester
        .refresh_units_ignoring_config_errors()
        .await
        .expect("Failed to refresh units");
}

#[given(expr = "I start the service {string}")]
#[when(expr = "I start the service {string}")]
async fn when_start_service(world: &mut SupervisorWorld, name: String) {
    service_action(world, &name, ServiceAction::Start).await;
}

#[when(expr = "I stop the service {string}")]
async fn when_stop_service(world: &mut SupervisorWorld, name: String) {
    service_action(world, &name, ServiceAction::Stop).await;
}

#[when(expr = "I restart the service {string}")]
async fn when_restart_service(world: &mut SupervisorWorld, name: String) {
    service_action(world, &name, ServiceAction::Restart).await;
}

#[when(expr = "I reload the service {string}")]
async fn when_reload_service(world: &mut SupervisorWorld, name: String) {
    service_action(world, &name, ServiceAction::Reload).await;
}

#[when(expr = "I delete the service file {string}")]
async fn when_delete_service_file(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    tester.remove_unit(&name);
}

#[when("I start the pre-prepared supervisor")]
async fn when_start_pre_prepared_supervisor(world: &mut SupervisorWorld) {
    let tester = world.get_or_create_tester().await;
    tester.start().await.expect("Failed to start supervisor");
}

#[then(expr = "the service {string} status should be {string}")]
async fn do_then_service_status_should_be(
    world: &mut SupervisorWorld,
    name: String,
    state: String,
) {
    let tester = world.get_tester().await;
    if let Err(e) = tester
        .wait_for_service_state(&name, &state, DEFAULT_TIMEOUT)
        .await
    {
        let logs = tester.get_output();
        panic!(
            "Service {} failed to reach state {} even after explicit start. Error: {}\n\nSupervisor logs:\n{}",
            name, state, e, logs
        );
    }
}

#[then(expr = "the service {string} should not be listed")]
async fn then_service_should_not_be_listed(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    let present = tester
        .is_unit_present(&name)
        .await
        .expect("Failed to check presence");
    assert!(!present, "Service {} should not be present", name);
}

#[then(expr = "the service {string} should be listed")]
async fn then_service_should_be_listed(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    let start = std::time::Instant::now();
    while start.elapsed() < DEFAULT_TIMEOUT {
        if let Ok(present) = tester.is_unit_present(&name).await
            && present
        {
            // Give a tiny bit more time for full registration if needed
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            return;
        }
        tokio::time::sleep(FAST_POLL_INTERVAL).await;
    }
    let present = tester
        .is_unit_present(&name)
        .await
        .expect("Failed to check presence");
    if !present {
        let logs = tester.get_output();
        panic!(
            "Service {} should be present. Supervisor logs:\n{}",
            name, logs
        );
    }
}

#[then(expr = "the service {string} restart count should be {int}")]
async fn then_service_restart_count_should_be(
    world: &mut SupervisorWorld,
    name: String,
    count: u64,
) {
    let tester = world.get_tester().await;
    let status = get_service_status(tester.get_client(), &name).await;
    assert_eq!(
        status.restarts, count,
        "Service {} restart count mismatch",
        name
    );
}

#[then(expr = "the service {string} restart count should be at least {int}")]
async fn then_service_restart_count_should_be_at_least(
    world: &mut SupervisorWorld,
    name: String,
    count: u64,
) {
    poll_restart_count(world, &name, |r| r >= count, &format!(">= {}", count)).await;
}

#[then(expr = "the service {string} restart count should be greater than {int}")]
async fn then_service_restart_count_greater_than(
    world: &mut SupervisorWorld,
    name: String,
    count: i32,
) {
    poll_restart_count(world, &name, |r| r > count as u64, &format!("> {}", count)).await;
}

#[then(expr = "I save the PID of service {string} as {string}")]
async fn then_save_service_pid(world: &mut SupervisorWorld, name: String, key: String) {
    let tester = world.get_tester().await;
    let status = get_service_status(tester.get_client(), &name).await;
    let pid = status.pid.expect("Service PID not found");
    world.saved_pids.insert(key, pid);
}

#[then(expr = "the PID of service {string} should equal saved {string}")]
async fn then_pid_should_equal_saved(world: &mut SupervisorWorld, name: String, key: String) {
    let tester = world.get_tester().await;
    let status = get_service_status(tester.get_client(), &name).await;
    let current_pid = status.pid.expect("Service PID not found");
    let saved_pid = world
        .saved_pids
        .get(&key)
        .unwrap_or_else(|| panic!("No saved PID with key '{}'", key));
    assert_eq!(
        current_pid, *saved_pid,
        "Service {} PID changed: saved {}={}, current={}",
        name, key, saved_pid, current_pid
    );
}

#[then(expr = "the service {string} should have a PGID")]
async fn then_service_should_have_pgid(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    let status = get_service_status(tester.get_client(), &name).await;
    assert!(
        status.pgid.is_some(),
        "Service {} should have a PGID, but pgid is None. pid={:?}",
        name,
        status.pid
    );
    let pgid = status.pgid.unwrap();
    assert!(
        pgid > 0,
        "Service {} PGID should be positive, got {}",
        name,
        pgid
    );
}
