use std::collections::BTreeMap;
use std::sync::Arc;

use anyhow::Result;
use tracing::warn;

use crate::orchestration::ServiceState;
use crate::orchestration::actors::ServiceHandle;
use crate::orchestration::core::supervisor::Supervisor;
use crate::orchestration::domain::ServiceCommand;

/// Service start abstraction by name (adapter over Supervisor/handles).
#[async_trait::async_trait]
pub trait ServiceStarter: Send + Sync {
    async fn start(&self, name: &str) -> Result<()>;

    /// Whether the service is running or still starting right now. `None` when
    /// the starter cannot tell.
    async fn is_active(&self, _name: &str) -> Option<bool> {
        None
    }
}

/// `ServiceStarter` implementation backed by a prebuilt `name -> handle` map.
/// Note: This implementation uses a static snapshot of handles and won't see
/// services added after creation. Use `DynamicSupervisorStarter` for dynamic scenarios.
pub struct SupervisorStarter {
    handles: BTreeMap<String, ServiceHandle>,
}

impl SupervisorStarter {
    pub fn from_handles(handles: Vec<ServiceHandle>) -> Self {
        let mut map = BTreeMap::new();
        for h in handles {
            map.insert(h.name().to_string(), h);
        }
        Self { handles: map }
    }
}

#[async_trait::async_trait]
impl ServiceStarter for SupervisorStarter {
    async fn start(&self, name: &str) -> Result<()> {
        match self.handles.get(name) {
            Some(h) => h.send(ServiceCommand::Start).await,
            None => {
                warn!(service=%name, "starter: service handle not found");
                Ok(())
            }
        }
    }
}

/// `ServiceStarter` implementation that delegates to a Supervisor.
/// This implementation dynamically looks up services and works with
/// services added after the starter was created.
pub struct DynamicSupervisorStarter {
    supervisor: Arc<Box<dyn Supervisor + Send>>,
}

impl DynamicSupervisorStarter {
    pub fn new(supervisor: Arc<Box<dyn Supervisor + Send>>) -> Self {
        Self { supervisor }
    }
}

#[async_trait::async_trait]
impl ServiceStarter for DynamicSupervisorStarter {
    async fn start(&self, name: &str) -> Result<()> {
        // Strip .service suffix if present (timer Unit= field may include it)
        let normalized = self.name_of(name);
        self.supervisor.start(normalized).await
    }

    async fn is_active(&self, name: &str) -> Option<bool> {
        let status = self.supervisor.status(self.name_of(name)).ok()?;
        Some(matches!(
            status.state,
            ServiceState::Running | ServiceState::Starting
        ))
    }
}

impl DynamicSupervisorStarter {
    fn name_of<'a>(&self, name: &'a str) -> &'a str {
        name.strip_suffix(".service").unwrap_or(name)
    }
}
