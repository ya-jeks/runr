use std::path::{Path, PathBuf};

use crate::cgroup::io::IoMaxEntry;
use crate::common::config_utils::{parse_percent_custom_err, parse_size_bytes_custom_err};
use crate::common::env::get_cgroup_v2_root;
use crate::common::ini_utils::{IniLine, classify_ini_line};
use crate::config::parser::CgroupParseError as ParseError;
use anyhow::Result as AnyResult;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cgroup {
    /// Absolute cgroup v2 path.
    ///
    /// You can set it via either:
    /// - `Name=<short>` — will be expanded to `/sys/fs/cgroup/<short>`
    /// - `Path=/sys/fs/cgroup/<full>` — full path provided as-is
    ///
    /// One of `Name` or `Path` must be present; otherwise parsing fails with
    /// `MissingField("Name")`.
    pub path: Option<PathBuf>,
    /// Memory limit mapped to cgroup v2 `memory.max` (bytes).
    ///
    /// Accepts plain bytes or `K/M/G` suffixes (1024-based, case-insensitive),
    /// e.g. `128K`, `512m`, `1G`.
    pub memory_max: Option<u64>,
    /// CPU quota mapped to cgroup v2 `cpu.max` expressed in percent.
    ///
    /// Examples: `50.0` → 0.5 CPU, `100.0` → 1 CPU, `250.0` → 2.5 CPUs. Fractional
    /// values are allowed. Values greater than 100% are also allowed.
    pub cpu_max: Option<f64>,
    /// Mount device I/O limits parsed from `IOMax` lines.
    ///
    /// Config line format:
    /// `IOMax=<mount_path> [read_bps:<size>] [write_bps:<size>] [read_iops:<iops>] [write_iops:<iops>]`
    ///
    /// Notes:
    /// - Multiple `IOMax` lines are allowed; each adds an entry to this list.
    /// - `<size>` and `<iops>` support `K`, `M`, `G` suffixes (case-insensitive)
    ///   with 1024-based multipliers. Plain numbers are treated as bytes/operations.
    /// - Parsing is performed by `IoMaxEntry::parse`; an invalid format
    ///   results in a config parse error (`ParseError::InvalidEnum("Cgroup.IOMax", ..)`).
    /// - `MaxIO` is accepted as an alias for `IOMax`.
    /// - Unknown keys (other than the listed ones) are treated as an error.
    pub io_max: Vec<IoMaxEntry>,
}

impl Cgroup {
    /// Pure parser for INI-like cgroup files. Supports only one section: [Cgroup].
    ///
    /// Supported keys and aliases:
    /// - `Name=<short>` — expanded to `/sys/fs/cgroup/<short>` (alias of `Path`).
    /// - `Path=/sys/fs/cgroup/<full>` — full absolute path.
    /// - `MemoryMax=500M` — maps to `memory.max`; supports K/M/G (1024-based) or plain bytes.
    /// - `CPUMax=50%` or `CpuMax=50%` — maps to `cpu.max` as percent; fractional and >100% allowed.
    /// - `IOMax=...` or `MaxIO=...` — device I/O limits; multiple lines are allowed.
    ///
    /// Errors:
    /// - Missing or empty `Name`/`Path` → `MissingField("Name")`.
    /// - Invalid values produce `InvalidEnum` with the corresponding key.
    ///
    /// Examples:
    /// - Using short name: `Name=infra` → `Path=/sys/fs/cgroup/infra`
    /// - Using full path: `Path=/sys/fs/cgroup/infra`
    pub fn parse_from_str(input: &str) -> Result<Cgroup, ParseError> {
        let mut current_section: Option<String> = None;
        let mut out = Cgroup::default();

        for raw_line in input.lines() {
            let (key, value) = match classify_ini_line(raw_line) {
                IniLine::Skip => continue,
                IniLine::Section(name) => match name {
                    "Cgroup" => {
                        current_section = Some(name.to_string());
                        continue;
                    }
                    _ => return Err(ParseError::UnknownSection(name.to_string())),
                },
                IniLine::NotAnAssignment(line) => {
                    return Err(ParseError::NotAnAssignment(line.to_string()));
                }
                IniLine::KeyValue(k, v) => (k, v),
            };

            let section = current_section
                .as_deref()
                .ok_or_else(|| ParseError::NoSectionForKey(key.to_string()))?;

            match section {
                "Cgroup" => match key {
                    "Path" => {
                        if value.is_empty() {
                            return Err(ParseError::MissingField("Name"));
                        } else {
                            out.path = Some(PathBuf::from(value));
                        }
                    }
                    "Name" => {
                        if value.is_empty() {
                            return Err(ParseError::MissingField("Name"));
                        } else {
                            // Expand shorthand name to full cgroup v2 path
                            out.path = Some(get_cgroup_v2_root().join(value));
                        }
                    }
                    "MemoryMax" => {
                        out.memory_max = parse_size_bytes_custom_err(value, |v| {
                            ParseError::InvalidEnum("Cgroup.MemoryMax", v.to_string())
                        })?;
                    }
                    "CPUMax" | "CpuMax" => {
                        out.cpu_max = parse_percent_custom_err(value, |v| {
                            ParseError::InvalidEnum("Cgroup.CPUMax", v.to_string())
                        })?;
                    }
                    "IOMax" | "MaxIO" => match IoMaxEntry::parse(value) {
                        Some(lim) => out.io_max.push(lim),
                        None => {
                            return Err(ParseError::InvalidEnum("Cgroup.IOMax", value.to_string()));
                        }
                    },
                    _ => return Err(ParseError::UnknownKey("Cgroup", key.to_string())),
                },
                _ => return Err(ParseError::UnknownSection(section.to_string())),
            }
        }

        // Validate required fields
        if out.path.is_none() {
            return Err(ParseError::MissingField("Name"));
        }

        Ok(out)
    }

