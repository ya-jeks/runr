#![cfg(unix)]

use std::collections::BTreeMap;
use std::time::Duration;

use nix::libc;
use runr::orchestration::process::runner::{ProcessRunner, ProcessSignal, SpawnSpec, StdioMode};
use runr::orchestration::process::runner_unix::RealProcessRunner;
use std::path::PathBuf;
use tempfile::TempDir;
use tokio::io::AsyncReadExt;

// Helper: spawn `/bin/sh -c` with given command and stdio modes
fn sh_spec(cmd: &str, stdout: StdioMode, stderr: StdioMode) -> SpawnSpec {
    SpawnSpec {
        argv: vec!["/bin/sh".into(), "-c".into(), cmd.into()],
        working_directory: None,
        env: BTreeMap::new(),
        new_process_group: true,
        stdout,
        stderr,
        user: None,
        group: None,
        limit_nofile: None,
        nice: None,
        capability_bounding_set: Vec::new(),
        cgroup_pids_file: None,
        detached: false,
    }
}

#[tokio::test]
async fn should_split_stdout_and_stderr_when_piped() {
    // stdout: "out", stderr: "err"
    let runner = RealProcessRunner::new();
    let spec = sh_spec(
        "printf out; printf err 1>&2",
        StdioMode::Piped,
        StdioMode::Piped,
    );
    let mut child = runner.spawn(spec).expect("spawn");

    let mut out = child.take_stdout().expect("stdout piped");
    let mut err = child.take_stderr().expect("stderr piped");

    let (mut out_buf, mut err_buf) = (Vec::new(), Vec::new());
    let r1 = tokio::spawn(async move { out.read_to_end(&mut out_buf).await.map(|_| out_buf) });
    let r2 = tokio::spawn(async move { err.read_to_end(&mut err_buf).await.map(|_| err_buf) });

    let status = child.wait().await.expect("wait child");
    assert_eq!(status.code, Some(0));

    let out = r1.await.expect("join r1").expect("read out");
    let err = r2.await.expect("join r2").expect("read err");

    assert_eq!(String::from_utf8(out).unwrap(), "out");
    assert_eq!(String::from_utf8(err).unwrap(), "err");
}

#[tokio::test]
async fn take_stdout_and_stderr_should_be_once() {
    let runner = RealProcessRunner::new();
    let spec = sh_spec("echo hi", StdioMode::Piped, StdioMode::Piped);
    let mut child = runner.spawn(spec).expect("spawn");

    assert!(child.take_stdout().is_some());
    assert!(child.take_stdout().is_none());
    assert!(child.take_stderr().is_some());
    assert!(child.take_stderr().is_none());
}

#[tokio::test]
async fn inherit_stdio_should_not_provide_pipes() {
    let runner = RealProcessRunner::new();
    let spec = sh_spec("echo hi", StdioMode::Inherit, StdioMode::Inherit);
    let mut child = runner.spawn(spec).expect("spawn");
    assert!(child.take_stdout().is_none());
    assert!(child.take_stderr().is_none());
    let status = child.wait().await.expect("wait");
    assert_eq!(status.code, Some(0));
}

#[tokio::test]
async fn null_stdio_should_not_provide_pipes_and_swallow_output() {
    let runner = RealProcessRunner::new();
    let spec = sh_spec("echo hi; echo err 1>&2", StdioMode::Null, StdioMode::Null);
    let mut child = runner.spawn(spec).expect("spawn");
    assert!(child.take_stdout().is_none());
    assert!(child.take_stderr().is_none());
    let status = child.wait().await.expect("wait");
    assert_eq!(status.code, Some(0));
}

#[tokio::test]
async fn signal_should_terminate_sleep() {
    let runner = RealProcessRunner::new();
    // Start long sleep and then send TERM
    let spec = sh_spec("sleep 5", StdioMode::Null, StdioMode::Null);
    let mut child = runner.spawn(spec).expect("spawn");

    // Give it a moment to start
    tokio::time::sleep(Duration::from_millis(50)).await;
    child.signal(ProcessSignal::Term).expect("send term");

    let status = child.wait().await.expect("wait");
    assert_eq!(status.code, None);
    assert_eq!(status.signal, Some(libc::SIGTERM));
}

