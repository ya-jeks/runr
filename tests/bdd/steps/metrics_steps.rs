use cucumber::then;

use super::constants::{METRICS_CHECK_RETRIES, POLL_INTERVAL};
use super::world::SupervisorWorld;
use crate::bdd::helpers::get_service_status;
use runr::http::dto::ServiceStatusDto;

async fn poll_service_metric(
    world: &mut SupervisorWorld,
    name: &str,
    get_field: impl Fn(&ServiceStatusDto) -> u64,
    expected: u64,
    field_label: &str,
) {
    let tester = world.get_tester().await;
    let client = tester.get_client();
    let mut last_val = 0;
    for _ in 0..METRICS_CHECK_RETRIES {
        let status = get_service_status(client, name).await;
        last_val = get_field(&status);
        if last_val == expected {
            return;
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    assert_eq!(last_val, expected, "{} mismatch after retries", field_label);
}

#[then(expr = "the service {string} metrics should show {int} bytes VmRSS")]
async fn then_service_metrics_vm_rss(world: &mut SupervisorWorld, name: String, expected: u64) {
    poll_service_metric(world, &name, |s| s.memory_vm_rss_bytes, expected, "VmRSS").await;
}

#[then(expr = "the service {string} metrics should show {int} bytes VmHWM")]
async fn then_service_metrics_vm_hwm(world: &mut SupervisorWorld, name: String, expected: u64) {
    poll_service_metric(world, &name, |s| s.memory_vm_hwm_bytes, expected, "VmHWM").await;
}

#[then(expr = "the service {string} metrics should show {int} total CPU ticks")]
async fn then_service_metrics_cpu_ticks(world: &mut SupervisorWorld, name: String, expected: u64) {
    poll_service_metric(world, &name, |s| s.cpu_ticks, expected, "CPU ticks").await;
}
