use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use tracing::{info, warn};

use crate::cgroup::io::IoMaxEntry;
use crate::cgroup::io::cgroup2_io_max_content;
use crate::common::env::get_cgroup_v2_root;
use crate::config::cgroup::Cgroup;

/// Default cgroup v2 root
pub const DEFAULT_CGROUP_V2_ROOT: &str = "/sys/fs/cgroup";

/// Abstraction over filesystem side-effects to keep logic testable.
pub trait FsOps: Send + Sync {
    fn create_dir_all(&self, path: &Path) -> Result<()>;
    fn write_str(&self, path: &Path, content: &str) -> Result<()>;
    /// Reads file content if exists. Returns Ok(None) when the file is missing.
    fn read_to_string(&self, path: &Path) -> Result<Option<String>>;
    /// Sets file/directory permissions (mode) using chmod syscall.
    fn set_permissions(&self, path: &Path, mode: u32) -> Result<()>;
}

pub struct RealFsOps;

impl FsOps for RealFsOps {
    fn create_dir_all(&self, path: &Path) -> Result<()> {
        std::fs::create_dir_all(path)
            .with_context(|| format!("failed to create dir {}", path.display()))
    }
    fn write_str(&self, path: &Path, content: &str) -> Result<()> {
        std::fs::write(path, content)
            .with_context(|| format!("failed to write '{}' to {}", content, path.display()))
    }
    fn read_to_string(&self, path: &Path) -> Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("failed to read {}", path.display())),
        }
    }
    fn set_permissions(&self, path: &Path, mode: u32) -> Result<()> {
        std::fs::set_permissions(path, Permissions::from_mode(mode))
            .with_context(|| format!("failed to chmod {:o} on {}", mode, path.display()))
    }
}

/// Controllers runr enables for its cgroups, in the order they are written to
/// `cgroup.subtree_control`.
const WANTED_CONTROLLERS: &[&str] = &["memory", "cpu", "io", "pids"];

/// Apply cgroup v2 settings from `Cgroup` config:
/// - Enable the `memory`, `cpu`, `io` and `pids` controllers that the kernel
///   actually offers on all ancestor levels via `cgroup.subtree_control`.
/// - Write `memory.max` and `cpu.max` in the target cgroup directory when limits are provided.
/// - Write aggregated `io.max` content built from `Cgroup.mount_device_limits` (cgroup v2 io controller).
///
/// Behavior:
/// - Determines the absolute cgroup path using `prefix` (default `/sys/fs/cgroup`) and `Cgroup.path`.
/// - Ensures all intermediate directories exist.
/// - Writes the available controllers to `cgroup.subtree_control` for every
///   ancestor from root to target's parent.
///
/// The permissions of the cgroup files are left alone: the service PID is written
/// by runr itself before it switches to the service user, so no service needs
/// write access to them.
///
/// Returns the absolute path of the target cgroup directory.
pub fn apply_cgroup_v2_from_config(
    prefix: Option<&Path>,
    cfg: &Cgroup,
    fs: &dyn FsOps,
) -> Result<PathBuf> {
    apply_cgroup_v2_from_config_with_builder(prefix, cfg, fs, cgroup2_io_max_content)
}

