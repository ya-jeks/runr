//! File retention for rotated logs.
//!
//! Retention only ever deletes files that were produced by runr's own rotation.
//! The log directory is regularly shared with the service's own files (the README
//! points `Directory=` at `/var/log/postgresql`), and those must survive.

use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::fs;
use tracing::debug;

/// File retention policy: keeps only N most recent files and/or removes files older than max_age.
pub struct RetentionPolicy {
    /// Number of files to keep (0 = delete all owned files).
    keep_count: u32,
    /// Maximum age of files (None = no age limit).
    max_age: Option<Duration>,
}

impl RetentionPolicy {
    pub fn new(keep_count: u32) -> Self {
        Self {
            keep_count,
            max_age: None,
        }
    }

    /// Create a retention policy with both count and age limits.
    pub fn with_max_age(keep_count: u32, max_age: Duration) -> Self {
        Self {
            keep_count,
            max_age: Some(max_age),
        }
    }

    /// Clean up directory by count and/or age.
    ///
    /// Only files whose name is accepted by `is_owned` are considered; everything
    /// else in the directory is left alone. Owned files are sorted by mtime and
    /// the oldest are deleted first:
    /// - files older than `max_age` (if set)
    /// - files beyond `keep_count` limit (oldest first)
    ///
    /// Returns the removed paths.
    pub async fn cleanup_directory(
        &self,
        dir: &Path,
        exclude: &[&str],
        is_owned: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<Vec<PathBuf>> {
        let mut entries: Vec<(PathBuf, SystemTime)> = Vec::new();
        let mut rd = fs::read_dir(dir).await?;

        while let Some(ent) = rd.next_entry().await? {
            let path = ent.path();

            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if exclude.contains(&name) {
                continue;
            }
            if !is_owned(name) {
                continue;
            }

            let meta = match ent.metadata().await {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            // Only plain files are rotated logs; never remove directories or sockets.
            if !meta.is_file() {
                continue;
            }
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            entries.push((path, mtime));
        }

        // Sort by modification time (oldest first)
        entries.sort_by_key(|(_, t)| *t);

        let keep = self.keep_count as usize;
        let mut removed = Vec::new();
        let now = SystemTime::now();

        // Calculate cutoff time for max_age
        let cutoff = self.max_age.and_then(|age| now.checked_sub(age));

        if keep == 0 {
            // Delete all owned files
            for (p, _) in entries {
                if fs::remove_file(&p).await.is_ok() {
                    debug!(file = %p.display(), "removed old log file (keep_count=0)");
                    removed.push(p);
                }
            }
        } else {
            // First pass: remove files older than max_age
            let mut remaining: Vec<(PathBuf, SystemTime)> = Vec::new();
            for (p, mtime) in entries {
                let is_too_old = cutoff.map(|c| mtime < c).unwrap_or(false);
                if is_too_old {
                    if fs::remove_file(&p).await.is_ok() {
                        debug!(file = %p.display(), "removed old log file (max_age exceeded)");
                        removed.push(p);
                    }
                } else {
                    remaining.push((p, mtime));
                }
            }

            // Second pass: remove files beyond keep_count limit
            let excess = remaining.len().saturating_sub(keep);
            for (p, _) in remaining.into_iter().take(excess) {
                if fs::remove_file(&p).await.is_ok() {
                    debug!(file = %p.display(), "removed old log file (count exceeded)");
                    removed.push(p);
                }
            }
        }

        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log_collector::file_rotation::is_rotated_log_file;
    use tempfile::TempDir;

    fn touch(dir: &Path, name: &str, age_secs: u64) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"log").unwrap();
        // Older files get an earlier modification time.
        let mtime =
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000u64.saturating_sub(age_secs));
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(mtime))
            .unwrap();
        path
    }

    #[tokio::test]
    async fn should_keep_only_counted_owned_files_and_never_foreign_ones() {
        let dir = TempDir::new().unwrap();
        // Foreign files that live in the same directory (the README's setup).
        let pg1 = touch(dir.path(), "postgresql-2026-12-01.log", 50);
        let pg2 = touch(dir.path(), "postgresql-2026-12-02.log", 40);
        let backup = touch(dir.path(), "wal-g-backup.log.gz", 30);
        let app = touch(dir.path(), "app.log", 60);
        let _current = touch(dir.path(), "current.log", 0);
        // runr's own rotated files (older files have a larger `age`).
        let oldest = touch(dir.path(), "1700000000.log", 30);
        let younger = touch(dir.path(), "1700000001_1.log.gz", 20);
        let newest = touch(dir.path(), "1700000002.log", 1);

        let removed = RetentionPolicy::new(1)
            .cleanup_directory(dir.path(), &["current.log"], &is_rotated_log_file)
            .await
            .unwrap();

        // Only the two oldest rotated files go, the newest one is kept.
        assert_eq!(removed, vec![oldest, younger]);
        for kept in [&pg1, &pg2, &backup, &app, &newest] {
            assert!(kept.exists(), "{} must not be deleted", kept.display());
        }
    }

    #[tokio::test]
    async fn zero_count_should_delete_only_owned_files() {
        let dir = TempDir::new().unwrap();
        let foreign = touch(dir.path(), "postgresql-2026-12-01.log", 50);
        let _current = touch(dir.path(), "current.log", 0);
        let owned = touch(dir.path(), "1700000000.log", 20);

        let removed = RetentionPolicy::new(0)
            .cleanup_directory(dir.path(), &["current.log"], &is_rotated_log_file)
            .await
            .unwrap();

        assert_eq!(removed, vec![owned]);
        assert!(foreign.exists());
    }
}