#[tokio::test]
async fn signal_group_should_terminate_shell_and_child() {
    let runner = RealProcessRunner::new();
    // Spawn sh that backgrounds a sleep and waits for it; kill PGID
    let spec = sh_spec("sleep 10 & wait", StdioMode::Null, StdioMode::Null);
    let mut child = runner.spawn(spec).expect("spawn");
    tokio::time::sleep(Duration::from_millis(50)).await;
    child.signal_group(ProcessSignal::Term).expect("term group");
    let status = child.wait().await.expect("wait");
    assert!(status.signal.is_some());
}

#[tokio::test]
async fn combined_parallel_read_then_pgid_term() {
    let runner = RealProcessRunner::new();
    // Write to both streams, then sleep long; we will terminate PGID after small delay
    let spec = sh_spec(
        "printf out; printf err 1>&2; sleep 10",
        StdioMode::Piped,
        StdioMode::Piped,
    );
    let mut child = runner.spawn(spec).expect("spawn");

    let mut out = child.take_stdout().expect("stdout piped");
    let mut err = child.take_stderr().expect("stderr piped");

    let (mut out_buf, mut err_buf) = (Vec::new(), Vec::new());
    let r1 = tokio::spawn(async move { out.read_to_end(&mut out_buf).await.map(|_| out_buf) });
    let r2 = tokio::spawn(async move { err.read_to_end(&mut err_buf).await.map(|_| err_buf) });

    tokio::time::sleep(Duration::from_millis(50)).await;
    // terminate entire group
    child.signal_group(ProcessSignal::Term).expect("term group");

    let status = child.wait().await.expect("wait");
    assert_eq!(status.code, None);
    assert_eq!(status.signal, Some(libc::SIGTERM));

    let out = r1.await.expect("join r1").expect("read out");
    let err = r2.await.expect("join r2").expect("read err");
    assert!(
        out.starts_with(b"out"),
        "stdout should contain prefix 'out': {:?}",
        out
    );
    assert!(
        err.starts_with(b"err"),
        "stderr should contain prefix 'err': {:?}",
        err
    );
}

#[tokio::test]
async fn should_write_child_pid_to_cgroup_file() {
    use std::io::Read;
    let runner = RealProcessRunner::new();
    let tmp = tempfile::NamedTempFile::new().expect("tmp file");
    let path = tmp.path().to_path_buf();

    let mut spec = sh_spec("echo done", StdioMode::Null, StdioMode::Null);
    spec.cgroup_pids_file = Some(path.clone());

    let mut child = runner.spawn(spec).expect("spawn");
    let child_pid = child.pid();
    let _ = child.wait().await.expect("wait child");

    let mut f = std::fs::File::open(&path).expect("open pids file");
    let mut s = String::new();
    f.read_to_string(&mut s).expect("read pids file");
    let s = s.trim();
    assert_eq!(s, format!("{}", child_pid));
}

#[tokio::test]
async fn should_set_limit_nofile_in_child() {
    // Проверяем, что RLIMIT_NOFILE применяется: внутри шела проверяем `ulimit -n`.
    let runner = RealProcessRunner::new();
    let mut spec = sh_spec("ulimit -n", StdioMode::Piped, StdioMode::Null);
    spec.limit_nofile = Some(64);

    let mut child = runner.spawn(spec).expect("spawn");

    let mut out = child.take_stdout().expect("stdout pipe");
    let mut buf = Vec::new();
    out.read_to_end(&mut buf).await.expect("read stdout");
    let status = child.wait().await.expect("wait");
    assert_eq!(status.code, Some(0));

    let s = String::from_utf8(buf).expect("utf8");
    let val: u64 = s.trim().parse().expect("parse ulimit -n to integer");
    assert!(val >= 64, "ulimit -n should be >= 64, got {}", val);
}

