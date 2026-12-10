pub mod client;
pub mod commands;
pub mod conversions;
pub mod journalctl;
pub mod output;
pub mod systemctl;
pub mod systemd_run;

use anyhow::Result;
use clap::{Args, Parser, Subcommand, ValueEnum};
use runr::http::dto::UnitKind;
use runr::http_client::RunrClient;
use serde::Serialize;

/// CLI options for the `runr` binary
#[derive(Debug, Parser)]
#[command(
    name = "runr",
    about = "Runr supervisor for systemd-compatible units.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// HTTP API address (global for all subcommands)
    /// Default: 127.0.0.1:8010
    #[arg(
        long = "http-listen-api",
        default_value = "127.0.0.1:8010",
        global = true
    )]
    pub http_listen_api: String,

    /// Log level for application output
    /// Possible values: INFO, DEBUG, WARN, ERROR
    #[arg(long = "log-level", value_enum, global = true, default_value = "info")]
    pub log_level: LogLevelCli,

    /// Do not print table header (handy for scripting)
    #[arg(long = "no-header", global = true, default_value_t = false)]
    pub no_header: bool,

    /// Suppress all output (exit code still works)
    #[arg(short = 'q', long = "quiet", global = true, default_value_t = false)]
    pub quiet: bool,

    /// Color mode: auto, always, never
    #[arg(long = "color", global = true, default_value = "auto", value_enum)]
    pub color: ColorMode,

    /// Subcommand
    #[command(subcommand)]
    pub command: Command,
}

/// Color output mode
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    /// Auto-detect based on terminal
    Auto,
    /// Always use colors
    Always,
    /// Never use colors
    Never,
}

/// Log levels supported by CLI
#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevelCli {
    /// Info level
    Info,
    /// Debug level
    Debug,
    /// Warn level
    Warn,
    /// Error level
    Error,
}

