use crate::common::config_utils::parse_size_bytes_custom_err;
use crate::common::env::get_proc_root;
use anyhow::{Context, Result};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq)]
pub struct IoMaxEntry {
    pub mount_path: String,
    pub read_bytes_sec: Option<u64>,
    pub write_bytes_sec: Option<u64>,
    pub read_iops_sec: Option<u64>,
    pub write_iops_sec: Option<u64>,
}

impl IoMaxEntry {
    /// Parse a single line describing block I/O limits.
    ///
    /// Expected format:
    /// ```text
    /// <mount_path> [read_bps:<size>] [write_bps:<size>] [read_iops:<iops>] [write_iops:<iops>]
    /// ```
    /// - Tokens are whitespace-separated.
    /// - The first token is stored as `mount_path`.
    /// - Each subsequent token must be a `key:value` pair with one of the supported keys.
    /// - Unknown keys or malformed tokens cause the function to return `None`.
    /// - Missing keys are treated as `None` in the resulting structure.
    /// - For `read_bps`/`write_bps` the `<size>` supports suffixes `K`, `M`, `G` (case-insensitive),
    ///   e.g. `128K`, `512m`, `1G`. Plain numbers are treated as bytes. The value is parsed with
    ///   1024-based multipliers. Empty or invalid values are considered errors and make the whole
    ///   parse return `None`.
    /// - For `read_iops`/`write_iops` the `<iops>` supports the same suffixes `K`, `M`, `G` (case-insensitive)
    ///   with 1024-based multipliers. Empty or invalid values are considered errors and make the whole
    ///   parse return `None`.
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.split_whitespace();
        let device_name = parts.next()?.to_string();

        let mut limits = IoMaxEntry {
            mount_path: device_name,
            read_bytes_sec: None,
            write_bytes_sec: None,
            read_iops_sec: None,
            write_iops_sec: None,
        };

        for part in parts {
            let (key, val) = part.split_once(':')?;
            match key {
                // BPS: K/M/G suffixes; empty/invalid → fail the whole parse
                "read_bps" => match parse_size_bytes_custom_err(val, |_| ()).map_err(|_| ()) {
                    Ok(Some(v)) => limits.read_bytes_sec = Some(v),
                    _ => return None,
                },
                "write_bps" => match parse_size_bytes_custom_err(val, |_| ()).map_err(|_| ()) {
                    Ok(Some(v)) => limits.write_bytes_sec = Some(v),
                    _ => return None,
                },
                // IOPS: same strict behavior as BPS
                "read_iops" => match parse_size_bytes_custom_err(val, |_| ()).map_err(|_| ()) {
                    Ok(Some(v)) => limits.read_iops_sec = Some(v),
                    _ => return None,
                },
                "write_iops" => match parse_size_bytes_custom_err(val, |_| ()).map_err(|_| ()) {
                    Ok(Some(v)) => limits.write_iops_sec = Some(v),
                    _ => return None,
                },
                _ => return None,
            }
        }
        Some(limits)
    }
}

/// Build the content for the cgroup v2 `io.max` file for the current block device
/// on which the `mount_path` directory is mounted.
///
/// Steps:
/// 1) Parses `/proc/self/mountinfo` to find the entry for the mount point.
/// 2) Extracts the `MAJ:MIN` directly from field[2] of the matching line.
/// 3) Constructs a string like: "MAJ:MIN riops=.. wiops=.. rbps=.. wbps=..\n".
///    Parameters that are `None` are omitted from the string.
pub fn cgroup2_io_max_content(limits: IoMaxEntry) -> Result<String> {
    cgroup2_io_max_content_with_paths(
        &get_proc_root().join("self/mountinfo"),
        Path::new(&limits.mount_path),
        &limits,
    )
}

// -----------------------
// Cgroup v2 metrics parsers
// -----------------------

/// Parsed memory.stat metrics for unified cgroup v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CgroupMemStat {
    pub anon_bytes: u64,
    pub file_bytes: u64,
    pub other_bytes: u64,
}

/// Parsed memory.pressure avg10 for `some` and `full`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CgroupPressureAvg10 {
    pub some: f64,
    pub full: f64,
}

/// Parsed cpu.stat usage in microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CgroupCpuStat {
    pub usage_usec: u64,
}

