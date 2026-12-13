//! The package configuration, stored as JSON and edited through the UI.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// What to do with the input file once its OCR'd copy has been written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Original {
    Delete,
    Backup,
}

/// A watched folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub enabled: bool,
    pub input: PathBuf,
    /// May contain date placeholders; see `template`.
    pub output: PathBuf,
    pub original: Original,
    /// Where originals go when `original` is Backup. May contain date
    /// placeholders.
    pub backup: Option<PathBuf>,
    /// Output file name template; None keeps the original name.
    pub name: Option<String>,
    /// Where the arrival time ($YYYY, $TIME, ...) comes from.
    pub arrival: crate::arrival::Source,
}

impl Default for Folder {
    fn default() -> Self {
        Folder {
            enabled: true,
            input: PathBuf::new(),
            output: PathBuf::new(),
            original: Original::Backup,
            backup: None,
            name: None,
            arrival: crate::arrival::Source::Mtime,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Tesseract language codes joined with '+', e.g. "swe+deu+eng".
    pub languages: String,
    /// Tesseract model set; see `models`.
    pub models: crate::models::ModelSet,
    /// Fix page orientation through /Rotate.
    pub rotate_pages: bool,
    /// Number of pages OCR'd in parallel. On the DS1513+ (2 cores, 4
    /// threads), 2 keeps the NAS responsive while doubling throughput.
    pub threads: usize,
    /// A file must be unchanged this long before it is processed, since
    /// SMB/scanner uploads may close and reopen the file.
    pub settle_seconds: u64,
    /// Full rescan of input folders, as a safety net for missed inotify events.
    pub rescan_seconds: u64,
    /// Write debug detail (per-page decisions and timings) to the package
    /// log. Each file's own log always has it.
    pub debug_logging: bool,
    /// Labels for finding the document date, per language code.
    pub date_labels: std::collections::BTreeMap<String, crate::dates::Labels>,
    /// Name of the subfolder of each input folder that receives files we
    /// failed to process, so they aren't retried forever (synOCR's
    /// ERRORFILES). One name for all folders, so failures are easy to find.
    pub failed_folder: String,
    pub folders: Vec<Folder>,
}

/// One less than the CPU threads, leaving one for file sharing and DSM, which
/// matter more than OCR finishing sooner.
pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1)).clamp(1, 16)
}

impl Default for Config {
    fn default() -> Self {
        Config {
            languages: "eng".into(),
            models: crate::models::ModelSet::Fast,
            rotate_pages: true,
            threads: default_threads(),
            settle_seconds: 10,
            rescan_seconds: 300,
            debug_logging: false,
            date_labels: crate::dates::default_labels(),
            failed_folder: "failed".into(),
            folders: Vec::new(),
        }
    }
}

impl Config {
    /// Loads the config, or returns the default if the file doesn't exist.
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read(path) {
            Ok(b) => {
                let mut c: Config =
                    serde_json::from_slice(&b).with_context(|| format!("parsing {}", path.display()))?;
                // Configs saved before a language got built-in labels lack
                // them; add those without touching the user's own.
                for (lang, labels) in crate::dates::default_labels() {
                    c.date_labels.entry(lang).or_insert(labels);
                }
                // Language codes become download URLs and file names; check
                // them even though the UI validates before saving.
                c.check_language_codes().with_context(|| format!("in {}", path.display()))?;
                // Joined onto input folders; must not lead elsewhere.
                c.check_failed_folder().with_context(|| format!("in {}", path.display()))?;
                Ok(c)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Writes atomically, so the daemon (which watches the file) never sees
    /// a partial config.
    pub fn save(&self, path: &Path) -> Result<()> {
        // Unique per writer, so concurrent saves (two admins) can't mix.
        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
        Ok(())
    }

    /// Checks the config for mistakes the UI should report. `tessdata` is
    /// used to check that languages are installed.
    fn check_language_codes(&self) -> Result<()> {
        if self.languages.is_empty() {
            bail!("at least one language is required");
        }
        for lang in self.languages.split('+') {
            if lang.is_empty() || !lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                bail!("invalid language code {lang:?}");
            }
        }
        Ok(())
    }

    /// The failed folder must be a plain folder name, since it is joined
    /// onto each input folder.
    fn check_failed_folder(&self) -> Result<()> {
        let name = &self.failed_folder;
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
            bail!("the folder for failed files must be a folder name, without \"/\", inside each input folder");
        }
        if name.len() > 255 {
            bail!("the folder for failed files can be at most 255 bytes long");
        }
        Ok(())
    }

    /// The failed folder of an input folder.
    pub fn failed_dir(&self, input: &Path) -> PathBuf {
        input.join(&self.failed_folder)
    }

