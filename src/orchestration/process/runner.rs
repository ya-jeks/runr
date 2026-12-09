use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;

use anyhow::Result;
use tokio::io::AsyncRead;

/// Process runner library error.
/// Used inside the supervisor/process layer; can be wrapped into `anyhow::Error`
/// at application boundaries.
#[derive(thiserror::Error, Debug)]
pub enum ProcessError {
    #[error("spawn failed for '{command}': {source}")]
    SpawnFailed { command: String, source: io::Error },

    #[error("invalid spawn spec: {reason}")]
    InvalidSpec { reason: String },

    #[error("send signal failed: {source}")]
    SignalFailed { source: io::Error },

    #[error("wait failed: {source}")]
    WaitFailed { source: io::Error },

    #[error("reap failed: {source}")]
    ReapFailed { source: io::Error },

    #[error("pre-exec failed at {context}: {source}")]
    PreExecFailed {
        context: &'static str,
        source: io::Error,
    },
}

/// Signals supported by the process runner (minimal set for the supervisor).
///
/// Behavior follows Unix semantics. Currently only Unix is supported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessSignal {
    Term,
    Kill,
    Int,
    Hup,
}

/// Process termination result (enough for Restart=on-failure and metrics).
///
/// - `code`: exit code when the process exits normally.
/// - `signal`: signal number when the process was killed by a signal (Unix).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitStatus {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl ExitStatus {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// Returns true when exit status is unknown (e.g. ECHILD - process already reaped).
    pub fn is_unknown(&self) -> bool {
        self.code.is_none() && self.signal.is_none()
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(code) = self.code {
            write!(f, "exit code {}", code)
        } else if let Some(sig) = self.signal {
            write!(f, "killed by signal {}", sig)
        } else {
            write!(f, "unknown")
        }
    }
}

/// StdIO modes for child process stdout/stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdioMode {
    /// Create a pipe and let supervisor read bytes.
    Piped,
    /// Inherit parent's stdout/stderr (handy for debugging).
    Inherit,
    /// Sink to /dev/null.
    Null,
}

#[derive(Debug, Clone)]
pub struct SpawnSpec {
    /// argv[0] = executable, argv[1..] = args
    pub argv: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub env: BTreeMap<String, String>,

    /// Create a new process group to stop the whole tree correctly.
    pub new_process_group: bool,

    pub stdout: StdioMode,
    pub stderr: StdioMode,

    /// Numeric UID to run under. None = do not change.
    pub user: Option<u32>,
    /// Numeric GID to run under. None = do not change.
    pub group: Option<u32>,
    /// RLIMIT_NOFILE. None = do not change.
    pub limit_nofile: Option<u64>,
    /// Nice priority (greater → lower priority). None = do not change.
    pub nice: Option<i32>,
    /// Capabilities to KEEP in the process's capability bounding set (Linux only),
    /// same meaning as systemd's `CapabilityBoundingSet=`: every other capability is
    /// dropped before `exec()`. Empty = leave the bounding set as is.
    pub capability_bounding_set: Vec<String>,
    /// Path to cgroup_procs_path pids file to write child PID. None = do nothing.
    pub cgroup_pids_file: Option<PathBuf>,
    /// If true, do NOT set PR_SET_PDEATHSIG - process survives parent death.
    /// Used for background on demand services that should survive runr restarts.
    pub detached: bool,
}

/// Handle of a running child process.
///
/// Invariants:
/// - `take_stdout`/`take_stderr` return pipes at most once (subsequent calls → `None`).
/// - If corresponding `StdioMode` is not `Piped`, `take_*` return `None` immediately.
/// - Streams are raw byte reads (`AsyncRead`); parsing/aggregation/rotation is outside this layer.
pub trait ChildHandle: Send {
    /// Returns a boxed clone of this handle.
    fn clone_box(&self) -> Box<dyn ChildHandle>;

    fn pid(&self) -> i32;

    /// Take stdout pipe. Returns None if stdout is not `Piped` or already taken.
    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>>;

    /// Take stderr pipe. Returns None if stderr is not `Piped` or already taken.
    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>>;

    /// Wait for child to exit and return exit status.
    fn wait<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = Result<ExitStatus>> + Send + 'a>>;

    /// Send a signal to the main PID.
    fn signal(&self, sig: ProcessSignal) -> Result<()>;

    /// Send a signal to the entire process group (PGID) if `spawn` created a new group.
    /// If no separate group exists, implementation may fallback to PID.
    fn signal_group(&self, sig: ProcessSignal) -> Result<()>;

    /// Disconnects the handle from the child process, allowing it to continue
    /// running even if the handle is dropped.
    fn forget(&mut self);
}

/// OS abstraction: spawn processes and reap zombies (important for PID 1 or SIGCHLD handler).
pub trait ProcessRunner: Send + Sync {
    fn spawn(&self, spec: SpawnSpec) -> Result<Box<dyn ChildHandle>>;

    /// Non-blocking collection of exited children (orphans/untracked).
    /// Usually called from SIGCHLD handler or periodically when process is PID 1.
    fn reap_zombies(&self) -> Result<Vec<(i32, ExitStatus)>>;
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use anyhow::Result as AnyResult;
    use tokio::io;

    pub struct FakeChild {
        pid: i32,
        stdout_mode: StdioMode,
        stderr_mode: StdioMode,
        out_taken: bool,
        err_taken: bool,
        status: ExitStatus,
        fail_signal: bool,
        new_group: bool,
    }

