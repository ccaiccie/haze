use std::path::{Path, PathBuf};
use std::sync::Mutex;

use flexi_logger::{
    Cleanup, Criterion, FileSpec, Logger, Naming, WriteMode,
};
use log::LevelFilter;

pub const LOG_FILE: &str = "haze_rCURRENT.log";
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_FILES: usize = 3;

static SECRET: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CONSOLE: Mutex<LevelFilter> = Mutex::new(LevelFilter::Info);
static HANDLE: Mutex<Option<flexi_logger::LoggerHandle>> = Mutex::new(None);

pub const SECRET_KEYS: [&str; 3] = ["HAZE_NOTIFY_TOKEN", "TOKEN", "API_KEY"];

pub fn add_secret(secret: &str) {
    if !secret.is_empty() {
        SECRET.lock().unwrap().push(secret.to_string());
    }
}

pub fn set_console_level(level: LevelFilter) {
    *CONSOLE.lock().unwrap() = level;
}

pub fn parse_level(text: &str) -> Result<LevelFilter, String> {
    let lower = text.trim().to_ascii_lowercase();
    match lower.as_str() {
        "off" | "error" | "warn" | "info" | "debug" | "trace" => Ok(match lower.as_str() {
            "off" => LevelFilter::Off,
            "error" => LevelFilter::Error,
            "warn" => LevelFilter::Warn,
            "debug" => LevelFilter::Debug,
            "trace" => LevelFilter::Trace,
            _ => LevelFilter::Info,
        }),
        other => Err(format!(
            "`{other}` is not off, error, warn, info, debug or trace"
        )),
    }
}

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join(LOG_FILE)
}

pub fn init(data_dir: &Path, level: LevelFilter) {
    let file_spec = FileSpec::default()
        .directory(data_dir)
        .basename("haze")
        .suffix("log");
    let spec = format!(
        "haze={level},haze_web={level},haze_probe={level},haze_store={level},step={level}"
    );
    let logger = Logger::try_with_str(spec)
        .unwrap_or_else(|_| Logger::try_with_str(format!("haze={level}")).unwrap());
    let started = logger
        .log_to_file(file_spec)
        .write_mode(WriteMode::Async)
        .rotate(
            Criterion::Size(MAX_BYTES),
            Naming::Timestamps,
            Cleanup::KeepLogFiles(MAX_FILES),
        )
        .format_for_files(|w, now, record| {
            let line = format!("{} {}", now.format("%Y-%m-%d %H:%M:%S"), record.args());
            write!(w, "{}", redact(&line))
        })
        .format_for_stderr(|w, now, record| {
            if record.level() > *CONSOLE.lock().unwrap() {
                return Ok(());
            }
            let line = format!("{} {} {}", now.format("%H:%M:%S"), record.level(), record.args());
            writeln!(w, "{}", redact(&line))
        })
        .start();
    match started {
        Ok(handle) => *HANDLE.lock().unwrap() = Some(handle),
        Err(e) => eprintln!("starting the log in {} failed: {e}", data_dir.display()),
    }
}

pub fn flush() {
    if let Some(handle) = HANDLE.lock().unwrap().as_mut() {
        handle.flush();
    }
}

pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for secret in SECRET.lock().unwrap().iter() {
        out = out.replace(secret, "[redacted]");
    }
    for key in SECRET_KEYS {
        if let Ok(secret) = std::env::var(key) {
            if !secret.is_empty() {
                out = out.replace(&secret, "[redacted]");
            }
        }
    }
    out
}

pub fn set_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let at = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        log::error!(target: "panic", "{} panicked at {at}", info);
        log::error!(
            target: "panic",
            "backtrace:\n{}",
            std::backtrace::Backtrace::force_capture()
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_parse() {
        assert_eq!(parse_level("TRACE").unwrap(), LevelFilter::Trace);
        assert_eq!(parse_level(" off ").unwrap(), LevelFilter::Off);
        assert!(parse_level("loud").is_err());
    }

    #[test]
    fn redact_strips_known_secrets() {
        add_secret("secret123");
        let out = redact("url https://ntfy.sh/x?auth=secret123 and secret123 again");
        assert!(!out.contains("secret123"), "{out}");
        assert!(out.contains("[redacted]"), "{out}");
    }
}