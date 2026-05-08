#![cfg(unix)]

use runr::config::service::Service;
use runr::log_collector::service::log_section_to_config;

#[test]
fn should_map_sink_stdout_and_stderr_to_mirror_to() {
    let txt_out = r#"
[Service]
ExecStart=/bin/true

[Log]
Directory=/tmp
Sink=stdout
"#;
    let svc_out = Service::parse_from_str(txt_out).expect("parse ok");
    let log_out = svc_out.log.expect("log");
    let cfg_out = log_section_to_config(&log_out, None).expect("cfg out");
    use runr::log_collector::MirrorTo;
    assert!(matches!(cfg_out.mirror_to, MirrorTo::Stdout));

    let txt_err = r#"
[Service]
ExecStart=/bin/true

[Log]
Directory=/tmp
Sink=stderr
"#;
    let svc_err = Service::parse_from_str(txt_err).expect("parse ok");
    let log_err = svc_err.log.expect("log");
    let cfg_err = log_section_to_config(&log_err, None).expect("cfg err");
    assert!(matches!(cfg_err.mirror_to, MirrorTo::Stderr));
}

#[test]
fn should_default_sink_none() {
    let txt = r#"
[Service]
ExecStart=/bin/true

[Log]
Directory=/tmp
"#;
    let svc = Service::parse_from_str(txt).expect("parse ok");
    let log = svc.log.expect("log");
    let cfg = log_section_to_config(&log, None).expect("cfg");
    use runr::log_collector::MirrorTo;
    assert!(matches!(cfg.mirror_to, MirrorTo::None));
}
