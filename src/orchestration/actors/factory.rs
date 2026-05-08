use std::sync::Arc;
use std::time::Duration;

use crate::config::service::{Service, ServiceType};
use crate::orchestration::actors::actor::ServiceActor;
use crate::orchestration::actors::forking::ForkingServiceActor;
use crate::orchestration::actors::simple::SimpleServiceActor;
use crate::orchestration::process::runner::ProcessRunner;
use crate::orchestration::process::runner_unix::RealProcessRunner;

/// Factory utility for creating simple service actors from Service configuration.
/// Encapsulates timeout/restart policy selection and RealProcessRunner creation.
pub fn create_simple_service(name: &str, svc: &Service) -> Box<dyn ServiceActor> {
    // Parameters with defaults
    let kill_timeout = svc
        .service
        .timeout_stop
        .unwrap_or_else(|| Duration::from_secs(10));
    let restart_policy = svc.service.restart;
    let restart_sec = svc
        .service
        .restart_sec
        .unwrap_or_else(|| Duration::from_secs(2));

    let runner: Arc<dyn ProcessRunner> = Arc::new(RealProcessRunner::new());

    let actor = SimpleServiceActor::new(
        name.to_string(),
        svc.service.clone(),
        svc.log.clone(),
        runner,
        kill_timeout,
        restart_policy,
        restart_sec,
    );
    Box::new(actor)
}

/// Factory utility for creating forking service actors from Service configuration.
/// Used for Type=forking services that fork a daemon process.
pub fn create_forking_service(name: &str, svc: &Service) -> Box<dyn ServiceActor> {
    let kill_timeout = svc
        .service
        .timeout_stop
        .unwrap_or_else(|| Duration::from_secs(10));
    let restart_policy = svc.service.restart;
    let restart_sec = svc
        .service
        .restart_sec
        .unwrap_or_else(|| Duration::from_secs(2));
    let pid_file = svc.service.pid_file.clone();

    let runner: Arc<dyn ProcessRunner> = Arc::new(RealProcessRunner::new());

    let actor = ForkingServiceActor::new(
        name.to_string(),
        svc.service.clone(),
        svc.log.clone(),
        runner,
        kill_timeout,
        restart_policy,
        restart_sec,
        pid_file,
    );
    Box::new(actor)
}

/// Creates a service actor based on the service type.
/// Automatically selects SimpleServiceActor or ForkingServiceActor based on Type= setting.
pub fn create_service_actor(name: &str, svc: &Service) -> Box<dyn ServiceActor> {
    match svc.service.r#type {
        ServiceType::Forking => create_forking_service(name, svc),
        // Simple and Oneshot use SimpleServiceActor
        ServiceType::Simple | ServiceType::Oneshot => create_simple_service(name, svc),
    }
}
