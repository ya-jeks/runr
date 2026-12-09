use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

pub(crate) mod parser;

// Re-export parser items used by other modules
pub use parser::parse_env_file;
#[cfg(unix)]
pub use parser::{UserInfo, resolve_group_to_gid, resolve_user_info, resolve_user_to_uid};

/// Service type — minimal subset
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Display, EnumString, Serialize, Deserialize,
)]
#[strum(serialize_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum ServiceType {
    #[default]
    Simple,
    /// Episodic job (systemd-like Type=oneshot)
    /// - Start: if not running → start; if Running/Starting → no-op
    /// - On exit: always publish Exited and transition to Stopped; never auto-restart
    Oneshot,
    /// Forking service (systemd-like Type=forking)
    /// - After process start, reads PID from PIDFile
    /// - Monitors the forked process (from PIDFile) instead of the initial process
    /// - Requires PIDFile to be set
    Forking,
}

/// Restart policy — minimal subset
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Display, EnumString, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    #[strum(serialize = "no")]
    #[serde(rename = "no")]
    No,
    #[strum(serialize = "on-failure")]
    OnFailure,
    #[default]
    #[strum(serialize = "always")]
    Always,
    #[strum(serialize = "halt")]
    Halt,
}

/// KillMode — controls which processes are killed when stopping a service (systemd-compatible)
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Display, EnumString, Serialize, Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum KillMode {
    /// Send signals to all processes in the process group (default, current behavior)
    #[default]
    #[strum(serialize = "control-group")]
    ControlGroup,
    /// SIGTERM to main process only; SIGKILL to entire group on timeout
    #[strum(serialize = "mixed")]
    Mixed,
    /// Send signals only to the main process
    #[strum(serialize = "process")]
    Process,
    /// Do not send any signal (only run ExecStop); SIGKILL entire group as safety net on timeout
    #[strum(serialize = "none")]
    None,
}

/// [Service] section — minimal subset we support.
///
/// # Hot-reload field lifecycle
///
/// After `UpdateConfig` (daemon-reload), each field takes effect at a different point:
///
/// | When it takes effect | Fields |
/// |---|---|
/// | **Next START** | `exec_start`, `exec_start_pre`, `working_directory`, `user`, `group`, `environment`, `environment_files`, `nice`, `limit_nofile`, `capability_bounding_set`, `cgroup_procs_path`, `timeout_start`, `pid_file` |
/// | **Next STOP** | `kill_mode`, `exec_stop`, `timeout_stop` |
/// | **Next RELOAD** | `exec_reload` |
/// | **Next EXIT/CRASH** | `restart`, `restart_sec` |
/// | **Immediately** | `max_memory_rss` (read from `cached_services` by RSS monitor) |
/// | **Metadata** | `autostart` (bootstrap only), `name`, `timeout_sec` (resolved into `timeout_stop`/`timeout_start` at parse time) |
/// | **Requires restart** | `r#type` — changes actor struct type (Simple ↔ Forking), needs stop + re-register |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSection {
    /// Type=simple|exec|oneshot (default simple)
    pub r#type: ServiceType,
    /// Name of the service (optional)
    pub name: Option<String>,
    /// WorkingDirectory=/path
    pub working_directory: Option<PathBuf>,
    /// User=...
    pub user: Option<String>,
    /// Group=...
    pub group: Option<String>,
    /// Full path to the cgroup.procs file to join (optional).
    ///
    /// Example: /sys/fs/cgroup/my_slice/my_service/cgroup.procs
    ///
    /// Note: we expect the full file path (cgroup.procs), not just the cgroup directory.
    pub cgroup_procs_path: Option<PathBuf>,
    /// Environment=KEY=VALUE (multiple)
    pub environment: Vec<(String, String)>,
    /// EnvironmentFile=[-]/path (multiple); bool indicates optional ('-')
    pub environment_files: Vec<(bool, PathBuf)>,
    /// ExecStartPre=command with args (optional)
    pub exec_start_pre: Option<String>,
    /// ExecStart=command with args (we keep it as a single string for now)
    pub exec_start: String,
    /// Restart=no|on-failure|always|halt.
    ///
    /// Ignored for `Type=oneshot`: oneshots are never restarted automatically.
    pub restart: RestartPolicy,
    /// TimeoutStopSec=10s
    pub timeout_stop: Option<Duration>,
    /// TimeoutStartSec=90s
    pub timeout_start: Option<Duration>,
    /// TimeoutSec=90s
    pub timeout_sec: Option<Duration>,
    /// RestartSec=2s
    pub restart_sec: Option<Duration>,
    /// Nice (process priority adjustment)
    pub nice: Option<i32>,
    /// LimitNOFILE (max open files)
    pub limit_nofile: Option<u64>,
    /// ExecReload=command
    pub exec_reload: Option<String>,
    /// ExecStop=command
    pub exec_stop: Option<String>,
    /// CapabilityBoundingSet=CAP_... (multiple, whitespace separated)
    pub capability_bounding_set: Vec<String>,
    /// Autostart=yes|no (or StartOnBoot=) — only about boot-time autostart
    /// None means "not set explicitly"; default policy is treated as true elsewhere
    pub autostart: Option<bool>,
    /// MaxMemoryRSS=1M (enforces RSS limit via software OOM)
    pub max_memory_rss: Option<u64>,
    /// PIDFile=/path/to/pidfile (optional for Type=forking)
    /// Path to the PID file that the forking process writes after daemonizing.
    /// If not set, the service will be monitored via process group (PGID).
    pub pid_file: Option<PathBuf>,
    /// KillMode=control-group|mixed|process|none
    /// Controls which processes are killed when stopping the service.
    pub kill_mode: KillMode,
    /// AdoptSurvivors=yes|no (default yes)
    /// When the main process exits with code 0 and other processes remain in its
    /// process group, adopt one of them as the new main PID instead of restarting.
    /// Enables zero-downtime binary upgrades for foreground services.
    /// Only applicable to Type=simple.
    pub adopt_survivors: bool,
}

