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

/// Apply cgroup v2 settings from `Cgroup` config:
/// - Enable `memory`, `cpu`, and `io` controllers on all ancestor levels via `cgroup.subtree_control`.
/// - Write `memory.max` and `cpu.max` in the target cgroup directory when limits are provided.
/// - Write aggregated `io.max` content built from `Cgroup.mount_device_limits` (cgroup v2 io controller).
///
/// Behavior:
/// - Determines the absolute cgroup path using `prefix` (default `/sys/fs/cgroup`) and `Cgroup.path`.
/// - Ensures all intermediate directories exist.
/// - Writes `"+memory +cpu +io"` to `cgroup.subtree_control` for every ancestor from root to target's parent.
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
    let default_root = get_cgroup_v2_root();
    let root = prefix.unwrap_or(default_root.as_path());
    let target_rel_or_abs = cfg.path.as_deref().unwrap_or_else(|| Path::new(""));

    // Build absolute target path: if relative, join with root; if empty, use root
    let target_abs = if target_rel_or_abs.as_os_str().is_empty() {
        root.to_path_buf()
    } else if target_rel_or_abs.is_absolute() {
        target_rel_or_abs.to_path_buf()
    } else {
        root.join(target_rel_or_abs)
    };

    // Safety check: target must be inside root
    if !is_within(target_abs.as_path(), root) {
        return Err(anyhow!(
            "target cgroup path {} is outside of root {}",
            target_abs.display(),
            root.display()
        ));
    }

    warn!(target = %target_abs.display(), root = %root.display(), "applying cgroup v2 controllers: +memory +cpu +io +pids");

    // 1. Enable controllers at the root level first
    let root_subtree = root.join("cgroup.subtree_control");
    if let Err(e) = fs.write_str(&root_subtree, "+memory +cpu +io +pids") {
        warn!(error = %e, file = %root_subtree.display(), "failed to enable controllers at root");
        // Depending on environment, root might be managed by systemd,
        // but for a standalone supervisor we usually try to write it.
        // If it fails here, the following steps will likely fail too.
        return Err(e);
    }

    // Create the target directory (with parents)
    fs.create_dir_all(&target_abs)?;

    // Set permissions (chmod 777) on cgroup paths for unprivileged access
    // 1. chmod 777 /sys/fs/cgroup/cgroup.procs (may not exist in test environments)
    let root_cgroup_procs = root.join("cgroup.procs");
    if root_cgroup_procs.exists() {
        info!(path = %root_cgroup_procs.display(), mode = "777", "setting permissions on root cgroup.procs");
        fs.set_permissions(&root_cgroup_procs, 0o777)?;
    } else {
        warn!(path = %root_cgroup_procs.display(), "root cgroup.procs does not exist, skipping chmod");
    }

    // 2. chmod 777 /sys/fs/cgroup/<group_name> (we just created it above)
    if target_abs.exists() {
        info!(path = %target_abs.display(), mode = "777", "setting permissions on cgroup directory");
        fs.set_permissions(&target_abs, 0o777)?;
    } else {
        warn!(path = %target_abs.display(), "target cgroup does not exist, skipping chmod");
    }

    // 3. chmod 777 /sys/fs/cgroup/<group_name>/cgroup.procs (may not exist in test environments)
    let target_cgroup_procs = target_abs.join("cgroup.procs");
    if target_cgroup_procs.exists() {
        info!(path = %target_cgroup_procs.display(), mode = "777", "setting permissions on cgroup.procs");
        fs.set_permissions(&target_cgroup_procs, 0o777)?;
    } else {
        warn!(path = %target_cgroup_procs.display(), "target cgroup.procs does not exist, skipping chmod");
    }

    // Walk all ancestors from root to parent(target), enabling controllers on each level.
    if let Some(parent) = target_abs.parent() {
        let mut cur = PathBuf::from(root);
        // Skip the root itself if target is directly under root
        for comp in relative_components(parent, root)? {
            cur.push(comp);
            let subtree = cur.join("cgroup.subtree_control");
            warn!(path = %subtree.display(), "enabling controllers at level");
            // Kernel interface accepts space-separated tokens in a single write
            // e.g., echo "+memory +cpu +io" > cgroup.subtree_control
            if let Err(e) = fs.write_str(&subtree, "+memory +cpu +io") {
                // If the filesystem refuses (e.g., not mounted as v2), surface a warning and return error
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

    fn cg_with_path(p: &str) -> Cgroup {
        Cgroup {
            path: Some(PathBuf::from(p)),
            memory_max: None,
            cpu_max: None,
            io_max: Vec::new(),
        }
    }

    fn cg_with_limits(path: &str, mem: Option<u64>, cpu_pct: Option<f64>) -> Cgroup {
        Cgroup {
            path: Some(PathBuf::from(path)),
            memory_max: mem,
            cpu_max: cpu_pct,
            io_max: Vec::new(),
        }
    }

    #[test]
    fn should_enable_controllers_on_ancestors_and_create_dir() {
        let root = Path::new("/sys/fs/cgroup");
        let cg = cg_with_path("demo/app"); // relative

        let mut fs = MockFs::new();

        // Enable controllers at root level first
        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/cgroup.subtree_control")
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));

        // create_dir_all for /sys/fs/cgroup/demo/app
        fs.expect_create_dir_all()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app"))
            .times(1)
            .returning(|_| Ok(()));

        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        // On cgroup v2 systems, /sys/fs/cgroup/cgroup.procs exists; target dirs don't
        fs.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));

        // Enable on /sys/fs/cgroup/demo and then on /sys/fs/cgroup
        // The loop enables starting from root+"demo" only (parent levels). For target parent "/sys/fs/cgroup/demo"
        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/demo/cgroup.subtree_control")
                    && s == "+memory +cpu +io"
            })
            .times(1)
            .returning(|_, _| Ok(()));

        let res = apply_cgroup_v2_from_config(Some(root), &cg, &fs).unwrap();
        assert_eq!(res, Path::new("/sys/fs/cgroup/demo/app"));
    }

    #[test]
    fn should_use_absolute_path_inside_root() {
        let root_str = "/sys/fs/cgroup";
        let path = format!("{}/prod/web", root_str);
        let cg = cg_with_path(&path);
        let mut fs = MockFs::new();

        // root controllers
        fs.expect_write_str()
            .withf(move |p, s| {
                p == Path::new(&format!("{}/cgroup.subtree_control", root_str))
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));

        fs.expect_create_dir_all()
            .withf(move |p| p == Path::new(&format!("{}/prod/web", root_str)))
            .returning(|_| Ok(()));

        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        fs.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));

        fs.expect_write_str()
            .withf(move |p, s| {
                p == Path::new(&format!("{}/prod/cgroup.subtree_control", root_str))
                    && s == "+memory +cpu +io"
            })
            .returning(|_, _| Ok(()));

        // Explicitly pass prefix to avoid environment dependency in this test
        let res = apply_cgroup_v2_from_config(Some(Path::new(root_str)), &cg, &fs).unwrap();
        let expected = Path::new(root_str).join("prod/web");
        assert_eq!(res, expected);
    }

    #[test]
    fn should_fail_when_path_outside_root() {
        let cg = cg_with_path("/not-cgroup/x");
        let fs = MockFs::new();
        let err = apply_cgroup_v2_from_config(None, &cg, &fs).unwrap_err();
        assert!(format!("{}", err).contains("outside of root"));
    }

    #[test]
    fn should_write_io_max_when_limits_present() {
        // Prepare config with limits
        let mut cg = cg_with_path("demo/app");
        cg.io_max = vec![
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

        // create_dir_all for /sys/fs/cgroup/demo/app
        fs.expect_create_dir_all()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app"))
            .times(1)
            .returning(|_| Ok(()));

        // Enable controllers on root and parent level (accept any cgroup.subtree_control path)
        fs.expect_write_str()
            .withf(|p, s| {
                p.ends_with("cgroup.subtree_control") && s.starts_with("+memory +cpu +io")
            })
            .times(2)
            .returning(|_, _| Ok(()));

        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        fs.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));

        // io.max read returns None (not existing yet) so we will write
        fs.expect_read_to_string()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app/io.max"))
            .times(1)
            .returning(|_| Ok(None));

        // Expect writing to io.max with concatenated content from stub builder
        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/demo/app/io.max") && s == "L:/data-1\nL:/pgdata\n"
            })
            .times(1)
            .returning(|_, _| Ok(()));

        // Stub builder that produces deterministic lines without touching the system
        fn stub_builder(lim: IoMaxEntry) -> anyhow::Result<String> {
            Ok(format!("L:{}\n", lim.mount_path))
        }

        let res =
            apply_cgroup_v2_from_config_with_builder(Some(root), &cg, &fs, stub_builder).unwrap();
        assert_eq!(res, Path::new("/sys/fs/cgroup/demo/app"));
    }

    #[test]
    fn should_write_memory_max_when_limit_present() {
        let root = Path::new("/sys/fs/cgroup");
        let cg = cg_with_limits("demo/app", Some(64 * 1024 * 1024), None);

        let mut fs = MockFs::new();

        // Root controllers
        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/cgroup.subtree_control")
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));

        fs.expect_create_dir_all()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app"))
            .times(1)
            .returning(|_| Ok(()));

        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        fs.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));

        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/demo/cgroup.subtree_control")
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));

        // memory.max read returns None so we will write
        fs.expect_read_to_string()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app/memory.max"))
            .times(1)
            .returning(|_| Ok(None));

        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/demo/app/memory.max")
                    && s == (64 * 1024 * 1024).to_string()
            })
            .times(1)
            .returning(|_, _| Ok(()));

        let res = apply_cgroup_v2_from_config(Some(root), &cg, &fs).unwrap();
        assert_eq!(res, Path::new("/sys/fs/cgroup/demo/app"));
    }

    #[test]
    fn should_write_cpu_max_for_regular_and_small_and_zero_percent() {
        let root = Path::new("/sys/fs/cgroup");

        // Case 1: 50% → quota=50000 period=100000
        let cg = cg_with_limits("demo/app1", None, Some(50.0));
        let mut fs = MockFs::new();
        // root controllers
        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/cgroup.subtree_control")
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));
        fs.expect_create_dir_all()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app1"))
            .times(1)
            .returning(|_| Ok(()));
        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        fs.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));
        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/demo/cgroup.subtree_control")
                    && s == "+memory +cpu +io"
            })
            .times(1)
            .returning(|_, _| Ok(()));
        fs.expect_write_str()
            .withf(|p, s| p == Path::new("/sys/fs/cgroup/demo/app1/cpu.max") && s == "50000 100000")
            .times(1)
            .returning(|_, _| Ok(()));
        fs.expect_read_to_string()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app1/cpu.max"))
            .times(1)
            .returning(|_| Ok(None));
        apply_cgroup_v2_from_config(Some(root), &cg, &fs).unwrap();

        // Case 2: tiny percent 0.5% → quota rounds to 500, but ensure minimum 1 works for even smaller
        let cg2 = cg_with_limits("demo/app2", None, Some(0.5));
        let mut fs2 = MockFs::new();
        // root controllers
        fs2.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/cgroup.subtree_control")
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));
        fs2.expect_create_dir_all()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app2"))
            .times(1)
            .returning(|_| Ok(()));
        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        fs2.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));
        fs2.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/demo/cgroup.subtree_control")
                    && s == "+memory +cpu +io"
            })
            .times(1)
            .returning(|_, _| Ok(()));
        fs2.expect_write_str()
            .withf(|p, s| p == Path::new("/sys/fs/cgroup/demo/app2/cpu.max") && s == "500 100000")
            .times(1)
            .returning(|_, _| Ok(()));
        fs2.expect_read_to_string()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app2/cpu.max"))
            .times(1)
            .returning(|_| Ok(None));
        apply_cgroup_v2_from_config(Some(root), &cg2, &fs2).unwrap();

        // Case 3: 0% → "max"
        let cg3 = cg_with_limits("demo/app3", None, Some(0.0));
        let mut fs3 = MockFs::new();
        // root controllers
        fs3.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/cgroup.subtree_control")
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));
        fs3.expect_create_dir_all()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app3"))
            .times(1)
            .returning(|_| Ok(()));
        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        fs3.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));
        fs3.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/sys/fs/cgroup/demo/cgroup.subtree_control")
                    && s == "+memory +cpu +io"
            })
            .times(1)
            .returning(|_, _| Ok(()));
        fs3.expect_write_str()
            .withf(|p, s| p == Path::new("/sys/fs/cgroup/demo/app3/cpu.max") && s == "max")
            .times(1)
            .returning(|_, _| Ok(()));
        fs3.expect_read_to_string()
            .withf(|p| p == Path::new("/sys/fs/cgroup/demo/app3/cpu.max"))
            .times(1)
            .returning(|_| Ok(None));
        apply_cgroup_v2_from_config(Some(root), &cg3, &fs3).unwrap();
    }

    #[test]
    fn should_use_custom_root_from_env_var() {
        unsafe { std::env::set_var("RUNR_CGROUP_DIR", "/tmp/cgroup_custom") };
        let cg = cg_with_path("demo/app");
        let mut fs = MockFs::new();

        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/tmp/cgroup_custom/cgroup.subtree_control")
                    && s.starts_with("+memory +cpu +io")
            })
            .times(1)
            .returning(|_, _| Ok(()));

        fs.expect_create_dir_all()
            .withf(|p| p == Path::new("/tmp/cgroup_custom/demo/app"))
            .times(1)
            .returning(|_| Ok(()));

        // chmod 777 calls depend on real filesystem (Path::exists() checks real FS, not mock)
        fs.expect_set_permissions()
            .withf(|_, m| *m == 0o777)
            .times(0..)
            .returning(|_, _| Ok(()));

        fs.expect_write_str()
            .withf(|p, s| {
                p == Path::new("/tmp/cgroup_custom/demo/cgroup.subtree_control")
                    && s == "+memory +cpu +io"
            })
            .times(1)
            .returning(|_, _| Ok(()));

        let res = apply_cgroup_v2_from_config(None, &cg, &fs).unwrap();
        assert_eq!(res, Path::new("/tmp/cgroup_custom/demo/app"));
        unsafe { std::env::remove_var("RUNR_CGROUP_DIR") };
    }
}
