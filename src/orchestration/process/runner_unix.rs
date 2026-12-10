//! Implements process spawning, waiting, signal delivery
//! both to a single PID and to a process group (PGID), and
//! non-blocking zombie reaping via `waitpid(WNOHANG)`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::CString;
use std::io;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};

use anyhow::Result;
use tokio::io::AsyncRead;
use tokio::process::{Child, Command};
use tracing::instrument;
use tracing::{debug, error, info, warn};

#[cfg(target_os = "linux")]
use crate::common::capabilities::capabilities_to_drop;
use crate::pre_exec_error;

use crate::orchestration::process::runner::{
    ChildHandle, ExitStatus, ProcessError, ProcessRunner, ProcessSignal, SpawnSpec, StdioMode,
};

#[cfg(unix)]
use {
    nix::libc,
    nix::sys::signal::{Signal, kill},
    nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid},
    nix::unistd::Pid,
};

#[cfg(all(target_os = "linux", unix))]
use crate::common::proc::signal_group_escapees;

fn map_stdio(mode: StdioMode) -> Stdio {
    match mode {
        StdioMode::Piped => Stdio::piped(),
        StdioMode::Inherit => Stdio::inherit(),
        StdioMode::Null => Stdio::null(),
    }
}

#[cfg(unix)]
fn map_signal(sig: ProcessSignal) -> Signal {
    match sig {
        ProcessSignal::Term => Signal::SIGTERM,
        ProcessSignal::Kill => Signal::SIGKILL,
        ProcessSignal::Int => Signal::SIGINT,
        ProcessSignal::Hup => Signal::SIGHUP,
    }
}

#[cfg(unix)]
fn to_exit_status_unix(status: std::process::ExitStatus) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus {
        code: status.code(),
        signal: status.signal(),
    }
}

#[cfg(unix)]
fn nix_error_to_io(err: nix::Error) -> io::Error {
    // In this nix version there is no generic access to errno from nix::Error,
    // so we fall back to string representation for io::Error.
    io::Error::other(err.to_string())
}

#[cfg(unix)]
fn errno_to_io(errno: nix::errno::Errno) -> io::Error {
    io::Error::from_raw_os_error(errno as i32)
}

/// Coordinates the periodic zombie reaper with code that waits for a specific child.
///
/// `reap_zombies()` calls `waitpid(-1)`, which can collect a child that still has
/// an owner waiting for it; the owner's own `waitpid(pid)` then fails with `ECHILD`
/// and the exit status would be lost (breaking restart policies and exit codes).
/// To prevent that, the reaper records the status of every registered PID, and the
/// owner claims it with [`ReaperRegistry::take_status`] or
/// [`ReaperRegistry::reap_or_take`].
#[derive(Default)]
pub struct ReaperRegistry {
    state: Mutex<ReaperState>,
}

#[derive(Default)]
struct ReaperState {
    /// PIDs whose exit status will be requested by an owner.
    owned: HashSet<i32>,
    /// Statuses collected by the reaper and not yet claimed by the owner.
    collected: HashMap<i32, ExitStatus>,
}

static GLOBAL_REAPER: LazyLock<ReaperRegistry> = LazyLock::new(ReaperRegistry::default);

fn wait_status_to_exit(status: &WaitStatus) -> Option<(i32, ExitStatus)> {
    match status {
        WaitStatus::Exited(pid, code) => Some((
            pid.as_raw(),
            ExitStatus {
                code: Some(*code),
                signal: None,
            },
        )),
        WaitStatus::Signaled(pid, sig, _core) => Some((
            pid.as_raw(),
            ExitStatus {
                code: None,
                signal: Some(*sig as i32),
            },
        )),
        _ => None,
    }
}

