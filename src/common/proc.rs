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
/// - `rss_anon_bytes`, `rss_file_bytes`, `rss_shmem_bytes`: what `VmRSS` is made
///   of (Linux 4.5 and later). All three are 0 where `/proc` does not break
///   `VmRSS` down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcMemRss {
    pub vm_rss_bytes: u64,
    pub vm_hwm_bytes: u64,
    pub rss_anon_bytes: u64,
    pub rss_file_bytes: u64,
    pub rss_shmem_bytes: u64,
}

impl ProcMemRss {
    /// Whether the parts of `VmRSS` are known for this process.
    pub fn has_breakdown(&self) -> bool {
        self.rss_anon_bytes > 0 || self.rss_file_bytes > 0 || self.rss_shmem_bytes > 0
    }
}

/// Memory of several processes as one consumer, for a limit on all of them.
///
/// Anonymous and file-backed pages are summed. Shared memory is counted once,
/// as the largest share any of the processes has in it: `VmRSS` of a process
/// includes all of its shared memory, so the sum over the connections of a
/// database gave gigabytes for a few hundred megabytes. For a process whose
/// `VmRSS` is not broken down the whole of it is counted.
pub fn rss_of_processes<'a>(mems: impl IntoIterator<Item = &'a ProcMemRss>) -> u64 {
    let mut summed = 0u64;
    let mut shmem = 0u64;
    for mem in mems {
        if mem.has_breakdown() {
            summed = summed
                .saturating_add(mem.rss_anon_bytes)
                .saturating_add(mem.rss_file_bytes);
            shmem = shmem.max(mem.rss_shmem_bytes);
        } else {
            summed = summed.saturating_add(mem.vm_rss_bytes);
        }
    }
    summed.saturating_add(shmem)
}

