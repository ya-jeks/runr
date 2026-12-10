use anyhow::Result;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::error;

use crate::log_collector::LogStream;
use crate::log_collector::error_throttle::ErrorThrottle;
use crate::log_collector::sink::LogSink;

/// Combined sink: writes to both (sequentially).
pub struct TeeSink {
    a: Arc<dyn LogSink>,
    b: Arc<dyn LogSink>,
    /// Rate limiter for the "one branch failed" reports.
    throttle: Mutex<ErrorThrottle>,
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
        Self {
            a,
            b,
            throttle: Mutex::new(ErrorThrottle::new(Duration::from_secs(5))),
        }
    }
}

#[async_trait::async_trait]
impl LogSink for TeeSink {
    async fn write(&self, stream: LogStream, bytes: &[u8]) -> Result<()> {
        let ra = self.a.write(stream, bytes).await;
        let rb = self.b.write(stream, bytes).await;

        // When only one branch fails the write as a whole still succeeds. Without
        // this report a full log disk would go unnoticed for as long as the
        // stdout mirror keeps working.
        if ra.is_err() != rb.is_err() {
            let err = ra
                .as_ref()
                .err()
                .or(rb.as_ref().err())
                .map(|e| e.to_string())
                .unwrap_or_default();
            let mut throttle = self.throttle.lock().unwrap_or_else(|e| e.into_inner());
            throttle.record_dropped(bytes.len() as u64);
            if throttle.should_log() {
                let dropped = throttle.take_dropped();
                error!(
                    error = %err,
                    dropped_bytes = dropped,
                    ?stream,
                    "one of the log sinks failed; its copy of the output is lost (throttled)"
                );
            }
        }

        best_effort_combine(ra, rb)
    }

    async fn flush(&self) -> Result<()> {
        let ra = self.a.flush().await;
        let rb = self.b.flush().await;
        best_effort_combine(ra, rb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OkSink;
    #[async_trait::async_trait]
    impl LogSink for OkSink {
        async fn write(&self, _stream: LogStream, _bytes: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    struct FailingSink;
    #[async_trait::async_trait]
    impl LogSink for FailingSink {
        async fn write(&self, _stream: LogStream, _bytes: &[u8]) -> Result<()> {
            Err(anyhow::anyhow!("disk full"))
        }
    }

    #[tokio::test]
    async fn should_succeed_while_one_branch_works_and_fail_when_both_do_not() {
        let ok: Arc<dyn LogSink> = Arc::new(OkSink);
        let failing: Arc<dyn LogSink> = Arc::new(FailingSink);

        // One failing branch (e.g. full disk) is reported by the throttle, not fatal.
        TeeSink::new(failing.clone(), ok.clone())
            .write(LogStream::Stdout, b"line")
            .await
            .unwrap();
        TeeSink::new(ok.clone(), failing.clone())
            .write(LogStream::Stdout, b"line")
            .await
            .unwrap();

        // Both failing: the write is an error, so the collector reports it.
        assert!(
            TeeSink::new(failing.clone(), failing)
                .write(LogStream::Stdout, b"line")
                .await
                .is_err()
        );
    }
}