fn read_file_optional(path: &Path) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::debug!(error=%e, path=%path.display(), "cgroup metric file not available");
            None
        }
    }
}

/// Reads memory.stat and memory.current; computes anon, file and other.
pub fn read_cgroup_mem_stat(dir: &Path) -> CgroupMemStat {
    let mut anon = 0u64;
    let mut file = 0u64;
    if let Some(content) = read_file_optional(&dir.join("memory.stat")) {
        for line in content.lines() {
            let mut it = line.split_whitespace();
            let key = it.next().unwrap_or("");
            let val = it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            match key {
                "anon" => anon = val,
                "file" => file = val,
                _ => {}
            }
        }
    }
    let current = read_file_optional(&dir.join("memory.current"))
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let other = current.saturating_sub(anon.saturating_add(file));
    CgroupMemStat {
        anon_bytes: anon,
        file_bytes: file,
        other_bytes: other,
    }
}

/// Reads memory.pressure and extracts avg10 for `some` and `full`.
pub fn read_cgroup_memory_pressure(dir: &Path) -> CgroupPressureAvg10 {
    let mut some = 0.0f64;
    let mut full = 0.0f64;
    if let Some(content) = read_file_optional(&dir.join("memory.pressure")) {
        for line in content.lines() {
            // line example: "some avg10=0.00 avg60=0.00 avg300=0.00 total=0"
            if line.starts_with("some ") {
                if let Some(v) = extract_avg10(line) {
                    some = v;
                }
            } else if line.starts_with("full ")
                && let Some(v) = extract_avg10(line)
            {
                full = v;
            }
        }
    }
    CgroupPressureAvg10 { some, full }
}

fn extract_avg10(line: &str) -> Option<f64> {
    for token in line.split_whitespace() {
        if let Some(val) = token.strip_prefix("avg10=") {
            return val.parse::<f64>().ok();
        }
    }
    None
}

/// Reads cpu.stat and returns usage_usec.
pub fn read_cgroup_cpu_stat(dir: &Path) -> CgroupCpuStat {
    let mut usage = 0u64;
    if let Some(content) = read_file_optional(&dir.join("cpu.stat")) {
        for line in content.lines() {
            let mut it = line.split_whitespace();
            let key = it.next().unwrap_or("");
            let val = it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            if key == "usage_usec" {
                usage = val;
            }
        }
    }
    CgroupCpuStat { usage_usec: usage }
}

/// Decode octal escape sequences (`\NNN`) used by the kernel in mountinfo paths.
///
/// The kernel encodes space as `\040`, tab as `\011`, newline as `\012`,
/// and backslash as `\134`.
fn decode_mountinfo_field(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let val =
                (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            result.push(val as char);
            i += 4;
        } else {
            result.push(bytes[i] as char);
            i += 1;
        }
    }
    result
}

/// Resolve the major:minor device address for the filesystem mounted at `mount_point`
/// by parsing the kernel-provided mountinfo file.
///
/// `/proc/self/mountinfo` field layout (indices 0-4 are always at fixed positions):
///   0: mount_id  1: parent_id  2: major:minor  3: root  4: mount_point ...
///
/// When multiple mounts exist at the same mount point (stacked mounts), the last
/// entry in the file is the visible (topmost) one.
fn get_device_major_minor(mountinfo_path: &Path, mount_point: &Path) -> Result<String> {
    let content = fs::read_to_string(mountinfo_path)
        .with_context(|| format!("read {}", mountinfo_path.display()))?;
    let target = mount_point.to_string_lossy();
    let mut last_match: Option<String> = None;
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 5 {
            continue;
        }
        let decoded_mount = decode_mountinfo_field(fields[4]);
        if decoded_mount == target.as_ref() {
            last_match = Some(fields[2].to_string());
        }
    }
    last_match.ok_or_else(|| {
        anyhow::anyhow!(
            "mount point not found in mountinfo: {}",
            mount_point.display()
        )
    })
}