/// CLI subcommands
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start supervisor daemon and HTTP API
    /// Accepts units root directory (default: /etc/runr)
    Supervisor {
        /// Units root (systemd-compatible)
        #[arg(value_name = "ROOT", default_value = "/etc/runr/")]
        root: String,

        /// Base directory for service logs (overrides RUNR_LOG_DIR)
        #[arg(long = "log-dir", default_value = "/var/log/runr")]
        log_dir: String,

        /// How long to wait for log file appearance when following (ms)
        #[arg(long = "log-follow-timeout-ms", default_value_t = 5000)]
        log_follow_timeout_ms: u64,

        /// Interval between log file presence checks when following (ms)
        #[arg(long = "log-follow-interval-ms", default_value_t = 200)]
        log_follow_interval_ms: u64,

        /// Buffer size for log collection per stream (bytes)
        /// Can be overridden by environment variable RUNR_LOG_BUFFER_SIZE
        #[arg(long = "log-buffer-size", default_value_t = 8_192)]
        log_buffer_size: usize,

        /// Cgroup v2 root directory (default: /sys/fs/cgroup)
        #[arg(long = "cgroup-dir", default_value = "/sys/fs/cgroup")]
        cgroup_dir: String,

        /// Proc filesystem root directory (default: /proc)
        #[arg(long = "proc-dir", default_value = "/proc")]
        proc_dir: String,

        /// Path to syslog configuration file (enables syslog server)
        #[arg(long = "syslog-conf")]
        syslog_conf: Option<String>,
    },

    // ------- Service / Timer controls -------
    /// Start one or more services or timers
    Start {
        #[arg(required = true, num_args = 1..)]
        names: Vec<String>,
    },
    /// Stop one or more services or timers
    Stop {
        #[arg(required = true, num_args = 1..)]
        names: Vec<String>,
    },
    /// Restart one or more services
    Restart {
        #[arg(required = true, num_args = 1..)]
        names: Vec<String>,
    },
    /// Send reload to a service
    Reload { name: String },
    /// Send a signal to service process(es)
    Kill {
        name: String,
        #[command(flatten)]
        kill: KillArgs,
    },
    /// Stream logs from a service
    Log {
        /// Service name (e.g., myapp.service)
        name: String,
        /// Number of lines to show from the end (default: 10)
        #[arg(short = 'n', long = "lines", default_value_t = 10)]
        lines: u64,
        /// Follow log output (like tail -f)
        #[arg(short = 'f', long = "follow")]
        follow: bool,
    },

    /// Enable a unit (service or timer)
    Enable {
        name: String,
        #[command(flatten)]
        enable: EnableArgs,
    },
    /// Disable a unit (service or timer)
    Disable {
        name: String,
        #[command(flatten)]
        disable: DisableArgs,
    },

    // ------- Listing / status -------
    /// Service status or summary for all services
    Status {
        #[arg(value_name = "NAME.service")]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List services
    ListServices {
        #[arg(long)]
        json: bool,
        /// Filter by state (case-insensitive, can be specified multiple times)
        #[arg(long = "state", value_delimiter = ',')]
        state: Vec<String>,
    },
    /// List timers
    ListTimers {
        #[arg(long)]
        json: bool,
        /// Filter by state (case-insensitive, can be specified multiple times)
        #[arg(long = "state", value_delimiter = ',')]
        state: Vec<String>,
    },
    /// Show timer run history
    TimerHistory { name: String },
    /// Summary list of units
    #[command(visible_alias = "list")]
    ListUnits {
        /// Filter by unit type: service, timer
        #[arg(long = "type", alias = "kind", value_enum)]
        kind: Option<UnitTypeCli>,
        #[arg(long)]
        json: bool,
        /// Filter by state (case-insensitive, can be specified multiple times)
        #[arg(long = "state", value_delimiter = ',')]
        state: Vec<String>,
    },
    /// List cgroup_procs_path configs
    ListCgroups {
        #[arg(long)]
        json: bool,
    },

    // ------- Repository -------
    /// Reload unit files from filesystem repository (rescan/refresh)
    DaemonReload,

    // ------- Meta -------
    /// Liveness probe
    Healthz,
    /// Readiness probe
    Readyz,

    /// Alias for daemon info (info about supervisor process)
    Info {
        #[arg(long)]
        json: bool,
    },

    /// Show unit file content
    Cat {
        /// Unit name (e.g., myapp or myapp.service)
        name: String,
    },

    /// Check if a unit is active (exit 0 if active, 3 otherwise)
    IsActive {
        /// Unit name
        name: String,
    },
    /// Check if a unit is in failed state (exit 0 if failed, 1 otherwise)
    IsFailed {
        /// Unit name
        name: String,
    },
    /// Check if a unit is enabled (exit 0 if enabled, 1 otherwise)
    IsEnabled {
        /// Unit name
        name: String,
    },

    /// Show unit status (alias for status)
    Show {
        #[arg(value_name = "NAME")]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },

    // ------- Background on demand services -------
    /// Background on demand services (long-running oneshot processes)
    #[command(subcommand)]
    Background(BackgroundCommand),

    // ------- Shell completion -------
    /// Generate shell completion
    Completion {
        /// Shell type: bash, zsh, fish, powershell, elvish
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    // ------- BDD Test Runner (internal, for Docker testing) -------
    /// Run BDD tests with supervisor as PID 1 (internal command for Docker testing)
    #[command(hide = true)]
    BddTest {
        /// Path to BDD test binary
        #[arg(long, default_value = "/usr/local/bin/bdd-tests")]
        test_binary: String,

        /// Units root directory
        #[arg(long, default_value = "/etc/runr")]
        root: String,

        /// Additional arguments to pass to test binary
        #[arg(trailing_var_arg = true)]
        test_args: Vec<String>,
    },
}

/// Subcommands for background on demand services
#[derive(Debug, Subcommand, Clone)]
pub enum BackgroundCommand {
    /// Run a new background service (returns UUID)
    Run {
        /// User to run as (name or uid)
        #[arg(long)]
        user: Option<String>,
        /// Group to run as (name or gid)
        #[arg(long)]
        group: Option<String>,
        /// Environment variables KEY=VAL (can be specified multiple times)
        #[arg(long = "env")]
        envs: Vec<String>,
        /// Working directory
        #[arg(long = "cwd")]
        cwd: Option<String>,
        /// Full path to cgroup.procs file to join (e.g. /sys/fs/cgroup/my_slice/cgroup.procs)
        #[arg(long = "cgroup-procs-path")]
        cgroup_procs_path: Option<String>,
        /// Time to wait for the process to exit after SIGTERM before sending SIGKILL (seconds)
        #[arg(
            long = "kill-timeout",
            default_value = "90",
            value_parser = clap::value_parser!(u64).range(1..=31_536_000)
        )]
        kill_timeout_sec: u64,
        /// Machine-readable output
        #[arg(long, default_value_t = false)]
        json: bool,
        /// Command and arguments after `--`
        #[arg(value_name = "COMMAND ...", trailing_var_arg = true, required = true)]
        cmd: Vec<String>,
    },
    /// List all background services
    List {
        /// Machine-readable output
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// Get status of a background service
    Status {
        /// Service UUID
        id: String,
        /// Machine-readable output
        #[arg(long, default_value_t = false)]
        json: bool,
    },
    /// View log of a background service
    Log {
        /// Service UUID
        id: String,
    },
    /// Remove a background service (stops if running, deletes logs)
    Remove {
        /// Service UUID
        id: String,
    },
    /// Stop a running background service (kill and mark as Failed)
    Stop {
        /// Service UUID
        id: String,
    },
    /// Kill a running background service
    Kill {
        /// Service UUID
        id: String,
        #[command(flatten)]
        kill: KillArgs,
    },
}

#[derive(Debug, Args, Clone)]
pub struct EnableArgs {
    /// Also start the unit immediately (default: false)
    #[arg(long, default_value_t = false)]
    pub now: bool,
}

#[derive(Debug, Args, Clone)]
pub struct DisableArgs {
    /// Also stop the unit immediately (default: false)
    #[arg(long, default_value_t = false)]
    pub now: bool,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitTypeCli {
    Service,
    Timer,
}

#[derive(Debug, Args, Clone)]
pub struct KillArgs {
    /// Signal: term|kill|int|hup
    #[arg(long, value_enum, default_value_t = KillSigCli::Term)]
    pub sig: KillSigCli,
    /// Scope for --sig kill: main (only the main process) or group (the whole process group)
    #[arg(long, value_enum, default_value_t = KillScopeCli::Group)]
    pub scope: KillScopeCli,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, ValueEnum)]
pub enum KillSigCli {
    Term,
    Kill,
    Int,
    Hup,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, ValueEnum)]
