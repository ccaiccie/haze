use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{LevelFilter, Metadata, Record};

pub const LOG_NAME: &str = "haze.log";
pub const ROTATED_SUFFIX: &str = "1";
pub const MAX_BYTES: u64 = 10 * 1024 * 1024;

static LEVEL: AtomicU64 = AtomicU64::new(LevelFilter::Info as u64);
static CONSOLE: AtomicU64 = AtomicU64::new(LevelFilter::Info as u64);
static SINK: Mutex<Option<Sink>> = Mutex::new(None);
static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub const SECRET_KEYS: [&str; 3] = ["HAZE_NOTIFY_TOKEN", "TOKEN", "API_KEY"];

pub fn add_secret(secret: &str) {
    if !secret.is_empty() {
        SECRETS.lock().unwrap().push(secret.to_string());
    }
}

pub fn level() -> LevelFilter {
    from_u64(LEVEL.load(Ordering::Relaxed))
}

pub fn set_level(filter: LevelFilter) {
    LEVEL.store(filter as u64, Ordering::Relaxed);
}

pub fn console_level() -> LevelFilter {
    from_u64(CONSOLE.load(Ordering::Relaxed))
}

pub fn set_console_level(filter: LevelFilter) {
    CONSOLE.store(filter as u64, Ordering::Relaxed);
}

pub fn parse_level(text: &str) -> Result<LevelFilter, String> {
    let lower = text.trim().to_ascii_lowercase();
    match lower.as_str() {
        "off" | "error" | "warn" | "info" | "debug" | "trace" => Ok(from_str(&lower)),
        other => Err(format!(
            "`{other}` is not off, error, warn, info, debug or trace"
        )),
    }
}

pub fn log_path(data_dir: &Path) -> PathBuf {
    data_dir.join(LOG_NAME)
}

pub fn init(data_dir: &Path, console: LevelFilter) -> io::Result<PathBuf> {
    let path = log_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new().create(true).append(true).open(&path)?;
    *SINK.lock().unwrap() = Some(Sink {
        path: path.clone(),
        file,
    });
    set_console_level(console);
    log::set_boxed_logger(Box::new(HazeLogger))
        .map_err(|_| io::Error::other("logging is already set up"))?;
    log::set_max_level(LevelFilter::max());
    Ok(path)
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

struct HazeLogger;

impl log::Log for HazeLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= level()
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let line = format_line(record);
        let line = redact(&line);
        if let Some(sink) = SINK.lock().unwrap().as_mut() {
            let _ = sink.write(line.as_bytes());
        }
        if record.level() <= console_level() {
            let _ = writeln!(io::stderr(), "{line}");
        }
    }

    fn flush(&self) {
        if let Some(sink) = SINK.lock().unwrap().as_mut() {
            let _ = sink.file.flush();
        }
        let _ = io::stderr().flush();
    }
}

struct Sink {
    path: PathBuf,
    file: File,
}

impl Sink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.file.metadata()?.len() + bytes.len() as u64 > MAX_BYTES {
            let rotated = self.path.with_extension(format!("log.{ROTATED_SUFFIX}"));
            let _ = fs::rename(&self.path, &rotated);
            self.file = OpenOptions::new().create(true).append(true).open(&self.path)?;
        }
        self.file.write_all(bytes)?;
        self.file.write_all(b"\n")?;
        Ok(())
    }
}

fn format_line(record: &Record) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    let (hour, minute, second) = hms(now);
    format!(
        "{hour:02}:{minute:02}:{second:02} {:<5} [{}] {}",
        record.level().as_str(),
        record.target(),
        record.args()
    )
}

fn hms(secs: u64) -> (u64, u64, u64) {
    ((secs / 3600) % 24, (secs / 60) % 60, secs % 60)
}

pub fn redact(text: &str) -> String {
    let mut out = text.to_string();
    for secret in SECRETS.lock().unwrap().iter() {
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

fn from_u64(value: u64) -> LevelFilter {
    match value {
        0 => LevelFilter::Off,
        1 => LevelFilter::Error,
        2 => LevelFilter::Warn,
        3 => LevelFilter::Info,
        4 => LevelFilter::Debug,
        _ => LevelFilter::Trace,
    }
}

fn from_str(text: &str) -> LevelFilter {
    match text {
        "off" => LevelFilter::Off,
        "error" => LevelFilter::Error,
        "warn" => LevelFilter::Warn,
        "debug" => LevelFilter::Debug,
        "trace" => LevelFilter::Trace,
        _ => LevelFilter::Info,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_parse_and_round_trip() {
        assert_eq!(parse_level("TRACE").unwrap(), LevelFilter::Trace);
        assert_eq!(parse_level(" off ").unwrap(), LevelFilter::Off);
        assert!(parse_level("loud").is_err());
        assert_eq!(
            from_u64(LevelFilter::Debug as u64),
            LevelFilter::Debug
        );
    }

    #[test]
    fn redact_strips_known_secrets() {
        add_secret("secret123");
        let out = redact("url https://ntfy.sh/x?auth=secret123 and secret123 again");
        assert!(!out.contains("secret123"), "{out}");
        assert!(out.contains("[redacted]"), "{out}");
    }
}