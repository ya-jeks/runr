//! Persistent storage for background on demand services.
//!
//! Stores service state in `/etc/runr/background.json` with:
//! - flock for concurrent access protection
//! - atomic writes via .tmp + fsync + rename
//! - automatic recovery on parse errors

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tracing::{error, info};

/// State of a background on demand service
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum BackgroundState {
    /// Process is being spawned (not yet started)
    Starting,
    /// Process is alive and running
    #[default]
    Running,
    /// Process exited normally (exit code 0)
    Exited,
    /// Process exited with error (non-zero exit code or signal)
    Failed,
    /// Process not found or cmdline mismatch after runr restart
    Orphaned,
}

/// Entry for a single background service in the database
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackgroundEntry {
    /// Unique identifier (UUID)
    pub id: String,
    /// Process ID
    pub pid: i32,
    /// Command line for PID reuse detection
    pub cmdline: String,
    /// Original exec arguments
    pub exec: Vec<String>,
    /// User to run as
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Group to run as
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Environment variables
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<(String, String)>,
    /// Working directory
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Full path to the cgroup.procs file to join
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cgroup_procs_path: Option<String>,
    /// Time to wait for the process to exit after SIGTERM before sending SIGKILL
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kill_timeout_sec: Option<u64>,
    /// Current state
    pub state: BackgroundState,
    /// When the service was created
    pub created_at: DateTime<Utc>,
    /// When the service finished (if applicable)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    /// Exit code (if exited)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Exit signal (if killed by signal)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_signal: Option<i32>,
}

/// Database structure stored in background.json
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackgroundDb {
    /// Schema version for future migrations
    #[serde(default = "default_version")]
    pub version: u32,
    /// Map of service ID to entry
    #[serde(default)]
    pub services: HashMap<String, BackgroundEntry>,
}

fn default_version() -> u32 {
    1
}

impl Default for BackgroundDb {
    fn default() -> Self {
        Self {
            version: default_version(),
            services: HashMap::new(),
        }
    }
}

/// Update structure for modifying a background entry
#[derive(Debug, Clone, Default)]
pub struct BackgroundUpdate {
    /// CAS guard: only apply update if current state matches this value.
    /// If None, update is unconditional (backward compatible).
    pub expected_state: Option<BackgroundState>,
    pub state: Option<BackgroundState>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<Option<i32>>,
    pub exit_signal: Option<Option<i32>>,
}

/// Persistent store for background on demand services
pub struct BackgroundStore {
    path: PathBuf,
}

impl BackgroundStore {
    /// Create a new store with the given path to background.json
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Create a store using the default path in the given units root
    pub fn with_units_root(units_root: &Path) -> Self {
        Self::new(units_root.join("background.json"))
    }

    /// Get the path to the database file
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Path of the lock file that serializes writers.
    ///
    /// The lock is deliberately not taken on the database file itself: writers
    /// replace it with a rename, so two writers would lock two different inodes
    /// and the second one would read stale content and silently overwrite the
    /// change of the first one (a recorded exit code got lost this way).
    fn lock_path(&self) -> PathBuf {
        let mut lock = self.path.as_os_str().to_os_string();
        lock.push(".lock");
        PathBuf::from(lock)
    }

    /// Takes the exclusive writer lock. It is released when the returned file is dropped.
    fn exclusive_lock(&self) -> Result<File> {
        use std::os::unix::io::AsRawFd;

        // Ensure parent directory exists
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let lock_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.lock_path())
            .with_context(|| format!("failed to open {}", self.lock_path().display()))?;

