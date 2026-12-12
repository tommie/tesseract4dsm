//! Records which OCR settings produced an output PDF, and finds the original.
//!
//! Outputs are the original bytes plus one incremental update. The update's
//! document info gets a /Tesseract4dsm dictionary with the settings and the
//! original's length, so an output put back into an input folder can be
//! recognized: kept if the settings are unchanged, or cut back to the
//! original and OCR'd again if Tesseract, the models or the settings changed.

use std::path::Path;

use anyhow::{Context, Result, bail};
use lopdf::{Dictionary, Document, Object, StringFormat};

pub const INFO_KEY: &[u8] = b"Tesseract4dsm";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    /// "tesseract4dsm <version>"; informational only.
    pub program: String,
    pub tesseract: String,
    /// The model set, e.g. "tessdata_fast".
    pub models: String,
    pub languages: String,
    pub rotate: bool,
    /// Length of the original file, which is a prefix of the output.
    pub original_length: usize,
}

/// The model set name: tessdata/MODELS (written by the package build), or
/// the directory name for ad-hoc model folders.
pub fn models_name(tessdata: &Path) -> String {
    match std::fs::read_to_string(tessdata.join("MODELS")) {
        Ok(s) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => tessdata.file_name().map_or_else(|| "unknown".into(), |n| n.to_string_lossy().into_owned()),
    }
}

fn text(s: &str) -> Object {
    Object::String(s.as_bytes().to_vec(), StringFormat::Literal)
}

impl Stamp {
    /// Whether OCR with `other` would give the same result. The program
    /// version is ignored: only Tesseract and its inputs affect the text.
    pub fn same_ocr(&self, other: &Stamp) -> bool {
        (&self.tesseract, &self.models, &self.languages, self.rotate)
            == (&other.tesseract, &other.models, &other.languages, other.rotate)
    }

    pub fn describe(&self) -> String {
        format!(
            "{}, Tesseract {}, {}, languages {}, orientation {}",
            self.program,
            self.tesseract,
            self.models,
            self.languages,
            if self.rotate { "adjusted" } else { "kept" }
        )
    }

    pub fn to_dict(&self) -> Dictionary {
        let mut d = Dictionary::new();
        d.set("Program", text(&self.program));
        d.set("Tesseract", text(&self.tesseract));
        d.set("Models", text(&self.models));
        d.set("Languages", text(&self.languages));
        d.set("Rotate", Object::Boolean(self.rotate));
        d.set("OriginalLength", Object::Integer(self.original_length as i64));
        d
    }

    /// Reads the stamp from the document info, if there is a valid one.
    pub fn from_doc(doc: &Document) -> Option<Stamp> {
        let info = doc.trailer.get(b"Info").ok()?;
        let info = doc.dereference(info).ok()?.1.as_dict().ok()?;
        let d = doc.dereference(info.get(INFO_KEY).ok()?).ok()?.1.as_dict().ok()?;
        let s = |k: &[u8]| d.get(k).ok()?.as_str().ok().map(|b| String::from_utf8_lossy(b).into_owned());
        Some(Stamp {
            program: s(b"Program")?,
            tesseract: s(b"Tesseract")?,
            models: s(b"Models")?,
            languages: s(b"Languages")?,
            rotate: d.get(b"Rotate").ok()?.as_bool().ok()?,
            original_length: usize::try_from(d.get(b"OriginalLength").ok()?.as_i64().ok()?).ok()?,
        })
    }
}

/// Returns the original file inside `input` (an output we wrote), checking
/// that our update is the only change after it; cutting back a file edited
/// later would lose those edits.
pub fn original_revision<'a>(input: &'a [u8], doc: &Document, stamp: &Stamp) -> Result<&'a [u8]> {
    let len = stamp.original_length;
    if len == 0 || len >= input.len() {
        bail!("recorded original length {len} doesn't fit the file ({} bytes)", input.len());
    }
    let original = &input[..len];
    let prev_doc = Document::load_mem(&crate::pdf::normalize_for_parse(original))
        .context("the recorded original revision is not a valid PDF")?;
    // The newest cross-reference section must link back to the original's.
    let prev = newest_prev(input, doc.xref_start).context("cannot find /Prev of the newest revision")?;
    if prev != prev_doc.xref_start {
        bail!("the file was changed after OCR");
    }
    Ok(original)
}

/// The /Prev offset in the cross-reference section (table trailer or stream
/// dictionary) starting at `xref_start`.
fn newest_prev(input: &[u8], xref_start: usize) -> Option<usize> {
    let section = input.get(xref_start..)?;
    let at = section.windows(5).position(|w| w == b"/Prev")?;
    let rest = &section[at + 5..];
    let digits: Vec<u8> =
        rest.iter().skip_while(|b| b.is_ascii_whitespace()).take_while(|b| b.is_ascii_digit()).copied().collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{IncrementalDocument, dictionary};

    fn stamp(languages: &str, original_length: usize) -> Stamp {
        Stamp {
            program: "tesseract4dsm 0.1.0".into(),
            tesseract: "5.5.1".into(),
            models: "tessdata_fast".into(),
            languages: languages.into(),
            rotate: true,
            original_length,
        }
    }

    fn minimal_pdf() -> Vec<u8> {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages_id });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn round_trip_and_revision_check() {
        let original = minimal_pdf();
        let doc = Document::load_mem(&original).unwrap();
        let out = crate::pdf::graft(original.clone(), doc, &[], &stamp("swe", original.len())).unwrap();

        let out_doc = Document::load_mem(&out).unwrap();
        let got = Stamp::from_doc(&out_doc).expect("stamp");
        assert_eq!(got, stamp("swe", original.len()));
        assert!(got.same_ocr(&stamp("swe", 1)));
        assert!(!got.same_ocr(&stamp("swe+eng", 1)));
        assert_eq!(original_revision(&out, &out_doc, &got).unwrap(), &original[..]);

        // Another update after ours keeps our stamp in the info dictionary,
        // but cutting back would lose it.
        let mut inc = IncrementalDocument::create_from(out.clone(), out_doc);
        let page = *inc.get_prev_documents().get_pages().get(&1).unwrap();
        inc.opt_clone_object_to_new_document(page).unwrap();
        inc.new_document.get_object_mut(page).unwrap().as_dict_mut().unwrap().set("Rotate", 90);
        let mut edited = Vec::new();
        inc.save_to(&mut edited).unwrap();
        let edited_doc = Document::load_mem(&edited).unwrap();
        let got = Stamp::from_doc(&edited_doc).expect("stamp survives");
        assert!(original_revision(&edited, &edited_doc, &got).is_err());
    }

    #[test]
    fn models_name_fallback() {
        let dir = std::env::temp_dir().join(format!("t4d-models-{}", std::process::id())).join("tessdata_best");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(models_name(&dir), "tessdata_best");
        std::fs::write(dir.join("MODELS"), "tessdata_fast\n").unwrap();
        assert_eq!(models_name(&dir), "tessdata_fast");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }
}