impl ReaperRegistry {
    /// Registry shared by the supervisor's zombie reaper and every process started
    /// through [`RealProcessRunner`].
    pub fn global() -> &'static ReaperRegistry {
        &GLOBAL_REAPER
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ReaperState> {
        // The critical section cannot leave the state inconsistent, so a lock
        // poisoned by an unrelated panic is still safe to use.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `spawn` with the reaper kept off until it has returned.
    ///
    /// A child whose program cannot be run exits at once, and the spawn call
    /// itself waits for it. Collected by the reaper in between, that wait fails
    /// in the standard library, with a panic: the task that started the process
    /// died, the service never learned that the start had failed and stayed in
    /// `Starting` for good.
    pub(crate) fn spawn_undisturbed<T>(&self, spawn: impl FnOnce() -> T) -> T {
        let _spawning = self.lock();
        spawn()
    }

    /// Announces that the exit status of `pid` will be requested later.
    pub fn register(&self, pid: i32) {
        self.lock().owned.insert(pid);
    }

    /// Releases `pid`: its exit status is no longer needed.
    pub fn unregister(&self, pid: i32) {
        let mut st = self.lock();
        st.owned.remove(&pid);
        st.collected.remove(&pid);
    }

    /// Claims the status of `pid` when the reaper has already collected it.
    pub fn take_status(&self, pid: i32) -> Option<ExitStatus> {
        let mut st = self.lock();
        st.owned.remove(&pid);
        st.collected.remove(&pid)
    }

    /// Non-blocking wait for one child: returns its status when `pid` is a child of
    /// this process and has exited (reaping it), or when the reaper collected it
    /// earlier. Returns `None` while the process is still running.
    pub fn reap_or_take(&self, pid: i32) -> Option<ExitStatus> {
        let mut st = self.lock();
        st.owned.remove(&pid);
        if let Some(status) = st.collected.remove(&pid) {
            return Some(status);
        }
        let status = Self::reap_and_record(&mut st, pid);
        st.collected.remove(&pid);
        status
    }

    /// `waitpid(pid, WNOHANG)`. When `pid` has exited and is registered, its
    /// status is recorded so that an owner that later sees `ECHILD` can claim it.
    fn reap_and_record(st: &mut ReaperState, pid: i32) -> Option<ExitStatus> {
        let status = waitpid(Pid::from_raw(pid), Some(WaitPidFlag::WNOHANG)).ok()?;
        let (reaped_pid, status) = wait_status_to_exit(&status)?;
        if st.owned.contains(&reaped_pid) {
            st.collected.insert(reaped_pid, status);
        }
        Some(status)
    }

    /// Reaps every child of this process that has exited (non-blocking) and
    /// remembers the statuses of registered PIDs for their owners.
    pub fn reap_zombies(&self) -> Result<Vec<(i32, ExitStatus)>> {
        let mut reaped = Vec::new();
        // The lock is held for the whole loop so that an owner observing ECHILD
        // always finds the recorded status when it acquires the lock afterwards.
        let mut st = self.lock();
        loop {
            let collected = match waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
                Ok(WaitStatus::StillAlive) => break,
                // Stopped/Continued are reported for completeness; they are not exits.
                Ok(status) => match wait_status_to_exit(&status) {
                    Some(collected) => collected,
                    None => continue,
                },
                Err(nix::errno::Errno::ECHILD) => break, // no children
                Err(e) => {
                    return Err(ProcessError::ReapFailed {
                        source: errno_to_io(e),
                    }
                    .into());
                }
            };
            let (pid, status) = collected;
            if st.owned.contains(&pid) {
                st.collected.insert(pid, status);
            }
            reaped.push((pid, status));
        }
        if !reaped.is_empty() {
            debug!(count = reaped.len(), "reaped zombies");
        }
        Ok(reaped)
    }
}

/// Production child handle for Unix.
pub struct RealChildHandle {
    child: Option<Child>,
    pid: i32,
    new_process_group: bool,
    stdout_taken: bool,
    stderr_taken: bool,
    is_clone: bool,
}

impl RealChildHandle {
    fn new(child: Child, pid: i32, new_process_group: bool) -> Self {
        Self {
            child: Some(child),
            pid,
            new_process_group,
            stdout_taken: false,
            stderr_taken: false,
            is_clone: false,
        }
    }
}

impl ChildHandle for RealChildHandle {
    fn clone_box(&self) -> Box<dyn ChildHandle> {
        Box::new(Self {
            child: None, // Clone does not have ownership of the child process handle for waiting
            pid: self.pid,
            new_process_group: self.new_process_group,
            stdout_taken: true, // Cannot take pipes from a clone
            stderr_taken: true,
            is_clone: true,
        })
    }

    #[instrument(skip(self))]
    fn pid(&self) -> i32 {
        self.pid
    }

