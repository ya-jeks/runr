pub mod action_runner;
pub mod background;
pub mod daemon;
pub mod services;
pub mod timers;
pub mod units;

pub use action_runner::{ActionRegistry, ActionRunner};
pub use background::BackgroundController;
pub use daemon::DaemonController;
pub use services::ServicesController;
pub use timers::TimersController;
pub use units::UnitsController;

/// Strip the given suffix from a unit name, trimming whitespace.
pub fn normalize_name(name: &str, suffix: &str) -> String {
    let s = name.trim();
    s.strip_suffix(suffix).unwrap_or(s).to_string()
}