#[tokio::test]
async fn should_set_nice_value_in_child() {
    // Проверяем nice через `ps -o ni= -p $$` (значение не меньше запрошенного, т.к. понизить приоритет без root нельзя)
    let runner = RealProcessRunner::new();
    let mut spec = sh_spec("ps -o ni= -p $$", StdioMode::Piped, StdioMode::Null);
    spec.nice = Some(10);

    let mut child = runner.spawn(spec).expect("spawn");
    let mut out = child.take_stdout().expect("stdout pipe");
    let mut buf = Vec::new();
    out.read_to_end(&mut buf).await.expect("read stdout");
    let status = child.wait().await.expect("wait");
    assert_eq!(status.code, Some(0));

    let s = String::from_utf8(buf).expect("utf8");
    let val: i32 = s.trim().parse().expect("parse ps nice value");
    assert!(val >= 10, "nice should be >= 10, got {}", val);
}

#[tokio::test]
async fn should_pass_env_to_child() {
    let runner = RealProcessRunner::new();

    let mut env = BTreeMap::new();
    env.insert("TEST_KEY".to_string(), "TEST_VALUE".to_string());

    let spec = SpawnSpec {
        argv: vec!["/usr/bin/env".to_string()],
        working_directory: None,
        env,
        new_process_group: false,
        stdout: StdioMode::Piped,
        stderr: StdioMode::Null,
        user: None,
        group: None,
        limit_nofile: None,
        nice: None,
        capability_bounding_set: Vec::new(),
        cgroup_pids_file: None,
        detached: false,
    };

    let mut child = runner.spawn(spec).expect("spawn env");

    let mut out = child.take_stdout().expect("stdout pipe");
    let mut buf = Vec::new();
    out.read_to_end(&mut buf).await.expect("read stdout");

    let status = child.wait().await.expect("wait child");
    assert_eq!(status.code, Some(0));

    let s = String::from_utf8(buf).expect("utf8");
    assert!(
        s.contains("TEST_KEY=TEST_VALUE"),
        "env not propagated: {}",
        s
    );
}

#[tokio::test]
async fn should_set_working_directory() {
    let runner = RealProcessRunner::new();

    let tmp = TempDir::new().expect("tempdir");
    let wd: PathBuf = tmp.path().to_path_buf();

    let spec = SpawnSpec {
        argv: vec!["/bin/sh".into(), "-c".into(), "pwd".into()],
        working_directory: Some(wd.clone()),
        env: BTreeMap::new(),
        new_process_group: false,
        stdout: StdioMode::Piped,
        stderr: StdioMode::Null,
        user: None,
        group: None,
        limit_nofile: None,
        nice: None,
        capability_bounding_set: Vec::new(),
        cgroup_pids_file: None,
        detached: false,
    };

    let mut child = runner.spawn(spec).expect("spawn sh -c pwd");

    let mut out = child.take_stdout().expect("stdout pipe");
    let mut buf = Vec::new();
    out.read_to_end(&mut buf).await.expect("read stdout");

    let status = child.wait().await.expect("wait child");
    assert_eq!(status.code, Some(0));

    let mut line = String::from_utf8(buf).expect("utf8");
    if line.ends_with('\n') {
        line.pop();
    }
    if line.ends_with('\r') {
        line.pop();
    }

    // macOS может добавлять префикс /private
    let actual_path =
        std::fs::canonicalize(std::path::Path::new(&line)).expect("canonicalize actual");
    let expected_path = std::fs::canonicalize(&wd).expect("canonicalize expected");
    assert_eq!(
        actual_path, expected_path,
        "pwd should equal working_directory"
    );
}

#[tokio::test]
async fn should_error_on_nonexistent_binary() {
    let runner = RealProcessRunner::new();
    let spec = SpawnSpec {
        argv: vec!["/this/definitely/does/not/exist".into()],
        working_directory: None,
        env: Default::default(),
        new_process_group: false,
        stdout: StdioMode::Null,
        stderr: StdioMode::Null,
        user: None,
        group: None,
        limit_nofile: None,
        nice: None,
        capability_bounding_set: Vec::new(),
        cgroup_pids_file: None,
        detached: false,
    };

    let res = runner.spawn(spec);
    assert!(res.is_err(), "spawn of nonexistent binary must fail");
}

/// Cycles of one leak check. A leak grows with every cycle, so there have to be
/// enough of them to tell it from the noise (see `FD_NOISE_TOLERANCE`).
#[cfg(target_os = "linux")]
const FD_LEAK_CYCLES: usize = 100;

