use crate::config::service::ServiceSection;

#[derive(Debug)]
pub enum ServiceCommand {
    Start,
    Stop,
    Reload,
    /// SIGKILL to the whole process group; the service is not restarted.
    Kill,
    /// SIGKILL to the main process only: child processes are left alone.
    KillMain,
    Shutdown,
    /// Hot-reload: update service config on running actor without restart.
    /// New settings take effect at the next relevant lifecycle event.
    UpdateConfig(Box<ServiceSection>),
}

/// Top-level commands for the supervisor.
#[derive(Debug)]
pub enum SupervisorCommand {
    StartAll,
    StopAll,
    Shutdown,
    ReloadAll,
    Start { name: String },
    Stop { name: String },
    Reload { name: String },
    Kill { name: String },
}
