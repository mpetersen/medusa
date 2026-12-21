//! The log file `~/.medusa/logs/medusa.log`, written by Medusa itself (not
//! only via stderr, which goes to the systemd journal on Linux).
//!
//! Lines look like `2026-12-21 10:15:03 WARN  slack: …`. The same message is
//! written at most once an hour (background jobs repeat their errors), and
//! the file is rotated to `medusa.log.1` at 5 MB. Messages also go to stderr
//! when it is a terminal (`medusa serve` in a shell).

use std::collections::HashMap;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_BYTES: u64 = 5 * 1024 * 1024;
const REPEAT_AFTER: Duration = Duration::from_secs(3600);

struct Logger {
    path: PathBuf,
    /// When each message was last written (for suppressing repeats).
    recent: HashMap<String, Instant>,
}

static LOGGER: OnceLock<Mutex<Logger>> = OnceLock::new();

/// Starts writing to `path` (the directory is created). Also logs panics.
pub fn init(path: PathBuf) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = LOGGER.set(Mutex::new(Logger {
        path,
        recent: HashMap::new(),
    }));
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write("ERROR", "panic", &info.to_string(), false);
        default_hook(info);
    }));
}

/// The log file, once initialized.
pub fn path() -> Option<PathBuf> {
    LOGGER
        .get()
        .and_then(|l| l.lock().ok().map(|l| l.path.clone()))
}

pub fn info(area: &str, message: &str) {
    write("INFO", area, message, false);
}

pub fn warn(area: &str, message: &str) {
    write("WARN", area, message, true);
}

pub fn error(area: &str, message: &str) {
    write("ERROR", area, message, true);
}

fn write(level: &str, area: &str, message: &str, suppress_repeats: bool) {
    let line = format!("{} {level:<5} {area}: {message}\n", now());
    if std::io::stderr().is_terminal() || LOGGER.get().is_none() {
        eprint!("{line}");
    }
    let Some(logger) = LOGGER.get() else {
        return;
    };
    let Ok(mut logger) = logger.lock() else {
        return;
    };
    if suppress_repeats {
        let key = format!("{level} {area}: {message}");
        let now = Instant::now();
        logger
            .recent
            .retain(|_, at| now.duration_since(*at) < REPEAT_AFTER);
        if logger.recent.contains_key(&key) {
            return;
        }
        logger.recent.insert(key, now);
    }
    if std::fs::metadata(&logger.path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(&logger.path, logger.path.with_extension("log.1"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&logger.path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Local time, `YYYY-MM-DD HH:MM:SS`.
fn now() -> String {
    let dt = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .datetime();
    format!(
        "{} {:02}:{:02}:{:02}",
        dt.date(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_lines_and_suppresses_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/medusa.log");
        init(path.clone());
        // Another test may have initialized the logger first.
        let Some(active) = super::path() else { return };
        warn("slack", "conversations.info failed (test)");
        warn("slack", "conversations.info failed (test)");
        info("server", "started (test)");
        info("server", "started (test)");
        let text = std::fs::read_to_string(active).unwrap();
        assert_eq!(
            text.matches("WARN  slack: conversations.info failed (test)")
                .count(),
            1
        );
        assert_eq!(text.matches("INFO  server: started (test)").count(), 2);
    }
}