    #[instrument(skip(self))]
    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>> {
        if self.stdout_taken {
            return None;
        }
        let res: Option<Box<dyn AsyncRead + Unpin + Send>> =
            match self.child.as_mut().and_then(|c| c.stdout.take()) {
                Some(stdout) => {
                    self.stdout_taken = true;
                    Some(Box::new(stdout))
                }
                None => None,
            };
        debug!(pid = self.pid, success = res.is_some(), "take_stdout");
        res
    }

    #[instrument(skip(self))]
    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>> {
        if self.stderr_taken {
            return None;
        }
        let res: Option<Box<dyn AsyncRead + Unpin + Send>> =
            match self.child.as_mut().and_then(|c| c.stderr.take()) {
                Some(stderr) => {
                    self.stderr_taken = true;
                    Some(Box::new(stderr))
                }
                None => None,
            };
        debug!(pid = self.pid, success = res.is_some(), "take_stderr");
        res
    }

    fn wait<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn core::future::Future<Output = Result<ExitStatus>> + Send + 'a>> {
        Box::pin(async move {
            let child = self.child.as_mut().ok_or_else(|| {
                anyhow::anyhow!("Cannot wait on a cloned RealChildHandle (no ownership)")
            })?;
            // Perform wait with awareness that the process might be reaped by the supervisor
            // while we are waiting here.
            let res = child.wait().await;
            match res {
                Ok(status) => {
                    GLOBAL_REAPER.unregister(self.pid);
                    let status = to_exit_status_unix(status);
                    info!(pid = self.pid, code = ?status.code, signal = ?status.signal, "child exited");
                    Ok(status)
                }
                Err(e) if e.raw_os_error() == Some(libc::ECHILD) => {
                    // The periodic zombie reaper (waitpid(-1)) collected this child
                    // before tokio could. Its status was recorded at that moment.
                    match GLOBAL_REAPER.take_status(self.pid) {
                        Some(status) => {
                            info!(
                                pid = self.pid,
                                code = ?status.code,
                                signal = ?status.signal,
                                "child exited (exit status recovered from zombie reaper)"
                            );
                            Ok(status)
                        }
                        None => {
                            warn!(
                                pid = self.pid,
                                "child was reaped elsewhere; its exit status is unknown"
                            );
                            Ok(ExitStatus {
                                code: None,
                                signal: None,
                            })
                        }
                    }
                }
                Err(e) => {
                    error!(pid = self.pid, error=%e, "wait failed");
                    Err(ProcessError::WaitFailed { source: e }.into())
                }
            }
        })
    }

    fn signal(&self, sig: ProcessSignal) -> Result<()> {
        let pid = self.pid;
        let sig_num = map_signal(sig);

        // Use kill with awareness of the current process and group
        match kill(Pid::from_raw(pid), sig_num) {
            Ok(_) => Ok(()),
            Err(nix::errno::Errno::ESRCH) => {
                info!(pid, "signal failed: process not found (ESRCH)");
                Ok(())
            }
            Err(e) => {
                error!(pid, error=%e, "signal failed");
                Err(ProcessError::SignalFailed {
                    source: nix_error_to_io(e),
                }
                .into())
            }
        }
    }

    fn signal_group(&self, sig: ProcessSignal) -> Result<()> {
        let sig_num = map_signal(sig);
        if self.new_process_group {
            // Negative PID means PGID in POSIX.
            let pgid = -self.pid;
            info!(
                pid = self.pid,
                pgid,
                ?sig,
                ?sig_num,
                "sending signal to process group"
            );
            // Descendants that moved to another session/process group are not
            // reached by the group signal; signal them explicitly.
            #[cfg(target_os = "linux")]
            {
                let escapees = signal_group_escapees(
                    self.pid,
                    self.pid,
                    sig_num as i32,
                    crate::common::env::get_proc_root(),
                );
                if !escapees.is_empty() {
                    info!(pid = self.pid, pids = ?escapees, "signalling processes that left the group");
                }
            }
            match kill(Pid::from_raw(pgid), sig_num) {
                Ok(_) => Ok(()),
                Err(nix::errno::Errno::ESRCH) => {
                    info!(pgid, "signal group failed: group not found (ESRCH)");
                    Ok(())
                }
                Err(nix::errno::Errno::EPERM) => {
                    warn!(pgid, "signal group failed: permission denied (EPERM)");
                    Ok(())
                }
                Err(e) => Err(ProcessError::SignalFailed {
                    source: nix_error_to_io(e),
                }
                .into()),
            }
        } else {
            self.signal(sig)?;
            Ok(())
        }
    }

    fn forget(&mut self) {
        if let Some(child) = self.child.take() {
            // Disconnect from the child process without killing it.
            // drop(child) closes internal handles (pidfd, signal reaper)
            // but does NOT kill the process (kill_on_drop defaults to false).
            info!(pid = self.pid, "forgetting child process (letting it run)");
            drop(child);
        }
    }
}

