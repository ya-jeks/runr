use std::path::PathBuf;

use cucumber::{then, when};

use super::world::SupervisorWorld;
use crate::bdd::helpers::get_service_status;
use crate::helpers::tester::SupervisorTester;

fn resolve_cgroup_path(tester: &dyn SupervisorTester, path: &str) -> PathBuf {
    tester.get_cgroup_dir().join(path.trim_start_matches('/'))
}

#[when(expr = "I add a cgroup file {string} with:")]
async fn when_add_cgroup_file(
    world: &mut SupervisorWorld,
    name: String,
    step: &cucumber::gherkin::Step,
) {
    let tester = world.get_tester().await;
    let content = step.docstring().expect("content not found").to_string();
    tester.write_unit(&name, &content);
}

#[then(expr = "the cgroup file {string} should exist")]
async fn then_cgroup_file_exists(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    let full_path = resolve_cgroup_path(tester, &path);
    let path_str = full_path.to_string_lossy();
    assert!(
        tester.artifact_exists(&path_str),
        "cgroup file {} does not exist (checked at {})",
        path,
        path_str
    );
}

#[then(expr = "the cgroup file {string} content should be {string}")]
async fn then_cgroup_file_content_should_be(
    world: &mut SupervisorWorld,
    path: String,
    expected: String,
) {
    let tester = world.get_tester().await;
    let full_path = resolve_cgroup_path(tester, &path);
    let path_str = full_path.to_string_lossy();
    let actual = tester
        .artifact_read(&path_str)
        .unwrap_or_else(|e| panic!("Failed to read cgroup file {}: {}", path_str, e));
    assert_eq!(
        actual.trim(),
        expected.trim(),
        "cgroup file {} content mismatch",
        path
    );
}

#[then(expr = "the cgroup file {string} should contain {string}")]
async fn then_cgroup_file_should_contain(
    world: &mut SupervisorWorld,
    path: String,
    content: String,
) {
    let tester = world.get_tester().await;
    let full_path = resolve_cgroup_path(tester, &path);
    let path_str = full_path.to_string_lossy();
    let actual = tester
        .artifact_read(&path_str)
        .unwrap_or_else(|e| panic!("Failed to read cgroup file {}: {}", path_str, e));
    assert!(
        actual.contains(&content),
        "cgroup file {} does not contain '{}', actual content: '{}'",
        path,
        content,
        actual
    );
}

#[then(expr = "the cgroup file {string} should contain {string} pid")]
async fn then_cgroup_file_should_contain_pid(
    world: &mut SupervisorWorld,
    path: String,
    service_name: String,
) {
    let tester = world.get_tester().await;
    let status = get_service_status(tester.get_client(), &service_name).await;
    let pid = status.pid.expect("Service has no PID");

    let full_path = resolve_cgroup_path(tester, &path);
    let path_str = full_path.to_string_lossy();
    let actual = tester
        .artifact_read(&path_str)
        .unwrap_or_else(|e| panic!("Failed to read cgroup file {}: {}", path_str, e));

    assert!(
        actual.contains(&pid.to_string()),
        "cgroup file {} does not contain PID {}, actual content: '{}'",
        path,
        pid,
        actual
    );
}

#[then(expr = "the cgroup file {string} should not exist")]
async fn then_cgroup_file_not_exists(world: &mut SupervisorWorld, path: String) {
    let tester = world.get_tester().await;
    let full_path = resolve_cgroup_path(tester, &path);
    let path_str = full_path.to_string_lossy();
    assert!(
        !tester.artifact_exists(&path_str),
        "cgroup file {} should not exist (checked at {})",
        path,
        path_str
    );
}
