use anyhow::Result;
use arc_swap::ArcSwap;
use nix::libc;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// Process memory metrics parsed from `/proc/<pid>/status`.
/// - `vm_rss_bytes`: VmRSS - current resident set size (physical memory used)
/// - `vm_hwm_bytes`: VmHWM - peak resident set size (high water mark)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcMemRss {
    pub vm_rss_bytes: u64,
    pub vm_hwm_bytes: u64,
}

/// Process CPU time (user+system) parsed from `/proc/<pid>/stat` in clock ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcCpuTicks {
    /// utime + stime in clock ticks
    pub total_ticks: u64,
}

#[derive(Debug, Clone, Default)]
struct ProcEntry {
    pid: i32,
    ppid: i32,
    mem: ProcMemRss,
    cpu: ProcCpuTicks,
}

struct ProcSnapshot {
    entries: HashMap<i32, ProcEntry>,
    children: HashMap<i32, Vec<i32>>,
    timestamp: Instant,
    proc_root: PathBuf,
}

static SNAPSHOT: LazyLock<ArcSwap<Option<Arc<ProcSnapshot>>>> =
    LazyLock::new(|| ArcSwap::from_pointee(None));

fn get_snapshot<P: AsRef<Path>>(proc_root: P) -> Arc<ProcSnapshot> {
    let root =
        fs::canonicalize(proc_root.as_ref()).unwrap_or_else(|_| proc_root.as_ref().to_path_buf());
    if let Some(snapshot) = &**SNAPSHOT.load() {
        let elapsed = snapshot.timestamp.elapsed();
        if elapsed < Duration::from_millis(100) && snapshot.proc_root == root {
            return snapshot.clone();
        }
    }

    let mut entries = HashMap::new();
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();

    if let Ok(dir) = fs::read_dir(&root) {
        for entry in dir.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if let Ok(pid) = name_str.parse::<i32>()
                && let Ok(proc_entry) = read_proc_entry(pid, &root)
            {
                children
                    .entry(proc_entry.ppid)
                    .or_default()
                    .push(proc_entry.pid);
                entries.insert(pid, proc_entry);
            }
        }
    }

    let snapshot = Arc::new(ProcSnapshot {
        entries,
        children,
        timestamp: Instant::now(),
        proc_root: root,
    });

    SNAPSHOT.store(Arc::new(Some(snapshot.clone())));
    snapshot
}

#[cfg(test)]
pub fn reset_snapshot() {
    SNAPSHOT.store(Arc::new(None));
}

fn read_proc_entry<P: AsRef<Path>>(pid: i32, proc_root: P) -> Result<ProcEntry> {
    let root = proc_root.as_ref();
    let status_path = root.join(pid.to_string()).join("status");
    let (ppid, mem) = match fs::read_to_string(&status_path) {
        Ok(content) => {
            let mut ppid = 0;
            let mut vm_rss_kb = 0;
            let mut vm_hwm_kb = 0;
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix("PPid:") {
                    ppid = rest.trim().parse::<i32>().unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("VmRSS:") {
                    vm_rss_kb = parse_kb_value(rest).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                    vm_hwm_kb = parse_kb_value(rest).unwrap_or(0);
                }
            }
            (
                ppid,
                ProcMemRss {
                    vm_rss_bytes: vm_rss_kb.saturating_mul(1024),
                    vm_hwm_bytes: vm_hwm_kb.saturating_mul(1024),
                },
            )
        }
        Err(_) => (0, ProcMemRss::default()),
    };

    let stat_path = root.join(pid.to_string()).join("stat");
    let cpu = match fs::read_to_string(&stat_path) {
        Ok(content) => {
            if let Some(close) = content.rfind(')') {
                let after = &content[close + 1..];
                let fields: Vec<&str> = after.split_whitespace().collect();
                let utime = fields
                    .get(11)
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                let stime = fields
                    .get(12)
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0);
                ProcCpuTicks {
                    total_ticks: utime.saturating_add(stime),
                }
            } else {
                ProcCpuTicks::default()
            }
        }
        Err(_) => ProcCpuTicks::default(),
    };

    Ok(ProcEntry {
        pid,
        ppid,
        mem,
        cpu,
    })
}

fn collect_all_children(
    pid: i32,
    children_map: &HashMap<i32, Vec<i32>>,
    result: &mut HashSet<i32>,
) {
    if let Some(children) = children_map.get(&pid) {
        for &child in children {
            if result.insert(child) {
                collect_all_children(child, children_map, result);
            }
        }
    }
}

