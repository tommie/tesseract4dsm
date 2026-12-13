//! Job history and live progress, shared between the daemon (writer) and
//! the CGI (reader) through SQLite in WAL mode.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Jobs kept in the history; older ones are pruned.
const KEEP_JOBS: i64 = 1000;
/// Captured logs are kept for the newest jobs only, and not longer than
/// `KEEP_LOG_DAYS`; at up to 128 KB each they'd otherwise dominate the file.
const KEEP_LOGS: i64 = 200;
const KEEP_LOG_DAYS: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Done,
    Failed,
    /// The daemon stopped while the job was running.
    Interrupted,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Done => "done",
            Status::Failed => "failed",
            Status::Interrupted => "interrupted",
        }
    }
}

/// Free-form job information. Fields may be missing in rows written by
/// older versions, hence all-optional with defaults.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    pub size: Option<u64>,
    /// The input's mtime in ns since the epoch; with `size`, identifies the
    /// exact file version (to detect a file that crashes the daemon).
    pub mtime_ns: Option<i64>,
    pub pages_total: Option<usize>,
    pub pages_done: Option<usize>,
    pub error: Option<String>,
    pub report: Option<crate::ocr::DocReport>,
    /// Where the original went (backup path), if kept.
    pub original_moved_to: Option<String>,
    /// The temporary output file, removed if the job is interrupted.
    pub temp_output: Option<String>,
    /// Set when the user asked to process the file again.
    pub retried: Option<bool>,
    /// The date found in the document, if any.
    pub document_date: Option<crate::dates::Found>,
    /// The arrival time used for placeholders and where it came from.
    pub arrival: Option<String>,
    /// A problem that didn't fail the job (e.g. the original couldn't be
    /// moved away after the output was written).
    pub warning: Option<String>,
    /// Set when the daemon was stopped (package stop or upgrade) during the
    /// job, as opposed to crashing.
    pub stopped: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: i64,
    pub input: String,
    pub output: Option<String>,
    pub status: Status,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub details: Details,
    /// Whether a captured log exists (fetched separately; it can be large).
    pub has_log: bool,
}

