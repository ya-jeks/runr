use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

pub trait TimeProvider: Send + Sync {
    fn now(&self) -> SystemTime;
}

#[derive(Default, Clone)]
pub struct RealTimeProvider;

impl TimeProvider for RealTimeProvider {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// Global TimeProvider instance to avoid creating a new one for each sink.
/// Saves ~0.1MB when running 100 processes.
pub static GLOBAL_TIME_PROVIDER: LazyLock<Arc<dyn TimeProvider>> =
    LazyLock::new(|| Arc::new(RealTimeProvider));