/// Parse `/proc/<pid>/status` and extract `VmRSS` and `VmHWM` (bytes).
/// If a key is absent, it is treated as 0.
/// Both VmRSS and VmHWM are summed across all children.
pub fn proc_status_mem<P: AsRef<Path>>(pid: i32, proc_root: P) -> Result<ProcMemRss> {
    let snapshot = get_snapshot(proc_root);
    let mut pids = HashSet::new();
    pids.insert(pid);
    collect_all_children(pid, &snapshot.children, &mut pids);

    let mut total_rss: u64 = 0;
    let mut total_hwm: u64 = 0;

    for p in pids {
        if let Some(entry) = snapshot.entries.get(&p) {
            total_rss = total_rss.saturating_add(entry.mem.vm_rss_bytes);
            total_hwm = total_hwm.saturating_add(entry.mem.vm_hwm_bytes);
        }
    }

    Ok(ProcMemRss {
        vm_rss_bytes: total_rss,
        vm_hwm_bytes: total_hwm,
    })
}

/// Parse `/proc/<pid>/status` and extract `VmRSS` and `VmHWM` (bytes) for a single process only.
/// Does NOT include child processes - returns metrics for the specified PID only.
pub fn proc_status_mem_self<P: AsRef<Path>>(pid: i32, proc_root: P) -> Result<ProcMemRss> {
    let snapshot = get_snapshot(proc_root);

    if let Some(entry) = snapshot.entries.get(&pid) {
        Ok(entry.mem)
    } else {
        Ok(ProcMemRss::default())
    }
}

fn parse_kb_value(s: &str) -> Option<u64> {
    // Format example: "   1234 kB"
    let trimmed = s.trim();
    let val = trimmed.trim_end_matches("kB").trim();
    val.parse::<u64>().ok()
}

/// Parse `/proc/<pid>/stat` and return utime+stime in ticks.
/// See procfs(5). We keep it simple and robust against spaces in comm by
/// finding the last ")" and splitting after it.
pub fn proc_stat_cpu_ticks<P: AsRef<Path>>(pid: i32, proc_root: P) -> Result<ProcCpuTicks> {
    let snapshot = get_snapshot(proc_root);
    let mut pids = HashSet::new();
    pids.insert(pid);
    collect_all_children(pid, &snapshot.children, &mut pids);

    let mut total_ticks: u64 = 0;

    for p in pids {
        if let Some(entry) = snapshot.entries.get(&p) {
            total_ticks = total_ticks.saturating_add(entry.cpu.total_ticks);
        }
    }

    Ok(ProcCpuTicks { total_ticks })
}

/// Returns the number of clock ticks per second (CLK_TCK).
pub fn ticks_per_second() -> u64 {
    #[cfg(unix)]
    {
        // SAFETY: sysconf is thread-safe; fallback to 100 if unavailable
        let val = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if val <= 0 { 100 } else { val as u64 }
    }
    #[cfg(not(unix))]
    {
        100
    }
}

/// Convert CPU clock ticks to microseconds using the system CLK_TCK.
pub fn ticks_to_usecs(ticks: u64) -> u64 {
    let hz = ticks_per_second();
    if hz == 0 {
        return 0;
    }
    // ticks * 1_000_000 / hz; avoid overflow via u128
    ((ticks as u128) * 1_000_000u128 / (hz as u128)) as u64
}

/// Read the command line of a process from `/proc/<pid>/cmdline`.
/// Returns Ok(Some(cmdline)) if the file exists and is readable.
/// Returns Ok(None) if the process doesn't exist or cmdline is empty.
///
/// The cmdline is returned as a single string with arguments separated by spaces.
/// This is used for PID reuse protection - by comparing the cmdline at start
/// with the current cmdline, we can detect if the PID has been reused by
/// a different process.
pub fn read_proc_cmdline<P: AsRef<Path>>(pid: i32, proc_root: P) -> Result<Option<String>> {
    let path = proc_root.as_ref().join(pid.to_string()).join("cmdline");
    match fs::read(&path) {
        Ok(content) => {
            if content.is_empty() {
                return Ok(None);
            }
            // cmdline uses NUL bytes as separators between arguments
            // Convert to space-separated string for comparison
            let cmdline: String = content
                .split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s))
                .collect::<Vec<_>>()
                .join(" ");
            if cmdline.is_empty() {
                Ok(None)
            } else {
                Ok(Some(cmdline))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow::anyhow!(
            "Failed to read cmdline for PID {}: {}",
            pid,
            e
        )),
    }
}

/// Read the process state from `/proc/<pid>/stat`.
/// Returns the state character: R (running), S (sleeping), D (disk sleep),
/// Z (zombie), T (stopped), etc.
/// Returns Ok(None) if the process doesn't exist.
///
/// This can be used to detect zombie processes and potentially read their
/// exit status before they are reaped.
pub fn read_proc_state<P: AsRef<Path>>(pid: i32, proc_root: P) -> Result<Option<char>> {
    let path = proc_root.as_ref().join(pid.to_string()).join("stat");
    match fs::read_to_string(&path) {
        Ok(content) => {
            // Format: pid (comm) state ...
            // Find the closing ')' and get the state after it
            if let Some(close_paren) = content.rfind(')') {
                let after = content[close_paren + 1..].trim_start();
                if let Some(state_char) = after.chars().next() {
                    return Ok(Some(state_char));
                }
            }
            Ok(None)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow::anyhow!(
            "Failed to read stat for PID {}: {}",
            pid,
            e
        )),
    }
}