    impl FakeChild {
        fn new(pid: i32, stdout: StdioMode, stderr: StdioMode, new_group: bool) -> Self {
            Self {
                pid,
                stdout_mode: stdout,
                stderr_mode: stderr,
                out_taken: false,
                err_taken: false,
                status: ExitStatus {
                    code: Some(0),
                    signal: None,
                },
                fail_signal: false,
                new_group,
            }
        }
        fn with_fail_signal(mut self) -> Self {
            self.fail_signal = true;
            self
        }
    }

    impl ChildHandle for FakeChild {
        fn clone_box(&self) -> Box<dyn ChildHandle> {
            Box::new(Self {
                pid: self.pid,
                stdout_mode: self.stdout_mode,
                stderr_mode: self.stderr_mode,
                out_taken: self.out_taken,
                err_taken: self.err_taken,
                status: self.status,
                fail_signal: self.fail_signal,
                new_group: self.new_group,
            })
        }

        fn pid(&self) -> i32 {
            self.pid
        }

        fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>> {
            if self.stdout_mode != StdioMode::Piped || self.out_taken {
                return None;
            }
            self.out_taken = true;
            Some(Box::new(io::empty()))
        }

        fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Unpin + Send>> {
            if self.stderr_mode != StdioMode::Piped || self.err_taken {
                return None;
            }
            self.err_taken = true;
            Some(Box::new(io::empty()))
        }

        fn wait<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = Result<ExitStatus>> + Send + 'a>> {
            let st = self.status;
            Box::pin(async move { Ok(st) })
        }

        fn signal(&self, _sig: ProcessSignal) -> Result<()> {
            if self.fail_signal {
                anyhow::bail!("signal failed");
            }
            Ok(())
        }

        fn signal_group(&self, _sig: ProcessSignal) -> Result<()> {
            if self.fail_signal {
                anyhow::bail!("signal group failed");
            }
            // Simulate fallback when no group
            if !self.new_group {
                return self.signal(ProcessSignal::Term);
            }
            Ok(())
        }

        fn forget(&mut self) {}
    }

    #[derive(Clone, Default)]
    pub struct FakeRunner {
        pub reaped: Vec<(i32, ExitStatus)>,
        pub fail_reap: bool,
    }

    impl ProcessRunner for FakeRunner {
        fn spawn(&self, spec: SpawnSpec) -> AnyResult<Box<dyn ChildHandle>> {
            let pid = 1234;
            Ok(Box::new(FakeChild::new(
                pid,
                spec.stdout,
                spec.stderr,
                spec.new_process_group,
            )))
        }
        fn reap_zombies(&self) -> AnyResult<Vec<(i32, ExitStatus)>> {
            if self.fail_reap {
                anyhow::bail!("reap failed");
            }
            Ok(self.reaped.clone())
        }
    }

    fn spec(stdout: StdioMode, stderr: StdioMode) -> SpawnSpec {
        SpawnSpec {
            argv: vec!["/bin/true".into()],
            working_directory: None,
            env: BTreeMap::new(),
            new_process_group: true,
            stdout,
            stderr,
            user: None,
            group: None,
            limit_nofile: None,
            nice: None,
            capability_bounding_set: vec![],
            cgroup_pids_file: None,
            detached: false,
        }
    }

    #[tokio::test]
    async fn should_return_pipes_once_when_piped_mode() {
        let runner = FakeRunner::default();
        let mut h = runner
            .spawn(spec(StdioMode::Piped, StdioMode::Piped))
            .unwrap();
        assert!(h.take_stdout().is_some());
        assert!(h.take_stdout().is_none());
        assert!(h.take_stderr().is_some());
        assert!(h.take_stderr().is_none());
    }

    #[tokio::test]
    async fn should_return_none_on_take_stdout_when_not_piped() {
        let runner = FakeRunner::default();
        let mut h = runner
            .spawn(spec(StdioMode::Inherit, StdioMode::Null))
            .unwrap();
        assert!(h.take_stdout().is_none());
        assert!(h.take_stderr().is_none());
    }

    #[tokio::test]
    async fn should_wait_and_return_exit_status() {
        let runner = FakeRunner::default();
        let mut h = runner
            .spawn(spec(StdioMode::Piped, StdioMode::Piped))
            .unwrap();
        let st = h.wait().await.unwrap();
        assert_eq!(st.code, Some(0));
        assert_eq!(st.signal, None);
    }

    #[tokio::test]
    async fn should_forward_signal_to_pid_and_group() {
        // success path
        let runner = FakeRunner::default();
        let h = runner
            .spawn(spec(StdioMode::Null, StdioMode::Null))
            .unwrap();
        // We need ownership to call methods; create a mutable child out of the trait object
        // by downcasting: not available. Instead, respawn a FakeChild directly for testing signal.
        let child = FakeChild::new(42, StdioMode::Null, StdioMode::Null, true);
        assert!(child.signal(ProcessSignal::Term).is_ok());
        assert!(child.signal_group(ProcessSignal::Term).is_ok());

        // failure path
        let child_fail =
            FakeChild::new(43, StdioMode::Null, StdioMode::Null, false).with_fail_signal();
        assert!(child_fail.signal(ProcessSignal::Kill).is_err());
        assert!(child_fail.signal_group(ProcessSignal::Kill).is_err());
        drop(h);
    }

    #[tokio::test]
    async fn should_reap_zombies_and_return_statuses() {
        let r = FakeRunner {
            reaped: vec![(
                111,
                ExitStatus {
                    code: Some(7),
                    signal: None,
                },
            )],
            fail_reap: false,
        };
        let v = r.reap_zombies().unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].0, 111);
        assert_eq!(v[0].1.code, Some(7));
    }
}
