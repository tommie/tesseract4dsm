//! The folder monitor: watches input folders and processes settled PDFs.
//!
//! Everything runs on one thread except the OCR pool. Files are processed one
//! at a time (pages in parallel); inotify events queue up in the kernel
//! meanwhile. inotify is only a hint: DSM limits watches to 8192 per user and
//! events can be missed, so a periodic rescan is the safety net.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use inotify::{Inotify, WatchMask};
use serde::Serialize;

use crate::config::{Config, FAILED_DIR, Folder, Original};
use crate::db::{Db, Details, Status};
use crate::models::{self, Event, ModelSet, Progress};
use crate::ocr::{self, EngineConfig, Pool};
use crate::template::{self, Date};
use crate::{arrival, dates};

pub struct Paths {
    pub config: PathBuf,
    pub db: PathBuf,
    pub state: PathBuf,
    /// The bundled (fast) models.
    pub tessdata: PathBuf,
    /// Where other model sets are downloaded to.
    pub models: PathBuf,
    /// Scratch space for Tesseract's per-page output.
    pub workdir: PathBuf,
}

/// Daemon state for the UI, written to `Paths::state`.
#[derive(Debug, Default, Serialize)]
pub struct State {
    pub pid: u32,
    pub version: &'static str,
    pub started_at: u64,
    /// Why OCR is unavailable (e.g. a language failed to load).
    pub engine_error: Option<String>,
    /// Per input folder: None if watched, else why not.
    pub folders: Vec<FolderState>,
    /// Files seen but not processed yet, oldest first.
    pub pending: Vec<Pending>,
    /// The model set OCR currently uses (fast while others download).
    pub models_in_use: ModelSet,
    pub models_download: Option<Progress>,
    pub models_error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Pending {
    pub path: String,
    /// Unchanged for the settle time, i.e. only waiting for its turn.
    pub settled: bool,
}

#[derive(Debug, Serialize)]
pub struct FolderState {
    pub input: String,
    pub error: Option<String>,
}

/// A file seen in an input folder, waiting to settle.
struct Candidate {
    folder: usize,
    size: u64,
    mtime: i64,
    stable_since: Instant,
}

/// Size and mtime (ns since the epoch), identifying a file version.
type Fingerprint = (u64, i64);

/// File name (next to the config) that makes the daemon rescan when written.
pub const RESCAN_TRIGGER: &str = "rescan";

/// A file version that crashed the daemon this often is given up on.
const MAX_CRASHES: i64 = 2;

pub struct Daemon {
    paths: Paths,
    config: Config,
    db: Db,
    pool: Option<Pool>,
    inotify: Inotify,
    /// Watch descriptor -> folder index; `None` value is the config dir.
    watches: HashMap<inotify::WatchDescriptor, Option<usize>>,
    candidates: HashMap<PathBuf, Candidate>,
    /// Files that failed and could not be moved away; not retried unless changed.
    failed: HashMap<PathBuf, Fingerprint>,
    state: State,
    last_scan: Option<Instant>,
    download: Option<Receiver<Event>>,
    /// When models were last marked used and unused ones pruned.
    last_model_upkeep: Option<Instant>,
}

fn is_candidate_name(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    // Dotfiles include our own temporary outputs and partial uploads from
    // many clients; DSM metadata dirs start with @ or #.
    !name.starts_with(['.', '@', '#']) && name.to_ascii_lowercase().ends_with(".pdf")
}

fn mtime_ns(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}

fn fingerprint(path: &Path) -> std::io::Result<Fingerprint> {
    let m = fs::metadata(path)?;
    Ok((m.len(), mtime_ns(m.modified()?)))
}

/// Exits cleanly on SIGTERM (package stop or upgrade) or SIGINT, marking
/// the running job as stopped first. Without this, every upgrade during a
/// long file would count towards the crash guard (`MAX_CRASHES`).
pub fn exit_on_signals(db: PathBuf) -> Result<()> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGINT]).context("installing signal handlers")?;
    std::thread::Builder::new().name("signals".into()).spawn(move || {
        if let Some(sig) = signals.forever().next() {
            log::info!("stopping on signal {sig}");
            if let Err(e) = Db::open(&db).and_then(|db| db.mark_running_stopped()) {
                log::error!("cannot mark the running job as stopped: {e:#}");
            }
            std::process::exit(0);
        }
    })?;
    Ok(())
}

