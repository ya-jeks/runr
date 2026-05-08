use anyhow::Result;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tokio::fs;
use tracing::debug;

/// File retention policy: keeps only N most recent files and/or removes files older than max_age.
pub struct RetentionPolicy {
    /// Number of files to keep (0 = delete all).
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
    /// Files are sorted by mtime, oldest are deleted first.
    /// Deletion criteria:
    /// - Files older than max_age (if set)
    /// - Files beyond keep_count limit (oldest first)
    ///
    /// # Parameters
    /// - `dir`: directory to clean up
    /// - `exclude`: list of filenames to exclude from processing
    /// - `extensions`: list of extensions to filter (e.g., ["log", "gz"])
    pub async fn cleanup_directory(
        &self,
        dir: &Path,
        exclude: &[&str],
        extensions: &[&str],
    ) -> Result<Vec<PathBuf>> {
        let mut entries: Vec<(PathBuf, SystemTime)> = Vec::new();
        let mut rd = fs::read_dir(dir).await?;

        while let Some(ent) = rd.next_entry().await? {
            let path = ent.path();

            // Exclude files from the exclude list
            if let Some(name) = path.file_name()
                && exclude.iter().any(|ex| name == *ex)
            {
                continue;
            }

            // Filter by extensions
            if !extensions.is_empty() {
                let has_valid_ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|ext| extensions.contains(&ext))
                    .unwrap_or(false);

                if !has_valid_ext {
                    continue;
                }
            }

            let meta = match ent.metadata().await {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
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
            // Delete all files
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
