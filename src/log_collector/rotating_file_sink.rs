use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use tokio::fs;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Mutex, OnceCell, Semaphore};
use tracing::{instrument, warn};

use crate::log_collector::LogStream;
use crate::log_collector::file_rotation::{FileRotation, is_rotated_log_file};
use crate::log_collector::retention::RetentionPolicy;
use crate::log_collector::sink::{LogError, LogSink};
use crate::log_collector::time::TimeProvider;

/// Global semaphore to limit parallelism of background compressions across all sinks.
/// Maximum 2 parallel compressions to avoid overwhelming disk/CPU.
static GLOBAL_COMPRESS_SEM: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(2)));

/// File sink with rotation and gzip compression.
pub struct RotatingFileSink {
    dir: PathBuf,
    size_limit: u64,
    rotate_every: Option<Duration>,
    time: Arc<dyn TimeProvider>,
    rotation: FileRotation,
    retention: RetentionPolicy,
    inner: Mutex<Inner>,
}

struct Inner {
    file: File,
    size: u64,
    opened_at: SystemTime,
    /// A rotation renamed `current.log` away but it could not be re-created:
    /// writes keep going to the renamed file until re-creating succeeds.
    pending_reopen: bool,
}

impl RotatingFileSink {
    #[instrument(skip(time))]
    pub async fn new(
        dir: PathBuf,
        file_size_bytes: u64,
        file_count: u32,
        rotate_every: Option<Duration>,
        time: Arc<dyn TimeProvider>,
    ) -> Result<Self> {
        fs::create_dir_all(&dir)
            .await
            .map_err(|e| LogError::CreateDir {
                path: dir.clone(),
                source: e,
            })?;
        let current = dir.join("current.log");
        let file = File::options()
            .create(true)
            .append(true)
            .open(&current)
            .await?;
        let meta = fs::metadata(&current).await?;
        let size = meta.len();
        let opened_at = SystemTime::now();
        let rotation = FileRotation::new(dir.clone(), time.clone());
        Ok(Self {
            dir,
            size_limit: file_size_bytes,
            rotate_every,
            time,
            rotation,
            retention: RetentionPolicy::new(file_count),
            inner: Mutex::new(Inner {
                file,
                size,
                opened_at,
                pending_reopen: false,
            }),
        })
    }
}

#[async_trait::async_trait]
impl LogSink for RotatingFileSink {
    #[instrument(skip(self, bytes), fields(len = bytes.len()))]
    async fn write(&self, _stream: LogStream, bytes: &[u8]) -> Result<()> {
        let mut guard = self.inner.lock().await;
        self.maybe_rotate(&mut guard).await?;
        guard.file.write_all(bytes).await?;
        // `tokio::fs::File` returns from `write_all` as soon as the data has been
        // handed to a blocking task, not when write(2) has happened. Waiting for
        // the write means the line is in the file (and visible to `runr log`)
        // once this returns, and the last lines of a service are on disk before
        // its exit is processed. Nothing extra is done here: only the pending
        // write is awaited.
        guard.file.flush().await?;
        guard.size = guard.size.saturating_add(bytes.len() as u64);
        Ok(())
    }

    async fn flush(&self) -> Result<()> {
        let guard = self.inner.lock().await;
        guard.file.sync_data().await?;
        Ok(())
    }
}

impl RotatingFileSink {
    #[instrument(skip(self, inner))]
    async fn maybe_rotate(&self, inner: &mut Inner) -> Result<()> {
        if inner.pending_reopen {
            // A previous rotation renamed current.log away but could not re-create
            // it. Keep writing into the renamed file until re-creating succeeds.
            if let Err(e) = self.reopen_current(inner).await {
                tracing::debug!(
                    error = %e,
                    directory = %self.dir.display(),
                    "current.log still cannot be re-created; writing to the rotated file"
                );
            } else if let Err(e) = self.retain_recent_files().await {
                warn!(error = %e, directory = %self.dir.display(), "log retention failed");
            }
            return Ok(());
        }

        let need_by_size = inner.size >= self.size_limit && self.size_limit > 0;
        let need_by_time = match self.rotate_every {
            Some(d) => {
                self.time
                    .now()
                    .duration_since(inner.opened_at)
                    .unwrap_or_default()
                    >= d
            }
            None => false,
        };
        if !(need_by_size || need_by_time) {
            return Ok(());
        }

        // Flush before the rename so that the compressed copy is complete.
        inner.file.sync_data().await?;

        // Perform rotation via FileRotation
        let rotated = self.rotation.rotate_current_file("current.log").await?;

        // Start background compression using global semaphore
        self.rotation
            .spawn_background_compress(rotated, GLOBAL_COMPRESS_SEM.clone());

        if let Err(e) = self.reopen_current(inner).await {
            // current.log is gone (renamed) but cannot be re-created right now:
            // disk full, too many open files, ... Without the flag every later
            // write would fail on renaming a file that no longer exists, i.e.
            // logging would never recover once space is freed.
            inner.pending_reopen = true;
            warn!(
                error = %e,
                directory = %self.dir.display(),
                "cannot re-create current.log after rotation; writing to the rotated file until it succeeds"
            );
        }

        // Retention: collect list of history files (both .log.gz and .log, but .log is already compressed)
        if let Err(e) = self.retain_recent_files().await {
            warn!(error = %e, directory = %self.dir.display(), "log retention failed");
        }

        Ok(())
    }

