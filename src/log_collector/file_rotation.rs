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

/// Recognizes the files produced by log rotation: `<unix-seconds>.log`,
/// `<unix-seconds>_<n>.log` and their gzip form `<name>.gz`.
///
/// Retention uses it so that it never deletes files it did not create: the log
/// directory is often shared with the service's own files.
pub(crate) fn is_rotated_log_file(file_name: &str) -> bool {
    let stem = file_name.strip_suffix(".gz").unwrap_or(file_name);
    let Some(stem) = stem.strip_suffix(".log") else {
        return false;
    };
    let mut parts = stem.split('_');
    let timestamp = parts.next().unwrap_or("");
    // Seconds since the epoch: 10 digits for 2001..2286, a little slack on both sides.
    if !(9..=11).contains(&timestamp.len()) || !timestamp.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(counter) => {
            !counter.is_empty()
                && counter.bytes().all(|b| b.is_ascii_digit())
                && parts.next().is_none()
        }
    }
}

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

        // Generate a unique name if a file with the same timestamp already exists.
        // The compressed form counts as taken too: once the archive of an earlier
        // rotation exists, reusing the name would make the next archive overwrite
        // it and that slice of the log would be lost.
        let mut rotated = self.dir.join(format!("{}.log", ts));
        if name_taken(&rotated).await {
            let mut counter = 1;
            loop {
                let candidate = self.dir.join(format!("{}_{}.log", ts, counter));
                if !name_taken(&candidate).await {
                    rotated = candidate;
                    break;
                }
                counter += 1;
            }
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

/// Whether `path` or its gzip form (`<path>.gz`) exists.
async fn name_taken(path: &Path) -> bool {
    fs::metadata(path).await.is_ok()
        || fs::metadata(PathBuf::from(format!("{}.gz", path.display())))
            .await
            .is_ok()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::time::Duration;

    struct FixedTime(SystemTime);

    impl TimeProvider for FixedTime {
        fn now(&self) -> SystemTime {
            self.0
        }
    }

    #[tokio::test]
    async fn should_not_reuse_the_name_of_an_already_compressed_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let time = Arc::new(FixedTime(
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        ));
        let rotation = FileRotation::new(dir.path().to_path_buf(), time);

        // First rotation of this second: already compressed, its .log is gone.
        std::fs::write(dir.path().join("current.log"), b"first").unwrap();
        let first = rotation.rotate_current_file("current.log").await.unwrap();
        assert_eq!(first.file_name(), Some(OsStr::new("1700000000.log")));
        std::fs::write(dir.path().join("1700000000.log.gz"), b"archive").unwrap();
        std::fs::remove_file(&first).unwrap();

        // A second rotation in the same second must not overwrite that archive.
        std::fs::write(dir.path().join("current.log"), b"second").unwrap();
        let second = rotation.rotate_current_file("current.log").await.unwrap();
        assert_eq!(second.file_name(), Some(OsStr::new("1700000000_1.log")));
        assert_eq!(
            std::fs::read(dir.path().join("1700000000.log.gz")).unwrap(),
            b"archive"
        );
    }

    #[test]
    fn should_recognize_only_files_created_by_rotation() {
        for own in [
            "1700000000.log",
            "1700000000_1.log",
            "1700000000.log.gz",
            "1700000000_12.log.gz",
        ] {
            assert!(is_rotated_log_file(own), "{own} is a rotated log file");
        }
        // Files of other tools that may share the log directory.
        for foreign in [
            "current.log",
            "postgresql-2026-12-01.log",
            "postgresql.log",
            "wal-g-backup.log.gz",
            "app.log",
            "notes.txt",
            "1700000000.log.gz.tmp",
            "1700000000_extra.log",
            "17.log",
        ] {
            assert!(!is_rotated_log_file(foreign), "{foreign} is not ours");
        }
    }
}
