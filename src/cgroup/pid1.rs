//! PID 1 initialization support for cgroup v2.
//!
//! When runr runs as PID 1 (init process), it needs to set up cgroup v2 hierarchy
//! before spawning any child processes.

use std::path::Path;

use anyhow::{Context, Result};
use tracing::{debug, info, warn};

use super::apply::{DEFAULT_CGROUP_V2_ROOT, FsOps, RealFsOps};

/// Returns true if the current process is PID 1.
pub fn is_pid_one() -> bool {
    std::process::id() == 1
}

/// Controllers that we want to enable in the supervisor cgroup.
const CONTROLLERS: &[&str] = &["cpu", "io", "memory"];

/// Reads a cgroup file and returns the list of controllers (space-separated).
fn read_controllers(fs: &dyn FsOps, path: &Path) -> Result<Vec<String>> {
    match fs.read_to_string(path)? {
        Some(content) => Ok(content.split_whitespace().map(String::from).collect()),
        None => Ok(vec![]),
    }
}

/// Checks if any of the required controllers are missing from the enabled list.
fn has_missing_controllers(enabled: &[String], required: &[&str]) -> bool {
    required.iter().any(|c| !enabled.contains(&c.to_string()))
}

/// Checks if any of the required controllers are available.
fn has_available_controllers(available: &[String], required: &[&str]) -> bool {
    required.iter().any(|c| available.contains(&c.to_string()))
}