/// OS abstraction for Unix: spawn + reaping
#[derive(Default, Debug, Clone)]
pub struct RealProcessRunner;

impl RealProcessRunner {
    pub fn new() -> Self {
        Self
    }
}

impl ProcessRunner for RealProcessRunner {
    #[instrument(skip(self, spec), fields(argv0 = %spec.argv.first().map(String::as_str).unwrap_or(""), new_pgid = spec.new_process_group))]
    fn spawn(&self, spec: SpawnSpec) -> Result<Box<dyn ChildHandle>> {
        if spec.argv.is_empty() {
            return Err(ProcessError::InvalidSpec {
                reason: "argv must not be empty".into(),
            }
            .into());
        }

        let mut cmd = Command::new(&spec.argv[0]);
        if spec.argv.len() > 1 {
            cmd.args(&spec.argv[1..]);
        }

        // Environment
        if !spec.env.is_empty() {
            let envs: BTreeMap<String, String> = spec.env.clone();
            cmd.envs(envs);
        }

        // Working directory: will be set inside pre_exec after setuid/setgid
        // to ensure directory access is checked with the target user's permissions
        if let Some(ref dir) = spec.working_directory {
            debug!(cwd = %dir.display(), "working_directory will be set in pre_exec");
        }

        // stdio
        cmd.stdin(Stdio::null());
        debug!(stdout = ?spec.stdout, stderr = ?spec.stderr, "configure stdio");
        cmd.stdout(map_stdio(spec.stdout));
        cmd.stderr(map_stdio(spec.stderr));

        // pre_exec: apply Unix settings (pgid, rlimit, nice, gid/uid, caps)
        // IMPORTANT: runr may not be PID 1 (daemon may be started manually),
        // so child processes must be guaranteed to die with us.
        // On Linux we set PR_SET_PDEATHSIG = SIGKILL so the kernel sends
        // SIGKILL to the child when its parent (runr) dies, regardless of
        // who PID 1 is in the system.
        unsafe {
            let new_pgid = spec.new_process_group;
            let limit_nofile = spec.limit_nofile;
            let nice_val = spec.nice;
            let uid = spec.user;
            let gid = spec.group;
            #[cfg(target_os = "linux")]
            let caps_to_drop: Vec<u32> = capabilities_to_drop(&spec.capability_bounding_set)
                .map_err(|reason| ProcessError::InvalidSpec { reason })?;
            #[cfg(not(target_os = "linux"))]
            let _caps = spec.capability_bounding_set.clone();
            let cgroup_pids_file = spec.cgroup_pids_file.clone();
            #[cfg(target_os = "linux")]
            let detached = spec.detached;
            #[cfg(not(target_os = "linux"))]
            let _detached = spec.detached;
            // Convert working_directory to CString for use in pre_exec (after setuid/setgid)
            let working_directory_cstr: Option<CString> =
                spec.working_directory.as_ref().and_then(|p| {
                    use std::os::unix::ffi::OsStrExt;
                    CString::new(p.as_os_str().as_bytes()).ok()
                });
            // Check if we are PID 1 before entering pre_exec (can't call external functions there)
            cmd.pre_exec(move || {
                // 0) Write PID to cgroup.procs if requested
                if let Some(ref pids_file) = cgroup_pids_file {
                    let pid = nix::unistd::getpid();
                    let to_write = format!("{}\n", pid.as_raw());
                    if let Err(e) = std::fs::write(pids_file, to_write) {
                        return Err(pre_exec_error!(
                            format!("Failed to write PID to cgroup file {:?}", pids_file),
                            e
                        ));
                    }
                }

                // 1) Session/process group isolation
                #[cfg(target_os = "linux")]
                if detached {
                    // Create new session for full autonomy (includes new process group,
                    // detaches from controlling terminal). This makes the process
                    // completely independent from the parent's session.
                    if libc::setsid() == -1 {
                        return Err(pre_exec_error!(
                            "Failed to create new session (setsid)",
                            io::Error::last_os_error()
                        ));
                    }
                } else if new_pgid {
                    // Just new process group for regular supervised services
                    if libc::setpgid(0, 0) != 0 {
                        return Err(pre_exec_error!(
                            "Failed to create new process group (setpgid)",
                            io::Error::last_os_error()
                        ));
                    }
                }
                #[cfg(not(target_os = "linux"))]
                if new_pgid && libc::setpgid(0, 0) != 0 {
                    return Err(pre_exec_error!(
                        "Failed to create new process group (setpgid)",
                        io::Error::last_os_error()
                    ));
                }

                // 2) RLIMIT_NOFILE
                if let Some(nofile) = limit_nofile {
                    let mut cur: libc::rlimit = libc::rlimit {
                        rlim_cur: 0,
                        rlim_max: 0,
                    };
                    if libc::getrlimit(libc::RLIMIT_NOFILE, &mut cur as *mut _) != 0 {
                        return Err(pre_exec_error!(
                            "Failed to get RLIMIT_NOFILE (getrlimit)",
                            io::Error::last_os_error()
                        ));
                    }
                    let desired = nofile as libc::rlim_t;
                    let new_soft = desired;
                    let new_hard = if desired > cur.rlim_max {
                        desired
                    } else {
                        cur.rlim_max
                    };
                    let new_lim = libc::rlimit {
                        rlim_cur: new_soft,
                        rlim_max: new_hard,
                    };
                    if libc::setrlimit(libc::RLIMIT_NOFILE, &new_lim as *const _) != 0 {
                        return Err(pre_exec_error!(
                            format!("Failed to set RLIMIT_NOFILE to {} (setrlimit)", nofile),
                            io::Error::last_os_error()
                        ));
                    }
                }

                // 3) nice/priority (raising priority without root may be rejected)
                if let Some(n) = nice_val
                    && libc::setpriority(libc::PRIO_PROCESS, 0, n) != 0
                {
                    return Err(pre_exec_error!(
                        format!("Failed to set process priority/nice to {} (setpriority)", n),
                        io::Error::last_os_error()
                    ));
                }

                // 4) Capability bounding set (Linux only): keep only the capabilities
                //    listed in CapabilityBoundingSet=, drop everything else.
                //    Same meaning as systemd: the listed capabilities are the ones to KEEP.
                #[cfg(target_os = "linux")]
                for cap in caps_to_drop.iter().copied() {
                    if libc::prctl(libc::PR_CAPBSET_DROP, cap as libc::c_ulong, 0, 0, 0) != 0 {
                        return Err(pre_exec_error!(
                            format!(
                                "Failed to drop capability {} from bounding set (prctl PR_CAPBSET_DROP)",
                                cap
                            ),
                            io::Error::last_os_error()
                        ));
                    }
                }

                // 5) Drop privileges: set GID first, then UID
                if let Some(g) = gid
                    && libc::setgid(g as libc::gid_t) != 0
                {
                    return Err(pre_exec_error!(
                        format!("Failed to set GID to {} (setgid)", g),
                        io::Error::last_os_error()
                    ));
                }
                if let Some(u) = uid
                    && libc::setuid(u as libc::uid_t) != 0
                {
                    return Err(pre_exec_error!(
                        format!("Failed to set UID to {} (setuid)", u),
                        io::Error::last_os_error()
                    ));
                }

                // 6) Change working directory AFTER setuid/setgid
                // This ensures directory access is checked with the target user's permissions
                if let Some(ref cwd) = working_directory_cstr
                    && libc::chdir(cwd.as_ptr()) != 0
                {
                    return Err(pre_exec_error!(
                        format!("Failed to chdir to {:?}", cwd),
                        io::Error::last_os_error()
                    ));
                }

                // Linux: ensure notifying/killing the child when parent dies
                // Skip for detached processes (background on demand services)
                // Skip for PID 1 (init process never dies, and prctl may return EINVAL)
                #[cfg(target_os = "linux")]
                if !detached && !crate::cgroup::pid1::is_pid_one() {
                    // Use SIGTERM for graceful cleanup; escalation is handled by supervisor
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(pre_exec_error!(
                            "Failed to set parent death signal (prctl PR_SET_PDEATHSIG)",
                            io::Error::last_os_error()
                        ));
                    }
                }

                Ok(())
            });
        }

