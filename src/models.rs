//! Tesseract model sets, and downloading the ones not bundled.
//!
//! Only tessdata_fast is bundled (it keeps the package small and is fastest
//! on CPUs without SIMD). The more accurate sets are downloaded on demand,
//! per selected language, from the official tesseract-ocr repositories.
//! Until a download completes, OCR uses the bundled fast models.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelSet {
    #[default]
    Fast,
    Standard,
    Best,
}

impl ModelSet {
    /// The tesseract-ocr repository (and recorded model set name).
    pub fn repo(self) -> &'static str {
        match self {
            ModelSet::Fast => "tessdata_fast",
            ModelSet::Standard => "tessdata",
            ModelSet::Best => "tessdata_best",
        }
    }

    /// Where this set's models are: bundled for fast, else downloaded.
    pub fn dir(self, bundled: &Path, downloads: &Path) -> PathBuf {
        match self {
            ModelSet::Fast => bundled.to_owned(),
            _ => downloads.join(self.repo()),
        }
    }
}

/// Languages of `languages` ("swe+eng") without a model file in `dir`.
pub fn missing(dir: &Path, languages: &str) -> Vec<String> {
    languages.split('+').filter(|l| !dir.join(format!("{l}.traineddata")).is_file()).map(str::to_owned).collect()
}

/// Progress reported by a download.
#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub models: ModelSet,
    /// The language being downloaded, 1-based index, and how many in total.
    pub language: String,
    pub index: usize,
    pub total: usize,
}

pub enum Event {
    Progress(Progress),
    /// All done, or failed.
    Finished(Result<()>),
}

/// Downloads missing models of `set` for `languages` into its directory,
/// in a background thread.
pub fn download(set: ModelSet, languages: &str, bundled: &Path, downloads: &Path) -> Receiver<Event> {
    let (tx, rx) = mpsc::channel();
    let dir = set.dir(bundled, downloads);
    let bundled = bundled.to_owned();
    let langs = missing(&dir, languages);
    thread::spawn(move || {
        let r = (|| {
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
            std::fs::write(dir.join("MODELS"), format!("{}\n", set.repo()))?;
            // Orientation detection has a single model; share the bundled one.
            let osd = dir.join("osd.traineddata");
            if !osd.exists() {
                std::os::unix::fs::symlink(bundled.join("osd.traineddata"), &osd)
                    .with_context(|| format!("linking {}", osd.display()))?;
            }
            for (i, lang) in langs.iter().enumerate() {
                let _ = tx.send(Event::Progress(Progress {
                    models: set,
                    language: lang.clone(),
                    index: i + 1,
                    total: langs.len(),
                }));
                fetch(set, lang, &dir)?;
            }
            Ok(())
        })();
        let _ = tx.send(Event::Finished(r));
    });
    rx
}

fn fetch(set: ModelSet, lang: &str, dir: &Path) -> Result<()> {
    let url = format!("https://github.com/tesseract-ocr/{}/raw/main/{lang}.traineddata", set.repo());
    let target = dir.join(format!("{lang}.traineddata"));
    let part = dir.join(format!("{lang}.traineddata.part"));
    log::info!("downloading {url}");
    // DSM ships curl with its CA store, which keeps TLS out of our binary.
    let out = Command::new("curl")
        .args(["--silent", "--show-error", "--fail", "--location", "--max-time", "1800", "--output"])
        .arg(&part)
        .arg(&url)
        .output()
        .context("running curl")?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&part);
        bail!("downloading {url}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    // Model files are megabytes; anything tiny is an error page.
    let size = std::fs::metadata(&part)?.len();
    if size < 100_000 {
        let _ = std::fs::remove_file(&part);
        bail!("downloading {url}: got only {size} bytes");
    }
    std::fs::rename(&part, &target).with_context(|| format!("renaming to {}", target.display()))?;
    log::info!("downloaded {} ({} MB)", target.display(), size / 1_000_000);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirs_and_missing() {
        let base = std::env::temp_dir().join(format!("t4d-models-test-{}", std::process::id()));
        let (bundled, downloads) = (base.join("bundled"), base.join("dl"));
        assert_eq!(ModelSet::Fast.dir(&bundled, &downloads), bundled);
        assert_eq!(ModelSet::Best.dir(&bundled, &downloads), downloads.join("tessdata_best"));
        std::fs::create_dir_all(&bundled).unwrap();
        std::fs::write(bundled.join("eng.traineddata"), b"").unwrap();
        assert_eq!(missing(&bundled, "eng+swe"), vec!["swe"]);
        let _ = std::fs::remove_dir_all(&base);
    }
}
