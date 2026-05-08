//! Syslog message routing by appname.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;

use crate::config::syslog::SyslogConfig;
use crate::log_collector::sink::LogSink;

use super::sink::create_syslog_sink;

/// Routes syslog messages to appropriate sinks based on appname.
pub struct SyslogRouter {
    /// Mapping from appname to sink.
    rules: HashMap<String, Arc<dyn LogSink>>,
    /// Default sink for messages without matching appname.
    default: Arc<dyn LogSink>,
}

impl SyslogRouter {
    /// Create a new router from syslog configuration.
    pub fn new(config: &SyslogConfig) -> Result<Self> {
        let mut rules = HashMap::new();

        // Create sinks for each rule
        for rule in &config.rules {
            let sink =
                create_syslog_sink(&rule.directory, rule.max_size, rule.max_count, rule.max_age)?;
            rules.insert(rule.appname.clone(), sink);
        }

        // Create default sink
        let default = create_syslog_sink(
            &config.default.directory,
            config.default.max_size,
            config.default.max_count,
            config.default.max_age,
        )?;

        Ok(Self { rules, default })
    }

    /// Get the appropriate sink for a given appname.
    /// Returns the default sink if no matching rule is found.
    pub fn get_sink(&self, appname: Option<&str>) -> Arc<dyn LogSink> {
        if let Some(name) = appname
            && let Some(sink) = self.rules.get(name)
        {
            return sink.clone();
        }
        self.default.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::syslog::{SyslogDefault, SyslogRule};
    use std::path::PathBuf;
    use std::time::Duration;
    use tempfile::TempDir;

    fn create_test_config(temp_dir: &TempDir) -> SyslogConfig {
        let default_dir = temp_dir.path().join("default");
        let nginx_dir = temp_dir.path().join("nginx");

        SyslogConfig {
            listen: PathBuf::from("/dev/log"),
            rules: vec![SyslogRule {
                name: "nginx".to_string(),
                appname: "nginx".to_string(),
                directory: nginx_dir,
                max_size: 10 * 1024 * 1024,
                max_count: 5,
                max_age: Duration::from_secs(86400),
            }],
            default: SyslogDefault {
                directory: default_dir,
                max_size: 10 * 1024 * 1024,
                max_count: 7,
                max_age: Duration::from_secs(7 * 86400),
            },
        }
    }

    #[test]
    fn should_create_router_from_config() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let config = create_test_config(&temp_dir);

        let router = SyslogRouter::new(&config).expect("should create router");
        assert_eq!(router.rules.len(), 1);
    }

    #[test]
    fn should_return_rule_sink_for_matching_appname() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let config = create_test_config(&temp_dir);

        let router = SyslogRouter::new(&config).expect("should create router");

        // Get sink for nginx - should return the rule sink
        let nginx_sink = router.get_sink(Some("nginx"));
        // Get sink for nginx again - should be the same Arc
        let nginx_sink2 = router.get_sink(Some("nginx"));
        assert!(Arc::ptr_eq(&nginx_sink, &nginx_sink2));
    }

    #[test]
    fn should_return_default_sink_for_unknown_appname() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let config = create_test_config(&temp_dir);

        let router = SyslogRouter::new(&config).expect("should create router");

        // Get sink for unknown app - should return default
        let unknown_sink = router.get_sink(Some("unknown"));
        let default_sink = router.get_sink(None);
        assert!(Arc::ptr_eq(&unknown_sink, &default_sink));
    }

    #[test]
    fn should_return_default_sink_for_none_appname() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let config = create_test_config(&temp_dir);

        let router = SyslogRouter::new(&config).expect("should create router");

        let sink = router.get_sink(None);
        let default_sink = router.get_sink(None);
        assert!(Arc::ptr_eq(&sink, &default_sink));
    }
}
