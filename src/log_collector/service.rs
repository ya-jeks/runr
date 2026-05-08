use std::sync::Arc;

use anyhow::Result;
use tokio::task::JoinHandle;
use tracing::warn;

use crate::config::service::LogSection;
use crate::log_collector::prefix_sink::DynamicPrefixContext;
use crate::log_collector::{LogCollector, LogConfig, MirrorTo, build_sink_from_log_config};
use crate::orchestration::process::runner::{ChildHandle, ProcessRunner, SpawnSpec, StdioMode};

/// Spawn a process via `ProcessRunner` and, if `LogConfig` is present,
/// attach log collection via `LogCollector`.
/// Returns process handle and, optionally, log collector's JoinHandle.
pub async fn spawn_with_logging(
    runner: &dyn ProcessRunner,
    mut spec: SpawnSpec,
    log: Option<LogConfig>,
) -> Result<(
    Box<dyn ChildHandle>,
    Option<JoinHandle<Result<()>>>,
    Option<Arc<DynamicPrefixContext>>,
)> {
    // 1. If we have a log config, build the lazy sink wrapper.
    // The sink itself uses lazy initialization for file opening, but we try to create
    // the directory eagerly (best-effort) so that the service's own commands can write
    // to files in that directory (e.g., shell redirections like `> /path/to/log/output.log`).
    // If directory creation fails, we continue anyway - the service can still start.
    // Extract dynamic context before consuming config
    let dynamic_ctx = log.as_ref().and_then(|cfg| cfg.dynamic_context.clone());

    let sink = if let Some(cfg) = &log {
        // Best-effort directory creation - ignore errors so service can start
        // even if the log directory cannot be created (e.g., disk full, no permissions)
        if let Some(dir) = &cfg.directory
            && let Err(e) = tokio::fs::create_dir_all(dir).await
        {
            warn!(directory = %dir.display(), error = %e, "failed to create log directory; service will continue without file logging");
        }
        Some(build_sink_from_log_config(cfg)?)
    } else {
        None
    };

    // 2. Prepare stdio pipes if we have a sink
    if sink.is_some() {
        if matches!(spec.stdout, StdioMode::Inherit | StdioMode::Null) {
            spec.stdout = StdioMode::Piped;
        }
        if matches!(spec.stderr, StdioMode::Inherit | StdioMode::Null) {
            spec.stderr = StdioMode::Piped;
        }
    }

    // 3. Spawn the child process
    let mut child = runner.spawn(spec)?;

    // 4. If we have a sink, start the collector
    if let Some(sink) = sink {
        let collector = LogCollector::new();
        let stdout = child.take_stdout();
        let stderr = child.take_stderr();
        let handle = tokio::spawn(async move { collector.run(stdout, stderr, sink).await });
        Ok((child, Some(handle), dynamic_ctx))
    } else {
        Ok((child, None, dynamic_ctx))
    }
}

/// Convert [Log] → LogConfig (pure function)
pub fn log_section_to_config(
    log: &LogSection,
    service_name: Option<&str>,
) -> anyhow::Result<LogConfig> {
    let mirror = match log
        .sink
        .as_deref()
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("stdout") => MirrorTo::Stdout,
        Some("stderr") => MirrorTo::Stderr,
        Some("none") | None => MirrorTo::None,
        Some(other) => return Err(anyhow::anyhow!(format!("invalid Log.Sink: {}", other))),
    };
    let mut cfg = LogConfig::new(
        log.directory.clone(),
        log.file_size_bytes,
        log.file_count,
        Some(log.rotate_every),
        mirror,
    );
    cfg.prefix_sink = log.prefix_sink.clone().or_else(|| log.prefix.clone());
    cfg.prefix_file = log.prefix_file.clone().or_else(|| log.prefix.clone());
    cfg.service_name = service_name.map(|s| s.to_string());

    // Create DynamicPrefixContext if any prefix pattern uses %p or %R
    let needs_dynamic = [&cfg.prefix_sink, &cfg.prefix_file].iter().any(|p| {
        p.as_deref()
            .is_some_and(|s| s.contains("%p") || s.contains("%R"))
    });
    if needs_dynamic {
        cfg.dynamic_context = Some(Arc::new(DynamicPrefixContext::new()));
    }

    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    fn base_log() -> LogSection {
        LogSection {
            directory: Some(PathBuf::from("/tmp/logs")),
            file_size_bytes: 100 * 1024 * 1024,
            file_count: 7,
            rotate_every: Duration::from_secs(86400),
            sink: Some("stdout".into()),
            prefix: None,
            prefix_sink: None,
            prefix_file: None,
        }
    }

    #[test]
    fn should_resolve_prefix_sink_over_prefix() {
        let mut log = base_log();
        log.prefix = Some("[%s] ".into());
        log.prefix_sink = Some("[%T %s] ".into());

        let cfg = log_section_to_config(&log, Some("my-svc")).unwrap();
        assert_eq!(cfg.prefix_sink.as_deref(), Some("[%T %s] "));
        assert_eq!(cfg.prefix_file.as_deref(), Some("[%s] "));
    }

    #[test]
    fn should_resolve_prefix_file_over_prefix() {
        let mut log = base_log();
        log.prefix = Some("[%s] ".into());
        log.prefix_file = Some("[%T] ".into());

        let cfg = log_section_to_config(&log, Some("my-svc")).unwrap();
        assert_eq!(cfg.prefix_file.as_deref(), Some("[%T] "));
        assert_eq!(cfg.prefix_sink.as_deref(), Some("[%s] "));
    }

    #[test]
    fn should_fallback_to_prefix_when_specific_not_set() {
        let mut log = base_log();
        log.prefix = Some("[%s] ".into());

        let cfg = log_section_to_config(&log, Some("my-svc")).unwrap();
        assert_eq!(cfg.prefix_sink.as_deref(), Some("[%s] "));
        assert_eq!(cfg.prefix_file.as_deref(), Some("[%s] "));
    }

    #[test]
    fn should_leave_none_when_no_prefix_set() {
        let log = base_log();
        let cfg = log_section_to_config(&log, Some("my-svc")).unwrap();
        assert_eq!(cfg.prefix_sink, None);
        assert_eq!(cfg.prefix_file, None);
    }
}