        // SAFETY: flock(2) only changes the lock state of this file descriptor.
        let locked = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) };
        if locked != 0 {
            return Err(anyhow::anyhow!(
                "failed to acquire exclusive lock on {}",
                self.lock_path().display()
            ));
        }
        Ok(lock_file)
    }

    /// Replaces the database file atomically (`tmp` + fsync + rename).
    fn write_atomic(&self, db: &BackgroundDb) -> Result<()> {
        let tmp_path = self.path.with_extension("json.tmp");
        let mut tmp_file = File::create(&tmp_path)
            .with_context(|| format!("failed to create {}", tmp_path.display()))?;
        let json = serde_json::to_string_pretty(db)?;
        tmp_file.write_all(json.as_bytes())?;
        tmp_file.sync_all()?;
        std::fs::rename(&tmp_path, &self.path).with_context(|| {
            format!(
                "failed to rename {} to {}",
                tmp_path.display(),
                self.path.display()
            )
        })
    }

    /// Load the database from disk with shared lock
    pub fn load(&self) -> Result<BackgroundDb> {
        if !self.path.exists() {
            return Ok(BackgroundDb::default());
        }

        let file = File::open(&self.path)
            .with_context(|| format!("failed to open {}", self.path.display()))?;

        // Acquire shared lock for reading
        use std::os::unix::io::AsRawFd;
        let fd = file.as_raw_fd();
        let lock_result = unsafe { libc::flock(fd, libc::LOCK_SH) };
        if lock_result != 0 {
            return Err(anyhow::anyhow!(
                "failed to acquire shared lock on {}",
                self.path.display()
            ));
        }

        // Read and parse
        let mut contents = String::new();
        let mut reader = std::io::BufReader::new(&file);
        reader.read_to_string(&mut contents)?;

        // Unlock (will also happen on drop, but explicit is clearer)
        unsafe { libc::flock(fd, libc::LOCK_UN) };

        match serde_json::from_str::<BackgroundDb>(&contents) {
            Ok(db) => Ok(db),
            Err(e) => {
                // Never delete the file: it is the only record of every background
                // job. Keep it for inspection and start with an empty database.
                let corrupted = self.path.with_extension("json.corrupt");
                error!(
                    path = %self.path.display(),
                    error = %e,
                    preserved = %corrupted.display(),
                    "failed to parse background.json; the file is kept aside"
                );
                std::fs::rename(&self.path, &corrupted).with_context(|| {
                    format!(
                        "failed to move the unreadable {} aside",
                        self.path.display()
                    )
                })?;
                Ok(BackgroundDb::default())
            }
        }
    }

    /// Save the database to disk with the exclusive lock and an atomic write.
    pub fn save(&self, db: &BackgroundDb) -> Result<()> {
        let _lock = self.exclusive_lock()?;
        self.write_atomic(db)
    }

    /// Register a new background service entry.
    ///
    /// Load, insert and write happen under one lock, so a concurrent writer
    /// cannot have its change overwritten in between.
    pub fn register(&self, entry: BackgroundEntry) -> Result<()> {
        let id = entry.id.clone();
        let _lock = self.exclusive_lock()?;
        let mut db = self.load()?;
        db.services.insert(id.clone(), entry);
        self.write_atomic(&db)?;
        info!(id = %id, "registered background service");
        Ok(())
    }

    /// Update an existing background service entry.
    ///
    /// Holds LOCK_EX for the entire read-modify-write cycle to prevent
    /// TOCTOU races between concurrent updaters (e.g. exit monitor vs fallback).
    ///
    /// When `update.expected_state` is set, acts as a CAS (compare-and-swap):
    /// returns `Ok(false)` without writing if the current state doesn't match.
    pub fn update(&self, id: &str, update: BackgroundUpdate) -> Result<bool> {
        let _lock = self.exclusive_lock()?;

        // Read the current database only after the lock has been taken.
        let mut db = self.load()?;

        let result = if let Some(entry) = db.services.get_mut(id) {
            // CAS guard: if expected_state is set, verify current state matches
            if let Some(expected) = update.expected_state
                && entry.state != expected
            {
                // State already changed by another writer — skip update
                return Ok(false);
            }

            if let Some(state) = update.state {
                entry.state = state;
            }
            if let Some(finished_at) = update.finished_at {
                entry.finished_at = Some(finished_at);
            }
            if let Some(exit_code) = update.exit_code {
                entry.exit_code = exit_code;
            }
            if let Some(exit_signal) = update.exit_signal {
                entry.exit_signal = exit_signal;
            }
            true
        } else {
            false
        };

        if result {
            self.write_atomic(&db)?;
        }

        Ok(result)
    }

    /// Remove a background service entry (load and write under one lock).
    pub fn remove(&self, id: &str) -> Result<Option<BackgroundEntry>> {
        let _lock = self.exclusive_lock()?;
        let mut db = self.load()?;
        let removed = db.services.remove(id);
        if removed.is_some() {
            self.write_atomic(&db)?;
            info!(id = %id, "removed background service");
        }
        Ok(removed)
    }

    /// Get a background service entry by ID
    pub fn get(&self, id: &str) -> Result<Option<BackgroundEntry>> {
        let db = self.load()?;
        Ok(db.services.get(id).cloned())
    }

    /// List all background service entries
    pub fn list(&self) -> Result<Vec<BackgroundEntry>> {
        let db = self.load()?;
        Ok(db.services.values().cloned().collect())
    }

    /// Get all entries with Running state
    pub fn list_running(&self) -> Result<Vec<BackgroundEntry>> {
        let db = self.load()?;
        Ok(db
            .services
            .values()
            .filter(|e| e.state == BackgroundState::Running)
            .cloned()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tempfile::TempDir;

    fn create_test_entry(id: &str) -> BackgroundEntry {
        BackgroundEntry {
            id: id.to_string(),
            pid: 12345,
            cmdline: "/bin/sleep 100".to_string(),
            exec: vec!["/bin/sleep".to_string(), "100".to_string()],
            user: None,
            group: None,
            env: vec![],
            cwd: None,
            cgroup_procs_path: None,
            kill_timeout_sec: None,
            state: BackgroundState::Running,
            created_at: Utc::now(),
            finished_at: None,
            exit_code: None,
            exit_signal: None,
        }
    }

    #[test]
    fn should_create_empty_db_when_file_not_exists() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        let db = store.load().unwrap();
        assert!(db.services.is_empty());
        assert_eq!(db.version, 1);
    }

    #[test]
    fn should_register_and_get_entry() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        let entry = create_test_entry("test-1");
        store.register(entry.clone()).unwrap();

        let loaded = store.get("test-1").unwrap();
        assert!(loaded.is_some());
        let loaded = loaded.unwrap();
        assert_eq!(loaded.id, "test-1");
        assert_eq!(loaded.pid, 12345);
    }

    #[test]
    fn should_update_entry_state() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        let entry = create_test_entry("test-2");
        store.register(entry).unwrap();

        let updated = store
            .update(
                "test-2",
                BackgroundUpdate {
                    state: Some(BackgroundState::Exited),
                    exit_code: Some(Some(0)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(updated);

        let loaded = store.get("test-2").unwrap().unwrap();
        assert_eq!(loaded.state, BackgroundState::Exited);
        assert_eq!(loaded.exit_code, Some(0));
    }

    #[test]
    fn should_remove_entry() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        let entry = create_test_entry("test-3");
        store.register(entry).unwrap();

        let removed = store.remove("test-3").unwrap();
        assert!(removed.is_some());

        let loaded = store.get("test-3").unwrap();
        assert!(loaded.is_none());
    }

    #[test]
    fn should_list_all_entries() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        store.register(create_test_entry("a")).unwrap();
        store.register(create_test_entry("b")).unwrap();
        store.register(create_test_entry("c")).unwrap();

        let list = store.list().unwrap();
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn should_keep_corrupted_file_instead_of_deleting_it() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("background.json");

        // Write corrupted JSON
        std::fs::write(&path, "{ invalid json }").unwrap();

        let store = BackgroundStore::new(path.clone());
        let db = store.load().unwrap();

        // An empty database is used, but the unreadable file is the only record of
        // every background job: it is kept aside for inspection, not deleted.
        assert!(db.services.is_empty());
        assert!(!path.exists());
        let preserved = tmp.path().join("background.json.corrupt");
        assert_eq!(
            std::fs::read_to_string(&preserved).unwrap(),
            "{ invalid json }"
        );
    }

    #[test]
    fn concurrent_updates_must_not_overwrite_each_other() {
        // Two writers used to end up with the last one overwriting the change of
        // the first: the lock was taken on an inode that the rename had replaced.
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("background.json");
        let store = Arc::new(BackgroundStore::new(path));
        store.register(create_test_entry("lost-update")).unwrap();

        let barrier = Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|i| {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    // One writer records the exit code, the other one the exit signal.
                    let update = if i == 0 {
                        BackgroundUpdate {
                            expected_state: Some(BackgroundState::Running),
                            state: Some(BackgroundState::Failed),
                            finished_at: None,
                            exit_code: Some(Some(3)),
                            exit_signal: None,
                        }
                    } else {
                        BackgroundUpdate {
                            expected_state: None,
                            state: None,
                            finished_at: None,
                            exit_code: None,
                            exit_signal: Some(Some(9)),
                        }
                    };
                    barrier.wait();
                    store.update("lost-update", update).unwrap()
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }

        let entry = store.get("lost-update").unwrap().unwrap();
        assert_eq!(entry.state, BackgroundState::Failed);
        assert_eq!(
            entry.exit_code,
            Some(3),
            "the exit code of the first writer was lost"
        );
        assert_eq!(
            entry.exit_signal,
            Some(9),
            "the update of the second writer was lost"
        );
    }

    #[test]
    fn should_never_overwrite_an_unreadable_database() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("background.json");
        std::fs::write(&path, "{ invalid json }").unwrap();

        let store = BackgroundStore::new(path.clone());
        let updated = store
            .update(
                "some-id",
                BackgroundUpdate {
                    expected_state: None,
                    state: Some(BackgroundState::Failed),
                    finished_at: None,
                    exit_code: None,
                    exit_signal: None,
                },
            )
            .unwrap();

        // There is nothing to update; the unreadable content is preserved for
        // inspection instead of being replaced by a database without the job.
        assert!(!updated);
        let preserved = tmp.path().join("background.json.corrupt");
        assert_eq!(
            std::fs::read_to_string(&preserved).unwrap(),
            "{ invalid json }"
        );
    }

    #[test]
    fn should_skip_update_when_expected_state_mismatches() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        // Register entry with Running state
        store.register(create_test_entry("cas-1")).unwrap();

        // Exit monitor sets Exited + exit_code=0
        let updated = store
            .update(
                "cas-1",
                BackgroundUpdate {
                    state: Some(BackgroundState::Exited),
                    exit_code: Some(Some(0)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(updated);

        // Fallback tries to set Failed with expected_state=Running — should be rejected
        let cas_result = store
            .update(
                "cas-1",
                BackgroundUpdate {
                    expected_state: Some(BackgroundState::Running),
                    state: Some(BackgroundState::Failed),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!cas_result);

        // Verify state is still Exited with exit_code=0
        let entry = store.get("cas-1").unwrap().unwrap();
        assert_eq!(entry.state, BackgroundState::Exited);
        assert_eq!(entry.exit_code, Some(0));
    }

    #[test]
    fn should_update_when_expected_state_matches() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        // Register entry with Running state
        store.register(create_test_entry("cas-2")).unwrap();

        // CAS update with expected_state=Running should succeed
        let cas_result = store
            .update(
                "cas-2",
                BackgroundUpdate {
                    expected_state: Some(BackgroundState::Running),
                    state: Some(BackgroundState::Failed),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(cas_result);

        let entry = store.get("cas-2").unwrap().unwrap();
        assert_eq!(entry.state, BackgroundState::Failed);
    }

    #[test]
    fn should_update_without_expected_state() {
        let tmp = TempDir::new().unwrap();
        let store = BackgroundStore::new(tmp.path().join("background.json"));

        // Register entry with Running state
        store.register(create_test_entry("cas-3")).unwrap();

        // Update without expected_state — unconditional, backward compatible
        let updated = store
            .update(
                "cas-3",
                BackgroundUpdate {
                    state: Some(BackgroundState::Exited),
                    exit_code: Some(Some(0)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(updated);

        let entry = store.get("cas-3").unwrap().unwrap();
        assert_eq!(entry.state, BackgroundState::Exited);
        assert_eq!(entry.exit_code, Some(0));
    }

    #[test]
    fn should_handle_concurrent_updates_correctly() {
        use std::sync::Arc;
        use std::thread;
        use std::time::Duration;

        let tmp = TempDir::new().unwrap();
        let store = Arc::new(BackgroundStore::new(tmp.path().join("background.json")));

        // Register entry with Running state
        store.register(create_test_entry("race-1")).unwrap();

        let store_a = Arc::clone(&store);
        let store_b = Arc::clone(&store);

        // Thread A (exit monitor): unconditional update to Exited + exit_code=0
        let handle_a = thread::spawn(move || {
            store_a
                .update(
                    "race-1",
                    BackgroundUpdate {
                        state: Some(BackgroundState::Exited),
                        exit_code: Some(Some(0)),
                        ..Default::default()
                    },
                )
                .unwrap()
        });

        // Thread B (fallback): CAS update with expected_state=Running → Failed
        let handle_b = thread::spawn(move || {
            thread::sleep(Duration::from_millis(1));
            store_b
                .update(
                    "race-1",
                    BackgroundUpdate {
                        expected_state: Some(BackgroundState::Running),
                        state: Some(BackgroundState::Failed),
                        ..Default::default()
                    },
                )
                .unwrap()
        });

        let _result_a = handle_a.join().unwrap();
        let _result_b = handle_b.join().unwrap();

        // Final state: either exit monitor won (Exited, exit_code=0) or
        // fallback CAS failed (state remains Exited). In no case should we
        // see Failed + exit_code=0.
        let entry = store.get("race-1").unwrap().unwrap();
        if entry.state == BackgroundState::Failed {
            // If Failed, it means fallback ran first (before exit monitor).
            // exit_code should be None since fallback didn't set it.
            assert_eq!(entry.exit_code, None);
        } else {
            // Exit monitor ran first or last — state is Exited with exit_code=0
            assert_eq!(entry.state, BackgroundState::Exited);
            assert_eq!(entry.exit_code, Some(0));
        }
    }
}
