use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use flexi_logger::{Cleanup, Criterion, FileSpec, Logger, Naming, WriteMode};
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
    let existing = dir
        .ancestors()
        .find(|p| p.exists())
        .unwrap_or(Path::new("."));
    Ok(std::fs::metadata(existing)?.blksize())
}

pub const FILE_SPAN: Duration = Duration::from_millis(haze_store::DAY_MS as u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rotation {
    pub window: Duration,
    pub file_span: Duration,
    pub file_bytes: u64,
    pub rotated_files: usize,
    pub kept_files: usize,
}

impl Rotation {
    pub fn plan(dir: &Path, window: Duration) -> Rotation {
        let file_span = FILE_SPAN.min(window).max(Duration::from_millis(1));
        let burst =
            (MEASURED_BYTES_PER_MINUTE as u128 * file_span.as_millis()).div_ceil(60_000) as u64;
        let block = block_size(dir).unwrap_or(4096).max(1);
        let rotated_files = window.as_millis().div_ceil(file_span.as_millis()) as usize;
        Rotation {
            window,
            file_span,
            file_bytes: burst.div_ceil(block).max(1) * block,
            rotated_files,
            kept_files: rotated_files + 1,
        }
    }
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

pub fn init(data_dir: &Path, level: LevelFilter, retention: Duration) {
    let rotation = Rotation::plan(data_dir, retention);
    let file_spec = FileSpec::default()
        .directory(data_dir)
        .basename("haze")
        .suffix("log");
    let spec =
        format!("haze={level},haze_web={level},haze_probe={level},haze_store={level},step={level}");
    let logger = Logger::try_with_str(spec)
        .unwrap_or_else(|_| Logger::try_with_str(format!("haze={level}")).unwrap());
    let started = logger
        .log_to_file(file_spec)
        .write_mode(WriteMode::Async)
        .rotate(
            Criterion::Size(rotation.file_bytes),
            Naming::Timestamps,
            Cleanup::KeepLogFiles(rotation.rotated_files),
        )
        .format_for_files(|w, now, record| {
            let line = format!("{} {}", now.format("%Y-%m-%d %H:%M:%S"), record.args());
            write!(w, "{}", redact(&line))
        })
        .format_for_stderr(|w, now, record| {
            if record.level() > *CONSOLE.lock().unwrap() {
                return Ok(());
            }
            let line = format!(
                "{} {} {}",
                now.format("%H:%M:%S"),
                record.level(),
                record.args()
            );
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
    fn kept_logs_hold_the_window_plus_the_current_file() {
        let dir = std::env::temp_dir();
        let block = block_size(&dir).expect("the temp dir has a block size");
        assert!(
            block.is_power_of_two(),
            "block size {block} is not a power of two"
        );
        let (low, high) = MEASURED_SPREAD;
        assert!(
            MEASURED_BYTES_PER_MINUTE >= low && MEASURED_BYTES_PER_MINUTE <= high,
            "the shipped {} bytes a minute is outside the measured {low} to {high}",
            MEASURED_BYTES_PER_MINUTE
        );
        let day = Duration::from_secs(86_400);
        for window in [day, day * 30, haze_core::config::DEFAULT_LOG_RETENTION] {
            let plan = Rotation::plan(&dir, window);
            assert!(plan.file_bytes.is_multiple_of(block), "{plan:?}");
            let span_bytes = MEASURED_BYTES_PER_MINUTE * plan.file_span.as_secs() / 60;
            assert!(
                plan.file_bytes >= span_bytes,
                "{plan:?} cannot hold {span_bytes}"
            );
            let held = plan.file_span * plan.rotated_files as u32;
            assert!(
                held >= window,
                "{plan:?} holds {held:?}, less than the window"
            );
            assert!(
                held - plan.file_span < window,
                "{plan:?} keeps a file more than the window needs"
            );
            assert_eq!(plan.kept_files, plan.rotated_files + 1, "{plan:?}");
        }
        assert_eq!(Rotation::plan(&dir, day).kept_files, 2);
        assert_eq!(Rotation::plan(&dir, day * 30).kept_files, 31);
    }
}
