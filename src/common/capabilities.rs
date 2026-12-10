//! Linux capability names and numbers.
//!
//! Used to validate `CapabilityBoundingSet=` at config load time and to compute
//! which capabilities must be dropped from the bounding set before `exec()`.

use std::collections::HashSet;

/// Number of the highest capability known to runr (`CAP_CHECKPOINT_RESTORE`).
pub const CAP_LAST_CAP: u32 = 40;

/// `(name, number)` pairs, in kernel order (`include/uapi/linux/capability.h`).
const CAPABILITY_NAMES: &[(&str, u32)] = &[
    ("CAP_CHOWN", 0),
    ("CAP_DAC_OVERRIDE", 1),
    ("CAP_DAC_READ_SEARCH", 2),
    ("CAP_FOWNER", 3),
    ("CAP_FSETID", 4),
    ("CAP_KILL", 5),
    ("CAP_SETGID", 6),
    ("CAP_SETUID", 7),
    ("CAP_SETPCAP", 8),
    ("CAP_LINUX_IMMUTABLE", 9),
    ("CAP_NET_BIND_SERVICE", 10),
    ("CAP_NET_BROADCAST", 11),
    ("CAP_NET_ADMIN", 12),
    ("CAP_NET_RAW", 13),
    ("CAP_IPC_LOCK", 14),
    ("CAP_IPC_OWNER", 15),
    ("CAP_SYS_MODULE", 16),
    ("CAP_SYS_RAWIO", 17),
    ("CAP_SYS_CHROOT", 18),
    ("CAP_SYS_PTRACE", 19),
    ("CAP_SYS_PACCT", 20),
    ("CAP_SYS_ADMIN", 21),
    ("CAP_SYS_BOOT", 22),
    ("CAP_SYS_NICE", 23),
    ("CAP_SYS_RESOURCE", 24),
    ("CAP_SYS_TIME", 25),
    ("CAP_SYS_TTY_CONFIG", 26),
    ("CAP_MKNOD", 27),
    ("CAP_LEASE", 28),
    ("CAP_AUDIT_WRITE", 29),
    ("CAP_AUDIT_CONTROL", 30),
    ("CAP_SETFCAP", 31),
    ("CAP_MAC_OVERRIDE", 32),
    ("CAP_MAC_ADMIN", 33),
    ("CAP_SYSLOG", 34),
    ("CAP_WAKE_ALARM", 35),
    ("CAP_BLOCK_SUSPEND", 36),
    ("CAP_AUDIT_READ", 37),
    ("CAP_PERFMON", 38),
    ("CAP_BPF", 39),
    ("CAP_CHECKPOINT_RESTORE", 40),
];

/// Resolves a capability name (case-insensitive, `CAP_` prefix optional) to its number.
pub fn parse_capability_name(name: &str) -> Option<u32> {
    let upper = name.trim().to_ascii_uppercase();
    let base = upper.strip_prefix("CAP_").unwrap_or(&upper);
    let normalized = format!("CAP_{base}");
    CAPABILITY_NAMES
        .iter()
        .find(|(n, _)| *n == normalized)
        .map(|(_, num)| *num)
}

/// Returns the capability numbers that must be dropped so that only `keep`
/// remains in the bounding set. An empty `keep` means "leave the set as is".
///
/// Unknown names are rejected instead of being silently ignored.
pub fn capabilities_to_drop(keep: &[String]) -> Result<Vec<u32>, String> {
    if keep.is_empty() {
        return Ok(Vec::new());
    }
    let mut keep_set = HashSet::new();
    for name in keep {
        let num = parse_capability_name(name)
            .ok_or_else(|| format!("unknown capability '{}'", name.trim()))?;
        keep_set.insert(num);
    }
    Ok((0..=CAP_LAST_CAP)
        .filter(|n| !keep_set.contains(n))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_parse_names_case_insensitively_and_without_prefix() {
        assert_eq!(parse_capability_name("CAP_CHOWN"), Some(0));
        assert_eq!(parse_capability_name("cap_chown"), Some(0));
        assert_eq!(parse_capability_name("chown"), Some(0));
        assert_eq!(parse_capability_name("CAP_CHECKPOINT_RESTORE"), Some(40));
        assert_eq!(parse_capability_name("CAP_NO_SUCH_CAP"), None);
    }

    #[test]
    fn empty_set_should_drop_nothing() {
        assert!(capabilities_to_drop(&[]).unwrap().is_empty());
    }

    #[test]
    fn should_drop_everything_except_listed_capabilities() {
        let keep = vec!["CAP_CHOWN".to_string(), "CAP_KILL".to_string()];
        let drop = capabilities_to_drop(&keep).unwrap();
        assert_eq!(drop.len(), (CAP_LAST_CAP as usize) - 1);
        assert!(!drop.contains(&0));
        assert!(!drop.contains(&5));
        assert!(drop.contains(&21)); // CAP_SYS_ADMIN
        assert!(drop.contains(&40));
    }

    #[test]
    fn should_reject_unknown_capability() {
        let err = capabilities_to_drop(&["CAP_NET_BIND_SERIVCE".to_string()]).unwrap_err();
        assert!(err.contains("CAP_NET_BIND_SERIVCE"), "unexpected: {err}");
    }
}