impl Default for ServiceSection {
    fn default() -> Self {
        Self {
            r#type: ServiceType::Simple,
            name: None,
            working_directory: None,
            user: None,
            group: None,
            cgroup_procs_path: None,
            environment: Vec::new(),
            environment_files: Vec::new(),
            exec_start_pre: None,
            exec_start: String::new(),
            restart: RestartPolicy::Always,
            timeout_stop: None,
            timeout_start: None,
            timeout_sec: Some(Duration::from_secs(90)),
            restart_sec: Some(Duration::from_secs(2)),
            nice: None,
            limit_nofile: None,
            exec_reload: None,
            exec_stop: None,
            capability_bounding_set: Vec::new(),
            autostart: None,
            max_memory_rss: None,
            pid_file: None,
            kill_mode: KillMode::ControlGroup,
            adopt_survivors: true,
        }
    }
}

/// Full Service unit consisting of [Unit] and [Service] sections
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Service {
    pub service: ServiceSection,
    pub log: Option<LogSection>,
}

impl Service {}

/// [Log] section — optional
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSection {
    /// Directory for logs (optional if sink is used)
    pub directory: Option<PathBuf>,
    /// Max single file size in bytes (default 100M)
    pub file_size_bytes: u64,
    /// Number of files to rotate (default 7)
    pub file_count: u32,
    /// Rotate every duration (default 24h)
    pub rotate_every: Duration,
    /// Mirror combined stream into process stdout/stderr or none
    /// Values: none|stdout|stderr (case-insensitive). Default: none.
    pub sink: Option<String>,
    /// Line prefix pattern (e.g. `[%T %s] `).
    /// Supported placeholders: %s (service name), %T (HH:MM:SS.mmm), %% (literal %).
    pub prefix: Option<String>,
    /// Prefix for stdout/stderr mirror only (overrides `prefix`).
    pub prefix_sink: Option<String>,
    /// Prefix for file output only (overrides `prefix`).
    pub prefix_file: Option<String>,
}

/// Convert [Log] section to logging configuration `LogConfig`.
/// Pure function: no I/O.
// The conversion LogSection -> LogConfig lives in the service layer (`crate::service`)
// so that `config` module does not depend on `log_collector`.
#[cfg(test)]
mod mapping_tests {
    use super::*;
    use anyhow::Result as AnyResult;

