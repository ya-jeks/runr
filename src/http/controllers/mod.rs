pub mod action_runner;
pub mod background;
pub mod daemon;
pub mod services;
pub mod timers;
pub mod units;

pub use action_runner::{ActionRegistry, ActionRunner};
pub use background::BackgroundController;
pub use daemon::DaemonController;
pub use services::ServicesController;
pub use timers::TimersController;
pub use units::UnitsController;

use crate::common::unit_name::validate_unit_name;
use crate::http::dto::{ApiError, ApiResult, UnitKind};

/// Normalizes a unit name taken from an API path and checks that it is one.
///
/// Surrounding whitespace and the `suffix` (`.service`, `.timer`) are removed, so
/// that `nginx.service` and `nginx` both give `nginx`. A name that cannot be a
/// unit name (empty, `..`, contains `/`) is rejected with `400`: it would end up
/// in a file path.
pub fn unit_name(name: &str, suffix: &str) -> ApiResult<String> {
    let trimmed = name.trim();
    let normalized = trimmed.strip_suffix(suffix).unwrap_or(trimmed);
    validate_unit_name(normalized).map_err(|message| ApiError::InvalidRequest { message })?;
    Ok(normalized.to_string())
}

/// Turns a failed unit file update into the matching API error: a unit that does
/// not exist is not an internal error.
pub fn unit_file_error(error: anyhow::Error, kind: UnitKind, name: &str) -> ApiError {
    let not_found = error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound);
    if not_found {
        ApiError::NotFound {
            kind,
            name: name.to_string(),
        }
    } else {
        ApiError::internal(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_strip_the_suffix_and_whitespace() {
        assert_eq!(unit_name("nginx.service", ".service").unwrap(), "nginx");
        assert_eq!(unit_name(" nginx ", ".service").unwrap(), "nginx");
        assert_eq!(unit_name("backup.timer", ".timer").unwrap(), "backup");
        // The suffix is only stripped once, and only its own.
        assert_eq!(unit_name("a.timer", ".service").unwrap(), "a.timer");
    }

    #[test]
    fn should_reject_names_that_are_not_a_plain_file_name() {
        for name in ["", ".", "..", "../x", "a/b", "/x", "a\nb"] {
            let err = unit_name(name, ".service").expect_err(name);
            assert!(
                matches!(err, ApiError::InvalidRequest { .. }),
                "{name:?}: {err}"
            );
        }
    }

    #[test]
    fn should_not_be_able_to_sneak_a_path_past_the_suffix() {
        for name in [
            "../../etc/passwd.service",
            "x.service/../../y.service",
            "..service",
        ] {
            assert!(unit_name(name, ".service").is_err(), "{name:?}");
        }
    }
}