pub enum KillScopeCli {
    Main,
    Group,
}

impl Command {
    pub fn name(&self) -> &str {
        match self {
            Command::Supervisor { .. } => "supervisor",
            Command::Start { .. } => "start",
            Command::Stop { .. } => "stop",
            Command::Restart { .. } => "restart",
            Command::Reload { .. } => "reload",
            Command::Kill { .. } => "kill",
            Command::Log { .. } => "log",
            Command::Enable { .. } => "enable",
            Command::Disable { .. } => "disable",
            Command::Status { .. } => "status",
            Command::ListServices { .. } => "list-services",
            Command::ListTimers { .. } => "list-timers",
            Command::TimerHistory { .. } => "timer-history",
            Command::ListUnits { .. } => "list-units",
            Command::ListCgroups { .. } => "list-cgroups",
            Command::DaemonReload => "daemon-reload",
            Command::Healthz => "healthz",
            Command::Readyz => "readyz",
            Command::Info { .. } => "info",
            Command::Cat { .. } => "cat",
            Command::IsActive { .. } => "is-active",
            Command::IsFailed { .. } => "is-failed",
            Command::IsEnabled { .. } => "is-enabled",
            Command::Show { .. } => "show",
            Command::Background { .. } => "background",
            Command::Completion { .. } => "completion",
            Command::BddTest { .. } => "bdd-test",
        }
    }
}

