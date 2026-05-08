//! Syslog server module.
//!
//! This module provides a syslog server that:
//! - Listens on a Unix datagram socket (e.g., /dev/log)
//! - Parses RFC 3164/5424 syslog messages
//! - Routes messages to different log files based on appname
//! - Supports log rotation by size and retention by count/age

mod parser;
mod router;
mod server;
mod sink;

pub use server::SyslogServer;

// Re-export config for convenience
pub use crate::config::syslog::SyslogConfig;
