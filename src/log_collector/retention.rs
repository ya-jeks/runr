//! File retention for rotated logs.
//!
//! Retention only ever deletes files that were produced by runr's own rotation.
//! The log directory is regularly shared with the service's own files (the README
//! points `Directory=` at `/var/log/postgresql`), and those must survive.

use anyhow::Result;
use std::collections::BTreeMap;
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
    /// else in the directory is left alone. `<name>` and `<name>.gz` are one
    /// archive: both exist while the archive is being compressed. Archives are
    /// sorted by modification time and the oldest are deleted first:
    /// - archives older than `max_age` (if set)
    /// - archives beyond `keep_count` (oldest first)
    ///
    /// Returns the removed paths.
    pub async fn cleanup_directory(
        &self,
        dir: &Path,
        exclude: &[&str],
        is_owned: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<Vec<PathBuf>> {
        // The files of one archive, by the name without `.gz`, with the newest
        // modification time among them.
        let mut archives: BTreeMap<String, (SystemTime, Vec<PathBuf>)> = BTreeMap::new();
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

            // Counted as two files, an archive that is being compressed right
            // now took the place of another one: one archive too many was removed
            // on every rotation whose predecessor was still being compressed.
            let archive = name.strip_suffix(".gz").unwrap_or(name).to_string();
            let entry = archives
                .entry(archive)
                .or_insert_with(|| (mtime, Vec::new()));
            entry.0 = entry.0.max(mtime);
            entry.1.push(path);
        }

        // Sort by modification time (oldest first)
        let mut entries: Vec<(Vec<PathBuf>, SystemTime)> = archives
            .into_values()
            .map(|(mtime, paths)| (paths, mtime))
            .collect();
        entries.sort_by_key(|(_, mtime)| *mtime);

        let keep = self.keep_count as usize;
        let mut removed = Vec::new();
        let now = SystemTime::now();

        // Calculate cutoff time for max_age
        let cutoff = self.max_age.and_then(|age| now.checked_sub(age));

        if keep == 0 {
            // Delete all owned files
            for (paths, _) in entries {
                removed.extend(remove_archive(&paths, "keep_count=0").await);
            }
        } else {
            // First pass: remove archives older than max_age
            let mut remaining: Vec<(Vec<PathBuf>, SystemTime)> = Vec::new();
            for (paths, mtime) in entries {
                let is_too_old = cutoff.map(|c| mtime < c).unwrap_or(false);
                if is_too_old {
                    removed.extend(remove_archive(&paths, "max_age exceeded").await);
                } else {
                    remaining.push((paths, mtime));
                }
            }

            // Second pass: remove archives beyond keep_count limit
            let excess = remaining.len().saturating_sub(keep);
            for (paths, _) in remaining.into_iter().take(excess) {
                removed.extend(remove_archive(&paths, "count exceeded").await);
            }
        }

        Ok(removed)
    }
}

/// Removes every file an archive consists of at the moment and returns the ones
/// that are gone. A file that vanished meanwhile (the original of a finished
/// compression) is fine.
async fn remove_archive(paths: &[PathBuf], reason: &str) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    for path in paths {
        match fs::remove_file(path).await {
            Ok(()) => {
                debug!(file = %path.display(), "removed old log file ({reason})");
                removed.push(path.clone());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                debug!(file = %path.display(), error = %e, "could not remove old log file");
            }
        }
    }
    removed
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
    async fn an_archive_being_compressed_counts_once() {
        let dir = TempDir::new().unwrap();
        let _current = touch(dir.path(), "current.log", 0);
        // The compressed copy is created before the original is removed: for a
        // moment an archive exists in both forms.
        let older_original = touch(dir.path(), "1700000000.log", 30);
        let older_gzip = touch(dir.path(), "1700000000.log.gz", 29);
        let newest = touch(dir.path(), "1700000001.log", 1);

        // Two archives, two to keep: nothing may go.
        let removed = RetentionPolicy::new(2)
            .cleanup_directory(dir.path(), &["current.log"], &is_rotated_log_file)
            .await
            .unwrap();
        assert!(
            removed.is_empty(),
            "two archives are two, not three: {removed:?}"
        );
        for kept in [&older_original, &older_gzip, &newest] {
            assert!(kept.exists(), "{} must not be deleted", kept.display());
        }

        // ... and an archive that goes goes completely.
        let removed = RetentionPolicy::new(1)
            .cleanup_directory(dir.path(), &["current.log"], &is_rotated_log_file)
            .await
            .unwrap();
        // The order of the two files is the one of the directory listing.
        let mut gone = removed;
        gone.sort();
        let mut expected = vec![older_original, older_gzip];
        expected.sort();
        assert_eq!(gone, expected);
        assert!(expected.iter().all(|path| !path.exists()));
        assert!(newest.exists());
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