fn apply_cgroup_v2_from_config_with_builder(
    prefix: Option<&Path>,
    cfg: &Cgroup,
    fs: &dyn FsOps,
    io_max_builder: fn(IoMaxEntry) -> Result<String>,
) -> Result<PathBuf> {
    // The environment is only consulted when no explicit root is given.
    let default_root;
    let root = match prefix {
        Some(root) => root,
        None => {
            default_root = get_cgroup_v2_root();
            default_root.as_path()
        }
    };
    let target_rel_or_abs = cfg.path.as_deref().unwrap_or_else(|| Path::new(""));

    // Build absolute target path: if relative, join with root; if empty, use root
    let target_abs = if target_rel_or_abs.as_os_str().is_empty() {
        root.to_path_buf()
    } else if target_rel_or_abs.is_absolute() {
        target_rel_or_abs.to_path_buf()
    } else {
        root.join(target_rel_or_abs)
    };

    // Safety check: `..` is never meaningful in a cgroup path and would escape the root.
    if target_abs
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(anyhow!(
            "target cgroup path {} must not contain '..'",
            target_abs.display()
        ));
    }
    // Safety check: target must be inside root
    if !is_within(target_abs.as_path(), root) {
        return Err(anyhow!(
            "target cgroup path {} is outside of root {}",
            target_abs.display(),
            root.display()
        ));
    }

    // Only controllers offered by the kernel are enabled: writing anything else
    // fails with EINVAL and would reject the whole unit.
    let controllers = subtree_control_content(fs, root)?;
    info!(
        target = %target_abs.display(),
        root = %root.display(),
        controllers = %controllers,
        "applying cgroup v2 controllers"
    );

    // 1. Enable controllers at the root level first
    if !controllers.is_empty() {
        let root_subtree = root.join("cgroup.subtree_control");
        if let Err(e) = fs.write_str(&root_subtree, &controllers) {
            // EBUSY: processes still live in the root cgroup ("no internal process" rule);
            // EINVAL/ENOENT: controller not available or not a cgroup v2 mount.
            warn!(error = %e, file = %root_subtree.display(), "failed to enable controllers at root");
            return Err(e);
        }
    }

    // Create the target directory (with parents)
    fs.create_dir_all(&target_abs)?;

    // Walk all ancestors from root to parent(target), enabling controllers on each level.
    if !controllers.is_empty()
        && let Some(parent) = target_abs.parent()
    {
        let mut cur = PathBuf::from(root);
        // Skip the root itself if target is directly under root
        for comp in relative_components(parent, root)? {
            cur.push(comp);
            let subtree = cur.join("cgroup.subtree_control");
            warn!(path = %subtree.display(), "enabling controllers at level");
            // Kernel interface accepts space-separated tokens in a single write
            // e.g., echo "+memory +cpu +io" > cgroup.subtree_control
            if let Err(e) = fs.write_str(&subtree, &controllers) {
                warn!(error = %e, file = %subtree.display(), "failed to enable controllers");
                return Err(e);
            }
        }
    }

    // Apply memory.max if configured (write only when differs)
    if let Some(bytes) = cfg.memory_max {
        let path = target_abs.join("memory.max");
        let desired = bytes.to_string();
        let current = fs
            .read_to_string(&path)
            .unwrap_or(None)
            .map(|s| s.trim().to_string());
        if current.as_deref() != Some(desired.as_str()) {
            info!(path = %path.display(), bytes, "writing memory.max (changed)");
            fs.write_str(&path, &desired)?;
        } else {
            info!(path = %path.display(), bytes, "skip memory.max (already set)");
        }
    }

    // Apply cpu.max if configured (write only when differs)
    if let Some(percent) = cfg.cpu_max {
        let period: u64 = 100_000; // 100ms default period
        let content = if percent <= 0.0 {
            "max".to_string()
        } else {
            let mut quota = ((percent / 100.0) * (period as f64)).round() as u64;
            if quota == 0 {
                quota = 1;
            }
            format!("{} {}", quota, period)
        };
        let path = target_abs.join("cpu.max");
        let current = fs
            .read_to_string(&path)
            .unwrap_or(None)
            .map(|s| s.trim().to_string());
        if current.as_deref() != Some(content.as_str()) {
            warn!(path = %path.display(), %content, "writing cpu.max (changed)");
            fs.write_str(&path, &content)?;
        } else {
            warn!(path = %path.display(), %content, "skip cpu.max (already set)");
        }
    }

    // If MaxIO limits are provided in config, apply them to `<target>/io.max` (cgroup v2)
    if !cfg.io_max.is_empty() {
        let mut content = String::new();
        for lim in &cfg.io_max {
            let line = io_max_builder(lim.clone())?; // returns single-line string with trailing \n
            content.push_str(&line);
            if !line.ends_with('\n') {
                content.push('\n');
            }
        }
        let io_max_path = target_abs.join("io.max");
        let current = fs
            .read_to_string(&io_max_path)
            .unwrap_or(None)
            .map(|s| s.trim().to_string());
        let desired = content.trim().to_string();
        if current.as_deref() != Some(desired.as_str()) {
            warn!(path = %io_max_path.display(), "writing io.max limits (changed)");
            fs.write_str(&io_max_path, &content)?;
        } else {
            warn!(path = %io_max_path.display(), "skip io.max (already set)");
        }
    }

    Ok(target_abs)
}