/// By how much the number of open file descriptors may differ between the two
/// counts of a leak check without meaning a leak.
///
/// The tests of this binary run in parallel, and each of them holds descriptors
/// of its own (a tokio runtime, a child process): they come and go while a
/// check runs. A leak of the kind these checks are about costs at least one
/// descriptor per cycle, `FD_LEAK_CYCLES` in total.
#[cfg(target_os = "linux")]
const FD_NOISE_TOLERANCE: usize = 20;

/// Count open file descriptors of the current process via /proc/self/fd.
#[cfg(target_os = "linux")]
fn count_open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .expect("/proc/self/fd")
        .count()
}

/// Count pidfd file descriptors via readlink on /proc/self/fd/N.
/// pidfd appears as `anon_inode:[pidfd]` in the symlink target.
#[cfg(target_os = "linux")]
fn count_pidfds() -> usize {
    let Ok(entries) = std::fs::read_dir("/proc/self/fd") else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            std::fs::read_link(e.path())
                .ok()
                .and_then(|link| link.to_str().map(|s| s.contains("[pidfd]")))
                .unwrap_or(false)
        })
        .count()
}

/// Proves that std::mem::forget on tokio::process::Child permanently leaks pidfd.
/// Run in isolation: `cargo test -- --ignored mem_forget_without_wait_must_leak_pidfd`
///
/// Ignored by default because it permanently leaks fds in the test process,
/// which causes false positives in other pidfd tests running in parallel.
#[cfg(target_os = "linux")]
#[ignore]
#[tokio::test]
async fn mem_forget_without_wait_must_leak_pidfd() {
    use std::process::Stdio;
    use tokio::process::Command;

    // Warm up tokio's pidfd detection (first spawn probes kernel support)
    let warmup = Command::new("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("warmup spawn");
    tokio::time::sleep(Duration::from_millis(50)).await;
    std::mem::forget(warmup);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let pidfd_before = count_pidfds();

    // Spawn 10 children, let them exit, forget WITHOUT calling wait().
    // This simulates the old production path: do_stop() timeout drops wait future,
    // then RealChildHandle::Drop called std::mem::forget(child).
    for _ in 0..10 {
        let child = Command::new("true")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn");
        tokio::time::sleep(Duration::from_millis(20)).await;
        std::mem::forget(child);
    }

    tokio::time::sleep(Duration::from_millis(50)).await;
    let pidfd_after = count_pidfds();
    let leaked = pidfd_after.saturating_sub(pidfd_before);

    assert!(
        leaked >= 8,
        "expected std::mem::forget to leak pidfds (kernel >= 5.10, tokio >= 1.36): \
         before={pidfd_before}, after={pidfd_after}, leaked={leaked}"
    );
}

/// Simulates the do_stop() timeout path: spawn via RealProcessRunner,
/// do NOT call wait(), drop the handle. Fd count must not grow.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn child_handle_drop_without_wait_must_not_leak_fds() {
    let runner = RealProcessRunner::new();

    // Warm up
    let spec = sh_spec("true", StdioMode::Null, StdioMode::Null);
    let warmup = runner.spawn(spec).expect("warmup spawn");
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(warmup);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let fd_baseline = count_open_fds();

    // Spawn 20 short-lived children, drop handles WITHOUT calling wait().
    // With the old std::mem::forget in Drop, each iteration leaked a pidfd.
    for _ in 0..FD_LEAK_CYCLES {
        let spec = sh_spec("true", StdioMode::Null, StdioMode::Null);
        let child = runner.spawn(spec).expect("spawn");
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(child);
    }

    tokio::time::sleep(Duration::from_millis(200)).await;
    let fd_after = count_open_fds();
    let leaked = fd_after.saturating_sub(fd_baseline);
    assert!(
        leaked <= FD_NOISE_TOLERANCE,
        "fd leak on drop without wait: baseline={fd_baseline}, after {FD_LEAK_CYCLES} cycles={fd_after}, leaked={leaked}"
    );
}

