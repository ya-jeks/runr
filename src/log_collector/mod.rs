pub mod error_throttle;
pub mod file_rotation;
pub mod pool;
pub mod prefix_sink;
pub mod reader;
pub mod retention;
pub mod rotating_file_sink;
pub mod service;
pub mod sink;
pub mod stream_sink;
pub mod tee_sink;
pub mod time;

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tracing::{error, instrument, warn};

use prefix_sink::DynamicPrefixContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStream {
    Stdout,
    Stderr,
}

/// Collector: reads bytes from stdout/stderr and passes them to sink.
pub struct LogCollector {
    // Throttling of write error messages per stream
    throttle_interval: Duration,
}

impl Default for LogCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl LogCollector {
    pub fn new() -> Self {
        Self {
            throttle_interval: Duration::from_secs(5),
        }
    }

    pub fn with_throttle(mut self, interval: Duration) -> Self {
        self.throttle_interval = interval;
        self
    }

    /// Starts two tasks (stdout+stderr) and waits for their completion.
    /// If one stream fails with an error, returns an error (the other may still be running).
    pub async fn run(
        &self,
        stdout: Option<Box<dyn AsyncRead + Unpin + Send>>,
        stderr: Option<Box<dyn AsyncRead + Unpin + Send>>,
        sink: Arc<dyn sink::LogSink>,
    ) -> Result<()> {
        let mut tasks = Vec::new();

        if let Some(r) = stdout {
            tasks.push(tokio::spawn(read_loop(
                LogStream::Stdout,
                r,
                sink.clone(),
                self.throttle_interval,
            )));
        }
        if let Some(r) = stderr {
            tasks.push(tokio::spawn(read_loop(
                LogStream::Stderr,
                r,
                sink.clone(),
                self.throttle_interval,
            )));
        }

        if tasks.is_empty() {
            return Ok(());
        }

        // Wait for tasks, but don't fail on write errors — just log and continue
        for t in tasks {
            match t.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    // Pipe read error — finish overall run with error
                    return Err(e);
                }
                Err(join_err) => {
                    // Panic inside task — consider it a fatal read error
                    return Err(anyhow::anyhow!(format!("log task panicked: {}", join_err)));
                }
            }
        }
        // Flush: best-effort — don't crash collector if sink can't sync data
        if let Err(e) = sink.flush().await {
            warn!(error = %e, "log sink flush failed; ignoring");
        }
        Ok(())
    }
}

async fn read_loop(
    stream: LogStream,
    mut reader: Box<dyn AsyncRead + Unpin + Send>,
    sink: Arc<dyn sink::LogSink>,
    throttle_interval: Duration,
) -> Result<()> {
    use error_throttle::ErrorThrottle;

    let buf_size = pool::get_log_buffer_size();
    // Threshold for buffer replacement: if capacity grows beyond 2x the standard size,
    // replace the buffer to prevent unbounded memory growth from large output bursts.
    let max_capacity = buf_size * 2;

    let mut buf = pool::get_buffer();
    let mut throttle = ErrorThrottle::new(throttle_interval);

    loop {
        let n = reader.read_buf(&mut *buf).await?;
        if n == 0 {
            break;
        }
        // Write best-effort: if write fails (e.g., ENOSPC) — drop chunk and continue
        if let Err(e) = sink.write(stream, &buf).await {
            throttle.record_dropped(n as u64);
            if throttle.should_log() {
                let dropped = throttle.take_dropped();
                error!(error = %e, dropped_bytes = dropped, ?stream, "log sink write failed; dropping chunks (throttled)");
            }
        }

        // Prevent unbounded buffer growth: if the buffer expanded beyond threshold,
        // get a fresh buffer instead of reusing the oversized one.
        if buf.capacity() > max_capacity {
            buf = pool::get_buffer();
        } else {
            buf.clear();
        }
    }
    Ok(())
}

/// Where to mirror the combined log stream (in addition to file sink).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorTo {
    None,
    Stdout,
    Stderr,
}

