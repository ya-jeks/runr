use cucumber::{then, when};
use runr::repository::TimerRuntimeState;
use std::str::FromStr;

use super::constants::{DEFAULT_TIMEOUT, FAST_POLL_INTERVAL};
use super::world::SupervisorWorld;

#[when(expr = "I add a timer file {string} with:")]
async fn when_add_timer_file(
    world: &mut SupervisorWorld,
    name: String,
    step: &cucumber::gherkin::Step,
) {
    let tester = world.get_tester().await;
    let content = step.docstring().expect("content not found").to_string();
    tester.write_unit(&name, &content);
}

/// Writes a timer file that is known to be invalid (unparsable or rejected by a
/// validation rule). The reload reports the broken file as a failure.
#[when(expr = "I add an invalid timer file {string} with:")]
async fn when_add_invalid_timer_file(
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

#[when(expr = "I add a pre-prepared timer file {string} with:")]
async fn when_add_pre_prepared_timer_file(
    world: &mut SupervisorWorld,
    name: String,
    step: &cucumber::gherkin::Step,
) {
    let tester = world.get_or_create_tester().await;
    let content = step.docstring().expect("content not found").to_string();
    tester.write_unit(&name, &content);
}

#[when(expr = "I start the timer {string}")]
async fn when_start_timer(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    tester
        .get_client()
        .start_timer(&name)
        .await
        .unwrap_or_else(|_| panic!("Failed to start timer {}", name));
}

#[when(expr = "I delete the timer file {string}")]
async fn when_delete_timer_file(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    tester.remove_unit(&name);
}

#[then(expr = "the timer {string} status should be {string}")]
async fn then_timer_status_should_be(world: &mut SupervisorWorld, name: String, state: String) {
    let expected_state = TimerRuntimeState::from_str(&state)
        .unwrap_or_else(|_| panic!("Invalid timer state: {}", state));
    let tester = world.get_tester().await;
    let start = std::time::Instant::now();
    while start.elapsed() < DEFAULT_TIMEOUT {
        let timer = tester.get_client().timer_status(&name).await;
        if let Ok(t) = timer
            && t.state == expected_state
        {
            return;
        }
        tokio::time::sleep(FAST_POLL_INTERVAL).await;
    }
    let timer = tester
        .get_client()
        .timer_status(&name)
        .await
        .unwrap_or_else(|_| panic!("Failed to get timer {} status", name));
    assert_eq!(
        timer.state, expected_state,
        "Timer {} status mismatch",
        name
    );
}

#[then(expr = "the timer {string} should be loaded")]
async fn then_timer_should_be_loaded(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    let timers = tester
        .get_client()
        .list_timers()
        .await
        .expect("Failed to list timers");

    assert!(
        timers.contains(&name),
        "Timer {} should be loaded, but the loaded timers are: {:?}",
        name,
        timers
    );
}

#[then(expr = "the timer {string} should not be loaded")]
async fn then_timer_should_not_be_loaded(world: &mut SupervisorWorld, name: String) {
    let tester = world.get_tester().await;
    let timers = tester
        .get_client()
        .list_timers()
        .await
        .expect("Failed to list timers");

    assert!(
        !timers.contains(&name),
        "Timer {} should not be loaded, but found in list: {:?}",
        name,
        timers
    );
}
