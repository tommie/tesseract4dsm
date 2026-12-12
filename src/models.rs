//! Tesseract model sets, and downloading the ones not bundled.
//!
//! Only tessdata_fast is bundled (it keeps the package small and is fastest
//! on CPUs without SIMD). The more accurate sets are downloaded on demand,
//! per selected language, from the official tesseract-ocr repositories.
//! Until a download completes, OCR uses the bundled fast models.
//!
//! Downloads come from the repository commits pinned in build/models.lock
//! (written by tools/pin-models) and must match its SHA-256 sums, since
//! Tesseract parses these files in C++.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const LOCK: &str = include_str!("../build/models.lock");

/// Where a model file comes from: its repository's pinned commit, and the
/// file's SHA-256 (hex).
#[derive(Debug, PartialEq, Eq)]
struct Pin {
    commit: &'static str,
    sha256: &'static str,
}

fn pin(set: ModelSet, lang: &str) -> Result<Pin> {
    let file = format!("{}/{lang}.traineddata", set.repo());
    let (mut commit, mut sha256) = (None, None);
    for line in LOCK.lines() {
        let mut words = line.split_whitespace();
        match (words.next(), words.next(), words.next()) {
            (Some("commit"), Some(repo), Some(c)) if repo == set.repo() => commit = Some(c),
            (Some("sha256"), Some(f), Some(h)) if f == file => sha256 = Some(h),
            _ => {}
        }
    }
    match (commit, sha256) {
        (Some(commit), Some(sha256)) => Ok(Pin { commit, sha256 }),
        _ => bail!("{file} is not among the known models (build/models.lock)"),
    }
}

/// The SHA-256 of a file, in hex, read in chunks to keep memory use low.
fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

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

/// Downloaded model files unused this long are deleted, to not keep
/// tens of megabytes for a set or language tried once.
pub const PRUNE_AFTER: Duration = Duration::from_secs(400 * 86400);

/// Marks the models in `dir` used for `languages` as used now. Their mtime
/// is the "last used" time, since downloads are never modified.
pub fn mark_used(dir: &Path, languages: &str) {
    for lang in languages.split('+') {
        let path = dir.join(format!("{lang}.traineddata"));
        let r = std::fs::File::options().append(true).open(&path).and_then(|f| f.set_modified(SystemTime::now()));
        if let Err(e) = r {
            log::warn!("cannot mark {} as used: {e}", path.display());
        }
    }
}

/// Deletes downloaded model files (under `downloads`) not used within
/// `max_age`, except those in `keep`, and removes sets left without models.
/// Returns the deleted model files.
pub fn prune(downloads: &Path, keep: &[PathBuf], max_age: Duration) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let Ok(sets) = std::fs::read_dir(downloads) else { return removed };
    for set in sets.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let Ok(files) = std::fs::read_dir(&set) else { continue };
        let mut remaining = 0;
        for path in files.flatten().map(|e| e.path()) {
            if path.extension().is_none_or(|e| e != "traineddata") {
                continue;
            }
            // osd is a symlink to the bundled model; not ours to delete.
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let age = meta.modified().ok().and_then(|m| m.elapsed().ok()).unwrap_or_default();
            if age < max_age || keep.contains(&path) {
                remaining += 1;
            } else if let Err(e) = std::fs::remove_file(&path) {
                log::warn!("cannot remove unused model {}: {e}", path.display());
                remaining += 1;
            } else {
                log::info!("removed {}, unused for {} days", path.display(), age.as_secs() / 86400);
                removed.push(path);
            }
        }
        if remaining == 0 {
            match std::fs::remove_dir_all(&set) {
                Ok(()) => log::info!("removed unused model set {}", set.display()),
                Err(e) => log::warn!("cannot remove {}: {e}", set.display()),
            }
        }
    }
    removed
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
    let pin = pin(set, lang)?;
    let url = format!("https://github.com/tesseract-ocr/{}/raw/{}/{lang}.traineddata", set.repo(), pin.commit);
    let target = dir.join(format!("{lang}.traineddata"));
    let part = dir.join(format!("{lang}.traineddata.part"));
    log::info!("downloading {url}");
    // DSM ships curl with its CA store, which keeps TLS out of our binary.
    let out = Command::new("curl")
        // HTTPS only, also after redirects (GitHub redirects to its CDN).
        .args(["--silent", "--show-error", "--fail", "--location", "--proto", "=https", "--proto-redir", "=https"])
        .args(["--max-time", "1800", "--output"])
        .arg(&part)
        .arg(&url)
        .output()
        .context("running curl")?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&part);
        bail!("downloading {url}: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let sum = sha256_file(&part)?;
    if sum != pin.sha256 {
        let _ = std::fs::remove_file(&part);
        bail!("downloading {url}: SHA-256 is {sum}, expected {}", pin.sha256);
    }
    let size = std::fs::metadata(&part)?.len();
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

    #[test]
    fn pins() {
        // Every set has every offered language; osd only comes bundled.
        let fast: Vec<_> = LOCK.lines().filter_map(|l| l.strip_prefix("sha256 tessdata_fast/")).collect();
        assert!(fast.len() > 1);
        for set in [ModelSet::Fast, ModelSet::Standard, ModelSet::Best] {
            for lang in fast.iter().map(|l| l.split('.').next().unwrap()) {
                let p = pin(set, lang);
                assert_eq!(p.is_ok(), set == ModelSet::Fast || lang != "osd", "{set:?} {lang}");
            }
        }
        let p = pin(ModelSet::Best, "eng").unwrap();
        assert_eq!((p.commit.len(), p.sha256.len()), (40, 64));
        assert!(pin(ModelSet::Best, "xyz").is_err());

        let f = std::env::temp_dir().join(format!("t4d-sha-{}", std::process::id()));
        std::fs::write(&f, b"abc").unwrap();
        assert_eq!(sha256_file(&f).unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let _ = std::fs::remove_file(&f);
    }

    #[test]
    fn prune_unused() {
        let base = std::env::temp_dir().join(format!("t4d-prune-test-{}", std::process::id()));
        let (old_set, used_set) = (base.join("tessdata_best"), base.join("tessdata"));
        for d in [&old_set, &used_set] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("MODELS"), b"x").unwrap();
        }
        let long_ago = SystemTime::now() - Duration::from_secs(500 * 86400);
        let make = |p: PathBuf, old: bool| {
            let f = std::fs::File::create(&p).unwrap();
            if old {
                f.set_modified(long_ago).unwrap();
            }
            p
        };
        let old_best = make(old_set.join("swe.traineddata"), true);
        let old_kept = make(used_set.join("eng.traineddata"), true);
        let old_std = make(used_set.join("deu.traineddata"), true);
        let fresh_std = make(used_set.join("fra.traineddata"), false);
        std::os::unix::fs::symlink("/nonexistent/osd.traineddata", used_set.join("osd.traineddata")).unwrap();

        let mut removed = prune(&base, std::slice::from_ref(&old_kept), PRUNE_AFTER);
        removed.sort();
        assert_eq!(removed, vec![old_std, old_best]);
        assert!(!old_set.exists(), "emptied set is removed");
        assert!(old_kept.exists() && fresh_std.exists());

        mark_used(&used_set, "eng");
        let age = std::fs::metadata(&old_kept).unwrap().modified().unwrap().elapsed().unwrap();
        assert!(age < Duration::from_secs(60));
        let _ = std::fs::remove_dir_all(&base);
    }
}