impl Daemon {
    pub fn new(paths: Paths) -> Result<Daemon> {
        fs::create_dir_all(&paths.workdir).with_context(|| format!("creating {}", paths.workdir.display()))?;
        let db = Db::open(&paths.db)?;
        for mut job in db.interrupt_running()? {
            if job.details.stopped == Some(true) {
                log::info!("job {} for {} was stopped; it will be processed again", job.id, job.input);
            } else {
                log::warn!("job {} for {} was interrupted", job.id, job.input);
            }
            if let Some(tmp) = &job.details.temp_output {
                let _ = fs::remove_file(tmp);
            }
            // The file is still in the input folder and will be retried. If
            // it is what crashes us, that would loop forever.
            let input = Path::new(&job.input);
            let (Some(size), Some(mtime)) = (job.details.size, job.details.mtime_ns) else { continue };
            if fingerprint(input).ok() != Some((size, mtime))
                || db.interrupted_count(&job.input, size, mtime)? < MAX_CRASHES
            {
                continue;
            }
            let failed_dir = input.parent().unwrap_or(Path::new("/")).join(FAILED_DIR);
            let error = format!("processing was interrupted {MAX_CRASHES} times, most likely by a crash");
            match move_unique(input, &failed_dir) {
                Ok(to) => job.details.original_moved_to = Some(to.display().to_string()),
                Err(e) => {
                    log::error!("cannot move {} to {}: {e:#}", input.display(), failed_dir.display());
                    db.block(input, size, mtime, &error)?;
                }
            }
            log::error!("{}: {error}; not retrying", input.display());
            job.details.error = Some(error);
            db.finish(job.id, Status::Failed, None, &job.details)?;
        }
        // Forget blocked files that were removed or changed since.
        let mut failed = HashMap::new();
        for (path, size, mtime) in db.blocked()? {
            let path = PathBuf::from(path);
            if fingerprint(&path).ok() == Some((size, mtime)) {
                failed.insert(path, (size, mtime));
            } else {
                db.unblock(&path)?;
            }
        }
        // Per-job scratch dirs from an interrupted run.
        if let Ok(entries) = fs::read_dir(&paths.workdir) {
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().starts_with("job-") {
                    let _ = fs::remove_dir_all(e.path());
                }
            }
        }

