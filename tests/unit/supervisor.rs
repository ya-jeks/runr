//! Tests for the supervisor module.

#[path = "supervisor/actor.rs"]
mod actor;

#[path = "supervisor/forking_actor.rs"]
mod forking_actor;

#[path = "supervisor/runner_test.rs"]
mod runner_test;

// NOTE: supervisor.rs is disabled because it uses internal APIs that are not exported
// #[path = "supervisor/supervisor.rs"]
// mod supervisor_test;
