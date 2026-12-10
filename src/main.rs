use tikv_jemallocator::Jemalloc;
#[global_allocator]
static GLOBAL: Jemalloc = Jemalloc;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use anyhow::Result;
use clap::Parser;
use runr::http::dto::{ActionState, RunrHttpApi};
use std::time::Duration;
use tokio::time::{Instant, sleep};
use tracing_subscriber::EnvFilter;
mod cli;

/// Prevents two supervisors from managing the same units at the same time.
///
/// The lock is an `flock` on a file in runr's log directory. When the directory
/// cannot be created or locked for reasons other than "already locked", the
/// supervisor starts anyway and only warns.
fn acquire_instance_lock(dir: &Path) -> Result<Option<std::fs::File>> {
    use std::os::fd::AsRawFd;

    const LOCK_FILE: &str = "runr.lock";

    let lock_path = dir.join(LOCK_FILE);
    let acquire = || -> std::io::Result<std::fs::File> {
        std::fs::create_dir_all(dir)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)?;
        // SAFETY: flock(2) only changes the lock state of this file descriptor.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(file)
    };

    match acquire() {
        Ok(file) => {
            tracing::info!(path = %lock_path.display(), "acquired supervisor instance lock");
            Ok(Some(file))
        }
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err(anyhow::anyhow!(
            "another runr supervisor already manages these units (lock held: {})",
            lock_path.display()
        )),
        Err(e) => {
            tracing::warn!(
                path = %lock_path.display(),
                error = %e,
                "cannot create the supervisor instance lock; continuing"
            );
            Ok(None)
        }
    }
}

