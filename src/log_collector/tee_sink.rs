use anyhow::Result;
use std::sync::Arc;

use crate::log_collector::LogStream;
use crate::log_collector::sink::LogSink;

/// Combined sink: writes to both (sequentially).
pub struct TeeSink {
    a: Arc<dyn LogSink>,
    b: Arc<dyn LogSink>,
}

/// Helper: combines results of two operations in best-effort mode.
/// Returns Ok if at least one operation succeeds.
fn best_effort_combine(ra: Result<()>, rb: Result<()>) -> Result<()> {
    match (ra, rb) {
        (Ok(_), _) | (_, Ok(_)) => Ok(()),
        (Err(ea), Err(_)) => Err(ea),
    }
}

impl TeeSink {
    pub fn new(a: Arc<dyn LogSink>, b: Arc<dyn LogSink>) -> Self {
        Self { a, b }
    }
}

#[async_trait::async_trait]
impl LogSink for TeeSink {
    async fn write(&self, stream: LogStream, bytes: &[u8]) -> Result<()> {
        let ra = self.a.write(stream, bytes).await;
        let rb = self.b.write(stream, bytes).await;
        best_effort_combine(ra, rb)
    }

    async fn flush(&self) -> Result<()> {
        let ra = self.a.flush().await;
        let rb = self.b.flush().await;
        best_effort_combine(ra, rb)
    }
}
