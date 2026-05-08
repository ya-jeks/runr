//! Syslog sink implementation using LazyRotatingFileSink.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use crate::log_collector::rotating_file_sink::LazyRotatingFileSink;
use crate::log_collector::sink::LogSink;
use crate::log_collector::time::GLOBAL_TIME_PROVIDER;

/// Create a syslog sink for writing log messages to rotating files.
///
/// This reuses the existing LazyRotatingFileSink from log_collector.
/// The sink will:
/// - Create the directory lazily on first write
/// - Rotate files when they exceed max_size
/// - Keep at most max_count files
/// - Support max_age cleanup via RetentionPolicy (handled externally)
pub fn create_syslog_sink(
    directory: &Path,
    max_size: u64,
    max_count: u32,
    _max_age: Duration,
) -> Result<Arc<dyn LogSink>> {
    // Note: max_age is handled by RetentionPolicy during cleanup,
    // not by the sink itself. The sink only handles rotation by size.
    // Time-based rotation is not used for syslog (rotate_every = None).
    let sink = LazyRotatingFileSink::new(
        directory.to_path_buf(),
        max_size,
        max_count,
        None, // No time-based rotation for syslog
        GLOBAL_TIME_PROVIDER.clone(),
    );

    Ok(Arc::new(sink))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn should_create_sink_successfully() {
        let temp_dir = TempDir::new().expect("failed to create temp dir");
        let sink = create_syslog_sink(
            temp_dir.path(),
            10 * 1024 * 1024,
            7,
            Duration::from_secs(86400),
        );
        assert!(sink.is_ok());
    }
}
