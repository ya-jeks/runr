//! Unit tests for runr core components.
//!
//! This module contains isolated tests for individual components without external dependencies.
//! Tests are organized by functionality: configuration parsing, calendar scheduling, cgroups,
//! repository contracts, log collection, and supervisor internals.

mod unit {
    mod calendar;
    mod cgroup;
    mod feature_coverage;
    mod log_collector;
    mod repository;
    mod repository_contract;
    mod service_config;
    mod supervisor;
    mod timer_target;
}