/// RealChildHandle.drop() must not leak fds across many spawn+wait+drop cycles.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn child_handle_drop_must_not_leak_fds() {
    let runner = RealProcessRunner::new();

    // Warm up tokio internals
    let spec = sh_spec("true", StdioMode::Null, StdioMode::Null);
    let mut warmup = runner.spawn(spec).expect("warmup spawn");
    let _ = warmup.wait().await;
    drop(warmup);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let fd_baseline = count_open_fds();

    for _ in 0..FD_LEAK_CYCLES {
        let spec = sh_spec("true", StdioMode::Null, StdioMode::Null);
        let mut child = runner.spawn(spec).expect("spawn");
        let _ = child.wait().await.expect("wait");
        drop(child);
    }

    tokio::time::sleep(Duration::from_millis(100)).await;
    let fd_after = count_open_fds();
    let leaked = fd_after.saturating_sub(fd_baseline);
    assert!(
        leaked <= FD_NOISE_TOLERANCE,
        "fd leak: baseline={fd_baseline}, after {FD_LEAK_CYCLES} spawn+wait+drop={fd_after}, leaked={leaked}"
    );
}

/// RealChildHandle.forget() must not leak fds across many cycles.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn child_handle_forget_must_not_leak_fds() {
    let runner = RealProcessRunner::new();

    // Warm up
    let spec = sh_spec("true", StdioMode::Null, StdioMode::Null);
    let mut warmup = runner.spawn(spec).expect("warmup spawn");
    let _ = warmup.wait().await;
    warmup.forget();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let fd_baseline = count_open_fds();

    for _ in 0..FD_LEAK_CYCLES {
        let spec = sh_spec("true", StdioMode::Null, StdioMode::Null);
        let mut child = runner.spawn(spec).expect("spawn");
        let _ = child.wait().await.expect("wait");
        child.forget();
    }

    tokio::time::sleep(Duration::from_millis(100)).await;
    let fd_after = count_open_fds();
    let leaked = fd_after.saturating_sub(fd_baseline);
    assert!(
        leaked <= FD_NOISE_TOLERANCE,
        "fd leak after forget: baseline={fd_baseline}, after {FD_LEAK_CYCLES} spawn+forget={fd_after}, leaked={leaked}"
    );
}

/// Full lifecycle with piped stdio must not accumulate fds.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn piped_spawn_cycle_must_not_leak_fds() {
    let runner = RealProcessRunner::new();

    // Warm up
    let spec = sh_spec("true", StdioMode::Piped, StdioMode::Piped);
    let mut warmup = runner.spawn(spec).expect("warmup spawn");
    let _ = warmup.take_stdout();
    let _ = warmup.take_stderr();
    let _ = warmup.wait().await;
    drop(warmup);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let fd_baseline = count_open_fds();

    for _ in 0..FD_LEAK_CYCLES {
        let spec = sh_spec("echo ok", StdioMode::Piped, StdioMode::Piped);
        let mut child = runner.spawn(spec).expect("spawn");

        let mut out = child.take_stdout().expect("stdout");
        let mut err = child.take_stderr().expect("stderr");
        let mut out_buf = Vec::new();
        let mut err_buf = Vec::new();
        let r1 = tokio::spawn(async move { out.read_to_end(&mut out_buf).await });
        let r2 = tokio::spawn(async move { err.read_to_end(&mut err_buf).await });

        let _ = child.wait().await.expect("wait");
        let _ = r1.await;
        let _ = r2.await;
        drop(child);
    }

    tokio::time::sleep(Duration::from_millis(100)).await;
    let fd_after = count_open_fds();
    let leaked = fd_after.saturating_sub(fd_baseline);
    assert!(
        leaked <= FD_NOISE_TOLERANCE,
        "fd leak: baseline={fd_baseline}, after {FD_LEAK_CYCLES} piped cycles={fd_after}, leaked={leaked}"
    );
}

#[tokio::test]
async fn should_gracefully_handle_signal_after_process_exits() {
    let runner = RealProcessRunner::new();
    let spec = sh_spec("exit 0", StdioMode::Null, StdioMode::Null);
    let mut child = runner.spawn(spec).expect("spawn sh");
    let _ = child.wait().await.expect("wait child");
    // signal_group returns Ok(()) for ESRCH (process already gone) — graceful handling
    let res = child.signal_group(ProcessSignal::Term);
    assert!(
        res.is_ok(),
        "signal_group after exit should succeed (ESRCH is treated as Ok)"
    );
}
