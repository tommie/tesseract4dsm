//! The JSON API behind the DSM UI, run as a CGI program by DSM's web server.
//!
//! Only DSM administrators may use it: the config decides which folders the
//! package reads and deletes from. Authentication is delegated to DSM, the
//! way third-party packages are expected to do it.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

use crate::config::Config;
use crate::daemon::RESCAN_TRIGGER;
use crate::db::{Db, Status};

pub struct Paths {
    pub config: PathBuf,
    pub db: PathBuf,
    pub state: PathBuf,
    pub tessdata: PathBuf,
    pub log: PathBuf,
}

/// Jobs per page of the history.
const JOBS_PAGE: i64 = 50;

/// The package log view shows this much of the end of the log.
const LOG_TAIL: u64 = 64 * 1024;

const AUTHENTICATE_CGI: &str = "/usr/syno/synoman/webman/modules/authenticate.cgi";

/// Largest request body we accept; configs are a few KB.
const MAX_BODY: u64 = 256 * 1024;

struct HttpError(u16, String);

impl<E: Into<anyhow::Error>> From<E> for HttpError {
    fn from(e: E) -> Self {
        HttpError(500, format!("{:#}", e.into()))
    }
}

pub fn run(paths: &Paths) -> Result<()> {
    // Read the request body even when refusing the request: replying with
    // it unread makes DSM's nginx reset the HTTP/2 stream.
    let request = read_body();
    let (status, body) = match request.and_then(|b| handle(paths, &b)) {
        Ok(v) => (200, v),
        Err(HttpError(code, msg)) => (code, json!({ "error": msg })),
    };
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let mut out = std::io::stdout().lock();
    write!(
        out,
        "Status: {status} {reason}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\n\r\n{body}"
    )?;
    Ok(())
}

fn handle(paths: &Paths, body: &[u8]) -> Result<Value, HttpError> {
    // Defense in depth against cross-site requests: DSM's authenticate.cgi
    // checks this token only when its CSRF protection is on, and a JSON body
    // can't be sent cross-site without a CORS preflight (unlike a form).
    let method = std::env::var("REQUEST_METHOD").unwrap_or_default();
    if std::env::var("HTTP_X_SYNO_TOKEN").unwrap_or_default().is_empty() {
        return Err(HttpError(401, "missing X-SYNO-TOKEN header".into()));
    }
    if method == "POST" && !std::env::var("CONTENT_TYPE").unwrap_or_default().starts_with("application/json") {
        return Err(HttpError(400, "expected a JSON request body".into()));
    }
    let user = authenticate()?;
    if !is_admin(&user)? {
        return Err(HttpError(403, format!("{user} is not an administrator")));
    }

    let query = std::env::var("QUERY_STRING").unwrap_or_default();
    let params: BTreeMap<&str, &str> = query.split('&').filter_map(|kv| kv.split_once('=')).collect();
    let action = params.get("action").copied().unwrap_or("");

    match (method.as_str(), action) {
        ("GET", "status") => status(paths),
        ("GET", "joblog") => {
            let id = job_id(&params)?;
            let log = Db::open_readonly(&paths.db)?.log(id)?;
            Ok(json!({ "log": log }))
        }
        ("GET", "jobs") => {
            let before = params.get("before").and_then(|s| s.parse().ok()).unwrap_or(i64::MAX);
            Ok(json!({ "jobs": Db::open_readonly(&paths.db)?.older(before, JOBS_PAGE)? }))
        }
        ("POST", "clear") => Ok(json!({ "deleted": Db::open(&paths.db)?.clear_finished()? })),
        ("GET", "log") => package_log(&paths.log, params.get("full") == Some(&"1")),
        ("POST", "retry") => retry(paths, job_id(&params)?),
        ("GET", "config") => Ok(json!({
            "config": Config::load(&paths.config)?,
            "languages": installed_languages(&paths.tessdata)?,
            // Not saved yet: the UI offers the setup wizard.
            "configured": paths.config.exists(),
            "cpus": std::thread::available_parallelism().map_or(1, |n| n.get()),
        })),
        ("POST", "mkdir") => mkdir(body),
        ("GET", "stats") => {
            let counters = Db::open(&paths.db)?.stats()?;
            let now = std::time::SystemTime::now();
            Ok(json!({
                "report": crate::stats::report(&crate::stats::dsm(), &Config::load(&paths.config)?, &counters, now),
                "offer": crate::stats::offer_due(&counters, now),
            }))
        }
        // The user opened GitHub to post the report: start the counters
        // over, so the next report doesn't overlap.
        ("POST", "stats-shared") => Db::open(&paths.db)?.reset_stats().map(|()| json!({})).map_err(Into::into),
        ("POST", "stats-later") => Db::open(&paths.db)?.postpone_stats().map(|()| json!({})).map_err(Into::into),
        ("POST", "config") => {
            let config: Config =
                serde_json::from_slice(body).map_err(|e| HttpError(400, format!("invalid config: {e}")))?;
            config.validate(&paths.tessdata).map_err(|e| HttpError(400, format!("{e:#}")))?;
            for f in &config.folders {
                if f.enabled && !f.input.is_dir() {
                    return Err(HttpError(
                        400,
                        format!(
                            "{} is not a folder the package can access. Check that it exists and that the \
                             tesseract4dsm user has read/write permission on its shared folder.",
                            f.input.display()
                        ),
                    ));
                }
            }
            config.save(&paths.config)?;
            Ok(json!({ "config": config }))
        }
        _ => Err(HttpError(404, format!("unknown action {method} {action:?}"))),
    }
}