/// Content for `cgroup.subtree_control`: `+memory +cpu ...` for the wanted
/// controllers the kernel offers for `root` (`cgroup.controllers`).
fn subtree_control_content(fs: &dyn FsOps, root: &Path) -> Result<String> {
    let available = match fs.read_to_string(&root.join("cgroup.controllers")) {
        Ok(Some(list)) => list
            .split_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>(),
        // Without the file this is not a cgroup v2 mount: let the write report it.
        Ok(None) => WANTED_CONTROLLERS.iter().map(|s| s.to_string()).collect(),
        Err(e) => return Err(e),
    };
    let enabled: Vec<&str> = WANTED_CONTROLLERS
        .iter()
        .copied()
        .filter(|c| available.iter().any(|a| a == c))
        .collect();
    Ok(enabled
        .iter()
        .map(|c| format!("+{c}"))
        .collect::<Vec<_>>()
        .join(" "))
}

fn is_within(path: &Path, root: &Path) -> bool {
    // Normalize by checking prefix relationship component-wise
    let p_iter = path.components();
    let r_iter = root.components();
    let mut p_vec = Vec::new();
    let mut r_vec = Vec::new();
    for c in p_iter {
        p_vec.push(c);
    }
    for c in r_iter {
        r_vec.push(c);
    }
    if r_vec.len() > p_vec.len() {
        return false;
    }
    p_vec.starts_with(&r_vec)
}

