//! The OCR pipeline: classify pages, OCR image pages on a worker pool, graft.
//!
//! Parallelism is per page rather than per document: a typical scan is a
//! single multi-page PDF, and on the DS1513+ one page takes ~40 s on one
//! thread, while 2-4 threads give near-linear throughput gains.

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use lopdf::Document;

use crate::image::EncodedImage;
use crate::pdf::{self, ImagePage, Matrix, OcrPage, PageKind};
use crate::stamp::{self, Stamp};
use crate::tess::{self, Engine, PdfRenderer};

#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    pub tessdata: PathBuf,
    pub languages: String,
    pub detect_orientation: bool,
    pub threads: usize,
}

struct Task {
    image: EncodedImage,
    dpi: u32,
    /// Tesseract appends ".pdf".
    outputbase: PathBuf,
    reply: Sender<Result<PageOutcome>>,
    index: usize,
    /// 1-based page number, for logs and errors.
    page: u32,
    /// Set when another page of the same document failed.
    cancelled: Arc<AtomicBool>,
}

struct PageOutcome {
    index: usize,
    /// Why the page's image couldn't be decoded; the page is then kept as-is.
    skipped: Option<String>,
    rotate_cw: Option<u32>,
    mean_conf: i32,
    text: String,
    languages: BTreeMap<String, usize>,
}

/// A fixed set of threads, each owning one Tesseract engine.
pub struct Pool {
    tx: Option<Sender<Task>>,
    threads: Vec<thread::JoinHandle<()>>,
    pub config: EngineConfig,
}

