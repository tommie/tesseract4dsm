//! The folder monitor: watches input folders and processes settled PDFs.
//!
//! Everything runs on one thread except the OCR pool. Files are processed one
//! at a time (pages in parallel); inotify events queue up in the kernel
//! meanwhile. inotify is only a hint: DSM limits watches to 8192 per user and
//! events can be missed, so a periodic rescan is the safety net.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use inotify::{Inotify, WatchMask};
use serde::Serialize;

use crate::config::{Config, Folder, Original};
use crate::db::{Db, Details, Status};
use crate::models::{self, Event, ModelSet, Progress};
use crate::ocr::{self, EngineConfig, Pool};
use crate::template::{self, Date};
use crate::{arrival, dates, fsutil};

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
    pub enabled: bool,
    pub error: Option<String>,
}

/// A file seen in an input folder, waiting to settle.
struct Candidate {
    folder: usize,
    size: u64,
    mtime: i64,
    stable_since: Instant,
}

/// A successfully OCR'd file.
struct Done {
    output: PathBuf,
    /// Why the original could not be moved away or deleted, if so.
    original_error: Option<String>,
}

/// Size and mtime (ns since the epoch), identifying a file version.
type Fingerprint = (u64, i64);

/// Events that may mean a new file in an input folder. CREATE covers files
/// linked into place (our own outputs and backups, when one folder's output
/// is another's input), which raise neither CLOSE_WRITE nor MOVED_TO; files
/// still being written are handled by waiting for them to settle.
const FOLDER_EVENTS: WatchMask = WatchMask::CLOSE_WRITE.union(WatchMask::MOVED_TO).union(WatchMask::CREATE);

/// File name (next to the config) that makes the daemon rescan when written.
pub const RESCAN_TRIGGER: &str = "rescan";

/// A file version that crashed the daemon this often is given up on.
const MAX_CRASHES: i64 = 2;

/// Whose changes tell us something was mounted (see `Daemon::mounts`).
const MOUNTINFO: &str = "/proc/self/mountinfo";

/// How an unwatched folder is retried, for the UI.
const RETRY: &str = "it's watched again as soon as it appears, e.g. when its shared folder is mounted";

pub struct Daemon {
    paths: Paths,
    config: Config,
    db: Db,
    pool: Option<Pool>,
    inotify: Inotify,
    /// Watch descriptor -> folder index; `None` value is the config dir.
    watches: HashMap<inotify::WatchDescriptor, Option<usize>>,
    /// The (device, inode) each watched folder had when watched. A mount on
    /// or above a folder makes its path lead to a different directory, and
    /// the old watch would never see a file.
    watched_dirs: HashMap<usize, (u64, u64)>,
    /// The mount table, which polls as ready whenever something is mounted
    /// or unmounted, so folders on encrypted shared folders (mounted after
    /// boot, when a user enters the key) are watched as soon as they appear.
    /// `None` if it can't be opened; rescans then cover it.
    mounts: Option<fs::File>,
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
    // Non-UTF-8 names can't be stored losslessly in the job database (which
    // the crash guard relies on); DSM's file services write UTF-8 anyway.
    let Some(name) = name.to_str() else { return false };
    // Dotfiles include our own temporary outputs and partial uploads from
    // many clients; DSM metadata dirs start with @ or #.
    !name.starts_with(['.', '@', '#']) && name.to_ascii_lowercase().ends_with(".pdf")
}

fn mtime_ns(t: SystemTime) -> i64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
}