        let command = spec.argv[0].clone();

        // Log all spawn parameters BEFORE attempting spawn for debugging
        debug!(
            argv = ?spec.argv,
            cwd = ?spec.working_directory,
            uid = ?spec.user,
            gid = ?spec.group,
            nice = ?spec.nice,
            nofile = ?spec.limit_nofile,
            new_pgid = spec.new_process_group,
            detached = spec.detached,
            caps = ?spec.capability_bounding_set,
            cgroup = ?spec.cgroup_pids_file,
            "attempting to spawn process"
        );

        let child = GLOBAL_REAPER
            .spawn_undisturbed(|| cmd.spawn())
            .map_err(|e| {
                // Log detailed error with all parameters for debugging
                error!(
                    command = %command,
                    argv = ?spec.argv,
                    cwd = ?spec.working_directory,
                    uid = ?spec.user,
                    gid = ?spec.group,
                    nice = ?spec.nice,
                    nofile = ?spec.limit_nofile,
                    new_pgid = spec.new_process_group,
                    detached = spec.detached,
                    caps = ?spec.capability_bounding_set,
                    cgroup = ?spec.cgroup_pids_file,
                    error = %e,
                    "spawn failed"
                );
                ProcessError::SpawnFailed {
                    command: command.clone(),
                    source: e,
                }
            })?;
        let pid_u32 = child.id().ok_or_else(|| ProcessError::SpawnFailed {
            command: command.clone(),
            source: io::Error::other("child id is none"),
        })?;
        let pid: i32 = pid_u32.try_into().map_err(|_| ProcessError::SpawnFailed {
            command: command.clone(),
            source: io::Error::other(format!("pid does not fit in i32: {}", pid_u32)),
        })?;

