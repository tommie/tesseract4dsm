mod arrival;
mod cgi;
mod config;
mod daemon;
mod dates;
mod db;
mod fsutil;
mod image;
mod logging;
mod models;
mod ocr;
mod pdf;
mod stamp;
mod stats;
mod template;
mod tess;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

fn usage() -> ! {
    eprintln!(
        "usage:
  tesseract4dsm daemon --var DIR --tessdata DIR [--tmp DIR] [--log FILE]
  tesseract4dsm cgi --var DIR --tessdata DIR
  tesseract4dsm ocr [--tessdata DIR] [--lang LANGS] [--threads N] [--no-rotate]
                    [--ignore-existing-text] [--text FILE] INPUT.pdf OUTPUT.pdf

  --ignore-existing-text  OCR scans that already have a text layer (to compare
                          with another OCR tool); the output gets a second layer.
  --text FILE             also write the recognized text, pages separated by
                          form feeds like pdftotext."
    );
    std::process::exit(2);
}

fn main() -> Result<()> {
    logging::init();
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("daemon") => cmd_daemon(args.collect()),
        Some("cgi") => cmd_cgi(args.collect()),
        Some("ocr") => cmd_ocr(args.collect()),
        _ => usage(),
    }
}

/// Parses `--name value` pairs into a map; there are no flags without values.
fn named_args(args: Vec<String>, allowed: &[&str]) -> std::collections::HashMap<String, PathBuf> {
    let mut out = std::collections::HashMap::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let Some(name) = a.strip_prefix("--").filter(|n| allowed.contains(n)) else { usage() };
        out.insert(name.to_owned(), it.next().unwrap_or_else(|| usage()).into());
    }
    out
}

fn cmd_daemon(args: Vec<String>) -> Result<()> {
    let mut a = named_args(args, &["var", "tessdata", "tmp", "log"]);
    let (Some(var), Some(tessdata)) = (a.remove("var"), a.remove("tessdata")) else { usage() };
    if let Some(log) = a.remove("log") {
        logging::set_file(log.clone()).with_context(|| format!("opening {}", log.display()))?;
    }
    let workdir = a.remove("tmp").unwrap_or_else(|| var.join("tmp"));
    lower_priority();
    daemon::exit_on_signals(var.join("jobs.sqlite"))?;
    let mut d = daemon::Daemon::new(daemon::Paths {
        config: var.join("config.json"),
        db: var.join("jobs.sqlite"),
        state: var.join("state.json"),
        tessdata,
        models: var.join("models"),
        workdir,
    })?;
    d.run()
}

/// Makes OCR yield to interactive use of the NAS (file sharing, DSM, media
/// servers): nice 10 and the lowest best-effort I/O priority. Called before
/// any threads are spawned, since Linux applies both per thread and new
/// threads inherit them. Failure only costs responsiveness, so it's logged.
fn lower_priority() {
    const NICE: libc::c_int = 10;
    // ioprio_set(IOPRIO_WHO_PROCESS, self, IOPRIO_CLASS_BE << 13 | 7); libc
    // has no wrapper. DSM's disks use CFQ, which honors it.
    const IOPRIO_WHO_PROCESS: libc::c_long = 1;
    const IOPRIO_BE_LOWEST: libc::c_long = (2 << 13) | 7;
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, NICE) } != 0 {
        log::warn!("cannot lower CPU priority: {}", std::io::Error::last_os_error());
    }
    if unsafe { libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, IOPRIO_BE_LOWEST) } != 0 {
        log::warn!("cannot lower I/O priority: {}", std::io::Error::last_os_error());
    }
}

fn cmd_cgi(args: Vec<String>) -> Result<()> {
    let mut a = named_args(args, &["var", "tessdata"]);
    let (Some(var), Some(tessdata)) = (a.remove("var"), a.remove("tessdata")) else { usage() };
    cgi::run(&cgi::Paths {
        config: var.join("config.json"),
        db: var.join("jobs.sqlite"),
        state: var.join("state.json"),
        tessdata,
        log: var.join("daemon.log"),
    })
}

/// One-shot OCR of a single file, mainly for testing.
fn cmd_ocr(args: Vec<String>) -> Result<()> {
    let mut cfg = ocr::EngineConfig {
        tessdata: PathBuf::from("tessdata"),
        languages: "eng".into(),
        detect_orientation: true,
        threads: 2,
    };
    let mut opts = ocr::Options::default();
    let mut text_out: Option<PathBuf> = None;
    let mut files = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tessdata" => cfg.tessdata = it.next().unwrap_or_else(|| usage()).into(),
            "--lang" => cfg.languages = it.next().unwrap_or_else(|| usage()),
            "--threads" => cfg.threads = it.next().unwrap_or_else(|| usage()).parse()?,
            "--no-rotate" => cfg.detect_orientation = false,
            "--ignore-existing-text" => opts.ignore_existing_text = true,
            "--text" => text_out = Some(it.next().unwrap_or_else(|| usage()).into()),
            _ if a.starts_with("--") => usage(),
            _ => files.push(PathBuf::from(a)),
        }
    }
    let [input, output] = files.try_into().unwrap_or_else(|_| usage());
    if input == output {
        bail!("refusing to overwrite the input file");
    }

    let pool = ocr::Pool::new(cfg)?;
    let bytes = std::fs::read(&input).with_context(|| format!("reading {}", input.display()))?;
    let workdir = std::env::temp_dir().join(format!("tesseract4dsm-{}", std::process::id()));
    std::fs::create_dir_all(&workdir)?;
    let result = ocr::process(&pool, &bytes, &workdir, opts, &mut |done, total| log::info!("{done}/{total} pages"));
    let _ = std::fs::remove_dir_all(&workdir);
    let (out, report) = result?;
    std::fs::write(&output, out).with_context(|| format!("writing {}", output.display()))?;
    if let Some(path) = text_out {
        let text: Vec<&str> = report.pages.iter().map(|p| p.text.as_str()).collect();
        std::fs::write(&path, text.join("\x0c")).with_context(|| format!("writing {}", path.display()))?;
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    let texts: Vec<&str> = report.pages.iter().map(|p| p.text.as_str()).collect();
    let today = template::Date::local(std::time::SystemTime::now());
    match dates::find(&texts, &report.word_counts(), &dates::default_labels(), today) {
        Some((_, f)) => eprintln!("document date: {} ({})", f.date, f.reason),
        None => eprintln!("document date: none found"),
    }
    Ok(())
}