        let config = Config::load(&paths.config)?;
        let mut d = Daemon {
            paths,
            config: Config::default(),
            db,
            pool: None,
            inotify: Inotify::init().context("initializing inotify")?,
            watches: HashMap::new(),
            candidates: HashMap::new(),
            failed,
            state: State {
                pid: std::process::id(),
                version: env!("CARGO_PKG_VERSION"),
                started_at: SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs(),
                ..Default::default()
            },
            last_scan: None,
            download: None,
            last_model_upkeep: None,
        };
        d.apply_config(config);
        Ok(d)
    }

    /// The engine to use: the configured model set if fully downloaded,
    /// otherwise the bundled fast models.
    fn engine_config(&self) -> EngineConfig {
        let wanted = self.config.models.dir(&self.paths.tessdata, &self.paths.models);
        let tessdata = if models::missing(&wanted, &self.config.languages).is_empty() {
            wanted
        } else {
            self.paths.tessdata.clone()
        };
        EngineConfig {
            tessdata,
            languages: self.config.languages.clone(),
            detect_orientation: self.config.rotate_pages,
            threads: self.config.threads,
        }
    }

    /// Switches to a new config: restarts the OCR pool if engine settings
    /// changed, and re-creates all watches.
    fn apply_config(&mut self, config: Config) {
        let first = self.pool.is_none() && self.state.engine_error.is_none() && self.watches.is_empty();
        if !first && config == self.config {
            return;
        }
        crate::logging::set_level(if config.debug_logging { log::LevelFilter::Debug } else { log::LevelFilter::Info });
        log::info!(
            "configuration: languages {}, {} threads, {} of {} folders enabled{}",
            config.languages,
            config.threads,
            config.folders.iter().filter(|f| f.enabled).count(),
            config.folders.len(),
            if config.debug_logging { ", detailed logging" } else { "" }
        );
        log::debug!("configuration: {}", serde_json::to_string(&config).unwrap_or_default());
        self.config = config;

        // A new config is a new chance for a failed download.
        self.state.models_error = None;
        self.update_engine();

        for wd in self.watches.keys().cloned().collect::<Vec<_>>() {
            let _ = self.inotify.watches().remove(wd);
        }
        self.watches.clear();
        self.candidates.clear();
        self.state.folders.clear();

        // Watch the config's directory rather than the file, since saving
        // replaces the file by renaming.
        let config_dir = self.paths.config.parent().unwrap_or(Path::new("/"));
        match self.inotify.watches().add(config_dir, WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO) {
            Ok(wd) => {
                self.watches.insert(wd, None);
            }
            Err(e) => log::error!("cannot watch {} for config changes: {e}", config_dir.display()),
        }

        for (i, f) in self.config.folders.iter().enumerate() {
            if !f.enabled {
                continue;
            }
            let r = self.inotify.watches().add(&f.input, WatchMask::CLOSE_WRITE | WatchMask::MOVED_TO);
            let error = match r {
                Ok(wd) => {
                    self.watches.insert(wd, Some(i));
                    None
                }
                Err(e) => {
                    // Still covered by rescans, if the folder becomes readable.
                    log::error!("cannot watch {}: {e}", f.input.display());
                    Some(e.to_string())
                }
            };
            self.state.folders.push(FolderState { input: f.input.display().to_string(), error });
        }
        self.last_scan = None;
        self.write_state();
    }

    /// Restarts the OCR pool if the engine settings changed, and starts
    /// downloading models the config asks for.
    fn update_engine(&mut self) {
        let wanted = self.config.models.dir(&self.paths.tessdata, &self.paths.models);
        let missing = models::missing(&wanted, &self.config.languages);
        if !missing.is_empty() && self.download.is_none() && self.state.models_error.is_none() {
            log::info!("downloading {} models for {}", self.config.models.repo(), missing.join(", "));
            self.download = Some(models::download(
                self.config.models,
                &self.config.languages,
                &self.paths.tessdata,
                &self.paths.models,
            ));
        }

        let engine = self.engine_config();
        if self.pool.as_ref().map(|p| &p.config) != Some(&engine) {
            self.pool = None;
            self.state.engine_error = None;
            match self.config.validate(&self.paths.tessdata).and_then(|()| Pool::new(engine.clone())) {
                Ok(p) => {
                    self.state.models_in_use =
                        if engine.tessdata == self.paths.tessdata { ModelSet::Fast } else { self.config.models };
                    self.pool = Some(p);
                }
                Err(e) => {
                    log::error!("OCR engine unavailable: {e:#}");
                    self.state.engine_error = Some(format!("{e:#}"));
                }
            }
        }
        self.write_state();
    }

    /// Daily: marks the models in use, and deletes downloaded ones unused
    /// for `models::PRUNE_AFTER`.
    fn model_upkeep(&mut self) {
        if self.last_model_upkeep.is_some_and(|t| t.elapsed() < Duration::from_secs(86400)) {
            return;
        }
        self.last_model_upkeep = Some(Instant::now());
        let mut keep = Vec::new();
        if let Some(pool) = &self.pool
            && pool.config.tessdata != self.paths.tessdata
        {
            models::mark_used(&pool.config.tessdata, &pool.config.languages);
            keep.extend(
                pool.config.languages.split('+').map(|l| pool.config.tessdata.join(format!("{l}.traineddata"))),
            );
        }
        // Wanted models count as used even before they are complete.
        let wanted = self.config.models.dir(&self.paths.tessdata, &self.paths.models);
        keep.extend(self.config.languages.split('+').map(|l| wanted.join(format!("{l}.traineddata"))));
        if self.download.is_none() {
            models::prune(&self.paths.models, &keep, models::PRUNE_AFTER);
        }
    }

    /// Handles news from a running model download.
    fn poll_download(&mut self) {
        let Some(rx) = &self.download else { return };
        let mut finished = None;
        let mut changed = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                Event::Progress(p) => {
                    self.state.models_download = Some(p);
                    changed = true;
                }
                Event::Finished(r) => finished = Some(r),
            }
        }
        if let Some(r) = finished {
            self.download = None;
            self.state.models_download = None;
            if let Err(e) = r {
                log::error!("model download failed: {e:#}");
                self.state.models_error = Some(format!("{e:#}"));
            }
            // Switch to the downloaded models, or start the next download
            // if the config changed meanwhile.
            self.update_engine();
        } else if changed {
            self.write_state();
        }
    }

    fn write_state(&mut self) {
        let settle = Duration::from_secs(self.config.settle_seconds);
        let mut pending: Vec<_> = self.candidates.iter().collect();
        pending.sort_by_key(|(_, c)| c.stable_since);
        self.state.pending = pending
            .into_iter()
            .map(|(p, c)| Pending { path: p.display().to_string(), settled: c.stable_since.elapsed() >= settle })
            .collect();
        let tmp = self.paths.state.with_extension("json.tmp");
        let r = fs::write(&tmp, serde_json::to_vec_pretty(&self.state).unwrap_or_default())
            .and_then(|()| fs::rename(&tmp, &self.paths.state));
        if let Err(e) = r {
            log::warn!("cannot write {}: {e}", self.paths.state.display());
        }
    }

    pub fn run(&mut self) -> Result<()> {
        let mut buf = [0u8; 16384];
        loop {
            let rescan = Duration::from_secs(self.config.rescan_seconds);
            if self.last_scan.is_none_or(|t| t.elapsed() >= rescan) {
                self.scan();
                self.last_scan = Some(Instant::now());
            }

            // Wake at least every second to check whether candidates settled.
            let mut pfd = libc::pollfd { fd: self.inotify.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let n = unsafe { libc::poll(&mut pfd, 1, 1000) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    return Err(err).context("polling inotify");
                }
            }
            if n > 0 {
                self.read_events(&mut buf)?;
            }
            self.poll_download();
            self.model_upkeep();
            self.process_settled();
        }
    }

    fn read_events(&mut self, buf: &mut [u8]) -> Result<()> {
        let mut reload = false;
        let mut seen = Vec::new();
        match self.inotify.read_events(buf) {
            Ok(events) => {
                for ev in events {
                    if ev.mask.contains(inotify::EventMask::Q_OVERFLOW) {
                        log::warn!("inotify queue overflowed; rescanning");
                        self.last_scan = None;
                        continue;
                    }
                    let (Some(&target), Some(name)) = (self.watches.get(&ev.wd), ev.name) else {
                        continue;
                    };
                    match target {
                        None if Some(name) == self.paths.config.file_name() => reload = true,
                        // Touched by the UI after a retry: files were unblocked
                        // or hard-linked back, which inotify reports as
                        // IN_CREATE (not watched).
                        None if name == RESCAN_TRIGGER => self.last_scan = None,
                        None => {}
                        Some(folder) => seen.push((folder, name.to_owned())),
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e).context("reading inotify events"),
        }
        for (folder, name) in seen {
            let path = self.config.folders[folder].input.join(name);
            self.consider(folder, &path);
        }
        if reload {
            match Config::load(&self.paths.config) {
                Ok(c) => self.apply_config(c),
                Err(e) => log::error!("ignoring invalid configuration: {e:#}"),
            }
        }
        Ok(())
    }

    /// Lists all input folders, adding PDFs as candidates.
    fn scan(&mut self) {
        // The UI may have unblocked files.
        match self.db.blocked() {
            Ok(b) => self.failed = b.into_iter().map(|(p, size, mtime)| (PathBuf::from(p), (size, mtime))).collect(),
            Err(e) => log::warn!("cannot read blocked files: {e:#}"),
        }
        let mut found = Vec::new();
        for (i, f) in self.config.folders.iter().enumerate() {
            if !f.enabled {
                continue;
            }
            match fs::read_dir(&f.input) {
                Ok(entries) => found.extend(entries.flatten().map(|e| (i, e.path()))),
                Err(e) => log::warn!("cannot scan {}: {e}", f.input.display()),
            }
        }
        for (i, p) in found {
            self.consider(i, &p);
        }
        self.write_state();
    }

    fn consider(&mut self, folder: usize, path: &Path) {
        if !path.file_name().is_some_and(is_candidate_name) {
            return;
        }
        let Ok(meta) = fs::metadata(path) else { return };
        if !meta.is_file() {
            return;
        }
        let fp = (meta.len(), mtime_ns(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
        if self.failed.get(path) == Some(&fp) {
            return;
        }
        let c = self.candidates.entry(path.to_owned()).or_insert(Candidate {
            folder,
            size: fp.0,
            mtime: fp.1,
            stable_since: Instant::now(),
        });
        if (c.size, c.mtime) != fp {
            (c.size, c.mtime, c.stable_since) = (fp.0, fp.1, Instant::now());
        }
    }

    /// Processes the oldest settled candidate, if any.
    fn process_settled(&mut self) {
        if self.pool.is_none() {
            return;
        }
        let settle = Duration::from_secs(self.config.settle_seconds);
        let mut changed = false;
        let mut ready = None;
        let paths: Vec<PathBuf> = self.candidates.keys().cloned().collect();
        for path in paths {
            let c = self.candidates.get_mut(&path).unwrap();
            match fingerprint(&path) {
                // Gone (moved away or deleted by someone else).
                Err(_) => {
                    self.candidates.remove(&path);
                    changed = true;
                }
                Ok(fp) if fp != (c.size, c.mtime) => {
                    (c.size, c.mtime, c.stable_since) = (fp.0, fp.1, Instant::now());
                }
                Ok(_) if c.stable_since.elapsed() >= settle => {
                    if ready.as_ref().is_none_or(|(_, since)| c.stable_since < *since) {
                        ready = Some((path.clone(), c.stable_since));
                    }
                }
                Ok(_) => {}
            }
        }
        if let Some((path, _)) = ready {
            let c = self.candidates.remove(&path).unwrap();
            self.write_state();
            let folder = self.config.folders[c.folder].clone();
            self.process_file(&folder, &path);
            changed = true;
        }
        if changed {
            self.write_state();
        }
    }

    fn process_file(&mut self, folder: &Folder, input: &Path) {
        crate::logging::start_capture();
        log::info!("processing {}", input.display());
        let fp = fingerprint(input).ok();
        let mut details = Details { size: fp.map(|f| f.0), mtime_ns: fp.map(|f| f.1), ..Default::default() };
        let id = match self.db.start(input, &details) {
            Ok(id) => id,
            Err(e) => {
                log::error!("cannot record job for {}: {e:#}", input.display());
                crate::logging::take_capture();
                return;
            }
        };
        let workdir = self.paths.workdir.join(format!("job-{id}"));
        let result = self.run_job(id, folder, input, &workdir, &mut details);
        let _ = fs::remove_dir_all(&workdir);
        if let Some(tmp) = details.temp_output.take() {
            let _ = fs::remove_file(tmp);
        }

        let r = match result {
            Ok(output) => {
                let report = details.report.as_ref();
                log::info!(
                    "{} -> {} ({} of {} pages OCR'd in {:.0} s)",
                    input.display(),
                    output.display(),
                    report.map_or(0, |r| r.ocr_pages()),
                    report.map_or(0, |r| r.pages.len()),
                    report.map_or(0.0, |r| r.seconds)
                );
                self.db.finish(id, Status::Done, Some(&output), &details)
            }
            Err(e) => {
                log::error!("{}: {e:#}", input.display());
                details.error = Some(format!("{e:#}"));
                if fingerprint(input).ok() != fp {
                    // Changed (or removed) while we worked: not a failure of
                    // this version. Leave it to be picked up again.
                    log::info!("{} changed during processing; it will be processed again", input.display());
                } else {
                    let failed_dir = folder.input.join(FAILED_DIR);
                    match move_unique(input, &failed_dir) {
                        Ok(to) => details.original_moved_to = Some(to.display().to_string()),
                        Err(me) => {
                            log::error!("cannot move {} to {}: {me:#}", input.display(), failed_dir.display());
                            if let Some(fp) = fp {
                                self.failed.insert(input.to_owned(), fp);
                                if let Err(e) = self.db.block(input, fp.0, fp.1, &format!("{e:#}")) {
                                    log::error!("cannot record blocked file: {e:#}");
                                }
                            }
                        }
                    }
                }
                self.db.finish(id, Status::Failed, None, &details)
            }
        };
        if let Err(e) = r {
            log::error!("cannot record result for {}: {e:#}", input.display());
        }
        if let Err(e) = self.db.set_log(id, &crate::logging::take_capture()) {
            log::error!("cannot store log for {}: {e:#}", input.display());
        }
    }

    fn run_job(
        &self,
        id: i64,
        folder: &Folder,
        input: &Path,
        workdir: &Path,
        details: &mut Details,
    ) -> Result<PathBuf> {
        let pool = self.pool.as_ref().context("OCR engine unavailable")?;
        let meta = fs::metadata(input)?;
        let bytes = fs::read(input).with_context(|| format!("reading {}", input.display()))?;
        // The spec allows junk before the header, within the first 1024 bytes.
        if !bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
            bail!("not a PDF file");
        }
        fs::create_dir_all(workdir)?;

        let (out, report) = ocr::process(pool, &bytes, workdir, ocr::Options::default(), &mut |done, total| {
            details.pages_total = Some(total);
            details.pages_done = Some(done);
            if let Err(e) = self.db.update(id, details) {
                log::warn!("cannot record progress: {e:#}");
            }
        })?;
        details.report = Some(report.clone());

        // The input may have changed while we were busy; don't lose that.
        if fingerprint(input)? != (meta.len(), mtime_ns(meta.modified()?)) {
            bail!("file changed during processing; will retry");
        }

        // Arrival placeholders use the file's mtime (≈ scan time) rather than
        // now, so a backlog processed later still lands in the right folder.
        let file_name = input.file_name().context("input has no file name")?.to_string_lossy().into_owned();
        let (arrival, source) = arrival::resolve(folder.arrival, meta.modified()?, report.pdf_created, &file_name);
        let when = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            arrival.year, arrival.month, arrival.day, arrival.hour, arrival.minute, arrival.second
        );
        log::info!("arrival time {when} from the {source}");
        details.arrival = Some(format!("{when}, from the {source}"));
        let texts: Vec<&str> = report.pages.iter().map(|p| p.text.as_str()).collect();
        let mut words = std::collections::BTreeMap::new();
        for (l, n) in report.pages.iter().flat_map(|p| &p.languages) {
            *words.entry(l.clone()).or_insert(0) += n;
        }
        let document = match dates::find(&texts, &words, &self.config.date_labels, Date::local(SystemTime::now())) {
            Some((date, found)) => {
                log::info!("document date {} ({})", found.date, found.reason);
                details.document_date = Some(found);
                Some(date)
            }
            None => {
                log::info!("no document date found; using the arrival date for $DOC_ placeholders");
                None
            }
        };
        let stem = file_name.strip_suffix(".pdf").or_else(|| file_name.strip_suffix(".PDF")).unwrap_or(&file_name);
        let ctx = template::Context { arrival, document, name: stem };
        let out_dir = template::expand(&folder.output, &ctx)?;
        let name = match &folder.name {
            Some(t) => template::expand_name(t, &ctx)?,
            None => file_name.clone(),
        };
        let name = OsStr::new(&name);
        fs::create_dir_all(&out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
        let tmp = out_dir.join(format!(".{}.t4d-{id}.tmp", name.to_string_lossy()));
        details.temp_output = Some(tmp.display().to_string());
        self.db.update(id, details)?;
        {
            let mut f = fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
            f.write_all(&out)?;
            // Keep the scan's timestamp, so sorting by date still works.
            f.set_modified(meta.modified()?)?;
            f.sync_all()?;
        }
        let output = link_unique(&tmp, &out_dir, name)?;
        let _ = fs::remove_file(&tmp);
        details.temp_output = None;

        match folder.original {
            Original::Delete => fs::remove_file(input).with_context(|| format!("removing {}", input.display()))?,
            Original::Backup => {
                let dir = folder.backup.as_ref().context("no backup folder configured")?;
                let to = move_unique(input, &template::expand(dir, &ctx)?)?;
                details.original_moved_to = Some(to.display().to_string());
            }
        }
        Ok(output)
    }
}

/// Candidate names "x.pdf", "x (1).pdf", "x (2).pdf", ...
fn unique_names(name: &OsStr) -> impl Iterator<Item = String> {
    let name = name.to_string_lossy().into_owned();
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_owned(), name[i..].to_owned()),
        _ => (name.clone(), String::new()),
    };
    std::iter::once(name).chain((1..1000).map(move |i| format!("{stem} ({i}){ext}")))
}