    /// Opens `current.log` (creating it when needed) and resets the rotation counters.
    async fn reopen_current(&self, inner: &mut Inner) -> Result<()> {
        let current = self.dir.join("current.log");
        let file = File::options()
            .create(true)
            .append(true)
            .open(&current)
            .await?;
        inner.file = file;
        inner.size = 0;
        inner.opened_at = self.time.now();
        inner.pending_reopen = false;
        Ok(())
    }

    /// Retention: remove runr's own rotated files beyond the configured count.
    /// Only files created by the rotation itself are ever removed.
    #[instrument(skip(self))]
    async fn retain_recent_files(&self) -> Result<()> {
        self.retention
            .cleanup_directory(&self.dir, &["current.log"], &is_rotated_log_file)
            .await?;
        Ok(())
    }
}

/// Lazy wrapper for RotatingFileSink that initializes the sink only on first write.
/// This saves resources when a process never produces any log output.
/// Directory creation is also deferred to first write, so the service can start
/// even if the log directory cannot be created (e.g., disk full or no permissions).
pub struct LazyRotatingFileSink {
    dir: PathBuf,
    file_size_bytes: u64,
    file_count: u32,
    rotate_every: Option<Duration>,
    time: Arc<dyn TimeProvider>,
    inner: OnceCell<RotatingFileSink>,
}

impl LazyRotatingFileSink {
    /// Creates a new lazy sink that will initialize the underlying RotatingFileSink
    /// only when the first write occurs.
    /// Directory creation is deferred to first write - this allows the service to start
    /// even if the log directory cannot be created.
    pub fn new(
        dir: PathBuf,
        file_size_bytes: u64,
        file_count: u32,
        rotate_every: Option<Duration>,
        time: Arc<dyn TimeProvider>,
    ) -> Self {
        Self {
            dir,
            file_size_bytes,
            file_count,
            rotate_every,
            time,
            inner: OnceCell::new(),
        }
    }

    async fn get_or_init(&self) -> Result<&RotatingFileSink> {
        self.inner
            .get_or_try_init(|| async {
                RotatingFileSink::new(
                    self.dir.clone(),
                    self.file_size_bytes,
                    self.file_count,
                    self.rotate_every,
                    self.time.clone(),
                )
                .await
            })
            .await
    }
}

#[async_trait::async_trait]
impl LogSink for LazyRotatingFileSink {
    #[instrument(skip(self, bytes), fields(len = bytes.len()))]
    async fn write(&self, stream: LogStream, bytes: &[u8]) -> Result<()> {
        let sink = self.get_or_init().await?;
        sink.write(stream, bytes).await
    }

    async fn flush(&self) -> Result<()> {
        if let Some(sink) = self.inner.get() {
            sink.flush().await
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_collector::time::GLOBAL_TIME_PROVIDER;

    #[tokio::test]
    async fn should_keep_logging_and_recover_when_current_log_cannot_be_recreated() {
        // Permissions cannot be used to make a directory read-only for root.
        if unsafe { libc::getuid() } == 0 {
            return;
        }
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let sink = RotatingFileSink::new(
            dir.path().to_path_buf(),
            1024,
            7,
            None,
            GLOBAL_TIME_PROVIDER.clone(),
        )
        .await
        .unwrap();

        // A rotation whose re-open failed: current.log was renamed away while the
        // open handle still points at the rotated file.
        {
            let mut inner = sink.inner.lock().await;
            std::fs::rename(
                dir.path().join("current.log"),
                dir.path().join("1700000000.log"),
            )
            .unwrap();
            inner.pending_reopen = true;
        }
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();

        // current.log cannot be re-created (read-only directory): the write still
        // succeeds and lands in the rotated file instead of being lost forever.
        sink.write(LogStream::Stdout, b"still logging\n")
            .await
            .unwrap();
        assert!(!dir.path().join("current.log").exists());
        assert!(
            std::fs::read_to_string(dir.path().join("1700000000.log"))
                .unwrap()
                .contains("still logging")
        );

        // Permissions are back: logging switches to a fresh current.log.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        sink.write(LogStream::Stdout, b"recovered\n").await.unwrap();
        assert!(!sink.inner.lock().await.pending_reopen);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("current.log")).unwrap(),
            "recovered\n"
        );
    }
}