fn status(paths: &Paths) -> Result<Value, HttpError> {
    let state: Value = match std::fs::read(&paths.state) {
        Ok(b) => serde_json::from_slice(&b)?,
        Err(_) => Value::Null,
    };
    // The daemon writes its pid; check it's alive so the UI can tell.
    let running =
        state.get("pid").and_then(Value::as_u64).is_some_and(|pid| Path::new(&format!("/proc/{pid}")).exists());
    let (jobs, counts) = match Db::open_readonly(&paths.db) {
        Ok(db) => (db.recent(JOBS_PAGE)?, db.counts()?),
        // Before the daemon's first start there is no database.
        Err(_) => (Vec::new(), Vec::new()),
    };
    Ok(json!({
        "running": running,
        "state": state,
        "jobs": jobs,
        "counts": counts.into_iter().collect::<BTreeMap<_, _>>(),
    }))
}

fn job_id(params: &BTreeMap<&str, &str>) -> Result<i64, HttpError> {
    params.get("id").and_then(|s| s.parse().ok()).ok_or_else(|| HttpError(400, "missing or invalid id".into()))
}

/// The end of the package log, or (with `full`) the previous rotated log
/// followed by the current one.
fn package_log(path: &Path, full: bool) -> Result<Value, HttpError> {
    use std::io::{Seek, SeekFrom};

    let mut out = Vec::new();
    if full {
        let mut old = path.as_os_str().to_owned();
        old.push(".1");
        if let Ok(b) = std::fs::read(&old) {
            out = b;
        }
    }
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let size = f.metadata()?.len();
    let truncated = !full && size > LOG_TAIL;
    if truncated {
        f.seek(SeekFrom::Start(size - LOG_TAIL))?;
    }
    f.read_to_end(&mut out)?;
    let mut text = String::from_utf8_lossy(&out).into_owned();
    if truncated {
        // Start at a line boundary.
        if let Some(i) = text.find('\n') {
            text.drain(..=i);
        }
    }
    Ok(json!({ "log": text, "truncated": truncated }))
}

