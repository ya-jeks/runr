use super::tester::SupervisorTester;

mod container;
mod embedded;
mod process;

pub async fn create_supervisor() -> Box<dyn SupervisorTester> {
    if std::env::var("RUNR_MODE_EMBEDDED").is_ok() {
        // Inside Docker container, runr is already running as PID 1
        Box::new(embedded::EmbeddedSupervisor::new().await)
    } else if std::env::var("RUNR_MODE_PID1").is_ok() {
        // Local run, runr in separate Docker container
        Box::new(container::ContainerSupervisor::new().await)
    } else {
        // Local run without Docker
        Box::new(process::LocalSupervisor::new().await)
    }
}
