//! Implements process spawning, waiting, signal delivery
//! both to a single PID and to a process group (PGID), and
//! non-blocking zombie reaping via `waitpid(WNOHANG)`.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::io;
use std::pin::Pin;
use std::process::Stdio;

use anyhow::Result;
use tokio::io::AsyncRead;
use tokio::process::{Child, Command};
use tracing::instrument;
use tracing::{debug, error, info, warn};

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
        info!(pid = self.pid, success = res.is_some(), "take_stdout");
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
        info!(pid = self.pid, success = res.is_some(), "take_stderr");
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
                    let status = to_exit_status_unix(status);
                    info!(pid = self.pid, code = ?status.code, signal = ?status.signal, "child exited");
                    Ok(status)
                }
                Err(e) => {
                    let err_str = e.to_string();
                    if err_str.contains("No child processes") || err_str.contains("not found") {
                        warn!(pid = self.pid, error=%e, "wait failed with ECHILD (likely already reaped by reap_zombies)");
                        Ok(ExitStatus {
                            code: None,
                            signal: None,
                        })
                    } else {
                        error!(pid = self.pid, error=%e, "wait failed");
                        Err(ProcessError::WaitFailed { source: e }.into())
                    }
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
                warn!(pid, "signal failed: process not found (ESRCH)");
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
            match kill(Pid::from_raw(pgid), sig_num) {
                Ok(_) => Ok(()),
                Err(nix::errno::Errno::ESRCH) => {
                    warn!(pgid, "signal group failed: group not found (ESRCH)");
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
            let caps = spec.capability_bounding_set.clone();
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

                // 4) Drop capabilities (Linux only) — via prctl(PR_CAPBSET_DROP)
                #[cfg(target_os = "linux")]
                {
                    // Simple mapping CAP_* names → numbers
                    // libc does not provide CAP_* constants, so use values from linux/capability.h
                    // See include/uapi/linux/capability.h in Linux kernel
                    fn map_cap(name: &str) -> Option<libc::c_int> {
                        match name {
                            // Values correspond to CAP_* ordinal numbers in Linux
                            "CAP_CHOWN" => Some(0),
                            "CAP_DAC_OVERRIDE" => Some(1),
                            "CAP_DAC_READ_SEARCH" => Some(2),
                            "CAP_FOWNER" => Some(3),
                            "CAP_FSETID" => Some(4),
                            "CAP_KILL" => Some(5),
                            "CAP_SETGID" => Some(6),
                            "CAP_SETUID" => Some(7),
                            "CAP_SETPCAP" => Some(8),
                            "CAP_LINUX_IMMUTABLE" => Some(9),
                            "CAP_NET_BIND_SERVICE" => Some(10),
                            "CAP_NET_BROADCAST" => Some(11),
                            "CAP_NET_ADMIN" => Some(12),
                            "CAP_NET_RAW" => Some(13),
                            "CAP_IPC_LOCK" => Some(14),
                            "CAP_IPC_OWNER" => Some(15),
                            "CAP_SYS_MODULE" => Some(16),
                            "CAP_SYS_RAWIO" => Some(17),
                            "CAP_SYS_CHROOT" => Some(18),
                            "CAP_SYS_PTRACE" => Some(19),
                            "CAP_SYS_PACCT" => Some(20),
                            "CAP_SYS_ADMIN" => Some(21),
                            "CAP_SYS_BOOT" => Some(22),
                            "CAP_SYS_NICE" => Some(23),
                            "CAP_SYS_RESOURCE" => Some(24),
                            "CAP_SYS_TIME" => Some(25),
                            "CAP_SYS_TTY_CONFIG" => Some(26),
                            "CAP_MKNOD" => Some(27),
                            "CAP_LEASE" => Some(28),
                            "CAP_AUDIT_WRITE" => Some(29),
                            "CAP_AUDIT_CONTROL" => Some(30),
                            "CAP_SETFCAP" => Some(31),
                            "CAP_MAC_OVERRIDE" => Some(32),
                            "CAP_MAC_ADMIN" => Some(33),
                            "CAP_SYSLOG" => Some(34),
                            "CAP_WAKE_ALARM" => Some(35),
                            "CAP_BLOCK_SUSPEND" => Some(36),
                            "CAP_AUDIT_READ" => Some(37),
                            _ => None,
                        }
                    }
                    for name in &caps {
                        if let Some(cap) = map_cap(name.as_str())
                            && libc::prctl(libc::PR_CAPBSET_DROP, cap as libc::c_ulong, 0, 0, 0)
                                != 0
                        {
                            return Err(pre_exec_error!(
                                format!(
                                    "Failed to drop capability {} (prctl PR_CAPBSET_DROP)",
                                    name
                                ),
                                io::Error::last_os_error()
                            ));
                        }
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

        let child = cmd.spawn().map_err(|e| {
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
        Ok(Box::new(RelChildHandleAdapter::new(
            child,
            pid,
            spec.new_process_group,
        )))
    }

    #[instrument(skip(self))]
    fn reap_zombies(&self) -> Result<Vec<(i32, ExitStatus)>> {
        let mut reaped = Vec::new();
        loop {
            match waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
                Ok(WaitStatus::Exited(pid, code)) => {
                    reaped.push((
                        pid.as_raw(),
                        ExitStatus {
                            code: Some(code),
                            signal: None,
                        },
                    ));
                }
                Ok(WaitStatus::Signaled(pid, sig, _core)) => {
                    reaped.push((
                        pid.as_raw(),
                        ExitStatus {
                            code: None,
                            signal: Some(sig as i32),
                        },
                    ));
                }
                Ok(WaitStatus::StillAlive) => break,
                Ok(_) => { /* ignore other statuses (Stopped/Continued) */ }
                Err(nix::errno::Errno::ECHILD) => break, // no children
                Err(e) => {
                    return Err(ProcessError::ReapFailed {
                        source: errno_to_io(e),
                    }
                    .into());
                }
            }
        }
        if !reaped.is_empty() {
            debug!(count = reaped.len(), "reaped zombies");
        }
        Ok(reaped)
    }
}

// Small adapter: use RealChildHandle directly.
type RelChildHandleAdapter = RealChildHandle;

impl Drop for RealChildHandle {
    fn drop(&mut self) {
        if !self.is_clone {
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
            info!(pid = self.pid, "dropping RealChildHandle (clone)");
        }
    }
}
