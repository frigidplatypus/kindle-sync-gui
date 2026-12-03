//! stderr logging with standard levels, for CLI launches (`cargo tauri dev`
//! and the debug binary print these; the GUI bundle has no console).
//! Verbosity: `KYNC_LOG=error|warn|info|debug` (default `info`).
//!
//! - error: sync/launch fails hard
//! - warn:  recoverable trouble — session expiry, 412 retries, corrupt cache
//! - info:  steady state — boot dirs, cache state, download/push counts
//! - debug: driver detail — ready-probe URLs, per-book scrape, HTTP statuses

pub const ERROR: u8 = 0;
pub const WARN: u8 = 1;
pub const INFO: u8 = 2;
pub const DEBUG: u8 = 3;

fn threshold() -> u8 {
    static T: std::sync::LazyLock<u8> = std::sync::LazyLock::new(|| {
        match std::env::var("KYNC_LOG")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "error" => ERROR,
            "warn" => WARN,
            "debug" => DEBUG,
            _ => INFO,
        }
    });
    *T
}

pub fn enabled(level: u8) -> bool {
    level <= threshold()
}

/// One line: `HH:MM:SS.mmm LEVEL message`.
pub fn line(level: u8, msg: &str) {
    const NAMES: [&str; 4] = ["ERROR", "WARN ", "INFO ", "DEBUG"];
    eprintln!(
        "{} {} {msg}",
        chrono::Local::now().format("%H:%M:%S%.3f"),
        NAMES[level as usize]
    );
}

macro_rules! error {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::ERROR) {
            $crate::log::line($crate::log::ERROR, &format!($($arg)*))
        }
    };
}

macro_rules! warn {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::WARN) {
            $crate::log::line($crate::log::WARN, &format!($($arg)*))
        }
    };
}

macro_rules! info {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::INFO) {
            $crate::log::line($crate::log::INFO, &format!($($arg)*))
        }
    };
}

macro_rules! debug {
    ($($arg:tt)*) => {
        if $crate::log::enabled($crate::log::DEBUG) {
            $crate::log::line($crate::log::DEBUG, &format!($($arg)*))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_ordering_gates_standard_levels() {
        assert!(enabled(ERROR) && enabled(WARN) && enabled(INFO));
        // debug is past the default threshold unless KYNC_LOG says otherwise
        assert_eq!(enabled(DEBUG), threshold() == DEBUG);
        let names = ["ERROR", "WARN", "INFO", "DEBUG"];
        for (level, name) in [ERROR, WARN, INFO, DEBUG].iter().zip(names) {
            assert_eq!(name, ["ERROR", "WARN", "INFO", "DEBUG"][*level as usize]);
        }
    }
}
