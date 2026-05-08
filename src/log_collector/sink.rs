use std::io;
use std::path::PathBuf;

use anyhow::Result;

use crate::log_collector::LogStream;

#[derive(thiserror::Error, Debug)]
pub enum LogError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("failed to create directory: {path}")]
    CreateDir { path: PathBuf, source: io::Error },
    #[error("rotate failed: {reason}")]
    Rotate { reason: String },
    #[error("compression failed: {path}")]
    Compress { path: PathBuf, source: io::Error },
    #[error("invalid log config: {reason}")]
    InvalidConfig { reason: String },
}

#[async_trait::async_trait]
pub trait LogSink: Send + Sync {
    async fn write(&self, stream: LogStream, bytes: &[u8]) -> Result<()>;
    async fn flush(&self) -> Result<()> {
        Ok(())
    }
}
