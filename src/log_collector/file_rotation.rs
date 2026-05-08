use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use async_compression::tokio::write::GzipEncoder;
use tokio::fs::{self, File};
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use tracing::{debug, error, info, instrument};

use crate::log_collector::sink::LogError;
use crate::log_collector::time::TimeProvider;

/// Manages log file rotation and compression.
pub struct FileRotation {
    dir: PathBuf,
    time_provider: Arc<dyn TimeProvider>,
}

impl FileRotation {
    pub fn new(dir: PathBuf, time_provider: Arc<dyn TimeProvider>) -> Self {
        Self { dir, time_provider }
    }

    /// Perform rotation: rename current.log to timestamp.log.
    /// Returns the path to the rotated file.
    #[instrument(skip(self))]
    pub async fn rotate_current_file(&self, current_name: &str) -> Result<PathBuf> {
        let ts = self
            .time_provider
            .now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let current = self.dir.join(current_name);

        // Ensure directory exists before rotation.
        // Although it is created in New, it might be deleted by external factors in some environments.
        if !self.dir.exists() {
            fs::create_dir_all(&self.dir)
                .await
                .map_err(|e| LogError::CreateDir {
                    path: self.dir.clone(),
                    source: e,
                })?;
        }

        // Generate a unique name if a file with the same timestamp already exists
        let mut rotated = self.dir.join(format!("{}.log", ts));
        if fs::metadata(&rotated).await.is_ok() {
            let mut counter = 1;
            while fs::metadata(self.dir.join(format!("{}_{}.log", ts, counter)))
                .await
                .is_ok()
            {
                counter += 1;
            }
            rotated = self.dir.join(format!("{}_{}.log", ts, counter));
        }

        info!(from = %current.display(), to = %rotated.display(), "rotating log file");
        fs::rename(&current, &rotated)
            .await
            .map_err(|e| LogError::Rotate {
                reason: format!("rename from {:?} to {:?} failed: {}", current, rotated, e),
            })?;

        Ok(rotated)
    }

    /// Spawn background compression of a file using a semaphore to limit parallelism.
    /// After successful compression, the source file is deleted.
    pub fn spawn_background_compress(&self, src_log: PathBuf, sem: Arc<Semaphore>) {
        tokio::spawn(async move {
            let _permit = sem.acquire_owned().await;
            let gz_path = PathBuf::from(format!("{}.gz", src_log.display()));
            let started = SystemTime::now();

            debug!(src = %src_log.display(), dst = %gz_path.display(), "start gzip in background");

            match gzip_compress(&src_log, &gz_path).await {
                Ok(()) => {
                    // After successful compression, try to remove the original .log
                    if let Err(e) = fs::remove_file(&src_log).await {
                        error!(file = %src_log.display(), err = %e, "failed to remove original log after gzip");
                    } else {
                        let elapsed = SystemTime::now()
                            .duration_since(started)
                            .unwrap_or_default();
                        info!(src = %src_log.display(), dst = %gz_path.display(), ms = elapsed.as_millis() as u64, "gzip done");
                    }
                }
                Err(e) => {
                    error!(file = %src_log.display(), err = %e, "gzip failed; keeping original .log");
                }
            }
        });
    }
}

/// Compress file from src to dst using gzip.
#[instrument]
async fn gzip_compress(src: &Path, dst: &Path) -> io::Result<()> {
    let mut input = File::open(src).await?;
    let out_file = File::create(dst).await?;
    let mut enc = GzipEncoder::new(out_file);
    tokio::io::copy(&mut input, &mut enc).await?;
    enc.shutdown().await?;
    Ok(())
}