async fn resolve_unit_name(client: &RunrClient, name: &str) -> Result<(String, UnitKind)> {
    if name.ends_with(".timer") {
        return Ok((
            name.strip_suffix(".timer").unwrap().to_string(),
            UnitKind::Timer,
        ));
    }
    if name.ends_with(".service") {
        return Ok((
            name.strip_suffix(".service").unwrap().to_string(),
            UnitKind::Service,
        ));
    }

    let units = client.list_units().await?;

    // Check if it exists as a service
    if units
        .iter()
        .any(|u| u.name == name && u.kind == UnitKind::Service)
    {
        return Ok((name.to_string(), UnitKind::Service));
    }

    // Check if it exists as a timer
    if units
        .iter()
        .any(|u| u.name == name && u.kind == UnitKind::Timer)
    {
        return Ok((name.to_string(), UnitKind::Timer));
    }

    // Default to service if not found (or return error if preferred, but let's follow the requirement)
    Err(anyhow::anyhow!(
        "Unit {} not found (as service or timer)",
        name
    ))
}

/// Client-side CLI command handler (everything except launching the Supervisor daemon)
pub async fn run_cli_command(cli: &Cli) -> Result<()> {
    tracing::debug!(command = cli.command.name(), "executing cli command");

    // Initialize global output flags
    output::set_quiet(cli.quiet);
    output::set_color_mode(cli.color);

    let show_header = !cli.no_header;
    let client = client::make_client(cli)?;

    match &cli.command {
        Command::Supervisor { .. } => {
            unreachable!("Supervisor must not be handled in cli::run_cli_command");
        }

        // Service / Timer controls
        Command::Start { names } => {
            for name in names {
                let (resolved_name, kind) = resolve_unit_name(&client, name).await?;
                match kind {
                    UnitKind::Timer => {
                        commands::timers::handle_start_timer(&client, &resolved_name).await?
                    }
                    _ => {
                        commands::services::handle_start(&client, &resolved_name, show_header)
                            .await?
                    }
                }
            }
            Ok(())
        }
        Command::Stop { names } => {
            for name in names {
                let (resolved_name, kind) = resolve_unit_name(&client, name).await?;
                match kind {
                    UnitKind::Timer => {
                        commands::timers::handle_stop_timer(&client, &resolved_name).await?
                    }
                    _ => {
                        commands::services::handle_stop(&client, &resolved_name, show_header)
                            .await?
                    }
                }
            }
            Ok(())
        }
        Command::Restart { names } => {
            for name in names {
                let (resolved_name, _kind) = resolve_unit_name(&client, name).await?;
                commands::services::handle_restart(&client, &resolved_name, show_header).await?;
            }
            Ok(())
        }
        Command::Reload { name } => {
            let (name, _kind) = resolve_unit_name(&client, name).await?;
            commands::services::handle_reload(&client, &name, show_header).await
        }
        Command::Kill { name, kill } => {
            let (name, _kind) = resolve_unit_name(&client, name).await?;
            commands::services::handle_kill(&client, &name, kill).await
        }
        Command::Log {
            name,
            lines,
            follow,
        } => {
            let (name, _kind) = resolve_unit_name(&client, name).await?;
            commands::services::handle_log(&client, &name, *lines, *follow).await
        }

        Command::Enable { name, enable } => {
            let (name, kind) = resolve_unit_name(&client, name).await?;
            match kind {
                UnitKind::Timer => {
                    commands::timers::handle_enable_timer(&client, &name, enable.now).await
                }
                _ => commands::services::handle_enable_service(&client, &name, enable.now).await,
            }
        }
        Command::Disable { name, disable } => {
            let (name, kind) = resolve_unit_name(&client, name).await?;
            match kind {
                UnitKind::Timer => {
                    commands::timers::handle_disable_timer(&client, &name, disable.now).await
                }
                _ => commands::services::handle_disable_service(&client, &name, disable.now).await,
            }
        }

        // Listing / status
        Command::Status { name, json } => {
            commands::listing::handle_status(&client, name.as_deref(), *json, show_header).await
        }
        Command::ListServices { json, state } => {
            commands::listing::handle_list_services(&client, *json, show_header, state).await
        }
        Command::ListTimers { json, state } => {
            commands::listing::handle_list_timers(&client, *json, show_header, state).await
        }
        Command::TimerHistory { name } => {
            commands::timers::handle_timer_history(&client, name, show_header).await
        }
        Command::ListUnits { kind, json, state } => {
            commands::listing::handle_list_units(&client, *kind, *json, show_header, state).await
        }
        Command::ListCgroups { json } => {
            commands::listing::handle_list_cgroups(&client, *json, show_header).await
        }

        // Repository
        Command::DaemonReload => {
            commands::repository::handle_refresh_units(&client, show_header).await
        }

        // Meta
        Command::Healthz => commands::meta::handle_healthz(&client, show_header).await,
        Command::Readyz => commands::meta::handle_readyz(&client, show_header).await,
        Command::Info { json } => commands::meta::handle_info(&client, *json, show_header).await,
        Command::Cat { name } => commands::services::handle_cat(&client, name).await,
        Command::IsActive { name } => {
            let (resolved, _kind) = resolve_unit_name(&client, name).await?;
            commands::checks::handle_is_active(&client, &resolved).await
        }
        Command::IsFailed { name } => {
            let (resolved, _kind) = resolve_unit_name(&client, name).await?;
            commands::checks::handle_is_failed(&client, &resolved).await
        }
        Command::IsEnabled { name } => {
            let (resolved, kind) = resolve_unit_name(&client, name).await?;
            commands::checks::handle_is_enabled(&client, &resolved, kind).await
        }
        Command::Show { name, json } => {
            commands::listing::handle_status(&client, name.as_deref(), *json, show_header).await
        }

        // Background on demand services
        Command::Background(bg_cmd) => match bg_cmd {
            BackgroundCommand::Run {
                user,
                group,
                envs,
                cwd,
                cgroup_procs_path,
                kill_timeout_sec,
                json,
                cmd,
            } => {
                let params = commands::background::RunParams {
                    exec: cmd.clone(),
                    user: user.clone(),
                    group: group.clone(),
                    envs: envs.clone(),
                    cwd: cwd.clone(),
                    cgroup_procs_path: cgroup_procs_path.clone(),
                    kill_timeout_sec: Some(*kill_timeout_sec),
                };
                let output = commands::background::OutputOptions {
                    json: *json,
                    show_header,
                };
                commands::background::handle_run(&client, params, output).await
            }
            BackgroundCommand::List { json } => {
                commands::background::handle_list(&client, *json, show_header).await
            }
            BackgroundCommand::Status { id, json } => {
                let id = commands::background::resolve_bg_id(&client, id).await?;
                commands::background::handle_status(&client, &id, *json, show_header).await
            }
            BackgroundCommand::Log { id } => {
                let id = commands::background::resolve_bg_id(&client, id).await?;
                commands::background::handle_log(&client, &id).await
            }
            BackgroundCommand::Remove { id } => {
                let id = commands::background::resolve_bg_id(&client, id).await?;
                commands::background::handle_remove(&client, &id).await
            }
            BackgroundCommand::Stop { id } => {
                let id = commands::background::resolve_bg_id(&client, id).await?;
                commands::background::handle_stop(&client, &id).await
            }
            BackgroundCommand::Kill { id, kill } => {
                let id = commands::background::resolve_bg_id(&client, id).await?;
                commands::background::handle_kill(&client, &id, kill.sig).await
            }
        },

        // Completion
        Command::Completion { shell } => {
            use clap::CommandFactory;
            let mut cmd = Cli::command();
            let name = cmd.get_name().to_string();
            clap_complete::generate(*shell, &mut cmd, name, &mut std::io::stdout());
            Ok(())
        }

        // BddTest is handled in main.rs (like Supervisor)
        Command::BddTest { .. } => {
            unreachable!("BddTest must not be handled in cli::run_cli_command");
        }
    }
}