fn fingerprint(path: &Path) -> std::io::Result<Fingerprint> {
    let m = fs::symlink_metadata(path)?;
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
        let config = Config::load(&paths.config)?;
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
            let failed_dir = config.failed_dir(input.parent().unwrap_or(Path::new("/")));
            let error = format!("processing was interrupted {MAX_CRASHES} times, most likely by a crash");
            match fsutil::move_unique(input, &failed_dir) {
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

        let mut d = Daemon {
            paths,
            config: Config::default(),
            db,
            pool: None,
            inotify: Inotify::init().context("initializing inotify")?,
            watches: HashMap::new(),
            watched_dirs: HashMap::new(),
            mounts: match fs::File::open(MOUNTINFO) {
                Ok(f) => Some(f),
                Err(e) => {
                    log::warn!("cannot open {MOUNTINFO} ({e}); newly mounted folders are only found by rescans");
                    None
                }
            },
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
        self.watched_dirs.clear();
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

        for i in 0..self.config.folders.len() {
            let f = &self.config.folders[i];
            // Disabled folders are listed anyway, so the UI can tell
            // "disabled" from "none".
            let (input, enabled) = (f.input.clone(), f.enabled);
            self.state.folders.push(FolderState { input: input.display().to_string(), enabled, error: None });
            if enabled && let Err(e) = self.watch_folder(i) {
                log::error!("cannot watch {}: {e}", input.display());
            }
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

    /// Writes the state for the UI. Also called during long jobs (from the
    /// progress callback), so newly arrived files show up meanwhile.
    fn write_state(&self) {
        #[derive(Serialize)]
        struct Out<'a> {
            #[serde(flatten)]
            state: &'a State,
            /// Files seen but not processed yet, oldest first.
            pending: Vec<Pending>,
        }
        let settle = Duration::from_secs(self.config.settle_seconds);
        let mut pending: Vec<_> = self.candidates.iter().collect();
        pending.sort_by_key(|(_, c)| c.stable_since);
        let pending = pending
            .into_iter()
            .map(|(p, c)| Pending { path: p.display().to_string(), settled: c.stable_since.elapsed() >= settle })
            .collect();
        let tmp = self.paths.state.with_extension("json.tmp");
        let r = fs::write(&tmp, serde_json::to_vec_pretty(&Out { state: &self.state, pending }).unwrap_or_default())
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
            let mut pfds = [
                libc::pollfd { fd: self.inotify.as_raw_fd(), events: libc::POLLIN, revents: 0 },
                // A mount table change shows as POLLPRI (and POLLERR).
                libc::pollfd {
                    fd: self.mounts.as_ref().map_or(-1, |f| f.as_raw_fd()),
                    events: libc::POLLPRI,
                    revents: 0,
                },
            ];
            let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, 1000) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::Interrupted {
                    return Err(err).context("polling inotify");
                }
            }
            if n > 0 && pfds[0].revents != 0 {
                self.read_events(&mut buf)?;
            }
            if n > 0 && pfds[1].revents & (libc::POLLPRI | libc::POLLERR) != 0 {
                self.mounts_changed();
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
                    // The kernel dropped the watch: the folder was deleted,
                    // renamed or unmounted. Mount changes and rescans try
                    // to watch it again.
                    if ev.mask.contains(inotify::EventMask::IGNORED) {
                        if let Some(Some(folder)) = self.watches.remove(&ev.wd) {
                            self.watched_dirs.remove(&folder);
                            let input = &self.config.folders[folder].input;
                            log::warn!("stopped watching {}: the folder was removed or unmounted", input.display());
                            if let Some(st) = self.state.folders.get_mut(folder) {
                                st.error = Some(format!("the folder was removed or unmounted; {RETRY}"));
                            }
                            self.write_state();
                        }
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

    /// Watches folder `i`, recording the directory watched, and reports
    /// the outcome in the state for the UI.
    fn watch_folder(&mut self, i: usize) -> std::io::Result<()> {
        let input = self.config.folders[i].input.clone();
        let r = fs::metadata(&input).and_then(|m| {
            let wd = self.inotify.watches().add(&input, FOLDER_EVENTS)?;
            Ok((wd, (m.dev(), m.ino())))
        });
        let error = match &r {
            Ok((wd, dir)) => {
                self.watches.insert(wd.clone(), Some(i));
                self.watched_dirs.insert(i, *dir);
                None
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(format!("not found; {RETRY}")),
            Err(e) => Some(format!("{e}; {RETRY}")),
        };
        if let Some(st) = self.state.folders.get_mut(i) {
            st.error = error;
        }
        r.map(|_| ())
    }

    /// Watches enabled folders that lost (or never got) their watch, e.g.
    /// after being recreated or remounted.
    fn rewatch(&mut self) {
        for i in 0..self.config.folders.len() {
            if !self.config.folders[i].enabled || self.watched_dirs.contains_key(&i) {
                continue;
            }
            if self.watch_folder(i).is_ok() {
                log::info!("watching {} again", self.config.folders[i].input.display());
            }
        }
    }

    /// Something was mounted or unmounted. Folders whose path now leads to
    /// a different directory (a share mounted over its empty mount point)
    /// are watched anew, and a rescan picks up their files and watches
    /// folders that just appeared.
    fn mounts_changed(&mut self) {
        if let Some(f) = &mut self.mounts {
            // Reading the table to the end acknowledges the change;
            // otherwise poll keeps reporting it.
            let mut sink = Vec::new();
            let r = f.seek(std::io::SeekFrom::Start(0)).and_then(|_| f.read_to_end(&mut sink));
            if let Err(e) = r {
                log::warn!("cannot read {MOUNTINFO} ({e}); newly mounted folders are only found by rescans");
                self.mounts = None;
            }
        }
        log::info!("mounts changed; checking the input folders");
        let moved: Vec<usize> = self
            .watched_dirs
            .iter()
            .filter(|&(&i, &dir)| {
                fs::metadata(&self.config.folders[i].input).map(|m| (m.dev(), m.ino())).ok() != Some(dir)
            })
            .map(|(&i, _)| i)
            .collect();
        for i in moved {
            let input = &self.config.folders[i].input;
            if input.is_dir() {
                log::info!("{} is now on another mount; watching it anew", input.display());
            } else {
                log::warn!("stopped watching {}: the folder was unmounted", input.display());
            }
            self.watched_dirs.remove(&i);
            if let Some(wd) = self.watches.iter().find(|&(_, w)| *w == Some(i)).map(|(wd, _)| wd.clone()) {
                self.watches.remove(&wd);
                let _ = self.inotify.watches().remove(wd);
            }
        }
        self.last_scan = None;
    }

    /// Lists all input folders, adding PDFs as candidates.
    fn scan(&mut self) {
        // The UI may have unblocked files.
        match self.db.blocked() {
            Ok(b) => self.failed = b.into_iter().map(|(p, size, mtime)| (PathBuf::from(p), (size, mtime))).collect(),
            Err(e) => log::warn!("cannot read blocked files: {e:#}"),
        }
        self.rewatch();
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
        // Symlinks are never followed (see fsutil); report-free skip.
        let Ok(meta) = fs::symlink_metadata(path) else { return };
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
        // Without an OCR engine, files wait (still tracked for the UI).
        if let Some((path, _)) = ready.filter(|_| self.pool.is_some()) {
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
            Ok(Done { output, original_error }) => {
                if let Some(e) = original_error {
                    // The output exists; failing the job would make a Retry
                    // produce a duplicate. Skip this version of the input.
                    log::warn!("{}: OCR'd, but {e}", input.display());
                    details.warning = Some(e.clone());
                    if let Some(fp) = fp {
                        self.failed.insert(input.to_owned(), fp);
                        if let Err(e) = self.db.block(input, fp.0, fp.1, &e) {
                            log::error!("cannot record blocked file: {e:#}");
                        }
                    }
                }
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
                    let failed_dir = self.config.failed_dir(&folder.input);
                    match fsutil::move_unique(input, &failed_dir) {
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

    fn run_job(&self, id: i64, folder: &Folder, input: &Path, workdir: &Path, details: &mut Details) -> Result<Done> {
        let pool = self.pool.as_ref().context("OCR engine unavailable")?;
        let (bytes, meta) = fsutil::read_regular(input, fsutil::MAX_INPUT)?;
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
            self.write_state();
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
        let today = Date::local(SystemTime::now());
        let document = match dates::find(&texts, &report.word_counts(), &self.config.date_labels, today) {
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
        // Candidates end in ".pdf" in any case (see is_candidate_name).
        let stem = &file_name[..file_name.len() - 4];
        let ctx = template::Context { arrival, document, name: stem };
        let out_dir = template::expand(&folder.output, &ctx)?;
        let name = match &folder.name {
            Some(t) => template::expand_name(t, &ctx)?,
            None => file_name.clone(),
        };
        let name = OsStr::new(&name);
        fsutil::ensure_dir(&out_dir)?;
        if self.is_input_folder(&out_dir) {
            // The output would be picked up again, endlessly.
            bail!("output folder {} is an input folder", out_dir.display());
        }
        let tmp = fsutil::temp_name(&out_dir, name);
        details.temp_output = Some(tmp.display().to_string());
        self.db.update(id, details)?;
        {
            let mut f = fsutil::create_new_file(&tmp)?;
            f.write_all(&out)?;
            // Keep the scan's timestamp, so sorting by date still works.
            f.set_modified(meta.modified()?)?;
            f.sync_all()?;
        }
        let output = fsutil::link_unique(&tmp, &out_dir, name)?;
        let _ = fs::remove_file(&tmp);
        details.temp_output = None;

        let original = match folder.original {
            Original::Delete => fs::remove_file(input).with_context(|| format!("removing {}", input.display())),
            Original::Backup => folder
                .backup
                .as_ref()
                .context("no backup folder configured")
                .and_then(|dir| fsutil::move_unique(input, &template::expand(dir, &ctx)?))
                .map(|to| details.original_moved_to = Some(to.display().to_string())),
        };
        let original_error = original.err().map(|e| format!("the original could not be moved or removed: {e:#}"));
        Ok(Done { output, original_error })
    }

    /// Whether `dir` is the input folder of an enabled folder setting.
    fn is_input_folder(&self, dir: &Path) -> bool {
        let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
        let dir = real(dir);
        self.config.folders.iter().any(|f| f.enabled && real(&f.input) == dir)
    }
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
}