impl Pool {
    /// Starts the workers. Fails if any engine fails to initialize (missing
    /// traineddata), so configuration errors surface immediately.
    pub fn new(config: EngineConfig) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Task>();
        let rx = Arc::new(Mutex::new(rx));
        let mut threads = Vec::new();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
        let n = config.threads.max(1);
        tess::quiet_leptonica(|| -> Result<Self> {
            for i in 0..n {
                let rx = rx.clone();
                let cfg = config.clone();
                let ready = ready_tx.clone();
                threads.push(
                    thread::Builder::new()
                        .name(format!("ocr-{i}"))
                        .spawn(move || worker(cfg, rx, ready))
                        .context("spawning OCR worker")?,
                );
            }
            drop(ready_tx);
            let mut pool = Pool { tx: Some(tx), threads, config };
            // Wait for all engines, so muting covers their initialization.
            for r in ready_rx.iter() {
                if let Err(e) = r {
                    pool.shutdown();
                    return Err(e);
                }
            }
            Ok(pool)
        })
    }

    /// The stamp for files OCR'd by this pool.
    pub fn stamp(&self, original_length: usize) -> Stamp {
        Stamp {
            program: format!("tesseract4dsm {}", env!("CARGO_PKG_VERSION")),
            tesseract: tess::version(),
            models: stamp::models_name(&self.config.tessdata),
            languages: self.config.languages.clone(),
            rotate: self.config.detect_orientation,
            original_length,
        }
    }

    fn shutdown(&mut self) {
        self.tx.take();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker(cfg: EngineConfig, rx: Arc<Mutex<Receiver<Task>>>, ready: Sender<Result<()>>) {
    let mut engine = match Engine::new(&cfg.tessdata, &cfg.languages, cfg.detect_orientation) {
        Ok(e) => {
            let _ = ready.send(Ok(()));
            e
        }
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    drop(ready);
    loop {
        let task = match rx.lock().unwrap().recv() {
            Ok(t) => t,
            Err(_) => return,
        };
        if task.cancelled.load(Ordering::Relaxed) {
            continue;
        }
        // A panic (e.g. in an image decoder on hostile input) would end this
        // thread and shrink the pool for good; turn it into a page error and
        // start over with a fresh engine, whose state may be inconsistent.
        let result = match std::panic::catch_unwind(AssertUnwindSafe(|| run_task(&mut engine, &cfg, &task))) {
            Ok(r) => r,
            Err(panic) => {
                let msg = panic
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| panic.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                log::error!("page {}: OCR worker panicked: {msg}", task.page);
                match Engine::new(&cfg.tessdata, &cfg.languages, cfg.detect_orientation) {
                    Ok(e) => engine = e,
                    Err(e) => {
                        log::error!("cannot restart OCR worker: {e:#}");
                        let _ = task.reply.send(Err(anyhow!("page {}: OCR worker crashed", task.page)));
                        return;
                    }
                }
                Err(anyhow!("page {}: OCR worker crashed: {msg}", task.page))
            }
        };
        let _ = task.reply.send(result);
    }
}

fn run_task(engine: &mut Engine, cfg: &EngineConfig, task: &Task) -> Result<PageOutcome> {
    let page = task.page;
    let started = Instant::now();
    // An image we can't decode is like an unsupported one: keep the page
    // without OCR rather than failing the whole document.
    let img = match task.image.decode() {
        Ok(img) => img,
        Err(e) => {
            let why = format!("unsupported image: {e:#}");
            log::warn!("page {page}: {why}");
            return Ok(PageOutcome {
                index: task.index,
                skipped: Some(why),
                rotate_cw: None,
                mean_conf: 0,
                text: String::new(),
                languages: BTreeMap::new(),
            });
        }
    };
    let decoded = started.elapsed();
    let mut renderer = PdfRenderer::new(&task.outputbase, &cfg.tessdata)?;
    let r = engine.recognize(&img, task.dpi, &mut renderer).with_context(|| format!("page {page}"))?;
    renderer.finish().with_context(|| format!("page {page}"))?;
    let chars = r.text.trim().chars().count();
    log::debug!(
        "page {page}: decoded in {} ms, recognized in {:.1} s; confidence {} %, {chars} characters; {}",
        decoded.as_millis(),
        (started.elapsed() - decoded).as_secs_f64(),
        r.mean_conf,
        match (r.osd, r.rotate) {
            (None, _) => "orientation not checked".to_owned(),
            (Some((_, c)), None) => format!("orientation unclear (confidence {c:.1}), left as is"),
            (Some((0, c)), Some(_)) => format!("upright (confidence {c:.1})"),
            (Some((d, c)), Some(_)) => format!("needs {d}° clockwise (confidence {c:.1})"),
        },
    );
    Ok(PageOutcome {
        index: task.index,
        skipped: None,
        rotate_cw: r.rotate,
        mean_conf: r.mean_conf,
        text: r.text,
        languages: r.languages,
    })
}

/// Documents with more pages are refused, to bound work and memory per file.
const MAX_PAGES: usize = 2000;

/// Per-page result, for logs and the status UI.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PageReport {
    pub page: u32,
    /// None if OCR'd; otherwise why the page was kept as-is.
    pub skipped: Option<String>,
    pub confidence: Option<i32>,
    pub chars: Option<usize>,
    pub rotated_to: Option<u32>,
    /// The recognized text (or the page's existing text if not OCR'd), for
    /// finding the document date; not stored with jobs.
    #[serde(skip)]
    pub text: String,
    /// Words recognized per language model.
    #[serde(default)]
    pub languages: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DocReport {
    pub pages: Vec<PageReport>,
    pub seconds: f64,
    /// Set if the file had been OCR'd by us before.
    #[serde(default)]
    pub previous_ocr: Option<PreviousOcr>,
    /// The PDF's creation date, for `arrival::Source::Created`.
    #[serde(skip)]
    pub pdf_created: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PreviousOcr {
    /// The settings recorded in the file.
    pub settings: String,
    /// What we did about it.
    pub action: String,
}

impl DocReport {
    /// Recognized words per language over all pages.
    pub fn word_counts(&self) -> BTreeMap<String, usize> {
        let mut words = BTreeMap::new();
        for (l, n) in self.pages.iter().flat_map(|p| &p.languages) {
            *words.entry(l.clone()).or_insert(0) += n;
        }
        words
    }

    pub fn ocr_pages(&self) -> usize {
        self.pages.iter().filter(|p| p.skipped.is_none()).count()
    }
}

/// OCRs `input` and returns the new PDF bytes (the original bytes followed by
/// an incremental update). If no page could be OCR'd, the output is the
/// original file unchanged.
///
/// `workdir` holds Tesseract's per-page text PDFs; it must exist and be
/// private to this call.
///
/// `progress` is called with (pages OCR'd, pages to OCR) as pages complete.
///
/// A file we OCR'd before (see `stamp`) is passed through if the settings
/// are unchanged, or cut back to its original and OCR'd again otherwise.
pub fn process(
    pool: &Pool,
    input: &[u8],
    workdir: &Path,
    opts: Options,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(Vec<u8>, DocReport)> {
    let doc = Document::load_mem(&pdf::normalize_for_parse(input)).context("parsing PDF")?;
    let pdf_created = crate::arrival::pdf_creation(&doc);
    let (out, mut report) = process_doc(pool, input, doc, workdir, opts, progress)?;
    report.pdf_created = pdf_created;
    Ok((out, report))
}

/// `process` for a parsed document.
fn process_doc(
    pool: &Pool,
    input: &[u8],
    doc: Document,
    workdir: &Path,
    opts: Options,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(Vec<u8>, DocReport)> {
    let started = Instant::now();
    let Some(previous) = Stamp::from_doc(&doc) else {
        return process_revision(pool, input, doc, workdir, opts, progress);
    };
    let current = pool.stamp(0);
    let original = match stamp::original_revision(input, &doc, &previous) {
        Ok(o) => o,
        Err(e) => {
            log::warn!("OCR'd before ({}), but can't recover the original: {e:#}", previous.describe());
            let (out, mut report) = process_revision(pool, input, doc, workdir, opts, progress)?;
            report.previous_ocr = Some(PreviousOcr {
                settings: previous.describe(),
                action: format!("kept, original not recoverable: {e:#}"),
            });
            return Ok((out, report));
        }
    };
    if previous.same_ocr(&current) {
        log::info!("already OCR'd with the current settings; keeping it");
        let mut pages: Vec<PageReport> = doc
            .get_pages()
            .keys()
            .map(|&page| PageReport {
                page,
                skipped: Some("already OCR'd with the current settings".into()),
                confidence: None,
                chars: None,
                rotated_to: None,
                text: String::new(),
                languages: BTreeMap::new(),
            })
            .collect();
        fill_existing_text(&doc, &mut pages);
        let report = DocReport {
            pages,
            seconds: started.elapsed().as_secs_f64(),
            previous_ocr: Some(PreviousOcr { settings: previous.describe(), action: "kept, same settings".into() }),
            pdf_created: None,
        };
        return Ok((input.to_vec(), report));
    }
    log::info!("replacing earlier OCR ({}) with {}", previous.describe(), current.describe());
    let doc = Document::load_mem(&pdf::normalize_for_parse(original)).context("parsing original revision")?;
    let (out, mut report) = process_revision(pool, original, doc, workdir, opts, progress)?;
    report.previous_ocr = Some(PreviousOcr { settings: previous.describe(), action: "replaced".into() });
    Ok((out, report))
}

/// Fills in the text of pages that weren't OCR'd from the PDF itself (born-
/// digital pages, or our own earlier OCR), so the document date can be found
/// for those too. Best effort: lopdf can't decode every font encoding.
fn fill_existing_text(doc: &Document, pages: &mut [PageReport]) {
    let ids = doc.get_pages();
    for p in pages.iter_mut().filter(|p| p.skipped.is_some() && p.text.is_empty()) {
        let Some(&page_id) = ids.get(&p.page) else { continue };
        match pdf::page_text(doc, page_id) {
            Ok(t) => p.text = t,
            Err(e) => log::debug!("page {}: cannot extract existing text: {e}", p.page),
        }
    }
}

/// What `process` does besides the default.
#[derive(Debug, Default, Clone, Copy)]
pub struct Options {
    /// See `pdf::classify_page`.
    pub ignore_existing_text: bool,
}

/// OCRs one revision of a file (the file, or the original inside a file we
/// OCR'd before).
fn process_revision(
    pool: &Pool,
    input: &[u8],
    doc: Document,
    workdir: &Path,
    opts: Options,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(Vec<u8>, DocReport)> {
    let started = Instant::now();
    if doc.is_encrypted() {
        // lopdf opens files encrypted with an empty user password (and
        // re-encrypts our update); this is the password-protected case.
        bail!("password-protected PDFs are not supported");
    }
    if doc.xref_recovery == Some(lopdf::xref::XrefRecovery::Reconstructed) {
        // lopdf had to rebuild the cross-reference table by scanning; an
        // incremental update can't link to the original's (broken) table.
        bail!("the PDF's cross-reference table is damaged; repair the file (e.g. by printing to PDF) and retry");
    }

    let pages = doc.get_pages();
    if pages.len() > MAX_PAGES {
        bail!("more than {MAX_PAGES} pages; split the document");
    }
    let mut reports: Vec<PageReport> = Vec::with_capacity(pages.len());
    let mut image_pages: Vec<(u32, ImagePage)> = Vec::new();
    for (&num, &page_id) in &pages {
        let report = PageReport {
            page: num,
            skipped: None,
            confidence: None,
            chars: None,
            rotated_to: None,
            text: String::new(),
            languages: BTreeMap::new(),
        };
        match pdf::classify_page(&doc, page_id, opts.ignore_existing_text) {
            PageKind::Image(p) => {
                log::debug!("page {num}: {} at {} dpi", p.image.describe(), p.dpi);
                image_pages.push((num, *p));
            }
            PageKind::Skip(why) => {
                log::debug!("page {num}: {why}");
                reports.push(PageReport { skipped: Some(why.to_string()), ..report });
                continue;
            }
        }
        reports.push(report);
    }

    fill_existing_text(&doc, &mut reports);
    if image_pages.is_empty() {
        return Ok((
            input.to_vec(),
            DocReport {
                pages: reports,
                seconds: started.elapsed().as_secs_f64(),
                previous_ocr: None,
                pdf_created: None,
            },
        ));
    }

    let tx = pool.tx.as_ref().ok_or_else(|| anyhow!("OCR pool is shut down"))?;
    let (reply_tx, reply_rx) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let mut geometry: Vec<(u32, lopdf::ObjectId, Matrix)> = Vec::new();
    for (index, (num, p)) in image_pages.into_iter().enumerate() {
        geometry.push((num, p.page_id, p.ctm));
        tx.send(Task {
            image: p.image,
            dpi: p.dpi,
            outputbase: workdir.join(format!("page-{index}")),
            reply: reply_tx.clone(),
            index,
            page: num,
            cancelled: cancelled.clone(),
        })
        .map_err(|_| anyhow!("OCR workers have stopped"))?;
    }
    drop(reply_tx);

    let mut outcomes: Vec<Option<PageOutcome>> = (0..geometry.len()).map(|_| None).collect();
    let total = outcomes.len();
    progress(0, total);
    let mut first_error = None;
    for (done, r) in reply_rx.iter().enumerate() {
        match r {
            Ok(o) => {
                let idx = o.index;
                outcomes[idx] = Some(o);
            }
            // Fail the whole document on an OCR error: a partially OCR'd
            // output would silently be missing text from the index. Keep
            // receiving until in-flight pages finish, so none of them still
            // writes into the job's work folder after we return.
            Err(e) => {
                cancelled.store(true, Ordering::Relaxed);
                first_error.get_or_insert(e);
            }
        }
        progress(done + 1, total);
    }
    if let Some(e) = first_error {
        return Err(e);
    }

    // Merge the single-page text PDFs into the original.
    let mut ocr_pages = Vec::new();
    for (index, ((num, page_id, ctm), outcome)) in geometry.iter().zip(outcomes).enumerate() {
        let outcome = outcome.ok_or_else(|| anyhow!("page {num}: OCR worker died"))?;
        let report = reports.iter_mut().find(|r| r.page == *num).expect("report for page");
        if let Some(why) = outcome.skipped {
            report.skipped = Some(why);
            continue;
        }
        let path = workdir.join(format!("page-{index}.pdf"));
        let text_doc = Document::load(&path).with_context(|| format!("page {num}: reading Tesseract output"))?;

        let current = pdf::current_rotation(&doc, *page_id);
        let rotate = outcome.rotate_cw.map(|cw| pdf::page_rotation(ctm, cw)).filter(|&r| r != current);
        report.confidence = Some(outcome.mean_conf);
        report.chars = Some(outcome.text.trim().chars().count());
        report.text = outcome.text;
        report.languages = outcome.languages;
        report.rotated_to = rotate;
        ocr_pages.push(OcrPage { page_id: *page_id, ctm: *ctm, text_doc, rotate });
    }

    fill_existing_text(&doc, &mut reports);
    if ocr_pages.is_empty() {
        // Every image page turned out undecodable: nothing to add.
        return Ok((
            input.to_vec(),
            DocReport {
                pages: reports,
                seconds: started.elapsed().as_secs_f64(),
                previous_ocr: None,
                pdf_created: None,
            },
        ));
    }
    let out = pdf::graft(input.to_vec(), doc, &ocr_pages, &pool.stamp(input.len()))?;
    Ok((
        out,
        DocReport { pages: reports, seconds: started.elapsed().as_secs_f64(), previous_ocr: None, pdf_created: None },
    ))
}