    /// Orchestrator: load from file and map to anyhow::Result
    pub fn load_from_file(path: impl AsRef<Path>) -> AnyResult<Cgroup> {
        let content = std::fs::read_to_string(path)?;
        let parsed = Cgroup::parse_from_str(&content)?;
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    fn parse_ok(s: &str) -> Cgroup {
        Cgroup::parse_from_str(s).expect("should parse")
    }

    #[test]
    fn should_reject_a_line_without_an_equal_sign() {
        // Such a line used to be ignored: a typo in the key went unnoticed and
        // the default value stayed in effect.
        let err = Cgroup::parse_from_str("[Cgroup]\nPath /sys/fs/cgroup/infra\n").unwrap_err();
        assert!(
            matches!(err, ParseError::NotAnAssignment(line) if line == "Path /sys/fs/cgroup/infra")
        );
    }

    #[test]
    fn should_parse_minimal_cgroup_when_only_path_provided() {
        let txt = "\n[Cgroup]\nPath=/sys/fs/cgroup/infra\n";
        let cg = parse_ok(txt);
        assert_eq!(
            cg.path
                .as_deref()
                .map(|p| p.to_string_lossy().to_string())
                .as_deref(),
            Some("/sys/fs/cgroup/infra")
        );
        assert!(cg.memory_max.is_none());
        assert!(cg.cpu_max.is_none());
    }

    #[test]
    fn should_parse_name_shorthand_using_env_var() {
        unsafe { std::env::set_var("RUNR_CGROUP_DIR", "/tmp/cgroup") };
        let txt = "[Cgroup]\nName=my-service";
        let cg = parse_ok(txt);
        assert_eq!(
            cg.path
                .as_deref()
                .map(|p| p.to_string_lossy().to_string())
                .as_deref(),
            Some("/tmp/cgroup/my-service")
        );
        unsafe { std::env::remove_var("RUNR_CGROUP_DIR") };
    }

    #[test]
    fn should_parse_memory_limit_with_suffixes() {
        let txt = "\n[Cgroup]\nPath=/sys/fs/cgroup/infra\nMemoryMax=1G\n";
        let cg = parse_ok(txt);
        assert_eq!(cg.memory_max, Some(1024 * 1024 * 1024));

        let cg = parse_ok("[Cgroup]\nPath=/x\nMemoryMax=512m\n");
        assert_eq!(cg.memory_max, Some(512 * 1024 * 1024));

        let cg = parse_ok("[Cgroup]\nPath=/x\nMemoryMax=128K\n");
        assert_eq!(cg.memory_max, Some(128 * 1024));

        let cg = parse_ok("[Cgroup]\nPath=/x\nMemoryMax=4096\n");
        assert_eq!(cg.memory_max, Some(4096));
    }

    #[test]
    fn should_return_error_when_path_missing() {
        let err = Cgroup::parse_from_str("[Cgroup]\nMemoryMax=1G\n").unwrap_err();
        assert_eq!(format!("{}", err), "missing required field: Name");
    }

    #[test]
    fn should_return_error_when_path_is_empty() {
        let err = Cgroup::parse_from_str("[Cgroup]\nPath=\n").unwrap_err();
        assert_eq!(format!("{}", err), "missing required field: Name");
    }

    #[test]
    fn should_parse_cpu_quota_with_percent_and_fraction() {
        let cg = parse_ok("[Cgroup]\nPath=/sys/fs/cgroup/infra\nCPUMax=50%\n");
        assert_eq!(cg.cpu_max, Some(50.0));

        let cg = parse_ok("[Cgroup]\nPath=/sys/fs/cgroup/infra\nCPUMax=12.5%\n");
        assert_eq!(cg.cpu_max, Some(12.5));

        let cg = parse_ok("[Cgroup]\nPath=/sys/fs/cgroup/infra\nCPUMax=250%\n");
        assert_eq!(cg.cpu_max, Some(250.0));
    }

    #[test]
    fn should_return_error_on_unknown_section_and_key() {
        let err = Cgroup::parse_from_str("[Unknown]\nX=1\n").unwrap_err();
        assert!(matches!(err, ParseError::UnknownSection(s) if s == "Unknown"));

        let err = Cgroup::parse_from_str("[Cgroup]\nFoo=bar\n").unwrap_err();
        assert!(matches!(err, ParseError::UnknownKey(sec, key) if sec == "Cgroup" && key == "Foo"));
    }

    #[test]
    fn should_return_error_when_memory_limit_is_invalid() {
        let err = Cgroup::parse_from_str("[Cgroup]\nMemoryMax=10X\n").unwrap_err();
        assert!(matches!(
            err,
            ParseError::InvalidEnum("Cgroup.MemoryMax", _)
        ));
    }

    #[test]
    fn should_return_error_when_cpu_quota_is_invalid() {
        let err = Cgroup::parse_from_str("[Cgroup]\nCPUMax=abc%\n").unwrap_err();
        assert!(matches!(err, ParseError::InvalidEnum("Cgroup.CPUMax", _)));
    }

    #[test]
    fn should_load_from_file_successfully() {
        let mut f = NamedTempFile::new().unwrap();
        writeln!(
            f,
            "[Cgroup]\nPath=/sys/fs/cgroup/demo\nMemoryMax=32M\nCPUMax=75%\n"
        )
        .unwrap();
        let cg = Cgroup::load_from_file(f.path()).unwrap();
        assert_eq!(cg.path.unwrap().to_string_lossy(), "/sys/fs/cgroup/demo");
        assert_eq!(cg.memory_max, Some(32 * 1024 * 1024));
        assert_eq!(cg.cpu_max, Some(75.0));
    }

    #[test]
    fn should_parse_multiple_maxio_entries_with_limits() {
        let txt = r#"
[Cgroup]
Path=/sys/fs/cgroup/infra
IOMax=/data-1 read_bps:10K write_bps:4K
IOMax=/pgdata read_iops:5000 write_iops:2K
"#;
        let cg = parse_ok(txt);
        assert_eq!(cg.io_max.len(), 2);

        let first = &cg.io_max[0];
        assert_eq!(first.mount_path, "/data-1");
        assert_eq!(first.read_bytes_sec, Some(10 * 1024));
        assert_eq!(first.write_bytes_sec, Some(4 * 1024));
        assert_eq!(first.read_iops_sec, None);
        assert_eq!(first.write_iops_sec, None);

        let second = &cg.io_max[1];
        assert_eq!(second.mount_path, "/pgdata");
        assert_eq!(second.read_iops_sec, Some(5000));
        assert_eq!(second.write_iops_sec, Some(2 * 1024));
        assert_eq!(second.read_bytes_sec, None);
        assert_eq!(second.write_bytes_sec, None);
    }

    #[test]
    fn should_return_error_when_maxio_invalid() {
        // invalid suffix in bps should trigger InvalidEnum
        let err = Cgroup::parse_from_str("[Cgroup]\nIOMax=/data read_bps:10X\n").unwrap_err();
        assert!(matches!(err, ParseError::InvalidEnum("Cgroup.IOMax", _)));
    }
}