        info!(pid, argv = ?spec.argv, uid = ?spec.user, gid = ?spec.group, nice = ?spec.nice, nofile = ?spec.limit_nofile, caps = spec.capability_bounding_set.len(), "spawned child");
        // From now on the exit status of this child matters: ask the zombie
        // reaper to remember it if the reaper collects the child first.
        GLOBAL_REAPER.register(pid);
        Ok(Box::new(RelChildHandleAdapter::new(
            child,
            pid,
            spec.new_process_group,
        )))
    }

    #[instrument(skip(self))]
    fn reap_zombies(&self) -> Result<Vec<(i32, ExitStatus)>> {
        GLOBAL_REAPER.reap_zombies()
    }
}

// Small adapter: use RealChildHandle directly.
type RelChildHandleAdapter = RealChildHandle;

impl Drop for RealChildHandle {
    fn drop(&mut self) {
        if !self.is_clone {
            GLOBAL_REAPER.unregister(self.pid);
            if let Some(child) = self.child.take() {
                // tokio Child with kill_on_drop=false (default) does NOT kill
                // the process on drop — it only closes internal handles (pidfd,
                // signal reaper). Previously std::mem::forget was used here,
                // which leaked pidfd created by tokio >= 1.36 via pidfd_open().
                info!(
                    pid = self.pid,
                    "dropping RealChildHandle (owner), letting child run"
                );
                drop(child);
            }
        } else {
            debug!(pid = self.pid, "dropping RealChildHandle (clone)");
        }
    }
}

#[cfg(test)]
mod reaper_tests {
    use super::*;

    fn spec_of(argv: &[&str]) -> SpawnSpec {
        SpawnSpec {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            working_directory: None,
            env: BTreeMap::new(),
            new_process_group: true,
            stdout: StdioMode::Null,
            stderr: StdioMode::Null,
            user: None,
            group: None,
            limit_nofile: None,
            nice: None,
            capability_bounding_set: vec![],
            cgroup_pids_file: None,
            detached: false,
        }
    }