fn cgroup2_io_max_content_with_paths(
    mountinfo_path: &Path,
    mount_dir: &Path,
    limits: &IoMaxEntry,
) -> Result<String> {
    let dev = get_device_major_minor(mountinfo_path, mount_dir)?;

    let mut parts: Vec<String> = Vec::new();
    if let Some(v) = limits.read_iops_sec {
        parts.push(format!("riops={}", v));
    }
    if let Some(v) = limits.write_iops_sec {
        parts.push(format!("wiops={}", v));
    }
    if let Some(v) = limits.read_bytes_sec {
        parts.push(format!("rbps={}", v));
    }
    if let Some(v) = limits.write_bytes_sec {
        parts.push(format!("wbps={}", v));
    }

    let tail = parts.join(" ");
    if tail.is_empty() {
        Ok(format!("{}\n", dev))
    } else {
        Ok(format!("{} {}\n", dev, tail))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_str(path: &Path, data: &str) {
        std::fs::write(path, data).unwrap();
    }

    // Realistic mountinfo content simulating a container environment
    const MOUNTINFO_MULTI: &str = "\
1 0 0:1 / / ro,relatime - overlay overlay rw
2 1 0:46 / /proc rw,nosuid,nodev,noexec - proc proc rw
3 1 252:112 / /var/lib/clickhouse ext4 rw,relatime - ext4 /dev/rbd7 rw,stripe=65536
4 1 253:0 / /data ext4 rw,relatime - ext4 /dev/mapper/pg-data rw
5 1 259:1 / /nvme-data ext4 rw,relatime - ext4 /dev/nvme0n1p1 rw
";

    // ---- decode_mountinfo_field tests ----

    #[test]
    fn decode_normal_path() {
        assert_eq!(
            decode_mountinfo_field("/var/lib/clickhouse"),
            "/var/lib/clickhouse"
        );
    }

    #[test]
    fn decode_space() {
        assert_eq!(decode_mountinfo_field(r"/mnt/my\040data"), "/mnt/my data");
    }

    #[test]
    fn decode_backslash() {
        assert_eq!(decode_mountinfo_field(r"/mnt/a\134b"), "/mnt/a\\b");
    }

    #[test]
    fn decode_tab() {
        assert_eq!(decode_mountinfo_field(r"/mnt/a\011b"), "/mnt/a\tb");
    }

    #[test]
    fn decode_multiple_escapes() {
        assert_eq!(decode_mountinfo_field(r"/mnt/a\040b\040c"), "/mnt/a b c");
    }

    #[test]
    fn decode_trailing_backslash() {
        assert_eq!(decode_mountinfo_field(r"/mnt/data\"), r"/mnt/data\");
    }

    #[test]
    fn decode_short_octal() {
        // Only 2 octal digits after backslash — not a valid escape, pass through
        assert_eq!(decode_mountinfo_field(r"/mnt/\04x"), r"/mnt/\04x");
    }

    // ---- get_device_major_minor tests ----

    #[test]
    fn find_rbd_device() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(&mi, MOUNTINFO_MULTI);
        let result = get_device_major_minor(&mi, Path::new("/var/lib/clickhouse")).unwrap();
        assert_eq!(result, "252:112");
    }

    #[test]
    fn find_device_mapper() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(&mi, MOUNTINFO_MULTI);
        let result = get_device_major_minor(&mi, Path::new("/data")).unwrap();
        assert_eq!(result, "253:0");
    }

    #[test]
    fn find_nvme_device() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(&mi, MOUNTINFO_MULTI);
        let result = get_device_major_minor(&mi, Path::new("/nvme-data")).unwrap();
        assert_eq!(result, "259:1");
    }

    #[test]
    fn find_scsi_device() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "10 1 8:1 / /backup ext4 rw,relatime - ext4 /dev/sda1 rw\n",
        );
        let result = get_device_major_minor(&mi, Path::new("/backup")).unwrap();
        assert_eq!(result, "8:1");
    }

    #[test]
    fn error_mount_not_found() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "4 1 253:0 / /data ext4 rw,relatime - ext4 /dev/mapper/pg-data rw\n",
        );
        let err = get_device_major_minor(&mi, Path::new("/nonexistent")).unwrap_err();
        assert!(format!("{}", err).contains("mount point not found in mountinfo"));
    }

    #[test]
    fn last_mount_wins() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "4 1 253:0 / /data ext4 rw - ext4 /dev/mapper/old rw\n\
             7 1 253:5 / /data ext4 rw - ext4 /dev/mapper/new rw\n",
        );
        let result = get_device_major_minor(&mi, Path::new("/data")).unwrap();
        assert_eq!(result, "253:5");
    }

    #[test]
    fn octal_encoded_mount_point() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            r"10 1 8:1 / /mnt/my\040data ext4 rw,relatime - ext4 /dev/sda1 rw",
        );
        let result = get_device_major_minor(&mi, Path::new("/mnt/my data")).unwrap();
        assert_eq!(result, "8:1");
    }

    #[test]
    fn skip_malformed_lines() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "broken line\n4 1 253:0 / /data ext4 rw,relatime - ext4 /dev/mapper/pg-data rw\n",
        );
        let result = get_device_major_minor(&mi, Path::new("/data")).unwrap();
        assert_eq!(result, "253:0");
    }

    #[test]
    fn multiple_mounts_correct_selection() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "4 1 253:0 / /data ext4 rw - ext4 /dev/mapper/pg-data rw\n\
             5 1 253:1 / /pgdata ext4 rw - ext4 /dev/mapper/pg-wal rw\n\
             6 1 8:1 / /backup ext4 rw - ext4 /dev/sda1 rw\n",
        );
        let result = get_device_major_minor(&mi, Path::new("/pgdata")).unwrap();
        assert_eq!(result, "253:1");
    }

    #[test]
    fn with_optional_fields() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        // Optional fields (shared:1 master:2) appear between mount_options and the `-` separator
        write_str(
            &mi,
            "30 1 253:0 / /data rw,relatime shared:1 master:2 - ext4 /dev/mapper/pg-data rw\n",
        );
        let result = get_device_major_minor(&mi, Path::new("/data")).unwrap();
        assert_eq!(result, "253:0");
    }

    // ---- cgroup2_io_max_content_with_paths tests ----

    #[test]
    fn build_io_max_all_limits_rbd() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "3 1 252:112 / /var/lib/clickhouse ext4 rw - ext4 /dev/rbd7 rw\n",
        );
        let limits = IoMaxEntry {
            mount_path: "/var/lib/clickhouse".into(),
            read_bytes_sec: Some(10_000),
            write_bytes_sec: Some(20_000),
            read_iops_sec: Some(30),
            write_iops_sec: Some(40),
        };
        let s = cgroup2_io_max_content_with_paths(&mi, Path::new("/var/lib/clickhouse"), &limits)
            .unwrap();
        assert_eq!(s, "252:112 riops=30 wiops=40 rbps=10000 wbps=20000\n");
    }

    #[test]
    fn build_io_max_all_limits_dm() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "4 1 253:0 / /data ext4 rw - ext4 /dev/mapper/pg-data rw\n",
        );
        let limits = IoMaxEntry {
            mount_path: "/data".into(),
            read_bytes_sec: Some(10_000),
            write_bytes_sec: Some(20_000),
            read_iops_sec: Some(30),
            write_iops_sec: Some(40),
        };
        let s = cgroup2_io_max_content_with_paths(&mi, Path::new("/data"), &limits).unwrap();
        assert_eq!(s, "253:0 riops=30 wiops=40 rbps=10000 wbps=20000\n");
    }

    #[test]
    fn build_io_max_partial_limits() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "3 1 252:112 / /var/lib/clickhouse ext4 rw - ext4 /dev/rbd7 rw\n",
        );
        let limits = IoMaxEntry {
            mount_path: "/var/lib/clickhouse".into(),
            read_bytes_sec: Some(10_000),
            write_bytes_sec: None,
            read_iops_sec: None,
            write_iops_sec: None,
        };
        let s = cgroup2_io_max_content_with_paths(&mi, Path::new("/var/lib/clickhouse"), &limits)
            .unwrap();
        assert_eq!(s, "252:112 rbps=10000\n");
    }

    #[test]
    fn build_io_max_no_limits() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "3 1 252:112 / /var/lib/clickhouse ext4 rw - ext4 /dev/rbd7 rw\n",
        );
        let limits = IoMaxEntry {
            mount_path: "/var/lib/clickhouse".into(),
            read_bytes_sec: None,
            write_bytes_sec: None,
            read_iops_sec: None,
            write_iops_sec: None,
        };
        let s = cgroup2_io_max_content_with_paths(&mi, Path::new("/var/lib/clickhouse"), &limits)
            .unwrap();
        assert_eq!(s, "252:112\n");
    }

    #[test]
    fn error_on_unknown_mount() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(
            &mi,
            "4 1 253:0 / /data ext4 rw - ext4 /dev/mapper/pg-data rw\n",
        );
        let limits = IoMaxEntry {
            mount_path: "/nonexistent".into(),
            read_bytes_sec: Some(100),
            write_bytes_sec: None,
            read_iops_sec: None,
            write_iops_sec: None,
        };
        let err =
            cgroup2_io_max_content_with_paths(&mi, Path::new("/nonexistent"), &limits).unwrap_err();
        assert!(format!("{}", err).contains("mount point not found"));
    }

    // Real-world container mountinfo from a K8s pod (edm-sla z504-0-0)
    const MOUNTINFO_REAL_CONTAINER: &str = "\
18936 18939 0:538 / / rw,relatime - overlay overlay rw,lowerdir=/var/lib/containerd/io.containerd.snapshotter.v1.overlayfs/snapshots/3355/fs
18938 18936 0:1543 / /proc rw,nosuid,nodev,noexec,relatime - proc proc rw
25542 18936 0:1544 / /dev rw,nosuid - tmpfs tmpfs rw,size=65536k,mode=755,inode64
25545 18936 0:1489 / /sys ro,nosuid,nodev,noexec,relatime - sysfs sysfs ro
25546 25545 0:30 / /sys/fs/cgroup rw,nosuid,nodev,noexec,relatime - cgroup2 cgroup rw
25547 18936 0:438 / /run rw,relatime - tmpfs tmpfs rw,size=2097152k,inode64,noswap
25548 18936 252:90 /data /data rw,relatime - ext4 /dev/mapper/csi--lvm3-pg--34571--data--z504--0 rw,stripe=1024
25551 18936 252:90 /chiit /etc/chiit rw,relatime - ext4 /dev/mapper/csi--lvm3-pg--34571--data--z504--0 rw,stripe=1024
25552 18936 252:90 /patroni /etc/patroni rw,relatime - ext4 /dev/mapper/csi--lvm3-pg--34571--data--z504--0 rw,stripe=1024
25553 18936 252:93 /log /var/log rw,relatime - ext4 /dev/mapper/csi--lvm3-pg--34571--log--z504--0 rw,stripe=1024
25554 18936 9:127 /lib/kubelet/pods/f40cd684-a4b3-4bb5-a6b1-c35607d5129b/etc-hosts /etc/hosts rw,noatime - ext4 /dev/md127 rw,stripe=512
25558 18936 0:386 / /var/run/secrets/kubernetes.io/serviceaccount ro,relatime - tmpfs tmpfs rw,size=2097152k,inode64,noswap
";

    #[test]
    fn real_container_find_data_mount() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(&mi, MOUNTINFO_REAL_CONTAINER);
        let result = get_device_major_minor(&mi, Path::new("/data")).unwrap();
        assert_eq!(result, "252:90");
    }

    #[test]
    fn real_container_build_io_max_for_data() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(&mi, MOUNTINFO_REAL_CONTAINER);
        // MaxIO=/data read_bps:157286400 write_bps:157286400 read_iops:5000 write_iops:5000
        let limits = IoMaxEntry {
            mount_path: "/data".into(),
            read_bytes_sec: Some(157_286_400),
            write_bytes_sec: Some(157_286_400),
            read_iops_sec: Some(5000),
            write_iops_sec: Some(5000),
        };
        let s = cgroup2_io_max_content_with_paths(&mi, Path::new("/data"), &limits).unwrap();
        assert_eq!(
            s,
            "252:90 riops=5000 wiops=5000 rbps=157286400 wbps=157286400\n"
        );
    }

    #[test]
    fn real_container_find_var_log_mount() {
        let td = tempdir().unwrap();
        let mi = td.path().join("mountinfo");
        write_str(&mi, MOUNTINFO_REAL_CONTAINER);
        let result = get_device_major_minor(&mi, Path::new("/var/log")).unwrap();
        assert_eq!(result, "252:93");
    }

    // ---- IoMaxEntry::parse tests ----
    #[test]
    fn should_parse_all_fields() {
        let line = "/data read_bps:1024 write_bps:2048 read_iops:100 write_iops:200";
        let got = IoMaxEntry::parse(line).expect("parse");
        assert_eq!(got.mount_path, "/data");
        assert_eq!(got.read_bytes_sec, Some(1024));
        assert_eq!(got.write_bytes_sec, Some(2048));
        assert_eq!(got.read_iops_sec, Some(100));
        assert_eq!(got.write_iops_sec, Some(200));
    }

    #[test]
    fn should_parse_partial_fields_and_preserve_none() {
        let line = "/data write_bps:4096";
        let got = IoMaxEntry::parse(line).expect("parse");
        assert_eq!(got.mount_path, "/data");
        assert_eq!(got.read_bytes_sec, None);
        assert_eq!(got.write_bytes_sec, Some(4096));
        assert_eq!(got.read_iops_sec, None);
        assert_eq!(got.write_iops_sec, None);
    }

    #[test]
    fn should_return_none_on_unknown_key() {
        let line = "/data unknown:10";
        assert!(IoMaxEntry::parse(line).is_none());
    }

    #[test]
    fn should_return_none_on_malformed_pair() {
        let line = "/data read_bps";
        assert!(IoMaxEntry::parse(line).is_none());
    }

    #[test]
    fn should_handle_leading_trailing_whitespace() {
        let line = "   /data   read_bps:1024   write_bps:2048  ";
        let got = IoMaxEntry::parse(line).expect("parse");
        assert_eq!(got.mount_path, "/data");
        assert_eq!(got.read_bytes_sec, Some(1024));
        assert_eq!(got.write_bytes_sec, Some(2048));
    }

    #[test]
    fn should_parse_zero_and_large_values() {
        let line = "/data read_bps:0 write_bps:18446744073709551615";
        let got = IoMaxEntry::parse(line).expect("parse");
        assert_eq!(got.read_bytes_sec, Some(0));
        assert_eq!(got.write_bytes_sec, Some(18446744073709551615));
    }

    #[test]
    fn should_parse_bps_with_suffixes_k_m_g() {
        let line = "/data read_bps:10K write_bps:2M";
        let got = IoMaxEntry::parse(line).expect("parse");
        assert_eq!(got.read_bytes_sec, Some(10 * 1024));
        assert_eq!(got.write_bytes_sec, Some(2 * 1024 * 1024));
    }

    #[test]
    fn should_fail_parse_when_bps_invalid_suffix() {
        let line = "/data read_bps:10X";
        assert!(IoMaxEntry::parse(line).is_none());
        assert!(IoMaxEntry::parse("/data write_bps:10X").is_none());
    }

    #[test]
    fn should_fail_parse_when_bps_empty() {
        assert!(IoMaxEntry::parse("/d read_bps:").is_none());
        assert!(IoMaxEntry::parse("/d write_bps:   ").is_none());
    }

    #[test]
    fn should_parse_iops_with_suffixes_k_m_g() {
        let line = "/data read_iops:10K";
        let got = IoMaxEntry::parse(line).expect("parse");
        assert_eq!(got.read_iops_sec, Some(10 * 1024));
        let line2 = "/data write_iops:2M";
        let got2 = IoMaxEntry::parse(line2).expect("parse");
        assert_eq!(got2.write_iops_sec, Some(2 * 1024 * 1024));
    }

    #[test]
    fn should_fail_parse_when_iops_empty() {
        assert!(IoMaxEntry::parse("/d read_iops:").is_none());
        assert!(IoMaxEntry::parse("/d write_iops:   ").is_none());
    }

    #[test]
    fn should_fail_parse_when_iops_invalid_suffix() {
        assert!(IoMaxEntry::parse("/d read_iops:10X").is_none());
        assert!(IoMaxEntry::parse("/d write_iops:abc").is_none());
    }

    #[test]
    fn should_mix_iops_suffix_with_bps_suffixes_successfully() {
        let line = "/data read_bps:10K write_iops:2M";
        let got = IoMaxEntry::parse(line).expect("parse");
        assert_eq!(got.read_bytes_sec, Some(10 * 1024));
        assert_eq!(got.write_iops_sec, Some(2 * 1024 * 1024));
    }
}