    pub fn validate(&self, tessdata: &Path) -> Result<()> {
        self.check_language_codes()?;
        self.check_failed_folder()?;
        for lang in self.languages.split('+') {
            if !tessdata.join(format!("{lang}.traineddata")).is_file() {
                bail!("language {lang:?} is not installed");
            }
        }
        if !(1..=16).contains(&self.threads) {
            bail!("threads must be between 1 and 16");
        }
        if self.settle_seconds > 3600 {
            bail!("the wait until unchanged can be at most 1 hour");
        }
        if self.rescan_seconds < 10 {
            bail!("folders can be rescanned at most every 10 seconds");
        }
        for (i, f) in self.folders.iter().enumerate() {
            let n = i + 1;
            for (what, p) in [("input", &f.input), ("output", &f.output)] {
                if !p.is_absolute() {
                    bail!("folder {n}: {what} must be an absolute path");
                }
            }
            crate::template::validate(&f.output).map_err(|e| anyhow::anyhow!("folder {n}: output: {e}"))?;
            if let Some(t) = &f.name {
                crate::template::validate_name(t).map_err(|e| anyhow::anyhow!("folder {n}: file name: {e}"))?;
            }
            if let Some(b) = &f.backup {
                crate::template::validate(b).map_err(|e| anyhow::anyhow!("folder {n}: backup: {e}"))?;
            }
            if self.folders[..i].iter().any(|o| o.input == f.input) {
                // Both would watch the same folder with different settings.
                bail!("folder {n}: the input folder is used twice");
            }
            if f.input == f.output {
                // The output would be picked up as new input.
                bail!("folder {n}: input and output must differ");
            }
            match (&f.original, &f.backup) {
                (Original::Backup, None) => bail!("folder {n}: a backup folder is required"),
                (Original::Backup, Some(b)) if !b.is_absolute() => bail!("folder {n}: backup must be an absolute path"),
                (Original::Backup, Some(b)) if *b == f.input => bail!("folder {n}: backup and input must differ"),
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_default_labels_are_merged() {
        let dir = std::env::temp_dir().join(format!("t4d-config-merge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"date_labels":{"swe":{"document":["mitt"],"other":[]}}}"#).unwrap();
        let c = Config::load(&path).unwrap();
        assert_eq!(c.date_labels["swe"].document, vec!["mitt"], "user labels kept");
        assert!(c.date_labels.contains_key("fra"), "new defaults added");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let c: Config =
            serde_json::from_str(r#"{"languages":"swe","folders":[{"input":"/a","output":"/b"}]}"#).unwrap();
        assert_eq!(c.threads, default_threads());
        assert!((1..=16).contains(&c.threads));
        assert_eq!(c.failed_folder, "failed");
        assert_eq!(c.folders[0].original, Original::Backup);
        assert!(c.folders[0].enabled);
    }

    fn tessdata_with(langs: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("t4d-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for l in langs {
            std::fs::write(dir.join(format!("{l}.traineddata")), b"").unwrap();
        }
        dir
    }

    #[test]
    fn validate() {
        let tessdata = tessdata_with(&["swe", "eng"]);
        let folder =
            Folder { input: "/in".into(), output: "/out".into(), backup: Some("/bak".into()), ..Default::default() };
        let ok = Config { languages: "swe+eng".into(), folders: vec![folder.clone()], ..Default::default() };
        ok.validate(&tessdata).unwrap();

        let err = |c: Config| c.validate(&tessdata).unwrap_err().to_string();
        assert!(err(Config { languages: "swe+fra".into(), ..ok.clone() }).contains("not installed"));
        assert!(err(Config { languages: "../x".into(), ..ok.clone() }).contains("invalid language"));
        let same = Folder { output: "/in".into(), ..folder.clone() };
        assert!(err(Config { folders: vec![same], ..ok.clone() }).contains("must differ"));
        let no_backup = Folder { backup: None, ..folder.clone() };
        assert!(err(Config { folders: vec![no_backup], ..ok.clone() }).contains("backup folder is required"));
        let bad_template = Folder { output: "/out/$YEAR".into(), ..folder.clone() };
        assert!(err(Config { folders: vec![bad_template], ..ok.clone() }).contains("unknown placeholder"));
        let template = Folder { output: "/out/$YYYY-$MM".into(), ..folder.clone() };
        Config { folders: vec![template], ..ok.clone() }.validate(&tessdata).unwrap();
        let relative = Folder { output: "out".into(), ..folder };
        assert!(err(Config { folders: vec![relative], ..ok.clone() }).contains("absolute"));
        for bad in ["", ".", "..", "a/b", "../x", "a\0b"] {
            assert!(err(Config { failed_folder: bad.into(), ..ok.clone() }).contains("folder name"), "{bad:?}");
        }
        let custom = Config { failed_folder: "Misslyckade".into(), ..ok };
        custom.validate(&tessdata).unwrap();
        assert_eq!(custom.failed_dir(Path::new("/in")), Path::new("/in/Misslyckade"));
    }
}