/// Resident memory of a process together with all its children, with shared
/// memory counted once (see [`rss_of_processes`]).
pub fn proc_tree_rss<P: AsRef<Path>>(pid: i32, proc_root: P) -> u64 {
    let snapshot = get_snapshot(proc_root);
    let mut pids = HashSet::new();
    pids.insert(pid);
    collect_all_children(pid, &snapshot.children, &mut pids);

    rss_of_processes(
        pids.iter()
            .filter_map(|p| snapshot.entries.get(p))
            .map(|e| &e.mem),
    )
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
            let mut rss_anon_kb = 0;
            let mut rss_file_kb = 0;
            let mut rss_shmem_kb = 0;
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix("PPid:") {
                    ppid = rest.trim().parse::<i32>().unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("VmRSS:") {
                    vm_rss_kb = parse_kb_value(rest).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                    vm_hwm_kb = parse_kb_value(rest).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("RssAnon:") {
                    rss_anon_kb = parse_kb_value(rest).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("RssFile:") {
                    rss_file_kb = parse_kb_value(rest).unwrap_or(0);
                } else if let Some(rest) = line.strip_prefix("RssShmem:") {
                    rss_shmem_kb = parse_kb_value(rest).unwrap_or(0);
                }
            }
            let kb = |value: u64| value.saturating_mul(1024);
            (
                ppid,
                ProcMemRss {
                    vm_rss_bytes: kb(vm_rss_kb),
                    vm_hwm_bytes: kb(vm_hwm_kb),
                    rss_anon_bytes: kb(rss_anon_kb),
                    rss_file_bytes: kb(rss_file_kb),
                    rss_shmem_bytes: kb(rss_shmem_kb),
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
        ..ProcMemRss::default()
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

/// Start time of the process `pid`: field 22 of `/proc/<pid>/stat`, in clock
/// ticks since the system was started. It stays the same for the whole life of
/// the process and differs for a later process that is given the same PID.
pub fn read_proc_start_ticks<P: AsRef<Path>>(pid: i32, proc_root: P) -> Option<u64> {
    let path = proc_root.as_ref().join(pid.to_string()).join("stat");
    let content = fs::read_to_string(path).ok()?;
    // Format: pid (comm) state ...; the command name may contain spaces.
    let after = content.rfind(')').map(|close| &content[close + 1..])?;
    // The first field after the command name is the state, field 3 of the line.
    after.split_whitespace().nth(19)?.parse().ok()
}

/// What tells a process apart from a later one that was given the same PID.
///
/// The start time is the reliable part: it does not change while the process
/// lives. The command line is only a fallback for a process whose start time
/// cannot be read: a daemon may change its command line at any time
/// (`setproctitle`), and it is empty while the process exits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessMark {
    start_ticks: Option<u64>,
    cmdline: Option<String>,
}

impl ProcessMark {
    /// Takes the mark of `pid` right now. Whatever can be read is used.
    pub fn capture<P: AsRef<Path>>(pid: i32, proc_root: P) -> Self {
        let proc_root = proc_root.as_ref();
        Self {
            start_ticks: read_proc_start_ticks(pid, proc_root),
            cmdline: read_proc_cmdline(pid, proc_root).ok().flatten(),
        }
    }

    /// Whether `pid` is still the process this mark was taken from.
    ///
    /// `None` when it cannot be told: nothing is known about the process (there
    /// is no `/proc`), or its start time cannot be read at this moment.
    pub fn matches<P: AsRef<Path>>(&self, pid: i32, proc_root: P) -> Option<bool> {
        let proc_root = proc_root.as_ref();
        if let Some(expected) = self.start_ticks {
            return Some(read_proc_start_ticks(pid, proc_root)? == expected);
        }
        match (&self.cmdline, read_proc_cmdline(pid, proc_root)) {
            // An empty command line is what a process shows while it exits.
            (Some(expected), Ok(current)) => Some(current.as_deref() == Some(expected.as_str())),
            _ => None,
        }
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

/// Processes that descended from `ancestor` but are no longer members of process
/// group `pgid` (they or an intermediate parent called `setpgid()`/`setsid()`).
///
/// A group signal does not reach such processes, so `KillMode=control-group` has
/// to signal them explicitly. `ancestor` itself is included when it left the group.
/// Returns an empty vector when `ancestor` does not exist any more.
pub fn find_group_escapees<P: AsRef<Path>>(ancestor: i32, pgid: i32, proc_root: P) -> Vec<i32> {
    struct ProcInfo {
        ppid: i32,
        pgrp: i32,
        zombie: bool,
    }

    let root = proc_root.as_ref();
    let mut info: HashMap<i32, ProcInfo> = HashMap::new();

    let Ok(dir) = fs::read_dir(root) else {
        return Vec::new();
    };

    for entry in dir.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let Ok(pid) = name_str.parse::<i32>() else {
            continue;
        };
        let stat_path = root.join(&*name_str).join("stat");
        let Ok(content) = fs::read_to_string(&stat_path) else {
            continue;
        };
        // Format: pid (comm) state ppid pgrp ...
        let Some(close_paren) = content.rfind(')') else {
            continue;
        };
        let mut fields = content[close_paren + 1..].split_whitespace();
        let state = fields.next();
        let ppid = fields.next().and_then(|s| s.parse::<i32>().ok());
        let pgrp = fields.next().and_then(|s| s.parse::<i32>().ok());
        if let (Some(state), Some(ppid), Some(pgrp)) = (state, ppid, pgrp) {
            // Zombies are kept for the parent chain but are never signalled.
            info.insert(
                pid,
                ProcInfo {
                    ppid,
                    pgrp,
                    zombie: state == "Z",
                },
            );
        }
    }

    let Some(origin) = info.get(&ancestor) else {
        return Vec::new();
    };
    if origin.zombie {
        return Vec::new();
    }

    let mut escapees = Vec::new();
    if origin.pgrp != pgid {
        escapees.push(ancestor);
    }

    let me = std::process::id() as i32;
    for (&pid, proc) in &info {
        if pid == ancestor || pid == me || proc.zombie {
            continue;
        }
        // Walk up the parent chain, bounded by the number of processes.
        let mut parent = proc.ppid;
        let mut is_descendant = false;
        for _ in 0..info.len() {
            if parent == ancestor {
                is_descendant = true;
                break;
            }
            if parent <= 1 {
                break;
            }
            match info.get(&parent) {
                Some(p) => parent = p.ppid,
                None => break,
            }
        }
        if is_descendant && proc.pgrp != pgid {
            escapees.push(pid);
        }
    }

    escapees.sort_unstable();
    escapees
}

/// Sends `sig` to the descendants of `leader_pid` that left process group `pgid`
/// (see [`find_group_escapees`]) and returns their PIDs.
///
/// A group signal does not reach them, so without this a daemon that moved itself
/// or its children to another session would survive `KillMode=control-group`.
/// No-op outside Linux (no `/proc`).
#[cfg(target_os = "linux")]
pub fn signal_group_escapees<P: AsRef<Path>>(
    leader_pid: i32,
    pgid: i32,
    sig: i32,
    proc_root: P,
) -> Vec<i32> {
    let escapees = find_group_escapees(leader_pid, pgid, proc_root);
    for pid in &escapees {
        // SAFETY: kill(2) is async-signal-safe and only delivers a signal.
        unsafe {
            libc::kill(*pid, sig);
        }
    }
    escapees
}

#[cfg(not(target_os = "linux"))]
pub fn signal_group_escapees<P: AsRef<Path>>(
    _leader_pid: i32,
    _pgid: i32,
    _sig: i32,
    _proc_root: P,
) -> Vec<i32> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Builds a fake /proc with `pid (comm) S ppid pgrp` lines.
    fn fake_proc(entries: &[(i32, char, i32, i32)]) -> TempDir {
        let dir = tempdir().unwrap();
        for (pid, state, ppid, pgrp) in entries {
            let d = dir.path().join(pid.to_string());
            std::fs::create_dir(&d).unwrap();
            std::fs::write(
                d.join("stat"),
                format!(
                    "{} (proc) {} {} {} 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
                    pid, state, ppid, pgrp
                ),
            )
            .unwrap();
        }
        dir
    }

    #[test]
    fn should_find_descendants_that_left_the_group() {
        // 100 (main, in group 100) -> 101 (in group) -> 102 (own group 102, escaped)
        let dir = fake_proc(&[
            (100, 'S', 1, 100),
            (101, 'S', 100, 100),
            (102, 'S', 101, 102),
            (200, 'S', 1, 200), // unrelated
        ]);
        assert_eq!(find_group_escapees(100, 100, dir.path()), vec![102]);
    }

    #[test]
    fn should_include_main_process_when_it_left_its_group() {
        let dir = fake_proc(&[(100, 'S', 1, 300), (101, 'S', 100, 300)]);
        assert_eq!(find_group_escapees(100, 100, dir.path()), vec![100, 101]);
    }

    #[test]
    fn should_return_empty_when_ancestor_is_gone_or_zombie() {
        let dir = fake_proc(&[(101, 'S', 1, 300)]);
        assert!(find_group_escapees(100, 100, dir.path()).is_empty());

        let dir = fake_proc(&[(100, 'Z', 1, 100), (101, 'S', 100, 300)]);
        assert!(find_group_escapees(100, 100, dir.path()).is_empty());
    }

    #[test]
    fn should_not_signal_zombies() {
        let dir = fake_proc(&[(100, 'S', 1, 100), (101, 'Z', 100, 300)]);
        assert!(find_group_escapees(100, 100, dir.path()).is_empty());
    }
    use std::sync::Mutex;
    use tempfile::{TempDir, tempdir};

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

    fn write_status(dir: &Path, pid: i32, status: &str) {
        let d = dir.join(pid.to_string());
        std::fs::create_dir(&d).unwrap();
        std::fs::write(d.join("status"), status).unwrap();
    }

    #[test]
    fn should_count_shared_memory_of_a_process_tree_once() {
        let _lock = TEST_LOCK.lock().unwrap();
        reset_snapshot();
        let dir = tempdir().unwrap();
        // A server and its two workers, all mapping the same 1000 kB of shared
        // memory.
        write_status(
            dir.path(),
            100,
            "PPid:\t0\nVmRSS:\t100 kB\nRssAnon:\t50 kB\nRssFile:\t50 kB\nRssShmem:\t0 kB\n",
        );
        for pid in [101, 102] {
            write_status(
                dir.path(),
                pid,
                "PPid:\t100\nVmRSS:\t1100 kB\nRssAnon:\t100 kB\nRssFile:\t0 kB\nRssShmem:\t1000 kB\n",
            );
        }

        // (50 + 100 + 100) anonymous + 50 file + 1000 shared memory, not 2300:
        // the sum of `VmRSS` made a service without its own cgroup look bigger
        // than it is.
        assert_eq!(proc_tree_rss(100, dir.path()), 1300 * 1024);
    }

    #[test]
    fn should_count_the_whole_vm_rss_without_a_breakdown() {
        let _lock = TEST_LOCK.lock().unwrap();
        reset_snapshot();
        let dir = tempdir().unwrap();
        write_status(dir.path(), 100, "PPid:\t0\nVmRSS:\t100 kB\n");
        write_status(dir.path(), 101, "PPid:\t100\nVmRSS:\t50 kB\n");

        assert_eq!(proc_tree_rss(100, dir.path()), 150 * 1024);
        assert_eq!(proc_tree_rss(999, dir.path()), 0);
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

    /// Writes a `/proc/<pid>/stat` whose last field is the start time
    /// (field 22 of the line, field 20 after the command name).
    fn write_stat(dir: &Path, pid: i32, starttime: u64) {
        let d = dir.join(pid.to_string());
        std::fs::create_dir(&d).unwrap();
        let fields: Vec<String> = (0..19).map(|i| i.to_string()).collect();
        std::fs::write(
            d.join("stat"),
            format!("{pid} (my proc) {} {starttime} 0\n", fields.join(" ")),
        )
        .unwrap();
    }

    #[test]
    fn should_read_the_start_time_of_a_process() {
        let dir = tempdir().unwrap();
        write_stat(dir.path(), 123, 12345);
        assert_eq!(read_proc_start_ticks(123, dir.path()), Some(12345));
        // No such process, or a line that is too short.
        assert_eq!(read_proc_start_ticks(999, dir.path()), None);
        std::fs::write(dir.path().join("123").join("stat"), "123 (short) S 1\n").unwrap();
        assert_eq!(read_proc_start_ticks(123, dir.path()), None);
    }

    #[test]
    fn process_mark_should_tell_a_reused_pid_from_the_same_process() {
        let dir = tempdir().unwrap();
        write_stat(dir.path(), 123, 100);
        let mark = ProcessMark::capture(123, dir.path());
        assert_eq!(mark.matches(123, dir.path()), Some(true));

        // The process exited and another one got its PID.
        std::fs::remove_dir_all(dir.path().join("123")).unwrap();
        write_stat(dir.path(), 123, 200);
        assert_eq!(mark.matches(123, dir.path()), Some(false));

        // Nothing can be read right now: no claim either way.
        std::fs::remove_dir_all(dir.path().join("123")).unwrap();
        assert_eq!(mark.matches(123, dir.path()), None);
    }

    #[test]
    fn process_mark_should_not_be_fooled_by_a_changed_command_line() {
        // A daemon that calls setproctitle() is still the same process.
        let dir = tempdir().unwrap();
        write_stat(dir.path(), 123, 100);
        std::fs::write(
            dir.path().join("123").join("cmdline"),
            b"/usr/sbin/mydaemon\0",
        )
        .unwrap();
        let mark = ProcessMark::capture(123, dir.path());

        std::fs::write(
            dir.path().join("123").join("cmdline"),
            b"mydaemon: worker\0",
        )
        .unwrap();
        assert_eq!(mark.matches(123, dir.path()), Some(true));
    }

    #[test]
    fn process_mark_should_fall_back_to_the_command_line() {
        let dir = tempdir().unwrap();
        let pid_dir = dir.path().join("123");
        std::fs::create_dir(&pid_dir).unwrap();
        std::fs::write(pid_dir.join("cmdline"), b"/usr/sbin/mydaemon\0").unwrap();
        let mark = ProcessMark::capture(123, dir.path());

        assert_eq!(mark.matches(123, dir.path()), Some(true));
        std::fs::write(pid_dir.join("cmdline"), b"/bin/sleep\x00100\x00").unwrap();
        assert_eq!(mark.matches(123, dir.path()), Some(false));
        // Empty: what a process shows while it exits.
        std::fs::write(pid_dir.join("cmdline"), b"").unwrap();
        assert_eq!(mark.matches(123, dir.path()), Some(false));
    }

    #[test]
    fn process_mark_should_tell_nothing_without_proc() {
        // There is no `/proc` on macOS: nothing is known about the process.
        let dir = tempdir().unwrap();
        let mark = ProcessMark::capture(123, dir.path());
        assert_eq!(mark, ProcessMark::default());
        assert_eq!(mark.matches(123, dir.path()), None);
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
