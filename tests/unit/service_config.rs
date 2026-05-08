use runr::config::service::Service;

#[test]
fn should_parse_service_with_logs_successfully() {
    let svc = Service::parse_from_str(
        r#"[Service]
Type=simple
Name=example_worker
User=worker
Group=worker
WorkingDirectory=~
Cgroup=worker.cgroup
EnvironmentFile=-/etc/example-worker/example.env
ExecStart=/usr/bin/example-worker --listen 0.0.0.0:9187 --config /etc/example-worker/config.toml --log-level info
TimeoutSec=30s
Restart=always
RestartSec=2s
CapabilityBoundingSet=CAP_CHOWN CAP_KILL

[Log]
Directory=/var/log/example-worker
FileSize=100M
FileCount=7
RotateEvery=24h
"#,
    )
    .expect("service should parse successfully");

    // [Service]
    assert_eq!(svc.service.name.as_deref(), Some("example_worker"));
    assert!(
        svc.service
            .exec_start
            .starts_with("/usr/bin/example-worker")
    );
    assert_eq!(
        svc.service
            .cgroup_procs_path
            .as_deref()
            .map(|p| p.to_string_lossy().to_string())
            .as_deref(),
        Some("worker.cgroup")
    );
    assert_eq!(
        svc.service.capability_bounding_set,
        vec!["CAP_CHOWN".to_string(), "CAP_KILL".to_string()]
    );

    // [Log]
    let log = svc.log.expect("log section should be present");
    assert_eq!(
        log.directory.as_ref().unwrap().to_string_lossy(),
        "/var/log/example-worker"
    );
    assert_eq!(log.file_size_bytes, 100 * 1024 * 1024);
    assert_eq!(log.file_count, 7);
    assert_eq!(log.rotate_every.as_secs(), 24 * 60 * 60);
}
