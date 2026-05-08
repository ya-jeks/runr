pub mod formatters;
pub mod pager;
pub mod status;
pub mod table;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use anyhow::Result;
use serde::Serialize;

use super::ColorMode;

pub use formatters::{
    COLOR_BOLD, COLOR_CYAN, COLOR_DIM, COLOR_GREEN, COLOR_RED, COLOR_RESET, COLOR_YELLOW,
    active_state_str, colorize, colorize_cgroup_summary, colorize_ini_line, colorize_log_line,
    fmt_rfc3339_opt, fmt_yes_no, normalize_unit_name, parse_signal_str, state_color, sub_state_str,
};
pub use status::print_service_status_detailed;
pub use table::{print_single_row, print_table, sort_rows_by_col0};

// --- Global quiet state ---
static QUIET: AtomicBool = AtomicBool::new(false);

/// Set global quiet mode (called once at CLI init).
pub fn set_quiet(val: bool) {
    QUIET.store(val, Ordering::Relaxed);
}

/// Check if quiet mode is enabled.
pub fn is_quiet() -> bool {
    QUIET.load(Ordering::Relaxed)
}

// --- Global color mode ---
// 0 = Auto, 1 = Always, 2 = Never
static COLOR_MODE: AtomicU8 = AtomicU8::new(0);

/// Set global color mode (called once at CLI init).
pub fn set_color_mode(mode: ColorMode) {
    let v = match mode {
        ColorMode::Auto => 0,
        ColorMode::Always => 1,
        ColorMode::Never => 2,
    };
    COLOR_MODE.store(v, Ordering::Relaxed);
}

/// Check if we should use colors in output.
pub fn should_use_color() -> bool {
    match COLOR_MODE.load(Ordering::Relaxed) {
        1 => true,  // Always
        2 => false, // Never
        _ => {
            // Auto: check NO_COLOR env and isatty
            if std::env::var("NO_COLOR").is_ok() {
                return false;
            }
            unsafe { libc::isatty(libc::STDOUT_FILENO) != 0 }
        }
    }
}

/// Print value as pretty JSON to stdout.
pub fn print_json_pretty<T: Serialize>(value: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}