/// Builds the string to write to cgroup.subtree_control based on available controllers.
fn build_subtree_control_content(available: &[String], required: &[&str]) -> String {
    required
        .iter()
        .filter(|c| available.contains(&c.to_string()))
        .map(|c| format!("+{}", c))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Initializes cgroup v2 hierarchy when running as PID 1.
///
/// This function:
/// 1. Checks if required controllers (cpu, io, memory) are already enabled in subtree_control
/// 2. If not all enabled, checks if they are available in cgroup.controllers
/// 3. Creates /sys/fs/cgroup/runr directory
/// 4. Moves current process (PID 1) to the runr cgroup
/// 5. Enables available controllers in the root cgroup's subtree_control
///
/// After initialization, the cgroup hierarchy looks like:
/// ```text
/// /sys/fs/cgroup/
/// └── runr/           # PID 1 + all child processes (leaf cgroup)
///     └── cgroup.procs  # PID 1 and child PIDs here
/// ```
///
/// Returns Ok(true) if initialization was performed, Ok(false) if skipped.
pub fn init_pid1_cgroup(fs: &dyn FsOps) -> Result<bool> {
    init_pid1_cgroup_with_root(fs, Path::new(DEFAULT_CGROUP_V2_ROOT))
}

/// Same as `init_pid1_cgroup` but allows specifying a custom cgroup root for testing.
pub fn init_pid1_cgroup_with_root(fs: &dyn FsOps, root: &Path) -> Result<bool> {
    let subtree_control_path = root.join("cgroup.subtree_control");
    let controllers_path = root.join("cgroup.controllers");

    // Step 1: Read current subtree_control
    let enabled = read_controllers(fs, &subtree_control_path)
        .with_context(|| format!("failed to read {}", subtree_control_path.display()))?;

    debug!(enabled = ?enabled, "current subtree_control");

    // If all required controllers are already enabled, nothing to do
    if !has_missing_controllers(&enabled, CONTROLLERS) {
        info!("all required controllers already enabled, skipping pid1 cgroup init");
        return Ok(false);
    }

    // Step 2: Read available controllers
    let available = read_controllers(fs, &controllers_path)
        .with_context(|| format!("failed to read {}", controllers_path.display()))?;

    debug!(available = ?available, "available controllers");

    // If none of the required controllers are available, we can't proceed
    if !has_available_controllers(&available, CONTROLLERS) {
        warn!("no required controllers available, skipping pid1 cgroup init");
        return Ok(false);
    }

    // Step 3: Create /sys/fs/cgroup/runr
    let runr_path = root.join("runr");
    fs.create_dir_all(&runr_path)
        .with_context(|| format!("failed to create {}", runr_path.display()))?;

    info!(path = %runr_path.display(), "created runr cgroup");

    // Step 4: Move PID 1 to the runr cgroup
    let procs_path = runr_path.join("cgroup.procs");
    fs.write_str(&procs_path, "1")
        .with_context(|| format!("failed to write to {}", procs_path.display()))?;

    info!("moved PID 1 to runr cgroup");

    // Step 5: Enable controllers in root subtree_control
    let content = build_subtree_control_content(&available, CONTROLLERS);
    if !content.is_empty() {
        fs.write_str(&subtree_control_path, &content)
            .with_context(|| format!("failed to write to {}", subtree_control_path.display()))?;

        info!(controllers = %content, "enabled controllers in root subtree_control");
    }

    Ok(true)
}

/// Convenience function that performs PID 1 cgroup initialization using real filesystem.
///
/// # Arguments
/// * `root` - The cgroup v2 root directory (e.g., `/sys/fs/cgroup`)
pub fn setup_pid1_cgroup(root: &Path) -> Result<bool> {
    init_pid1_cgroup_with_root(&RealFsOps, root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    struct MockFsOps {
        files: Mutex<HashMap<PathBuf, String>>,
        dirs: Mutex<Vec<PathBuf>>,
        writes: Mutex<Vec<(PathBuf, String)>>,
    }

    impl MockFsOps {
        fn new() -> Self {
            Self {
                files: Mutex::new(HashMap::new()),
                dirs: Mutex::new(vec![]),
                writes: Mutex::new(vec![]),
            }
        }

        fn with_file(self, path: &str, content: &str) -> Self {
            self.files
                .lock()
                .unwrap()
                .insert(PathBuf::from(path), content.to_string());
            self
        }

        fn get_writes(&self) -> Vec<(PathBuf, String)> {
            self.writes.lock().unwrap().clone()
        }

        fn get_dirs(&self) -> Vec<PathBuf> {
            self.dirs.lock().unwrap().clone()
        }
    }

    impl FsOps for MockFsOps {
        fn create_dir_all(&self, path: &Path) -> Result<()> {
            self.dirs.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }

        fn write_str(&self, path: &Path, content: &str) -> Result<()> {
            self.writes
                .lock()
                .unwrap()
                .push((path.to_path_buf(), content.to_string()));
            Ok(())
        }

        fn read_to_string(&self, path: &Path) -> Result<Option<String>> {
            Ok(self.files.lock().unwrap().get(path).cloned())
        }

        fn set_permissions(&self, _path: &Path, _mode: u32) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_is_pid_one() {
        // In tests, we're never PID 1
        assert!(!is_pid_one());
    }

    #[test]
    fn test_read_controllers() {
        let fs = MockFsOps::new().with_file("/cgroup/cgroup.subtree_control", "cpu memory");
        let result = read_controllers(&fs, Path::new("/cgroup/cgroup.subtree_control")).unwrap();
        assert_eq!(result, vec!["cpu", "memory"]);
    }

    #[test]
    fn test_has_missing_controllers() {
        let enabled = vec!["cpu".to_string(), "memory".to_string()];
        assert!(has_missing_controllers(&enabled, CONTROLLERS)); // io is missing

        let enabled = vec!["cpu".to_string(), "memory".to_string(), "io".to_string()];
        assert!(!has_missing_controllers(&enabled, CONTROLLERS));
    }

    #[test]
    fn test_has_available_controllers() {
        let available = vec!["cpu".to_string()];
        assert!(has_available_controllers(&available, CONTROLLERS));

        let available = vec!["pids".to_string()];
        assert!(!has_available_controllers(&available, CONTROLLERS));
    }

    #[test]
    fn test_build_subtree_control_content() {
        let available = vec!["cpu".to_string(), "io".to_string()];
        let content = build_subtree_control_content(&available, CONTROLLERS);
        assert_eq!(content, "+cpu +io");

        let available = vec!["cpu".to_string(), "io".to_string(), "memory".to_string()];
        let content = build_subtree_control_content(&available, CONTROLLERS);
        assert_eq!(content, "+cpu +io +memory");
    }

    #[test]
    fn test_init_pid1_cgroup_all_enabled() {
        let fs = MockFsOps::new()
            .with_file("/cgroup/cgroup.subtree_control", "cpu io memory")
            .with_file("/cgroup/cgroup.controllers", "cpu io memory pids");

        let result = init_pid1_cgroup_with_root(&fs, Path::new("/cgroup")).unwrap();
        assert!(!result); // Should skip because all controllers are enabled
        assert!(fs.get_writes().is_empty());
        assert!(fs.get_dirs().is_empty());
    }

    #[test]
    fn test_init_pid1_cgroup_no_available() {
        let fs = MockFsOps::new()
            .with_file("/cgroup/cgroup.subtree_control", "")
            .with_file("/cgroup/cgroup.controllers", "pids");

        let result = init_pid1_cgroup_with_root(&fs, Path::new("/cgroup")).unwrap();
        assert!(!result); // Should skip because no required controllers available
        assert!(fs.get_writes().is_empty());
        assert!(fs.get_dirs().is_empty());
    }

    #[test]
    fn test_init_pid1_cgroup_success() {
        let fs = MockFsOps::new()
            .with_file("/cgroup/cgroup.subtree_control", "")
            .with_file("/cgroup/cgroup.controllers", "cpu io memory pids");

        let result = init_pid1_cgroup_with_root(&fs, Path::new("/cgroup")).unwrap();
        assert!(result);

        let dirs = fs.get_dirs();
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0], PathBuf::from("/cgroup/runr"));

        let writes = fs.get_writes();
        assert_eq!(writes.len(), 2);
        // Step 4: Move PID 1 to runr
        assert_eq!(
            writes[0],
            (PathBuf::from("/cgroup/runr/cgroup.procs"), "1".to_string())
        );
        // Step 5: Enable controllers in root subtree_control
        assert_eq!(
            writes[1],
            (
                PathBuf::from("/cgroup/cgroup.subtree_control"),
                "+cpu +io +memory".to_string()
            )
        );
    }

    #[test]
    fn test_init_pid1_cgroup_partial_controllers() {
        let fs = MockFsOps::new()
            .with_file("/cgroup/cgroup.subtree_control", "cpu")
            .with_file("/cgroup/cgroup.controllers", "cpu memory");

        let result = init_pid1_cgroup_with_root(&fs, Path::new("/cgroup")).unwrap();
        assert!(result);

        let dirs = fs.get_dirs();
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0], PathBuf::from("/cgroup/runr"));

        let writes = fs.get_writes();
        assert_eq!(writes.len(), 2);
        // Step 4: Move PID 1 to runr
        assert_eq!(
            writes[0],
            (PathBuf::from("/cgroup/runr/cgroup.procs"), "1".to_string())
        );
        // Step 5: Only cpu and memory are available
        assert_eq!(
            writes[1],
            (
                PathBuf::from("/cgroup/cgroup.subtree_control"),
                "+cpu +memory".to_string()
            )
        );
    }
}