fn relative_components<'a>(path: &'a Path, base: &'a Path) -> Result<Vec<Component<'a>>> {
    // Compute path = base + components
    let p = path
        .strip_prefix(base)
        .with_context(|| format!("{} is not under {}", path.display(), base.display()))?;
    Ok(p.components().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    use mockall::mock;

    mock! {
        pub Fs {}
        impl FsOps for Fs {
            fn create_dir_all(&self, path: &Path) -> Result<()>;
            fn write_str(&self, path: &Path, content: &str) -> Result<()>;
            fn read_to_string(&self, path: &Path) -> Result<Option<String>>;
            fn set_permissions(&self, path: &Path, mode: u32) -> Result<()>;
        }
    }

    /// Controllers a typical container is delegated.
    const ALL_CONTROLLERS: &str = "cpuset cpu io memory hugetlb pids";

    fn cg(path: &str, mem: Option<u64>, cpu_pct: Option<f64>) -> Cgroup {
        Cgroup {
            path: Some(PathBuf::from(path)),
            memory_max: mem,
            cpu_max: cpu_pct,
            io_max: Vec::new(),
        }
    }

    /// The mocked kernel offers `available` controllers in `root`.
    fn offered_controllers(fs: &mut MockFs, root: &Path, available: &str) {
        let path = root.join("cgroup.controllers");
        let available = available.to_string();
        fs.expect_read_to_string()
            .withf(move |p| p == path)
            .times(1)
            .returning(move |_| Ok(Some(available.clone())));
    }

    fn expect_write(fs: &mut MockFs, path: PathBuf, content: &str) {
        let content = content.to_string();
        fs.expect_write_str()
            .withf(move |p, s| p == path && s == content)
            .times(1)
            .returning(|_, _| Ok(()));
    }

    /// Expectation for reading a limit file that does not exist yet.
    fn missing_file(fs: &mut MockFs, path: PathBuf) {
        fs.expect_read_to_string()
            .withf(move |p| p == path)
            .times(1)
            .returning(|_| Ok(None));
    }

    #[test]
    fn should_enable_available_controllers_on_ancestors_and_create_dir() {
        let root = Path::new("/sys/fs/cgroup");
        let mut fs = MockFs::new();
        offered_controllers(&mut fs, root, ALL_CONTROLLERS);
        expect_write(
            &mut fs,
            root.join("cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        expect_write(
            &mut fs,
            root.join("demo/cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        fs.expect_create_dir_all()
            .withf(|p| p == root.join("demo/app"))
            .times(1)
            .returning(|_| Ok(()));
        // No `set_permissions` expectation: touching the permissions of cgroup
        // files must not happen (the mock panics on unexpected calls).

        let res =
            apply_cgroup_v2_from_config(Some(root), &cg("demo/app", None, None), &fs).unwrap();
        assert_eq!(res, root.join("demo/app"));
    }

    #[test]
    fn should_only_enable_controllers_the_kernel_offers() {
        // No `io` controller: writing "+io" would fail the whole unit with EINVAL.
        let root = Path::new("/sys/fs/cgroup");
        let mut fs = MockFs::new();
        offered_controllers(&mut fs, root, "cpuset cpu memory pids");
        expect_write(
            &mut fs,
            root.join("cgroup.subtree_control"),
            "+memory +cpu +pids",
        );
        fs.expect_create_dir_all().returning(|_| Ok(()));

        apply_cgroup_v2_from_config(Some(root), &cg("pool", None, None), &fs).unwrap();
    }

    #[test]
    fn should_not_write_anything_when_no_wanted_controller_is_offered() {
        let root = Path::new("/sys/fs/cgroup");
        let mut fs = MockFs::new();
        offered_controllers(&mut fs, root, "cpuset");
        // Only the directory is created; no `write_str` expectation at all.
        fs.expect_create_dir_all().returning(|_| Ok(()));

        apply_cgroup_v2_from_config(Some(root), &cg("pool", None, None), &fs).unwrap();
    }

    #[test]
    fn should_use_absolute_path_inside_root() {
        let root = Path::new("/sys/fs/cgroup");
        let mut fs = MockFs::new();
        offered_controllers(&mut fs, root, ALL_CONTROLLERS);
        expect_write(
            &mut fs,
            root.join("cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        expect_write(
            &mut fs,
            root.join("prod/cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        fs.expect_create_dir_all()
            .withf(|p| p == root.join("prod/web"))
            .returning(|_| Ok(()));

        let res = apply_cgroup_v2_from_config(
            Some(root),
            &cg("/sys/fs/cgroup/prod/web", None, None),
            &fs,
        )
        .unwrap();
        assert_eq!(res, root.join("prod/web"));
    }

    #[test]
    fn should_fail_when_path_outside_root_or_contains_parent_dir() {
        let root = Path::new("/sys/fs/cgroup");
        let fs = MockFs::new();

        let err = apply_cgroup_v2_from_config(Some(root), &cg("/not-cgroup/x", None, None), &fs)
            .unwrap_err();
        assert!(err.to_string().contains("outside of root"), "{err}");

        // `..` used to pass the prefix check and escaped the cgroup root.
        let err = apply_cgroup_v2_from_config(Some(root), &cg("../../../etc", None, None), &fs)
            .unwrap_err();
        assert!(err.to_string().contains("must not contain '..'"), "{err}");
    }

    #[test]
    fn should_write_io_max_when_limits_present() {
        let mut cfg = cg("demo/app", None, None);
        cfg.io_max = vec![
            IoMaxEntry {
                mount_path: "/data-1".into(),
                read_bytes_sec: Some(10 * 1024),
                write_bytes_sec: None,
                read_iops_sec: None,
                write_iops_sec: None,
            },
            IoMaxEntry {
                mount_path: "/pgdata".into(),
                read_bytes_sec: None,
                write_bytes_sec: Some(4 * 1024),
                read_iops_sec: Some(5000),
                write_iops_sec: None,
            },
        ];

        let root = Path::new("/sys/fs/cgroup");
        let mut fs = MockFs::new();
        offered_controllers(&mut fs, root, ALL_CONTROLLERS);
        expect_write(
            &mut fs,
            root.join("cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        expect_write(
            &mut fs,
            root.join("demo/cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        fs.expect_create_dir_all().returning(|_| Ok(()));
        missing_file(&mut fs, root.join("demo/app/io.max"));
        expect_write(
            &mut fs,
            root.join("demo/app/io.max"),
            "L:/data-1\nL:/pgdata\n",
        );

        fn stub_builder(lim: IoMaxEntry) -> Result<String> {
            Ok(format!("L:{}\n", lim.mount_path))
        }

        let res =
            apply_cgroup_v2_from_config_with_builder(Some(root), &cfg, &fs, stub_builder).unwrap();
        assert_eq!(res, root.join("demo/app"));
    }

    #[test]
    fn should_write_memory_max_when_limit_present() {
        let root = Path::new("/sys/fs/cgroup");
        let mut fs = MockFs::new();
        offered_controllers(&mut fs, root, ALL_CONTROLLERS);
        expect_write(
            &mut fs,
            root.join("cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        expect_write(
            &mut fs,
            root.join("demo/cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        fs.expect_create_dir_all().returning(|_| Ok(()));
        missing_file(&mut fs, root.join("demo/app/memory.max"));
        expect_write(
            &mut fs,
            root.join("demo/app/memory.max"),
            &(64 * 1024 * 1024).to_string(),
        );

        apply_cgroup_v2_from_config(
            Some(root),
            &cg("demo/app", Some(64 * 1024 * 1024), None),
            &fs,
        )
        .unwrap();
    }

    #[test]
    fn should_write_cpu_max_for_regular_small_and_zero_percent() {
        let root = Path::new("/sys/fs/cgroup");
        let cases: [(&str, f64, &str); 3] = [
            ("demo/app1", 50.0, "50000 100000"),
            ("demo/app2", 0.5, "500 100000"),
            ("demo/app3", 0.0, "max"),
        ];
        for (path, percent, expected) in cases {
            let mut fs = MockFs::new();
            offered_controllers(&mut fs, root, ALL_CONTROLLERS);
            expect_write(
                &mut fs,
                root.join("cgroup.subtree_control"),
                "+memory +cpu +io +pids",
            );
            expect_write(
                &mut fs,
                root.join("demo/cgroup.subtree_control"),
                "+memory +cpu +io +pids",
            );
            fs.expect_create_dir_all().returning(|_| Ok(()));
            missing_file(&mut fs, root.join(path).join("cpu.max"));
            expect_write(&mut fs, root.join(path).join("cpu.max"), expected);

            apply_cgroup_v2_from_config(Some(root), &cg(path, None, Some(percent)), &fs).unwrap();
        }
    }

    #[test]
    fn should_use_custom_root_from_env_var() {
        // The only test that reads the environment: every other test passes an
        // explicit root, so nothing races with `set_var`.
        unsafe { std::env::set_var("RUNR_CGROUP_DIR", "/tmp/cgroup_custom") };
        let root = Path::new("/tmp/cgroup_custom");
        let mut fs = MockFs::new();
        offered_controllers(&mut fs, root, ALL_CONTROLLERS);
        expect_write(
            &mut fs,
            root.join("cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        expect_write(
            &mut fs,
            root.join("demo/cgroup.subtree_control"),
            "+memory +cpu +io +pids",
        );
        fs.expect_create_dir_all().returning(|_| Ok(()));

        let res = apply_cgroup_v2_from_config(None, &cg("demo/app", None, None), &fs).unwrap();
        unsafe { std::env::remove_var("RUNR_CGROUP_DIR") };
        assert_eq!(res, root.join("demo/app"));
    }
}
