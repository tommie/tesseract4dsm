mod cgi;
mod config;
mod daemon;
mod db;
mod image;
mod logging;
mod ocr;
mod pdf;
mod template;
mod tess;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};

fn usage() -> ! {
    eprintln!(
        "usage:
  tesseract4dsm daemon --var DIR --tessdata DIR [--tmp DIR] [--log FILE]
  tesseract4dsm cgi --var DIR --tessdata DIR
  tesseract4dsm ocr [--tessdata DIR] [--lang LANGS] [--threads N] [--no-rotate] INPUT.pdf OUTPUT.pdf"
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
    let mut d = daemon::Daemon::new(daemon::Paths {
        config: var.join("config.json"),
        db: var.join("jobs.sqlite"),
        state: var.join("state.json"),
        tessdata,
        workdir,
    })?;
    d.run()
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
    let mut files = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tessdata" => cfg.tessdata = it.next().unwrap_or_else(|| usage()).into(),
            "--lang" => cfg.languages = it.next().unwrap_or_else(|| usage()),
            "--threads" => cfg.threads = it.next().unwrap_or_else(|| usage()).parse()?,
            "--no-rotate" => cfg.detect_orientation = false,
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
    let result = ocr::process(&pool, &bytes, &workdir, &mut |done, total| log::info!("{done}/{total} pages"));
    let _ = std::fs::remove_dir_all(&workdir);
    let (out, report) = result?;
    std::fs::write(&output, out).with_context(|| format!("writing {}", output.display()))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
