use std::path::{Path, PathBuf};
use std::sync::Mutex;

use flexi_logger::{
    Cleanup, Criterion, FileSpec, Logger, Naming, WriteMode,
};
use log::LevelFilter;

pub const LOG_FILE: &str = "haze_rCURRENT.log";

static SECRET: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CONSOLE: Mutex<LevelFilter> = Mutex::new(LevelFilter::Info);
static HANDLE: Mutex<Option<flexi_logger::LoggerHandle>> = Mutex::new(None);

pub const SECRET_KEYS: [&str; 3] = ["HAZE_NOTIFY_TOKEN", "TOKEN", "API_KEY"];

pub const MEASURED_BYTES_PER_MINUTE: u64 = 1073;
#[cfg(test)]
pub const MEASURED_SPREAD: (u64, u64) = (878, 1073);

pub fn block_size(dir: &Path) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(dir)?.blksize())
}

pub fn rotate_window() -> std::time::Duration {
    std::time::Duration::from_secs(604800)
}

pub fn rotate_bytes(dir: &Path) -> u64 {
    let burst = MEASURED_BYTES_PER_MINUTE * rotate_window().as_secs() / 60;
    let block = block_size(dir).unwrap_or(4096).max(1);
    burst.div_ceil(block) * block
}

pub fn rotate_files(dir: &Path) -> usize {
    let per_file = rotate_bytes(dir).max(1) as f64;
    let week = MEASURED_BYTES_PER_MINUTE as f64 * 60.0 * 24.0 * 7.0;
    (week / per_file).ceil() as usize
}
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
            Criterion::Size(rotate_bytes(data_dir)),
            Naming::Timestamps,
            Cleanup::KeepLogFiles(rotate_files(data_dir)),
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

pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for secret in SECRET.lock().unwrap().iter() {
        out = out.replace(secret, "[redacted]");
    }
    for key in SECRET_KEYS {
        if let Ok(secret) = std::env::var(key)
            && !secret.is_empty()
        {
            out = out.replace(&secret, "[redacted]");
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

    #[test]
    fn the_rotation_figures_stay_inside_the_measured_spread() {
        let dir = std::env::temp_dir();
        let block = block_size(&dir).expect("the temp dir has a block size");
        assert!(block.is_power_of_two(), "block size {block} is not a power of two");
        let (low, high) = MEASURED_SPREAD;
        assert!(
            MEASURED_BYTES_PER_MINUTE >= low && MEASURED_BYTES_PER_MINUTE <= high,
            "the shipped {} bytes a minute is outside the measured {low} to {high}",
            MEASURED_BYTES_PER_MINUTE
        );
        let bytes = rotate_bytes(&dir);
        assert!(bytes.is_multiple_of(block), "{bytes} is not a multiple of the {block} block");
        let week = MEASURED_BYTES_PER_MINUTE * 60 * 24 * 7;
        let floor = (week / 7).max(MEASURED_BYTES_PER_MINUTE);
        assert!(
            bytes >= floor && bytes <= week + block,
            "one file holds {bytes}, the measured week is {week}"
        );
        let files = rotate_files(&dir);
        assert!(
            (files as u64) * bytes >= week,
            "{files} files of {bytes} cannot hold a measured week of {week}"
        );
    }
}