/// Resolves on SIGINT or SIGTERM.
async fn termination_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut sigterm = match signal(SignalKind::terminate()) {
            Ok(sigterm) => Some(sigterm),
            Err(e) => {
                tracing::error!(error = %e, "cannot install the SIGTERM handler; only SIGINT will stop runr");
                None
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                match sigterm.as_mut() {
                    Some(sigterm) => {
                        sigterm.recv().await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Stops every service through the supervisor's shutdown action and waits for
/// it (at most `budget`). Returns `false` when the shutdown failed or did not
/// finish in time.
async fn stop_all_services(api: &Arc<dyn RunrHttpApi>, budget: Duration) -> bool {
    let ack = match api.shutdown().await {
        Ok(ack) => ack,
        Err(e) => {
            tracing::error!(error = %e, "failed to enqueue the shutdown action");
            return false;
        }
    };
    let id = ack.action_id;
    let deadline = Instant::now() + budget;
    loop {
        match api.action_status(&id).await {
            Ok(status) => match status.state {
                ActionState::Succeeded => {
                    tracing::info!("shutdown completed successfully");
                    return true;
                }
                ActionState::Failed => {
                    tracing::error!(action_id = %id, error = ?status.error, "shutdown failed");
                    return false;
                }
                ActionState::Accepted | ActionState::Running => {
                    // keep waiting
                }
            },
            Err(e) => {
                tracing::warn!(action_id = %id, error = %e, "failed to poll shutdown status");
            }
        }
        if Instant::now() >= deadline {
            tracing::error!(
                action_id = %id,
                "shutdown did not finish within the budget; exiting anyway"
            );
            return false;
        }
        sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // --- SIGPIPE handling ---
    //
    // Problem: `journalctl -u myapp | less` panics when you quit less:
    //   thread 'main' panicked at 'failed printing to stdout: Broken pipe'
    //
    // Why this happens:
    //
    // When you pipe output to `less` and close it, the read end of the pipe
    // is gone. The next write() to that pipe fails. On Unix, the kernel
    // sends a SIGPIPE signal to the writer process — the default action is
    // to silently terminate it. This is how C, Python, and Go programs work:
    // you quit `less`, the writer just dies, no error, no fuss.
    //
    // Rust overrides this: at startup it sets SIGPIPE to "ignore" (SIG_IGN).
    // This is intentional — a Rust library linked into another program should
    // not kill the host process. With SIGPIPE ignored, write() returns an
    // EPIPE error code instead. The problem is that println!() calls unwrap()
    // on write results internally, so EPIPE becomes a panic.
    //
    // Fix:
    //
    // We restore the default SIGPIPE behavior (SIG_DFL) at the very start.
    // CLI modes (journalctl, systemctl, systemd-run, subcommands) return
    // early from main(), so they run entirely under SIG_DFL and behave like
    // normal Unix tools — quit `less` and the process exits quietly.
    //
    // The supervisor and bdd-test modes restore SIG_IGN before their main
    // loops. The supervisor is a long-running daemon that may write to stdout
    // (Log.Sink=stdout); if that pipe breaks (e.g. journal restart), we want
    // an io::Error, not a dead daemon.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    // Check if we're running as systemctl
    if cli::systemctl::is_systemctl_mode() {
        let cli = cli::systemctl::SystemctlCli::parse();
        return cli::systemctl::run_systemctl(&cli).await;
    }

    // Check if we're running as journalctl
    if cli::journalctl::is_journalctl_mode() {
        let cli = cli::journalctl::JournalctlCli::parse();
        return cli::journalctl::run_journalctl(&cli).await;
    }

    // Check if we're running as systemd-run
    if cli::systemd_run::is_systemd_run_mode() {
        let cli = cli::systemd_run::SystemdRunCli::parse();
        return cli::systemd_run::run_systemd_run(&cli).await;
    }

    // Parse CLI (including log level)
    let cli = cli::Cli::parse();

    // Initialize tracing based on the CLI-provided log level
    let lvl = match cli.log_level {
        cli::LogLevelCli::Info => "info",
        cli::LogLevelCli::Debug => "debug",
        cli::LogLevelCli::Warn => "warn",
        cli::LogLevelCli::Error => "error",
    };
    let filter = EnvFilter::new(lvl);
    tracing_subscriber::fmt().with_env_filter(filter).init();

    // Linux: try to become a subreaper to reap orphaned processes
    // https://man7.org/linux/man-pages/man2/pr_set_child_subreaper.2const.html
    #[cfg(target_os = "linux")]
    {
        unsafe {
            if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) == 0 {
                tracing::debug!("Subreaper enabled");
            }
        }
    }

    match &cli.command {
        cli::Command::Supervisor {
            root,
            log_dir,
            log_follow_timeout_ms,
            log_follow_interval_ms,
            log_buffer_size,
            cgroup_dir,
            proc_dir,
            syslog_conf,
        } => {
            // Restore SIGPIPE=SIG_IGN for the long-running supervisor: a broken
            // stdout pipe (e.g. Log.Sink=stdout when journal restarts) must not
            // kill the daemon — the async write will surface an io::Error instead.
            #[cfg(unix)]
            unsafe {
                libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            }

            tracing::info!("runr supervisor starting...");

            // Linux: if running as PID 1, initialize cgroup v2 hierarchy
            #[cfg(target_os = "linux")]
            {
                if runr::cgroup::pid1::is_pid_one() {
                    let cgroup_root = std::path::Path::new(cgroup_dir);
                    if let Err(e) = runr::cgroup::pid1::setup_pid1_cgroup(cgroup_root) {
                        tracing::warn!(error = %e, "failed to initialize pid1 cgroup");
                    }
                }
            }

            unsafe {
                // propagate CLI values to environment variables so they can be accessed via common::env helpers
                std::env::set_var("RUNR_LOG_DIR", log_dir);
                std::env::set_var(
                    "RUNR_LOG_FOLLOW_TIMEOUT_MS",
                    log_follow_timeout_ms.to_string(),
                );
                std::env::set_var(
                    "RUNR_LOG_FOLLOW_INTERVAL_MS",
                    log_follow_interval_ms.to_string(),
                );
                std::env::set_var("RUNR_LOG_BUFFER_SIZE", log_buffer_size.to_string());
                std::env::set_var("RUNR_CGROUP_DIR", cgroup_dir);
                std::env::set_var("RUNR_PROC_DIR", proc_dir);
            }
            // Take the API port and the instance lock before starting anything:
            // a port that cannot be bound, or a second supervisor on the same
            // units, must not get as far as launching services.
            let addr = cli.http_listen_api.clone();
            let listener = tokio::net::TcpListener::bind(&addr).await?;
            let _instance_lock = acquire_instance_lock(Path::new(log_dir))?;
            tracing::info!(%addr, "HTTP API listening");

            // Shared dependencies: FS repository
            let fs_repo = Arc::new(
                runr::repository::fs::FsUnitRepository::try_new_with_history(&root, log_dir)
                    .await?,
            );
            fs_repo.refresh().await?;
            let repo = fs_repo.clone();
            let time_provider = Arc::new(runr::orchestration::SystemTimeProvider::new());
            let scheduler = Arc::new(runr::orchestration::DefaultTimerScheduler::new(
                time_provider.clone(),
            ));

            // Bootstrap UnitManager
            let manager = Arc::new(
                runr::orchestration::UnitManager::bootstrap(repo.clone(), scheduler).await?,
            );
            // The supervisor knows how long the slowest service may need to stop.
            let shutdown_budget = manager.supervisor().shutdown_timeout() + Duration::from_secs(10);
            let halt = manager.shutdown_signal().subscribe();

            // HTTP API: build Router and start server
            let time: Arc<dyn runr::orchestration::TimeProvider> = time_provider;
            let metrics = Arc::new(runr::common::metrics::MetricsProvider::new(time.clone()));
            let api_impl =
                runr::http::HttpApiImpl::new_with_manager(manager, time.clone(), metrics);
            // Keep an Arc to the API facade so we can trigger shutdown from the signal handler
            let api: Arc<dyn runr::http::dto::RunrHttpApi> = Arc::new(api_impl);
            let app = runr::http::build_router(api.clone());

            // Background on demand services controller
            let bg_store = Arc::new(
                runr::repository::background_store::BackgroundStore::with_units_root(
                    std::path::Path::new(root),
                ),
            );
            let runner: Arc<dyn runr::orchestration::process::runner::ProcessRunner> =
                Arc::new(runr::orchestration::process::runner_unix::RealProcessRunner);
            let bg_log_dir = std::path::Path::new(log_dir).join("background");
            let bg_ctrl = Arc::new(runr::http::controllers::BackgroundController::with_log_dir(
                bg_store, runner, time, bg_log_dir,
            ));
            // Reconcile background services state on startup
            if let Err(e) = bg_ctrl.reconcile().await {
                tracing::warn!(error=%e, "failed to reconcile background services");
            }
            // Merge background routes into main app under /api/v1
            let bg_router = runr::http::build_background_router(bg_ctrl);
            let bg_api_v1 = axum::Router::new().nest("/api/v1", bg_router);
            let app = app.merge(bg_api_v1);

            // Start syslog server if configured
            let syslog_server: Option<Arc<runr::syslog::SyslogServer>> = if let Some(
                syslog_conf_path,
            ) = syslog_conf
            {
                match runr::syslog::SyslogConfig::load_from_file(syslog_conf_path) {
                    Ok(syslog_config) => match runr::syslog::SyslogServer::new(syslog_config) {
                        Ok(server) => {
                            let server = Arc::new(server);
                            let server_handle = server.clone();
                            tokio::spawn(async move {
                                if let Err(e) = server_handle.run().await {
                                    tracing::error!(error=%e, "syslog server failed");
                                }
                            });
                            tracing::info!(config=%syslog_conf_path, "syslog server started");
                            Some(server)
                        }
                        Err(e) => {
                            tracing::error!(error=%e, "failed to create syslog server");
                            None
                        }
                    },
                    Err(e) => {
                        tracing::error!(error=%e, config=%syslog_conf_path, "failed to load syslog config");
                        None
                    }
                }
            } else {
                None
            };

            let exit_code = Arc::new(AtomicI32::new(0));
            let exit_code_of_signal = Arc::clone(&exit_code);
            let api_for_shutdown = Arc::clone(&api);
            let serve_result = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    // Either a termination signal, or a shutdown requested from
                    // inside (Restart=halt, POST /daemon/shutdown).
                    let requested_code = tokio::select! {
                        code = halt.wait() => {
                            tracing::error!(exit_code = code, "halt requested: stopping all services and shutting down");
                            code
                        }
                        _ = termination_signal() => {
                            tracing::info!("shutdown signal received; invoking supervisor shutdown");
                            0
                        }
                    };
                    // Wait as long as the slowest service is allowed to stop.
                    let clean = stop_all_services(&api_for_shutdown, shutdown_budget).await;
                    // Shutdown syslog server if running
                    if let Some(ref syslog) = syslog_server {
                        tracing::info!("shutting down syslog server");
                        syslog.shutdown();
                    }
                    let code = if requested_code != 0 {
                        requested_code
                    } else if clean {
                        0
                    } else {
                        1
                    };
                    exit_code_of_signal.store(code, Ordering::SeqCst);
                })
                .await;
            if let Err(e) = serve_result {
                // The API server died: do not leave the started services behind.
                tracing::error!(error = %e, "HTTP server failed; stopping all services");
                let _ = stop_all_services(&api, shutdown_budget).await;
                return Err(e.into());
            }
            let code = exit_code.load(Ordering::SeqCst);
            tracing::info!(exit_code = code, "supervisor is down now");
            if code != 0 {
                std::process::exit(code);
            }
        }
        cli::Command::BddTest {
            test_binary,
            root,
            test_args,
        } => {
            #[cfg(unix)]
            unsafe {
                libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            }

            tracing::info!("runr bdd-test mode starting...");

            // Linux: if running as PID 1, initialize cgroup v2 hierarchy
            #[cfg(target_os = "linux")]
            {
                if runr::cgroup::pid1::is_pid_one() {
                    let cgroup_root = std::path::Path::new("/sys/fs/cgroup");
                    if let Err(e) = runr::cgroup::pid1::setup_pid1_cgroup(cgroup_root) {
                        tracing::warn!(error = %e, "failed to initialize pid1 cgroup");
                    }
                }
            }

            // Set up environment variables
            let log_dir = "/var/log/runr";
            unsafe {
                std::env::set_var("RUNR_LOG_DIR", log_dir);
                std::env::set_var("RUNR_CGROUP_DIR", "/sys/fs/cgroup");
                std::env::set_var("RUNR_PROC_DIR", "/proc");
                // Signal to tests that we're running in embedded mode
                std::env::set_var("RUNR_MODE_EMBEDDED", "1");
            }

            // Shared dependencies
            let fs_repo = Arc::new(
                runr::repository::fs::FsUnitRepository::try_new_with_history(&root, log_dir)
                    .await?,
            );
            fs_repo.refresh().await?;
            let repo = fs_repo.clone();
            let time_provider = Arc::new(runr::orchestration::SystemTimeProvider::new());
            let scheduler = Arc::new(runr::orchestration::DefaultTimerScheduler::new(
                time_provider.clone(),
            ));

            // Bootstrap UnitManager
            let manager = Arc::new(
                runr::orchestration::UnitManager::bootstrap(repo.clone(), scheduler).await?,
            );

            // HTTP API
            let time: Arc<dyn runr::orchestration::TimeProvider> = time_provider;
            let metrics = Arc::new(runr::common::metrics::MetricsProvider::new(time.clone()));
            let api_impl =
                runr::http::HttpApiImpl::new_with_manager(manager, time.clone(), metrics);
            let api: Arc<dyn runr::http::dto::RunrHttpApi> = Arc::new(api_impl);
            let app = runr::http::build_router(api.clone());

            // Background services controller
            let bg_store = Arc::new(
                runr::repository::background_store::BackgroundStore::with_units_root(
                    std::path::Path::new(root),
                ),
            );
            let runner: Arc<dyn runr::orchestration::process::runner::ProcessRunner> =
                Arc::new(runr::orchestration::process::runner_unix::RealProcessRunner);
            let bg_log_dir = std::path::Path::new(log_dir).join("background");
            let bg_ctrl = Arc::new(runr::http::controllers::BackgroundController::with_log_dir(
                bg_store, runner, time, bg_log_dir,
            ));
            if let Err(e) = bg_ctrl.reconcile().await {
                tracing::warn!(error=%e, "failed to reconcile background services");
            }
            let bg_router = runr::http::build_background_router(bg_ctrl);
            let bg_api_v1 = axum::Router::new().nest("/api/v1", bg_router);
            let app = app.merge(bg_api_v1);

            // Start HTTP server
            let addr = cli.http_listen_api.clone();
            tracing::info!(%addr, "HTTP API listening");
            let listener = tokio::net::TcpListener::bind(&addr).await?;

            // Spawn HTTP server in background
            let server_handle = tokio::spawn(async move { axum::serve(listener, app).await });

            // Wait a bit for server to start
            sleep(Duration::from_millis(500)).await;

            // Run BDD tests as child process
            tracing::info!(binary = %test_binary, "starting BDD tests");
            let mut cmd = std::process::Command::new(test_binary);
            cmd.args(test_args);

            // Pass through environment variables
            if let Ok(tags) = std::env::var("TAGS") {
                cmd.env("TAGS", tags);
            }
            if let Ok(rust_log) = std::env::var("RUST_LOG") {
                cmd.env("RUST_LOG", rust_log);
            }
            cmd.env("RUNR_MODE_EMBEDDED", "1");
            cmd.env("RUNR_HTTP_API", format!("http://{}", cli.http_listen_api));

            let status = cmd.status()?;
            let exit_code = status.code().unwrap_or(1);

            tracing::info!(exit_code = exit_code, "BDD tests finished");

            // Shutdown supervisor
            if let Ok(ack) = api.shutdown().await {
                let id = ack.action_id.clone();
                let timeout = Duration::from_secs(10);
                let start = Instant::now();
                loop {
                    if start.elapsed() >= timeout {
                        tracing::warn!(action_id=%id, "shutdown wait timeout reached");
                        break;
                    }
                    match api.action_status(&id).await {
                        Ok(status) => match status.state {
                            ActionState::Succeeded | ActionState::Failed => break,
                            _ => {}
                        },
                        Err(_) => break,
                    }
                    sleep(Duration::from_millis(100)).await;
                }
            }

            // Abort HTTP server
            server_handle.abort();

            // Exit with test exit code
            std::process::exit(exit_code);
        }
        _ => {
            // All other commands are handled in the cli module
            cli::run_cli_command(&cli).await?;
        }
    }

    Ok(())
}
