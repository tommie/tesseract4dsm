//! Logging to stderr (the package log) plus per-job capture.
//!
//! While a file is processed, every record (including debug detail from the
//! OCR workers) is also captured into a buffer that ends up with the job in
//! the database, so a failure can be diagnosed from the UI without turning
//! on detailed logging and reproducing it. Only one job runs at a time, so a
//! single global capture buffer suffices.

use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

/// Cap on a job's captured log; a 100-page document at debug level is ~30 KB.
const MAX_CAPTURE: usize = 128 * 1024;

/// The log file is rotated at this size, keeping one previous file. The
/// daemon runs for months, so rotating only at start isn't enough.
const MAX_FILE: u64 = 5 * 1024 * 1024;

struct Logger {
    /// Level written to the output, as `LevelFilter as usize`.
    stderr_level: AtomicUsize,
    capture: Mutex<Option<String>>,
    /// Log file and its size; stderr if None.
    file: Mutex<Option<LogFile>>,
}

struct LogFile {
    path: PathBuf,
    file: File,
    size: u64,
}

impl LogFile {
    fn open(path: PathBuf) -> std::io::Result<LogFile> {
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(LogFile { path, file, size })
    }

    fn write(&mut self, line: &[u8]) {
        if self.size + line.len() as u64 > MAX_FILE {
            let mut old = self.path.clone().into_os_string();
            old.push(".1");
            // On failure keep appending to the current file; losing the
            // log is worse than exceeding the size.
            if std::fs::rename(&self.path, &old).is_ok()
                && let Ok(f) = LogFile::open(self.path.clone())
            {
                *self = f;
            }
        }
        if self.file.write_all(line).is_ok() {
            self.size += line.len() as u64;
        }
    }
}

static LOGGER: Logger = Logger {
    stderr_level: AtomicUsize::new(LevelFilter::Info as usize),
    capture: Mutex::new(None),
    file: Mutex::new(None),
};

/// Sends output to `path` instead of stderr, rotating it by size.
pub fn set_file(path: PathBuf) -> std::io::Result<()> {
    *LOGGER.file.lock().unwrap() = Some(LogFile::open(path)?);
    Ok(())
}

/// Installs the logger. `RUST_LOG=debug` (or trace/warn/error) overrides the
/// initial stderr level; the daemon later sets it from the config.
pub fn init() {
    let level = match std::env::var("RUST_LOG").unwrap_or_default().to_ascii_lowercase().as_str() {
        "trace" => LevelFilter::Trace,
        "debug" => LevelFilter::Debug,
        "warn" => LevelFilter::Warn,
        "error" => LevelFilter::Error,
        _ => LevelFilter::Info,
    };
    set_level(level);
    // Ignore the error if a logger is already installed (tests).
    let _ = log::set_logger(&LOGGER);
    // Debug records are always produced, for job capture; stderr filters.
    log::set_max_level(LevelFilter::Debug.max(level));
}

pub fn set_level(level: LevelFilter) {
    LOGGER.stderr_level.store(level as usize, Ordering::Relaxed);
}

/// Starts capturing records for a job, discarding any previous capture.
pub fn start_capture() {
    *LOGGER.capture.lock().unwrap() = Some(String::new());
}

/// Stops capturing and returns what was captured.
pub fn take_capture() -> String {
    LOGGER.capture.lock().unwrap().take().unwrap_or_default()
}

fn is_ours(m: &Metadata) -> bool {
    m.target().starts_with(env!("CARGO_CRATE_NAME"))
}

fn level_value(l: Level) -> usize {
    l.to_level_filter() as usize
}

impl Log for Logger {
    fn enabled(&self, m: &Metadata) -> bool {
        // Our own crate, and dependencies' warnings and errors (their debug
        // output isn't useful here).
        is_ours(m) || m.level() <= Level::Warn
    }

    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        // Messages contain file names and PDF-derived text; escape control
        // characters so they can't forge lines in the log view.
        let msg = escape_controls(&r.args().to_string());
        let line = format!("{} {:<5} {msg}\n", timestamp(), r.level());
        // Dependencies' messages go to the job's log only: lopdf reports
        // recovered oddities (e.g. in the glyphless font's ToUnicode map of
        // every OCR layer) as errors, which would alarm in the package log.
        if is_ours(r.metadata()) && level_value(r.level()) <= self.stderr_level.load(Ordering::Relaxed) {
            match self.file.lock().unwrap().as_mut() {
                Some(f) => f.write(line.as_bytes()),
                None => {
                    let _ = std::io::stderr().lock().write_all(line.as_bytes());
                }
            }
        }
        if let Some(buf) = self.capture.lock().unwrap().as_mut() {
            if buf.len() + line.len() <= MAX_CAPTURE {
                buf.push_str(&line);
            } else if !buf.ends_with("[truncated]\n") {
                buf.push_str("[truncated]\n");
            }
        }
    }

    fn flush(&self) {}
}

/// `s` with control characters (newlines, escape sequences) escaped.
fn escape_controls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// UTC timestamp like 2026-12-12T17:03:12.123Z, without a date crate.
fn timestamp() -> String {
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let mut s = String::with_capacity(24);
    let _ = write!(
        s,
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60,
        d.subsec_millis()
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_format() {
        let t = timestamp();
        assert_eq!(t.len(), 24, "{t}");
        assert!(t.starts_with("20") && t.ends_with('Z'), "{t}");
    }

    #[test]
    fn rotation() {
        let dir = std::env::temp_dir().join(format!("t4d-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("daemon.log");
        std::fs::write(&path, vec![b'x'; MAX_FILE as usize - 3]).unwrap();
        let mut f = LogFile::open(path.clone()).unwrap();
        f.write(b"ab\n");
        assert_eq!(f.size, MAX_FILE);
        f.write(b"cd\n");
        assert_eq!(std::fs::read(&path).unwrap(), b"cd\n");
        assert_eq!(std::fs::metadata(dir.join("daemon.log.1")).unwrap().len(), MAX_FILE);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn escapes_controls() {
        assert_eq!(escape_controls("a\nb\u{1b}[31mc ö"), "a\\nb\\u{1b}[31mc ö");
    }

    #[test]
    fn capture() {
        init();
        start_capture();
        log::debug!("captured line");
        let got = take_capture();
        assert!(got.contains("DEBUG captured line"), "{got:?}");
        log::debug!("not captured");
        assert_eq!(take_capture(), "");
    }
}
