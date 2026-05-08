use anyhow::Result;
use std::sync::Arc;
use tokio::io::{AsyncWriteExt, Stderr, Stdout, stderr, stdout};
use tokio::sync::Mutex;

use crate::log_collector::LogStream;
use crate::log_collector::sink::LogSink;

/// Generic sink for writing to any AsyncWrite stream.
/// Ignores the stream source (stdout/stderr of process) and writes everything to one writer.
pub struct StreamSink<W> {
    lock: Arc<Mutex<W>>,
}

impl<W> StreamSink<W>
where
    W: AsyncWriteExt + Unpin + Send + 'static,
{
    pub fn new(writer: W) -> Self {
        Self {
            lock: Arc::new(Mutex::new(writer)),
        }
    }
}

#[async_trait::async_trait]
impl<W> LogSink for StreamSink<W>
where
    W: AsyncWriteExt + Unpin + Send + 'static,
{
    async fn write(&self, _stream: LogStream, bytes: &[u8]) -> Result<()> {
        let mut guard = self.lock.lock().await;
        guard.write_all(bytes).await?;
        Ok(())
    }

    async fn flush(&self) -> Result<()> {
        let mut guard = self.lock.lock().await;
        guard.flush().await?;
        Ok(())
    }
}

/// Type for writing to current process's stdout.
pub type StdoutSink = StreamSink<Stdout>;

/// Type for writing to current process's stderr.
pub type StderrSink = StreamSink<Stderr>;

/// Constructor for StdoutSink
pub fn stdout_sink() -> StdoutSink {
    StreamSink::new(stdout())
}

/// Constructor for StderrSink
pub fn stderr_sink() -> StderrSink {
    StreamSink::new(stderr())
}