/// Puts a failed or interrupted job's file back into its input folder.
fn retry(paths: &Paths, id: i64) -> Result<Value, HttpError> {
    let db = Db::open(&paths.db)?;
    let mut job = db.get(id)?.ok_or_else(|| HttpError(404, format!("no job {id}")))?;
    if !matches!(job.status, Status::Failed | Status::Interrupted) || job.details.retried == Some(true) {
        return Err(HttpError(400, "only failed or interrupted files can be retried, once".into()));
    }
    let input = PathBuf::from(&job.input);
    let input_dir = input.parent().ok_or_else(|| anyhow!("{} has no folder", job.input))?;
    // A failed file was moved to the input's failed folder; otherwise it is
    // still in place (interrupted, or blocked because it couldn't be moved).
    // Any folder directly inside the input counts, so files moved there
    // under an earlier name of the failed folder can still be retried.
    let moved = job.details.original_moved_to.as_ref().map(PathBuf::from);
    let path = match moved.filter(|p| p.parent().and_then(Path::parent) == Some(input_dir)) {
        Some(p) if is_regular(&p) => crate::fsutil::move_unique(&p, input_dir)?,
        Some(p) => return Err(HttpError(400, format!("{} no longer exists", p.display()))),
        None if is_regular(&input) => input,
        None => return Err(HttpError(400, format!("{} no longer exists", input.display()))),
    };
    db.unblock(&path)?;
    job.details.retried = Some(true);
    db.update(id, &job.details)?;
    let trigger = paths.config.with_file_name(RESCAN_TRIGGER);
    std::fs::write(&trigger, b"").with_context(|| format!("writing {}", trigger.display()))?;
    Ok(json!({ "path": path }))
}

/// Creates a folder for the setup wizard's proposed input folder, which must
/// exist before the config can be saved. Only one level is created, in an
/// existing folder, so a mistyped path doesn't create a tree of folders.
fn mkdir(body: &[u8]) -> Result<Value, HttpError> {
    #[derive(serde::Deserialize)]
    struct Request {
        path: PathBuf,
    }
    let Request { path } = serde_json::from_slice(body).map_err(|e| HttpError(400, format!("invalid request: {e}")))?;
    let bad = |msg: &str| HttpError(400, format!("{}: {msg}", path.display()));
    if !path.is_absolute() {
        return Err(bad("must be an absolute path"));
    }
    let parent = path.parent().filter(|p| p.is_dir()).ok_or_else(|| bad("its parent folder doesn't exist"))?;
    if !path.is_dir() {
        std::fs::create_dir(&path).map_err(|e| {
            HttpError(
                400,
                format!(
                    "cannot create {}: {e}. Check that the tesseract4dsm user has read/write permission on {}.",
                    path.display(),
                    parent.display()
                ),
            )
        })?;
    }
    // Refuses a path through a symbolic link, as for the daemon's folders.
    crate::fsutil::ensure_dir(&path).map_err(|e| HttpError(400, format!("{e:#}")))?;
    Ok(json!({ "path": path }))
}

/// A regular file, not following symlinks (see fsutil).
fn is_regular(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
}

fn installed_languages(tessdata: &Path) -> Result<Vec<String>> {
    let mut langs: Vec<String> = std::fs::read_dir(tessdata)
        .with_context(|| format!("listing {}", tessdata.display()))?
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".traineddata").map(str::to_owned))
        .filter(|l| l != "osd")
        .collect();
    langs.sort();
    Ok(langs)
}

fn read_body() -> Result<Vec<u8>, HttpError> {
    let len: u64 = std::env::var("CONTENT_LENGTH").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    if len > MAX_BODY {
        return Err(HttpError(400, "request too large".into()));
    }
    let mut body = Vec::with_capacity(len as usize);
    std::io::stdin().lock().take(len).read_to_end(&mut body)?;
    Ok(body)
}

/// Returns the logged-in DSM user, using the session cookie and the
/// X-SYNO-TOKEN header (CSRF token) from our environment.
fn authenticate() -> Result<String, HttpError> {
    // authenticate.cgi reads the request like any CGI. It must not consume
    // our POST body, and it only validates GET-style requests.
    let out = Command::new(AUTHENTICATE_CGI)
        .env("REQUEST_METHOD", "GET")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| anyhow!("running {AUTHENTICATE_CGI}: {e}"))?;
    let user = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || user.is_empty() || user.contains(char::is_whitespace) {
        return Err(HttpError(401, "not logged in to DSM".into()));
    }
    Ok(user)
}

fn is_admin(user: &str) -> Result<bool> {
    let groups = std::fs::read_to_string("/etc/group").context("reading /etc/group")?;
    Ok(groups.lines().any(|l| {
        let mut f = l.split(':');
        f.next() == Some("administrators") && f.nth(2).is_some_and(|members| members.split(',').any(|m| m == user))
    }))
}
