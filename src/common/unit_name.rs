//! Validation of unit names that come from outside: HTTP API paths and the CLI.

/// Checks `name` as a unit name without its suffix (`nginx` in `nginx.service`).
///
/// A unit name becomes a file name in the units directory and part of the log and
/// history paths, so it has to be a plain file name: no path separator, no `..`,
/// no control characters. The error message is meant for the operator.
pub fn validate_unit_name(name: &str) -> Result<(), String> {
    let reason = if name.is_empty() {
        "it must not be empty"
    } else if name == "." || name == ".." {
        "'.' and '..' are not unit names"
    } else if name.contains('/') {
        "it must not contain '/'"
    } else if name.chars().any(char::is_control) {
        "it must not contain control characters"
    } else {
        return Ok(());
    };
    // `{:?}` escapes control characters: the message cannot break a log line.
    Err(format!("invalid unit name {name:?}: {reason}"))
}

/// Checks `file_name` as the name of a unit file (`nginx.service`, `backup.timer`).
pub fn validate_unit_file_name(file_name: &str) -> Result<(), String> {
    match file_name
        .strip_suffix(".service")
        .or_else(|| file_name.strip_suffix(".timer"))
    {
        Some(stem) => validate_unit_name(stem),
        None => Err(format!(
            "invalid unit file name {file_name:?}: expected '<name>.service' or '<name>.timer'"
        )),
    }
}

/// Returns `file_name` without its `.service`/`.timer` suffix after checking that
/// it is a valid unit name. The suffix is optional: a unit file is also looked up
/// by the bare name.
pub fn unit_file_stem(file_name: &str) -> Result<&str, String> {
    let stem = file_name
        .strip_suffix(".service")
        .or_else(|| file_name.strip_suffix(".timer"))
        .unwrap_or(file_name);
    validate_unit_name(stem)?;
    Ok(stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_accept_ordinary_names() {
        for name in ["nginx", "my-app.v2", "cron_daily", "..hidden", "a b"] {
            validate_unit_name(name).unwrap_or_else(|e| panic!("{name:?}: {e}"));
        }
    }

    #[test]
    fn should_reject_names_that_cannot_be_file_names() {
        for name in ["", ".", "..", "../x", "x/y", "/x", "x\ny", "x\0"] {
            assert!(
                validate_unit_name(name).is_err(),
                "{name:?} must be rejected"
            );
        }
    }

    #[test]
    fn should_not_echo_control_characters() {
        let err = validate_unit_name("a\nb").unwrap_err();
        assert_eq!(
            err,
            "invalid unit name \"a\\nb\": it must not contain control characters"
        );
    }

    #[test]
    fn should_require_a_unit_file_extension() {
        assert!(validate_unit_file_name("nginx.service").is_ok());
        assert!(validate_unit_file_name("backup.timer").is_ok());
        assert!(validate_unit_file_name("../../etc/passwd.service").is_err());
        for name in ["nginx", "nginx.cgroup", "", ".service"] {
            assert!(
                validate_unit_file_name(name).is_err(),
                "{name:?} must be rejected"
            );
        }
    }

    #[test]
    fn should_strip_the_extension_from_a_valid_file_name() {
        assert_eq!(unit_file_stem("nginx.service").unwrap(), "nginx");
        assert_eq!(unit_file_stem("backup.timer").unwrap(), "backup");
        assert_eq!(unit_file_stem("nginx").unwrap(), "nginx");
        assert!(unit_file_stem("../nginx.service").is_err());
    }
}