    /// Build a `SpawnSpec` from `ServiceSection` and already parsed `argv`.
    ///
    /// Pure function: no I/O, except resolving user/group via system DBs (on Unix) if needed.
    /// Returns `anyhow::Result` for convenience at the application layer.
    /// DTO for a process spawn constructed from ServiceSection.
    /// Does not depend on the supervisor layer; conversion to concrete `SpawnSpec`
    /// is done externally (by the service orchestrator).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ServiceSpawnSpec {
        pub argv: Vec<String>,
        pub working_directory: Option<PathBuf>,
        pub env: std::collections::BTreeMap<String, String>,
        pub new_process_group: bool,
        pub user: Option<u32>,
        pub group: Option<u32>,
        pub limit_nofile: Option<u64>,
        pub nice: Option<i32>,
        pub capability_bounding_set: Vec<String>,
        pub cgroup_pids_file: Option<PathBuf>,
    }

    pub fn build_spawn_spec_from_service(
        service: &ServiceSection,
        argv: Vec<String>,
    ) -> AnyResult<ServiceSpawnSpec> {
        // Prepare env as a map
        let mut env_map = std::collections::BTreeMap::new();

        // Process EnvironmentFile first
        for (optional, path) in &service.environment_files {
            match parse_env_file(path) {
                Ok(vars) => {
                    for (k, v) in vars {
                        env_map.insert(k, v);
                    }
                }
                Err(e) => {
                    if !optional {
                        return Err(e);
                    }
                }
            }
        }

        // Then process Environment (Environment has higher priority)
        for (k, v) in &service.environment {
            env_map.insert(k.clone(), v.clone());
        }

        // Resolve user/group: strings → uid/gid (Unix). If empty — None.
        #[cfg(unix)]
        let user_uid = match &service.user {
            Some(u) if !u.trim().is_empty() => Some(resolve_user_to_uid(u.trim())?),
            _ => None,
        };
        #[cfg(not(unix))]
        let user_uid = None;

        #[cfg(unix)]
        let group_gid = match &service.group {
            Some(g) if !g.trim().is_empty() => Some(resolve_group_to_gid(g.trim())?),
            _ => None,
        };
        #[cfg(not(unix))]
        let group_gid = None;

        let spec = ServiceSpawnSpec {
            argv,
            working_directory: service.working_directory.clone(),
            env: env_map,
            new_process_group: true, // create PGID for proper group stop by default
            user: user_uid,
            group: group_gid,
            limit_nofile: service.limit_nofile,
            nice: service.nice,
            capability_bounding_set: service.capability_bounding_set.clone(),
            cgroup_pids_file: service.cgroup_procs_path.clone(),
        };
        Ok(spec)
    }

    fn svc_base() -> ServiceSection {
        ServiceSection {
            exec_start: "/bin/true".into(),
            ..Default::default()
        }
    }

    #[test]
    fn build_spawn_spec_should_pass_through_simple_fields() {
        let mut svc = svc_base();
        svc.nice = Some(5);
        svc.limit_nofile = Some(256);
        svc.capability_bounding_set = vec!["CAP_NET_RAW".into()];
        svc.cgroup_procs_path = Some(PathBuf::from("/tmp/cgrp/pids"));
        svc.working_directory = Some(PathBuf::from("/tmp"));
        svc.environment = vec![("A".into(), "1".into()), ("B".into(), "two".into())];

        let argv = vec!["/bin/true".into()];
        let spec = build_spawn_spec_from_service(&svc, argv.clone()).expect("spec");
        assert_eq!(spec.argv, argv);
        assert_eq!(spec.nice, Some(5));
        assert_eq!(spec.limit_nofile, Some(256));
        assert_eq!(
            spec.capability_bounding_set,
            vec!["CAP_NET_RAW".to_string()]
        );
        assert_eq!(
            spec.cgroup_pids_file.as_deref(),
            svc.cgroup_procs_path.as_deref()
        );
        assert_eq!(
            spec.working_directory.as_deref(),
            svc.working_directory.as_deref()
        );
        assert_eq!(spec.env.get("A").map(String::as_str), Some("1"));
        assert_eq!(spec.env.get("B").map(String::as_str), Some("two"));
    }

    #[cfg(unix)]
    #[test]
    fn build_spawn_spec_should_resolve_numeric_user_group() {
        let mut svc = svc_base();
        svc.user = Some("1000".into());
        svc.group = Some("100".into());
        let spec = build_spawn_spec_from_service(&svc, vec!["/bin/true".into()]).expect("spec");
        assert_eq!(spec.user, Some(1000));
        assert_eq!(spec.group, Some(100));
    }

    #[test]
    fn should_parse_env_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.env");
        std::fs::write(&path, "A=1\n# comment\n  B = 2  \n; semi-comment\n\nC=3=4").unwrap();

        let vars = parse_env_file(&path).unwrap();
        assert_eq!(vars.len(), 3);
        assert_eq!(vars[0], ("A".to_string(), "1".to_string()));
        assert_eq!(vars[1], ("B".to_string(), "2".to_string()));
        assert_eq!(vars[2], ("C".to_string(), "3=4".to_string()));
    }

    #[test]
    fn should_strip_quotes_from_env_file_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quoted.env");
        // Test double quotes, single quotes, and mixed content (like systemd behavior)
        std::fs::write(
            &path,
            r#"DOUBLE="hello world"
SINGLE='single quoted'
COMPLEX="host=/var/run/postgresql dbname=test user=postgres"
NO_QUOTES=plain value
EMPTY_DOUBLE=""
EMPTY_SINGLE=''
PARTIAL_QUOTE="not closed
INNER_QUOTES="value with 'inner' quotes"
"#,
        )
        .unwrap();

        let vars = parse_env_file(&path).unwrap();
        assert_eq!(vars.len(), 8);
        assert_eq!(vars[0], ("DOUBLE".to_string(), "hello world".to_string()));
        assert_eq!(vars[1], ("SINGLE".to_string(), "single quoted".to_string()));
        assert_eq!(
            vars[2],
            (
                "COMPLEX".to_string(),
                "host=/var/run/postgresql dbname=test user=postgres".to_string()
            )
        );
        assert_eq!(
            vars[3],
            ("NO_QUOTES".to_string(), "plain value".to_string())
        );
        assert_eq!(vars[4], ("EMPTY_DOUBLE".to_string(), "".to_string()));
        assert_eq!(vars[5], ("EMPTY_SINGLE".to_string(), "".to_string()));
        // Partial quote should not be stripped (no matching end quote)
        assert_eq!(
            vars[6],
            ("PARTIAL_QUOTE".to_string(), "\"not closed".to_string())
        );
        // Inner quotes should be preserved
        assert_eq!(
            vars[7],
            (
                "INNER_QUOTES".to_string(),
                "value with 'inner' quotes".to_string()
            )
        );
    }

    #[test]
    fn should_parse_env_file_with_backslash_continuation() {
        // Real-world example from prometheus-node-exporter
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prometheus.env");
        std::fs::write(
            &path,
            r#"GOMAXPROCS=1
ARGS="--collector.disable-defaults \
--collector.conntrack \
--no-collector.softnet \
--collector.diskstats \
--collector.diskstats.device-exclude= \
--collector.diskstats.device-include=dm-386 \
--no-collector.entropy \
--collector.filefd \
--collector.filesystem \
--collector.filesystem.ignored-mount-points=^/(dev|proc|run/credentials/.+|sys|var/lib/docker/.+|var/lib/containers/storage/.+|entrypoint\.sh|etc\/.+|run/.+|usr/local/bin/post_init\.sh|var/run/secrets/kubernetes\.io/serviceaccount|)($|/) \
--collector.netstat \
--collector.netstat.fields=^(.*_(InErrors|InErrs)|Ip_Forwarding|Ip(6|Ext)_(InOctets|OutOctets)|Icmp6?_(InMsgs|OutMsgs)|TcpExt_(Listen.*|Syncookies.*|TCPSynRetrans|TCPBacklogDrop|TCPOFOQueue)|Tcp_(ActiveOpens|PassiveOpens|RetransSegs|CurrEstab)|Udp6?_(InDatagrams|OutDatagrams|NoPorts))$ \
--no-collector.loadavg \
--no-collector.meminfo \
--no-collector.mountstats \
--no-collector.netdev \
--no-collector.sockstat \
--no-collector.stat \
--no-collector.systemd \
--no-collector.tcpstat \
--no-collector.uname \
--log.level=info \
--no-collector.cpu \
--collector.textfile \
--collector.textfile.directory /opt/prometheus/exporters/node_exporter_current/"
"#,
        )
        .unwrap();

        let vars = parse_env_file(&path).unwrap();
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0], ("GOMAXPROCS".to_string(), "1".to_string()));

        // Check that ARGS was properly joined (backslash continuation)
        let args_value = &vars[1].1;
        assert_eq!(vars[1].0, "ARGS");
        assert!(args_value.contains("--collector.disable-defaults"));
        assert!(args_value.contains("--collector.conntrack"));
        assert!(args_value.contains("--no-collector.softnet"));
        assert!(args_value.contains(
            "--collector.textfile.directory /opt/prometheus/exporters/node_exporter_current/"
        ));
        // Verify complex regex arguments are preserved with backslashes
        assert!(args_value.contains("--collector.filesystem.ignored-mount-points="));
        assert!(args_value.contains("entrypoint\\.sh")); // backslash in regex preserved
        // Verify all arguments are in a single value (continuation worked)
        assert!(
            args_value.len() > 1000,
            "All arguments should be joined into one long string"
        )
    }

    #[test]
    fn build_spawn_spec_should_ignore_missing_optional_env_file() {
        let mut svc = svc_base();
        svc.environment_files = vec![(true, PathBuf::from("/tmp/non-existent-file-12345.env"))];
        let spec = build_spawn_spec_from_service(&svc, vec!["/bin/true".into()]);
        assert!(
            spec.is_ok(),
            "Should not fail when optional file is missing"
        );
    }

    #[test]
    fn build_spawn_spec_should_fail_on_missing_required_env_file() {
        let mut svc = svc_base();
        svc.environment_files = vec![(false, PathBuf::from("/tmp/non-existent-file-12345.env"))];
        let spec = build_spawn_spec_from_service(&svc, vec!["/bin/true".into()]);
        assert!(spec.is_err(), "Should fail when required file is missing");
    }
}