    async fn wait_until_reaped(pid: i32, registry: &ReaperRegistry) -> ExitStatus {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            {
                let mut st = registry.lock();
                if let Some(status) = ReaperRegistry::reap_and_record(&mut st, pid) {
                    return status;
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "child {pid} was not reaped in time"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn wait_recovers_exit_code_collected_by_zombie_reaper() {
        let runner = RealProcessRunner::new();
        let mut child = runner.spawn(spec_of(&["/bin/sh", "-c", "exit 7"])).unwrap();
        let pid = child.pid();

        // The periodic zombie reaper wins the race and collects the child first.
        let reaped = wait_until_reaped(pid, &GLOBAL_REAPER).await;
        assert_eq!(reaped.code, Some(7));

        // tokio now gets ECHILD: the status must be recovered, not reported as unknown.
        let status = child.wait().await.expect("wait must not fail on ECHILD");
        assert_eq!(status.code, Some(7));
        assert!(!status.is_unknown());
        // ...and the recovered status is claimed exactly once.
        assert!(GLOBAL_REAPER.take_status(pid).is_none());
    }

    #[tokio::test]
    async fn wait_recovers_signal_collected_by_zombie_reaper() {
        let runner = RealProcessRunner::new();
        let mut child = runner
            .spawn(spec_of(&["/bin/sh", "-c", "kill -9 $$"]))
            .unwrap();
        let pid = child.pid();

        wait_until_reaped(pid, &GLOBAL_REAPER).await;

        let status = child.wait().await.expect("wait must not fail on ECHILD");
        assert_eq!(status.code, None);
        assert_eq!(status.signal, Some(libc::SIGKILL));
    }

    #[tokio::test]
    async fn statuses_are_kept_only_for_registered_pids() {
        // A plain child nobody registered (e.g. an orphan reparented to runr).
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 3"])
            .spawn()
            .unwrap();
        let pid = child.id() as i32;

        wait_until_reaped(pid, &GLOBAL_REAPER).await;

        {
            let st = GLOBAL_REAPER.lock();
            assert!(!st.collected.contains_key(&pid));
        }
        assert!(GLOBAL_REAPER.take_status(pid).is_none());
        let _ = child.wait();
    }

    #[tokio::test]
    async fn reap_or_take_returns_status_once_child_exits() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 4"])
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let registry = ReaperRegistry::default();
        registry.register(pid);

        let status = wait_until_reaped(pid, &registry).await;
        assert_eq!(status.code, Some(4));
        // Already claimed by the reaper above: nothing left to take.
        assert_eq!(registry.take_status(pid), Some(status));
        assert!(registry.reap_or_take(pid).is_none());
        let _ = child.wait();
    }

    #[tokio::test]
    async fn reap_or_take_returns_none_while_child_runs() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let registry = ReaperRegistry::default();
        registry.register(pid);

        assert!(registry.reap_or_take(pid).is_none());
        assert!(registry.take_status(pid).is_none());

        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn the_reaper_stays_off_while_a_process_is_started() {
        let registry = ReaperRegistry::default();
        let (tx, rx) = std::sync::mpsc::channel();
        registry.spawn_undisturbed(|| {
            // Another thread out to reap has to wait now.
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    tx.send(registry.state.try_lock().is_err()).unwrap();
                });
                assert!(
                    rx.recv().unwrap(),
                    "the reaper got through while a process was being started"
                );
            });
        });
        // ... and is let in again afterwards.
        assert!(registry.state.try_lock().is_ok());
    }

    /// Proves the end to end that a start which fails at once is not disturbed
    /// by the zombie reaper: it used to end in a panic of the standard library
    /// (`wait() should either return Ok or panic`) and left the service in
    /// `Starting` for good.
    ///
    /// Run in isolation: `cargo test --lib -- --ignored a_failed_start_survives`
    ///
    /// Ignored by default: its reaper runs in a tight loop and collects the
    /// children of whichever children happen to exit in this process meanwhile.
    #[ignore]
    #[tokio::test]
    async fn a_failed_start_survives_a_reaper_running_concurrently() {
        let runner = std::sync::Arc::new(RealProcessRunner::new());
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (r, s) = (runner.clone(), stop.clone());
        let hammer = std::thread::spawn(move || {
            let mut n = 0u64;
            while !s.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = r.reap_zombies();
                n += 1;
            }
            n
        });
        for _ in 0..400 {
            let err = runner
                .spawn(spec_of(&["/non/existent/binary"]))
                .err()
                .expect("spawn must fail");
            assert!(matches!(
                err.downcast_ref::<ProcessError>(),
                Some(ProcessError::SpawnFailed { .. })
            ));
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let reaps = hammer.join().expect("the reaper thread");
        assert!(reaps > 0, "the reaper did not run once");
    }
}