/// Hard-links `tmp` into `dir` under the first free variant of `name`.
/// Linking fails if the target exists, so we never overwrite a file.
fn link_unique(tmp: &Path, dir: &Path, name: &OsStr) -> Result<PathBuf> {
    for n in unique_names(name) {
        let target = dir.join(n);
        match fs::hard_link(tmp, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", target.display())),
        }
    }
    bail!("no free file name for {} in {}", name.to_string_lossy(), dir.display())
}

/// Moves `path` into `dir` without overwriting, creating `dir` if needed.
pub fn move_unique(path: &Path, dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path.file_name().context("no file name")?;
    for n in unique_names(name) {
        let target = dir.join(n);
        // Link + unlink is a no-clobber rename. It fails across shares
        // (different subvolumes), where we fall back to copying.
        match fs::hard_link(path, &target) {
            Ok(()) => {
                fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                let mut f = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                    .with_context(|| format!("creating {}", target.display()))?;
                let copied = std::io::copy(&mut fs::File::open(path)?, &mut f).and_then(|_| f.sync_all());
                if let Err(e) = copied {
                    let _ = fs::remove_file(&target);
                    return Err(e).with_context(|| format!("copying to {}", target.display()));
                }
                fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
                return Ok(target);
            }
            Err(e) => return Err(e).with_context(|| format!("moving to {}", target.display())),
        }
    }
    bail!("no free file name for {} in {}", name.to_string_lossy(), dir.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_names() {
        assert!(is_candidate_name(OsStr::new("scan.PDF")));
        assert!(!is_candidate_name(OsStr::new(".scan.pdf.t4d-1.tmp")));
        assert!(!is_candidate_name(OsStr::new("@eaDir")));
        assert!(!is_candidate_name(OsStr::new("notes.txt")));
    }

    #[test]
    fn unique() {
        let names: Vec<_> = unique_names(OsStr::new("a.pdf")).take(3).collect();
        assert_eq!(names, ["a.pdf", "a (1).pdf", "a (2).pdf"]);
        let dir = std::env::temp_dir().join(format!("t4d-unique-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src");
        fs::write(&src, b"x").unwrap();
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("a.pdf"), b"old").unwrap();
        let got = link_unique(&src, &out, OsStr::new("a.pdf")).unwrap();
        assert_eq!(got, out.join("a (1).pdf"));
        assert_eq!(fs::read(out.join("a.pdf")).unwrap(), b"old");
        let moved = move_unique(&src, &dir.join("bak")).unwrap();
        assert!(!src.exists() && moved.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