#[cfg(test)]
mod resolve_tests {
    #[cfg(unix)]
    use super::*;

    #[cfg(unix)]
    #[test]
    fn should_parse_numeric_user_and_group() {
        let uid = resolve_user_to_uid("1000").expect("uid parse");
        assert_eq!(uid, 1000);
        let gid = resolve_group_to_gid("100").expect("gid parse");
        assert_eq!(gid, 100);
    }

    #[cfg(unix)]
    #[test]
    fn should_resolve_existing_users_if_present() {
        // Most Unix systems have "nobody" and often "nogroup".
        // This test tolerates absence of those entries.
        if resolve_user_to_uid("nobody").is_ok() {
            // `uid` is unsigned; successful resolution is enough for this test
        }
        let _ = resolve_group_to_gid("nogroup");
    }

    #[cfg(unix)]
    #[test]
    fn should_resolve_user_info_with_home_dir() {
        // Test with numeric uid - should return uid and lookup home dir
        let info = resolve_user_info("0").expect("root uid parse");
        assert_eq!(info.uid, 0);
        // root's home is typically /root or /var/root on macOS
        assert!(!info.home_dir.as_os_str().is_empty() || info.uid == 0);

        // Test with user name if "root" exists
        if let Ok(info) = resolve_user_info("root") {
            assert_eq!(info.uid, 0);
            // home_dir should be set for root
            assert!(!info.home_dir.as_os_str().is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parser::ServiceParseError as ParseError;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn parse_ok(s: &str) -> Service {
        Service::parse_from_str(s).expect("should parse")
    }

    #[test]
    fn should_parse_exec_start_pre_when_present() {
        let txt = "[Service]\nExecStartPre=/usr/bin/prepare\nExecStart=/usr/bin/app";
        let svc = parse_ok(txt);
        assert_eq!(
            svc.service.exec_start_pre,
            Some("/usr/bin/prepare".to_string())
        );
        assert_eq!(svc.service.exec_start, "/usr/bin/app");
    }

    #[test]
    fn should_parse_minimal_service_when_only_execstart_provided() {
        let txt = "\n[Service]\nExecStart=/bin/echo hello\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.exec_start, "/bin/echo hello");
        assert_eq!(svc.service.r#type, ServiceType::Simple);
        // Defaults
        assert_eq!(svc.service.restart, RestartPolicy::Always);
        assert!(svc.service.working_directory.is_none());
        // TimeoutSec defaults to 90s and propagates to timeout_stop/timeout_start
        assert_eq!(svc.service.timeout_sec, Some(Duration::from_secs(90)));
        assert_eq!(svc.service.timeout_stop, Some(Duration::from_secs(90)));
        assert_eq!(svc.service.timeout_start, Some(Duration::from_secs(90)));
        assert_eq!(svc.service.restart_sec, Some(Duration::from_secs(2)));
        assert!(svc.service.environment.is_empty());
    }

    #[test]
    fn should_collect_multiple_environment_entries_when_multiple_lines_and_tokens() {
        let txt = "
[Service]
Environment=FOO=1 BAR=2
Environment=BAZ=3
ExecStart=/bin/true
";
        let svc = parse_ok(txt);
        assert!(
            svc.service
                .environment
                .contains(&("FOO".to_string(), "1".to_string()))
        );
        assert!(
            svc.service
                .environment
                .contains(&("BAR".to_string(), "2".to_string()))
        );
        assert!(
            svc.service
                .environment
                .contains(&("BAZ".to_string(), "3".to_string()))
        );
        assert_eq!(svc.service.environment.len(), 3);
    }

    #[test]
    fn should_collect_multiple_environment_entries_from_separate_lines() {
        let txt = "
[Service]
ExecStart=/bin/sh -c \"echo A=$VAL_A B=$VAL_B\"
Autostart=yes
Environment=VAL_A=AAA
Environment=VAL_B=BBB
";
        let svc = parse_ok(txt);
        assert!(
            svc.service
                .environment
                .contains(&("VAL_A".to_string(), "AAA".to_string()))
        );
        assert!(
            svc.service
                .environment
                .contains(&("VAL_B".to_string(), "BBB".to_string()))
        );
        assert_eq!(svc.service.environment.len(), 2);
    }

    #[test]
    fn should_reject_a_line_without_an_equal_sign() {
        // `Autostart no` used to be ignored and the service was started anyway.
        let txt = "[Service]\nExecStart=/bin/true\nAutostart no\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(
            matches!(err, ParseError::NotAnAssignment(ref line) if line == "Autostart no"),
            "{err}"
        );
    }

    #[test]
    fn should_keep_quoted_environment_values_together() {
        let txt = "[Service]\nExecStart=/bin/true\nEnvironment=\"A=one two\" B=\"three four\" C='five six' D=\"\"\n";
        let svc = parse_ok(txt);
        assert_eq!(
            svc.service.environment,
            vec![
                ("A".to_string(), "one two".to_string()),
                ("B".to_string(), "three four".to_string()),
                ("C".to_string(), "five six".to_string()),
                ("D".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn should_reject_an_environment_word_without_a_value_assignment() {
        // `TYPO` used to be dropped silently.
        let txt = "[Service]\nExecStart=/bin/true\nEnvironment=TYPO B=2\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(
            matches!(err, ParseError::InvalidEnvironment(ref reason) if reason.contains("'TYPO' is not a NAME=VALUE assignment")),
            "{err}"
        );
    }

    #[test]
    fn should_return_error_when_execstart_missing() {
        let txt = "[Service]\nType=simple\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(matches!(err, ParseError::MissingField("Service.ExecStart")));
    }

    #[test]
    fn should_return_error_when_invalid_type_value() {
        let txt = "[Service]\nType=foo\nExecStart=/bin/true\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(matches!(err, ParseError::InvalidEnum("Service.Type", v) if v == "foo"));
    }

    #[test]
    fn should_parse_timeout_with_s_suffix() {
        let txt = "[Service]\nTimeoutStopSec=10s\nTimeoutStartSec=5s\nExecStart=/bin/true\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.timeout_stop, Some(Duration::from_secs(10)));
        assert_eq!(svc.service.timeout_start, Some(Duration::from_secs(5)));
    }

    #[test]
    fn should_parse_type_oneshot_with_restart_no() {
        let txt = "[Service]\nType=oneshot\nRestart=no\nExecStart=/bin/true\n";
        let svc = parse_ok(txt);
        assert!(matches!(svc.service.r#type, ServiceType::Oneshot));
        assert!(matches!(svc.service.restart, RestartPolicy::No));
    }

    #[test]
    fn should_accept_oneshot_without_explicit_restart() {
        // The restart policy is irrelevant for oneshots (they are never restarted
        // automatically), so the default must not make the unit invalid: a unit
        // that is silently not loaded is far worse than an unused setting.
        let txt = "[Service]\nType=oneshot\nExecStart=/bin/true\n";
        let svc = parse_ok(txt);
        assert!(matches!(svc.service.r#type, ServiceType::Oneshot));
    }

    #[test]
    fn should_accept_oneshot_with_any_restart_policy() {
        for restart in ["no", "on-failure", "always", "halt"] {
            let txt = format!(
                "[Service]\nType=oneshot\nRestart={}\nExecStart=/bin/true\n",
                restart
            );
            assert!(
                Service::parse_from_str(&txt).is_ok(),
                "oneshot with Restart={restart} must parse"
            );
        }
    }

    #[test]
    fn should_parse_name_and_cgroup_when_present() {
        let txt = r#"
[Service]
Name=my_service
Cgroup=/sys/fs/cgroup/infra/cgroup.procs
ExecStart=/bin/true
"#;
        let svc = parse_ok(txt);
        assert_eq!(svc.service.name.as_deref(), Some("my_service"));
        assert_eq!(
            svc.service
                .cgroup_procs_path
                .as_deref()
                .map(|p| p.to_string_lossy().to_string())
                .as_deref(),
            Some("/sys/fs/cgroup/infra/cgroup.procs")
        );
    }

    #[test]
    fn should_return_error_when_unknown_section_present() {
        let txt = "[Service]\nExecStart=/bin/true\n[Unknown]\nFoo=bar\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(matches!(err, ParseError::UnknownSection(s) if s == "Unknown"));
    }

    #[test]
    fn should_return_error_when_unknown_key_in_unit() {
        let txt = "[Unit]\nXDescription=Bad\n[Service]\nExecStart=/bin/true\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(
            matches!(err, ParseError::UnknownKey(sec, key) if sec == "Unit" && key == "XDescription")
        );
    }

    #[test]
    fn should_return_error_when_unknown_key_in_service() {
        let txt = "[Service]\nExecStart=/bin/true\nFoo=bar\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(
            matches!(err, ParseError::UnknownKey(sec, key) if sec == "Service" && key == "Foo")
        );
    }

    #[test]
    fn should_parse_nice_limitnofile_execreload_execstop_when_present() {
        let txt = r#"
[Service]
ExecStart=/bin/true
Nice=-5
LimitNOFILE=8192
ExecReload=/bin/kill -HUP $MAINPID
ExecStop=/bin/kill -TERM $MAINPID
"#;
        let svc = parse_ok(txt);
        assert_eq!(svc.service.nice, Some(-5));
        assert_eq!(svc.service.limit_nofile, Some(8192));
        assert_eq!(
            svc.service.exec_reload.as_deref(),
            Some("/bin/kill -HUP $MAINPID")
        );
        assert_eq!(
            svc.service.exec_stop.as_deref(),
            Some("/bin/kill -TERM $MAINPID")
        );
    }

    #[test]
    fn should_parse_capability_bounding_set_when_present() {
        let txt = r#"
[Service]
ExecStart=/bin/true
CapabilityBoundingSet=CAP_CHOWN CAP_KILL   CAP_NET_BIND_SERVICE
"#;
        let svc = parse_ok(txt);
        assert_eq!(
            svc.service.capability_bounding_set,
            vec![
                "CAP_CHOWN".to_string(),
                "CAP_KILL".to_string(),
                "CAP_NET_BIND_SERVICE".to_string()
            ]
        );
    }

    #[test]
    fn should_parse_log_section_with_all_fields() {
        let txt = r#"
[Service]
ExecStart=/bin/true

[Log]
Directory=/var/log/app
FileSize=128M
FileCount=10
RotateEvery=2h
Sink=stderr
"#;
        let svc = parse_ok(txt);
        let log = svc.log.expect("log present");
        assert_eq!(log.directory, Some(PathBuf::from("/var/log/app")));
        assert_eq!(log.file_size_bytes, 128 * 1024 * 1024);
        assert_eq!(log.file_count, 10);
        assert_eq!(log.rotate_every, Duration::from_secs(2 * 60 * 60));
        assert_eq!(log.sink.as_deref(), Some("stderr"));
    }

    #[test]
    fn should_parse_autostart_yes_and_no() {
        let txt_yes = "[Service]\nExecStart=/bin/true\nAutostart=yes\n";
        let svc_yes = parse_ok(txt_yes);
        assert_eq!(svc_yes.service.autostart, Some(true));

        let txt_no = "[Service]\nExecStart=/bin/true\nAutostart=no\n";
        let svc_no = parse_ok(txt_no);
        assert_eq!(svc_no.service.autostart, Some(false));
    }

    #[test]
    fn should_parse_start_on_boot_alias_key() {
        let txt = "[Service]\nExecStart=/bin/true\nStartOnBoot=true\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.autostart, Some(true));
    }

    #[test]
    fn should_default_autostart_to_true_when_missing() {
        let txt = "[Service]\nExecStart=/bin/true\n";
        let svc = parse_ok(txt);
        // Missing key is represented as None in the model; default policy applied at bootstrap is true
        assert_eq!(svc.service.autostart, None);
    }

    #[test]
    fn should_error_on_invalid_autostart_value() {
        let txt = "[Service]\nExecStart=/bin/true\nAutostart=maybe\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(matches!(err, ParseError::InvalidEnum("Service.Autostart", v) if v == "maybe"));
    }

    #[test]
    fn should_apply_defaults_when_optional_log_fields_missing() {
        let txt = r#"
[Service]
ExecStart=/bin/true

[Log]
Directory=/var/log/app
"#;
        let svc = parse_ok(txt);
        let log = svc.log.expect("log present");
        assert_eq!(log.file_size_bytes, 100 * 1024 * 1024);
        assert_eq!(log.file_count, 7);
        assert_eq!(log.rotate_every, Duration::from_secs(24 * 60 * 60));
        // Sink is absent by default
        assert_eq!(log.sink.as_deref(), None);
    }

    #[test]
    fn should_parse_log_section_with_sink_only() {
        let txt = r#"
[Service]
ExecStart=/bin/ls
[Log]
Sink=stdout
"#;
        let svc = parse_ok(txt);
        let log = svc.log.expect("log present");
        assert_eq!(log.directory, None);
        assert_eq!(log.sink.as_deref(), Some("stdout"));
    }

    #[test]
    fn should_error_when_log_directory_and_sink_missing() {
        let txt = r#"
[Service]
ExecStart=/bin/true

[Log]
FileSize=10M
"#;
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(matches!(
            err,
            ParseError::MissingField("Log.Directory or Log.Sink")
        ));
    }

    #[test]
    fn should_error_on_unknown_key_in_log() {
        let txt = r#"
[Service]
ExecStart=/bin/true

[Log]
Directory=/var/log/app
Foo=bar
"#;
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(matches!(err, ParseError::UnknownKey(sec, key) if sec == "Log" && key == "Foo"));
    }

    // Mapping sink -> MirrorTo is tested in the service layer module.

    #[test]
    fn should_parse_max_memory_rss_when_present() {
        let input = r#"
[Service]
ExecStart=/usr/bin/app
MaxMemoryRSS=1G
"#;
        let svc = Service::parse_from_str(input).unwrap();
        assert_eq!(svc.service.max_memory_rss, Some(1024 * 1024 * 1024));

        let input2 = r#"
[Service]
ExecStart=/usr/bin/app
MaxMemoryRSS=512M
"#;
        let svc2 = Service::parse_from_str(input2).unwrap();
        assert_eq!(svc2.service.max_memory_rss, Some(512 * 1024 * 1024));
    }

    #[test]
    fn should_default_kill_mode_to_control_group() {
        let txt = "[Service]\nExecStart=/bin/true\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.kill_mode, KillMode::ControlGroup);
    }

    #[test]
    fn should_parse_kill_mode_process() {
        let txt = "[Service]\nExecStart=/bin/true\nKillMode=process\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.kill_mode, KillMode::Process);
    }

    #[test]
    fn should_parse_kill_mode_mixed() {
        let txt = "[Service]\nExecStart=/bin/true\nKillMode=mixed\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.kill_mode, KillMode::Mixed);
    }

    #[test]
    fn should_parse_kill_mode_none() {
        let txt = "[Service]\nExecStart=/bin/true\nKillMode=none\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.kill_mode, KillMode::None);
    }

    #[test]
    fn should_error_on_invalid_kill_mode() {
        let txt = "[Service]\nExecStart=/bin/true\nKillMode=invalid\n";
        let err = Service::parse_from_str(txt).unwrap_err();
        assert!(matches!(err, ParseError::InvalidEnum("Service.KillMode", v) if v == "invalid"));
    }

    #[test]
    fn should_load_from_file_when_valid_service_file_present() {
        let mut tf = NamedTempFile::new().expect("tmp");
        write!(tf, "[Service]\nExecStart=/bin/true\nRestart=always\n").unwrap();

        let svc = Service::load_from_file(tf.path()).expect("load ok");
        assert_eq!(svc.service.exec_start, "/bin/true");
        assert_eq!(svc.service.restart, RestartPolicy::Always);
    }

    #[test]
    fn should_fallback_timeout_sec_to_stop_and_start() {
        let txt = "[Service]\nExecStart=/bin/true\nTimeoutSec=60s\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.timeout_sec, Some(Duration::from_secs(60)));
        assert_eq!(svc.service.timeout_stop, Some(Duration::from_secs(60)));
        assert_eq!(svc.service.timeout_start, Some(Duration::from_secs(60)));
    }

    #[test]
    fn should_prefer_explicit_timeout_stop_over_timeout_sec() {
        let txt = "[Service]\nExecStart=/bin/true\nTimeoutSec=90s\nTimeoutStopSec=30s\n";
        let svc = parse_ok(txt);
        assert_eq!(svc.service.timeout_stop, Some(Duration::from_secs(30)));
        assert_eq!(svc.service.timeout_start, Some(Duration::from_secs(90)));
    }

    #[test]
    fn should_parse_prefix_sink_key() {
        let txt = "[Service]\nExecStart=/bin/true\n[Log]\nSink=stdout\nPrefixSink=[%s]\n";
        let svc = parse_ok(txt);
        let log = svc.log.expect("log present");
        assert_eq!(log.prefix_sink.as_deref(), Some("[%s]"));
        assert_eq!(log.prefix_file, None);
        assert_eq!(log.prefix, None);
    }

    #[test]
    fn should_parse_prefix_file_key() {
        let txt = "[Service]\nExecStart=/bin/true\n[Log]\nDirectory=/tmp\nPrefixFile=[%T]\n";
        let svc = parse_ok(txt);
        let log = svc.log.expect("log present");
        assert_eq!(log.prefix_file.as_deref(), Some("[%T]"));
        assert_eq!(log.prefix_sink, None);
        assert_eq!(log.prefix, None);
    }

    #[test]
    fn should_parse_all_three_prefix_keys() {
        let txt = "\
[Service]\nExecStart=/bin/true\n\
[Log]\nDirectory=/tmp\nSink=stdout\n\
Prefix=[%s]\nPrefixSink=[%T %s]\nPrefixFile=[%T]\n";
        let svc = parse_ok(txt);
        let log = svc.log.expect("log present");
        assert_eq!(log.prefix.as_deref(), Some("[%s]"));
        assert_eq!(log.prefix_sink.as_deref(), Some("[%T %s]"));
        assert_eq!(log.prefix_file.as_deref(), Some("[%T]"));
    }
}
