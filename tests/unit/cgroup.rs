use runr::config::cgroup::Cgroup;

#[test]
fn should_parse_cgroup_config() {
    let cg = Cgroup::parse_from_str(
        r#"[Cgroup]
Name=worker
# Path=/sys/fs/cgroup/worker
MemoryMax=500M
CpuMax=50%
MaxIO=/data1 read_bps:10k write_bps:50M
MaxIO=/data2 read_bps:10k write_bps:50M
"#,
    )
    .expect("cgroup should parse successfully");

    assert_eq!(
        cg.path
            .as_deref()
            .map(|p| p.to_string_lossy().to_string())
            .as_deref(),
        Some("/sys/fs/cgroup/worker")
    );
    assert_eq!(cg.memory_max, Some(500 * 1024 * 1024));
    assert_eq!(cg.cpu_max, Some(50.0));
}