pub struct Db {
    conn: Connection,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS jobs (
                id INTEGER PRIMARY KEY,
                input TEXT NOT NULL,
                output TEXT,
                status TEXT NOT NULL,
                started_at INTEGER NOT NULL,
                finished_at INTEGER,
                details TEXT NOT NULL DEFAULT '{}'
            );
            CREATE INDEX IF NOT EXISTS jobs_status ON jobs (status);
            -- Files that failed and could not be moved to failed/; skipped
            -- until they change.
            CREATE TABLE IF NOT EXISTS blocked (
                path TEXT PRIMARY KEY,
                size INTEGER NOT NULL,
                mtime_ns INTEGER NOT NULL,
                reason TEXT NOT NULL
            );
            -- Counters for the statistics users may share (see stats.rs),
            -- kept apart from the job history, which can be cleared. They
            -- start over when shared, so reports don't overlap.
            CREATE TABLE IF NOT EXISTS stats (
                key TEXT PRIMARY KEY,
                value INTEGER NOT NULL
            );",
        )?;
        conn.execute("INSERT OR IGNORE INTO stats (key, value) VALUES ('since', ?1)", params![now()])?;
        // Added in 0.1.0-3. A column rather than a details field, so the
        // status poll doesn't carry up to 128 KB per job.
        let has_log: bool =
            conn.query_row("SELECT COUNT(*) FROM pragma_table_info('jobs') WHERE name = 'log'", [], |r| {
                r.get::<_, i64>(0).map(|n| n > 0)
            })?;
        if !has_log {
            conn.execute_batch("ALTER TABLE jobs ADD COLUMN log TEXT")?;
        }
        Ok(Db { conn })
    }

    /// Opens an existing database read-only.
    pub fn open_readonly(path: &Path) -> Result<Db> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("opening {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(Db { conn })
    }

    pub fn start(&self, input: &Path, details: &Details) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO jobs (input, status, started_at, details) VALUES (?1, ?2, ?3, ?4)",
            params![input.to_string_lossy(), Status::Running.as_str(), now(), serde_json::to_string(details)?],
        )?;
        let id = self.conn.last_insert_rowid();
        self.conn.execute(
            "DELETE FROM jobs WHERE id <= (SELECT id FROM jobs ORDER BY id DESC LIMIT 1 OFFSET ?1)",
            params![KEEP_JOBS],
        )?;
        self.conn.execute(
            "UPDATE jobs SET log = NULL WHERE log IS NOT NULL AND (started_at < ?1
               OR id <= (SELECT id FROM jobs ORDER BY id DESC LIMIT 1 OFFSET ?2))",
            params![now() - KEEP_LOG_DAYS * 86400, KEEP_LOGS],
        )?;
        Ok(id)
    }

    pub fn update(&self, id: i64, details: &Details) -> Result<()> {
        self.conn
            .execute("UPDATE jobs SET details = ?2 WHERE id = ?1", params![id, serde_json::to_string(details)?])?;
        Ok(())
    }

    pub fn finish(&self, id: i64, status: Status, output: Option<&Path>, details: &Details) -> Result<()> {
        let finished = now();
        let started: i64 = self.conn.query_row(
            "UPDATE jobs SET status = ?2, output = ?3, finished_at = ?4, details = ?5 WHERE id = ?1
             RETURNING started_at",
            params![
                id,
                status.as_str(),
                output.map(|p| p.to_string_lossy().into_owned()),
                finished,
                serde_json::to_string(details)?
            ],
            |r| r.get(0),
        )?;
        match status {
            Status::Done => {
                self.count("files_done", 1)?;
                let pages = details.pages_done.unwrap_or(0) as i64;
                if pages > 0 {
                    // Speed is measured on files that were OCR'd.
                    self.count("pages_ocr", pages)?;
                    self.count("ocr_seconds", (finished - started).max(0))?;
                }
            }
            Status::Failed => self.count("files_failed", 1)?,
            _ => {}
        }
        Ok(())
    }

    fn count(&self, key: &str, n: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO stats (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = value + ?2",
            params![key, n],
        )?;
        Ok(())
    }

    /// The statistics counters, by name; "since" is when they started.
    pub fn stats(&self) -> Result<BTreeMap<String, i64>> {
        let mut st = self.conn.prepare("SELECT key, value FROM stats")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Starts the counters over, after they were shared.
    pub fn reset_stats(&self) -> Result<()> {
        self.conn.execute("DELETE FROM stats", [])?;
        self.conn.execute("INSERT INTO stats (key, value) VALUES ('since', ?1)", params![now()])?;
        Ok(())
    }

    /// Records that the yearly offer to share was declined, keeping the
    /// counters.
    pub fn postpone_stats(&self) -> Result<()> {
        self.conn.execute(
            "INSERT INTO stats (key, value) VALUES ('postponed', ?1)
             ON CONFLICT (key) DO UPDATE SET value = ?1",
            params![now()],
        )?;
        Ok(())
    }

    /// Marks jobs left running by a previous daemon as interrupted, and
    /// returns them so their temporary files can be removed.
    pub fn interrupt_running(&self) -> Result<Vec<Job>> {
        let jobs = self.query("WHERE status = 'running'", [])?;
        self.conn.execute(
            "UPDATE jobs SET status = 'interrupted', finished_at = ?1 WHERE status = 'running'",
            params![now()],
        )?;
        // Stopping the package on purpose isn't worth reporting.
        let crashed = jobs.iter().filter(|j| j.details.stopped != Some(true)).count() as i64;
        if crashed > 0 {
            self.count("files_interrupted", crashed)?;
        }
        Ok(jobs)
    }

    /// Marks running jobs as stopped on purpose, so the interruption isn't
    /// taken for a crash.
    pub fn mark_running_stopped(&self) -> Result<()> {
        self.conn.execute(
            "UPDATE jobs SET details = json_set(details, '$.stopped', json('true')) WHERE status = 'running'",
            [],
        )?;
        Ok(())
    }

    pub fn set_log(&self, id: i64, log: &str) -> Result<()> {
        self.conn.execute("UPDATE jobs SET log = ?2 WHERE id = ?1", params![id, log])?;
        Ok(())
    }

    pub fn log(&self, id: i64) -> Result<Option<String>> {
        Ok(self.conn.query_row("SELECT log FROM jobs WHERE id = ?1", params![id], |r| r.get(0)).optional()?.flatten())
    }

    /// How often processing this exact file version was interrupted, i.e.
    /// most likely crashed the daemon.
    pub fn interrupted_count(&self, input: &str, size: u64, mtime_ns: i64) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE status = 'interrupted' AND input = ?1
               AND json_extract(details, '$.size') = ?2 AND json_extract(details, '$.mtime_ns') = ?3
               AND IFNULL(json_extract(details, '$.stopped'), 0) = 0",
            params![input, size as i64, mtime_ns],
            |r| r.get(0),
        )?)
    }

    pub fn block(&self, path: &Path, size: u64, mtime_ns: i64, reason: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO blocked (path, size, mtime_ns, reason) VALUES (?1, ?2, ?3, ?4)",
            params![path.to_string_lossy(), size as i64, mtime_ns, reason],
        )?;
        Ok(())
    }

    pub fn unblock(&self, path: &Path) -> Result<()> {
        self.conn.execute("DELETE FROM blocked WHERE path = ?1", params![path.to_string_lossy()])?;
        Ok(())
    }

    pub fn blocked(&self) -> Result<Vec<(String, u64, i64)>> {
        let mut stmt = self.conn.prepare("SELECT path, size, mtime_ns FROM blocked")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Jobs older than job `before`, newest first.
    pub fn older(&self, before: i64, limit: i64) -> Result<Vec<Job>> {
        self.query("WHERE id < ?1 ORDER BY id DESC LIMIT ?2", params![before, limit])
    }

    /// Deletes the history of finished jobs (with their logs); a running
    /// job is kept. Returns how many were deleted.
    pub fn clear_finished(&self) -> Result<usize> {
        Ok(self.conn.execute("DELETE FROM jobs WHERE status != 'running'", [])?)
    }

    pub fn recent(&self, limit: i64) -> Result<Vec<Job>> {
        self.query("ORDER BY id DESC LIMIT ?1", params![limit])
    }

    pub fn counts(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self.conn.prepare("SELECT status, COUNT(*) FROM jobs GROUP BY status")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn get(&self, id: i64) -> Result<Option<Job>> {
        Ok(self.query("WHERE id = ?1", params![id])?.into_iter().next())
    }

    fn query(&self, tail: &str, p: impl rusqlite::Params) -> Result<Vec<Job>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, input, output, status, started_at, finished_at, details, log IS NOT NULL FROM jobs {tail}"
        ))?;
        let rows = stmt.query_map(p, |r| {
            let status: String = r.get(3)?;
            let details: String = r.get(6)?;
            Ok(Job {
                id: r.get(0)?,
                input: r.get(1)?,
                output: r.get(2)?,
                status: match status.as_str() {
                    "running" => Status::Running,
                    "done" => Status::Done,
                    "interrupted" => Status::Interrupted,
                    _ => Status::Failed,
                },
                started_at: r.get(4)?,
                finished_at: r.get(5)?,
                // A row we can't parse still shows up, just without details.
                details: serde_json::from_str(&details).unwrap_or_default(),
                has_log: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_counters() {
        let path = std::env::temp_dir().join(format!("t4d-db-stats-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Db::open(&path).unwrap();
        let since = db.stats().unwrap()["since"];
        assert!(since > 0);

        let ocrd = Details { pages_done: Some(3), ..Default::default() };
        let id = db.start(Path::new("/in/a.pdf"), &Details::default()).unwrap();
        db.finish(id, Status::Done, None, &ocrd).unwrap();
        let id = db.start(Path::new("/in/b.pdf"), &Details::default()).unwrap();
        db.finish(id, Status::Failed, None, &Details::default()).unwrap();
        db.start(Path::new("/in/stopped.pdf"), &Details::default()).unwrap();
        db.mark_running_stopped().unwrap();
        db.interrupt_running().unwrap();
        db.start(Path::new("/in/crashed.pdf"), &Details::default()).unwrap();
        db.interrupt_running().unwrap();
        // Clearing the history keeps the counters.
        db.clear_finished().unwrap();

        let st = db.stats().unwrap();
        let get = |k: &str| st.get(k).copied().unwrap_or(0);
        assert_eq!((get("files_done"), get("files_failed"), get("files_interrupted")), (1, 1, 1));
        assert_eq!(get("pages_ocr"), 3);
        assert!(get("ocr_seconds") >= 0);

        db.postpone_stats().unwrap();
        assert!(db.stats().unwrap().contains_key("postponed"));
        db.reset_stats().unwrap();
        let st = db.stats().unwrap();
        assert_eq!(st.keys().collect::<Vec<_>>(), vec!["since"]);
        drop(db);
        // Reopening doesn't move the start.
        assert_eq!(Db::open(&path).unwrap().stats().unwrap()["since"], st["since"]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn lifecycle() {
        let path = std::env::temp_dir().join(format!("t4d-db-test-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Db::open(&path).unwrap();
        let id = db.start(Path::new("/in/a.pdf"), &Details { size: Some(10), ..Default::default() }).unwrap();
        db.update(id, &Details { pages_done: Some(1), ..Default::default() }).unwrap();
        let id2 = db.start(Path::new("/in/b.pdf"), &Details::default()).unwrap();
        db.finish(id, Status::Done, Some(Path::new("/out/a.pdf")), &Details::default()).unwrap();

        let interrupted = db.interrupt_running().unwrap();
        assert_eq!(interrupted.iter().map(|j| j.id).collect::<Vec<_>>(), vec![id2]);
        let recent = db.recent(10).unwrap();
        assert_eq!(recent[0].status, Status::Interrupted);
        assert_eq!(recent[1].status, Status::Done);
        assert_eq!(recent[1].output.as_deref(), Some("/out/a.pdf"));
        db.set_log(id, "line\n").unwrap();
        assert_eq!(db.log(id).unwrap().as_deref(), Some("line\n"));
        assert!(db.get(id).unwrap().unwrap().has_log);
        assert_eq!(db.log(id2).unwrap(), None);

        let fp = Details { size: Some(5), mtime_ns: Some(7), ..Default::default() };
        for _ in 0..2 {
            db.start(Path::new("/in/crash.pdf"), &fp).unwrap();
            db.interrupt_running().unwrap();
        }
        assert_eq!(db.interrupted_count("/in/crash.pdf", 5, 7).unwrap(), 2);
        // A job stopped on purpose (package stop/upgrade) is not a crash.
        db.start(Path::new("/in/crash.pdf"), &fp).unwrap();
        db.mark_running_stopped().unwrap();
        let stopped = db.interrupt_running().unwrap();
        assert_eq!(db.interrupted_count("/in/crash.pdf", 5, 7).unwrap(), 2);
        assert_eq!(db.get(stopped[0].id).unwrap().unwrap().details.stopped, Some(true));
        assert_eq!(db.interrupted_count("/in/crash.pdf", 5, 8).unwrap(), 0);

        db.block(Path::new("/in/x.pdf"), 1, 2, "why").unwrap();
        assert_eq!(db.blocked().unwrap(), vec![("/in/x.pdf".to_owned(), 1, 2)]);
        db.unblock(Path::new("/in/x.pdf")).unwrap();
        assert!(db.blocked().unwrap().is_empty());

        let ro = Db::open_readonly(&path).unwrap();
        assert_eq!(ro.get(id).unwrap().unwrap().input, "/in/a.pdf");

        let newest = db.recent(1).unwrap()[0].id;
        assert!(db.older(newest, 100).unwrap().iter().all(|j| j.id < newest));
        db.start(Path::new("/in/running.pdf"), &Details::default()).unwrap();
        assert!(db.clear_finished().unwrap() > 0);
        let left = db.recent(100).unwrap();
        assert_eq!(left.iter().map(|j| j.status).collect::<Vec<_>>(), vec![Status::Running]);
        let _ = std::fs::remove_file(&path);
    }
}