/// Configuration for file logging and mirroring to stdout/stderr.
#[derive(Debug, Clone)]
pub struct LogConfig {
    pub directory: Option<PathBuf>,
    pub file_size_bytes: u64,
    pub file_count: u32,
    pub rotate_every: Option<Duration>,
    pub mirror_to: MirrorTo,
    /// Prefix pattern for file output (e.g. `[%T %s] `). None = no prefix.
    pub prefix_file: Option<String>,
    /// Prefix pattern for stdout/stderr mirror. None = no prefix.
    pub prefix_sink: Option<String>,
    /// Service name for prefix rendering.
    pub service_name: Option<String>,
    /// Shared dynamic context for %p and %R placeholders.
    pub dynamic_context: Option<Arc<DynamicPrefixContext>>,
}

impl LogConfig {
    pub fn new<P: AsRef<Path>>(
        directory: Option<P>,
        file_size_bytes: u64,
        file_count: u32,
        rotate_every: Option<Duration>,
        mirror_to: MirrorTo,
    ) -> Self {
        Self {
            directory: directory.map(|p| p.as_ref().to_path_buf()),
            file_size_bytes,
            file_count,
            rotate_every,
            mirror_to,
            prefix_file: None,
            prefix_sink: None,
            service_name: None,
            dynamic_context: None,
        }
    }
}

/// Build log sink from configuration: file sink with rotation, optionally mirror to stdout/stderr.
/// Uses lazy initialization - both directory creation and file opening are deferred to first write.
/// This allows the service to start even if the log directory cannot be created.
#[instrument(skip(cfg))]
pub fn build_sink_from_log_config(cfg: &LogConfig) -> Result<Arc<dyn sink::LogSink>> {
    use prefix_sink::{PrefixSink, PrefixTemplate};
    use rotating_file_sink::LazyRotatingFileSink;
    use stream_sink::{stderr_sink, stdout_sink};
    use tee_sink::TeeSink;

    let svc_name = cfg.service_name.as_deref().unwrap_or("unknown");
    let ctx = cfg.dynamic_context.clone();

    // Build file sink, wrap with prefix if prefix_file is set
    let file_sink: Option<Arc<dyn sink::LogSink>> = if let Some(dir) = &cfg.directory {
        let raw: Arc<dyn sink::LogSink> = Arc::new(LazyRotatingFileSink::new(
            dir.clone(),
            cfg.file_size_bytes,
            cfg.file_count,
            cfg.rotate_every,
            time::GLOBAL_TIME_PROVIDER.clone(),
        ));
        if let Some(ref prefix) = cfg.prefix_file {
            let tpl = PrefixTemplate::parse_with_context(prefix, svc_name, ctx.clone())?;
            Some(Arc::new(PrefixSink::new(raw, tpl)) as Arc<dyn sink::LogSink>)
        } else {
            Some(raw)
        }
    } else {
        None
    };

    // Build mirror sink, wrap with prefix if prefix_sink is set
    let mirror_sink: Option<Arc<dyn sink::LogSink>> = match cfg.mirror_to {
        MirrorTo::Stdout => Some(Arc::new(stdout_sink())),
        MirrorTo::Stderr => Some(Arc::new(stderr_sink())),
        MirrorTo::None => None,
    };
    let mirror_sink = match (mirror_sink, cfg.prefix_sink.as_ref()) {
        (Some(mirror), Some(prefix)) => {
            let tpl = PrefixTemplate::parse_with_context(prefix, svc_name, ctx)?;
            Some(Arc::new(PrefixSink::new(mirror, tpl)) as Arc<dyn sink::LogSink>)
        }
        (other, _) => other,
    };

    // Combine via TeeSink
    let sink: Arc<dyn sink::LogSink> = match (file_sink, mirror_sink) {
        (Some(f), Some(m)) => Arc::new(TeeSink::new(f, m)),
        (Some(f), None) => f,
        (None, Some(m)) => m,
        (None, None) => {
            return Err(anyhow::anyhow!(
                "LogConfig must have either directory or mirror_to (sink) set"
            ));
        }
    };

    Ok(sink)
}