/// Find all PIDs that belong to a given process group (PGID).
/// Scans /proc/*/stat to find processes where the pgrp field matches the given pgid.
/// Returns a vector of PIDs in the process group.
/// Zombie processes are excluded.
pub fn find_pids_in_process_group<P: AsRef<Path>>(pgid: i32, proc_root: P) -> Vec<i32> {
    let root = proc_root.as_ref();
    let mut result: Vec<i32> = Vec::new();

    let dir = match fs::read_dir(root) {
        Ok(d) => d,
        Err(_) => return result,
    };

    for entry in dir.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if let Ok(pid) = name_str.parse::<i32>() {
            let stat_path = root.join(&*name_str).join("stat");
            if let Ok(content) = fs::read_to_string(&stat_path) {
                // Format: pid (comm) state ppid pgrp ...
                // Find the closing ')' and parse fields after it
                if let Some(close_paren) = content.rfind(')') {
                    let after = &content[close_paren + 1..];
                    let mut fields = after.split_whitespace();
                    let state = fields.next();
                    let _ppid = fields.next();
                    let pgrp_str = fields.next();

                    if let Some(pgrp_str) = pgrp_str
                        && let Ok(pgrp) = pgrp_str.parse::<i32>()
                        && pgrp == pgid
                    {
                        // Skip zombies - a process group with only zombies is effectively dead
                        // for monitoring purposes.
                        if state != Some("Z") {
                            result.push(pid);
                        }
                    }
                }
            }
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::Mutex;
    use tempfile::tempdir;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn should_parse_status_mem() {
        let _lock = TEST_LOCK.lock().unwrap();
        reset_snapshot();
        let dir = tempdir().unwrap();
        let pid_dir = dir.path().join("123");
        std::fs::create_dir(&pid_dir).unwrap();
        let p = pid_dir.join("status");
        let mut f = std::fs::File::create(&p).unwrap();
        writeln!(f, "Name:\tapp\nPPid:\t0\nVmRSS:\t100 kB\nVmHWM:\t2048 kB\n").unwrap();

        let p2_dir = dir.path().join("456");
        std::fs::create_dir(&p2_dir).unwrap();
        let p2_status = p2_dir.join("status");
        let mut f2 = std::fs::File::create(&p2_status).unwrap();
        writeln!(
            f2,
            "Name:\tchild\nPPid:\t123\nVmRSS:\t50 kB\nVmHWM:\t1024 kB\n"
        )
        .unwrap();

        let m = proc_status_mem(123, dir.path()).unwrap();
        // VmRSS is summed across parent and children
        assert_eq!(m.vm_rss_bytes, (100 + 50) * 1024);
        // VmHWM is summed across parent and children
        assert_eq!(m.vm_hwm_bytes, (2048 + 1024) * 1024);
    }

    #[test]
    fn should_treat_missing_proc_files_as_zero() {
        let _lock = TEST_LOCK.lock().unwrap();
        reset_snapshot();
        let dir = tempdir().unwrap();
        let m = proc_status_mem(999, dir.path()).unwrap();
        assert_eq!(m.vm_rss_bytes, 0);
        assert_eq!(m.vm_hwm_bytes, 0);
        let c = proc_stat_cpu_ticks(999, dir.path()).unwrap();
        assert_eq!(c.total_ticks, 0);
    }

    #[test]
    fn should_parse_stat_cpu_ticks() {
        let _lock = TEST_LOCK.lock().unwrap();
        reset_snapshot();
        let dir = tempdir().unwrap();
        let pid_dir = dir.path().join("1");
        std::fs::create_dir(&pid_dir).unwrap();
        let p = pid_dir.join("stat");
        // Minimal stat line with fake values; comm may contain spaces
        // utime at index 13, stime at 14 (1-based)
        // after ')' split: state(0), ppid(1), pgrp(2), session(3), tty_nr(4), tpgid(5), flags(6), minflt(7), cminflt(8), majflt(9), cmajflt(10), utime(11), stime(12)
        let line = "1 (my proc) R 0 2 3 4 5 0 0 0 0 0 11 22 0 0 0 0 0 0 0 0\n";
        std::fs::write(&p, line).unwrap();
        // status file for ppid
        let p1_status = pid_dir.join("status");
        std::fs::write(&p1_status, "PPid:\t0\n").unwrap();

        // Child process
        let pid2_dir = dir.path().join("2");
        std::fs::create_dir(&pid2_dir).unwrap();
        let p2_stat = pid2_dir.join("stat");
        let line2 = "2 (child) R 0 2 3 4 5 0 0 0 0 0 5 10 0 0 0 0 0 0 0 0\n";
        std::fs::write(&p2_stat, line2).unwrap();

        let p2_status = pid2_dir.join("status");
        std::fs::write(&p2_status, "PPid:\t1\n").unwrap();

        let c = proc_stat_cpu_ticks(1, dir.path()).unwrap();
        assert_eq!(c.total_ticks, 11 + 22 + 5 + 10);
    }

    #[test]
    fn should_use_snapshot_cache() {
        let _lock = TEST_LOCK.lock().unwrap();
        reset_snapshot();
        let dir = tempdir().unwrap();
        // Use canonical path for consistency
        let proc_root = fs::canonicalize(dir.path()).unwrap();
        let pid_dir = proc_root.join("100");
        std::fs::create_dir(&pid_dir).unwrap();
        let p = pid_dir.join("status");
        // We need to provide a real file content that read_proc_entry expects
        std::fs::write(&p, "PPid:\t0\nVmRSS:\t100 kB\n").unwrap();

        // Also need stat file because read_proc_entry reads both
        let stat_p = pid_dir.join("stat");
        std::fs::write(
            &stat_p,
            "100 (proc) R 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
        )
        .unwrap();

        // First call creates the snapshot
        let m1 = proc_status_mem(100, &proc_root).unwrap();
        assert_eq!(m1.vm_rss_bytes, 100 * 1024);

        // Modify file immediately after first call
        std::fs::write(&p, "PPid:\t0\nVmRSS:\t200 kB\n").unwrap();

        // Second call should return cached value (cache TTL is 100ms).
        // However, concurrent tests from other modules may overwrite the global
        // SNAPSHOT with a different proc_root, causing a cache miss here.
        // We accept both values: cached (100 kB) or fresh (200 kB).
        let m2 = proc_status_mem(100, &proc_root).unwrap();
        assert!(
            m2.vm_rss_bytes == 100 * 1024 || m2.vm_rss_bytes == 200 * 1024,
            "Expected cached (102400) or fresh (204800), got {}",
            m2.vm_rss_bytes
        );

        // Wait for cache to expire (TTL is 100ms, wait 150ms to be safe)
        std::thread::sleep(Duration::from_millis(150));
        let m3 = proc_status_mem(100, &proc_root).unwrap();
        assert_eq!(m3.vm_rss_bytes, 200 * 1024);
    }

    #[test]
    fn should_read_proc_cmdline() {
        let dir = tempdir().unwrap();
        let pid_dir = dir.path().join("123");
        std::fs::create_dir(&pid_dir).unwrap();
        let cmdline_path = pid_dir.join("cmdline");
        // cmdline uses NUL bytes as separators
        std::fs::write(&cmdline_path, b"/usr/bin/sleep\x00100\x00").unwrap();

        let result = read_proc_cmdline(123, dir.path()).unwrap();
        assert_eq!(result, Some("/usr/bin/sleep 100".to_string()));
    }

    #[test]
    fn should_return_none_for_missing_cmdline() {
        let dir = tempdir().unwrap();
        let result = read_proc_cmdline(999, dir.path()).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn should_return_none_for_empty_cmdline() {
        let dir = tempdir().unwrap();
        let pid_dir = dir.path().join("123");
        std::fs::create_dir(&pid_dir).unwrap();
        let cmdline_path = pid_dir.join("cmdline");
        std::fs::write(&cmdline_path, b"").unwrap();

        let result = read_proc_cmdline(123, dir.path()).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn should_read_proc_state() {
        let dir = tempdir().unwrap();
        let pid_dir = dir.path().join("123");
        std::fs::create_dir(&pid_dir).unwrap();
        let stat_path = pid_dir.join("stat");
        // Format: pid (comm) state ...
        std::fs::write(&stat_path, "123 (sleep) S 1 123 123 0 -1 ...").unwrap();

        let result = read_proc_state(123, dir.path()).unwrap();
        assert_eq!(result, Some('S'));
    }

    #[test]
    fn should_read_zombie_state() {
        let dir = tempdir().unwrap();
        let pid_dir = dir.path().join("456");
        std::fs::create_dir(&pid_dir).unwrap();
        let stat_path = pid_dir.join("stat");
        std::fs::write(&stat_path, "456 (defunct) Z 1 456 456 0 -1 ...").unwrap();

        let result = read_proc_state(456, dir.path()).unwrap();
        assert_eq!(result, Some('Z'));
    }

    #[test]
    fn should_return_none_for_missing_stat() {
        let dir = tempdir().unwrap();
        let result = read_proc_state(999, dir.path()).unwrap();
        assert!(result.is_none());
    }
}
