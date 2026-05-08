//! Utility macros and helpers for the runr crate.

/// Creates an `std::io::Error` with a formatted message and logs it to stderr.
///
/// This macro is designed for use in `pre_exec` closures where errors are
/// communicated to the parent process via a pipe that only preserves errno.
/// By logging to stderr before returning the error, we ensure the detailed
/// error message is visible in container/process logs.
///
/// # Example
/// ```ignore
/// if libc::setsid() == -1 {
///     return Err(pre_exec_error!(
///         "Failed to create new session (setsid)",
///         std::io::Error::last_os_error()
///     ));
/// }
/// ```
#[macro_export]
macro_rules! pre_exec_error {
    ($msg:expr, $err:expr) => {{
        let error_msg = format!("{}: {}", $msg, $err);
        eprintln!("[runr pre_exec] {}", error_msg);
        std::io::Error::other(error_msg)
    }};
}
