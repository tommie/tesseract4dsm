//! Minimal bindings to Tesseract's C API.
//!
//! We only need a handful of functions, so they are declared by hand instead
//! of pulling in bindgen/libclang. Signatures follow `tesseract/capi.h` (5.x).

use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_float, c_int, c_uchar};
use std::path::Path;
use std::ptr;

use anyhow::{Context, Result, bail};

#[repr(C)]
struct TessBaseAPI {
    _private: [u8; 0],
}

#[repr(C)]
struct TessResultIterator {
    _private: [u8; 0],
}

#[repr(C)]
struct TessResultRenderer {
    _private: [u8; 0],
}

type Bool = c_int;

// TessPageSegMode values from capi.h.
const PSM_AUTO: c_int = 3;
// TessPageIteratorLevel.
const RIL_WORD: c_int = 3;

unsafe extern "C" {
    // Leptonica.
    fn setMsgSeverity(newsev: c_int) -> c_int;

    fn TessBaseAPICreate() -> *mut TessBaseAPI;
    fn TessBaseAPIDelete(handle: *mut TessBaseAPI);
    fn TessBaseAPIInit3(handle: *mut TessBaseAPI, datapath: *const c_char, language: *const c_char) -> c_int;
    fn TessBaseAPISetVariable(handle: *mut TessBaseAPI, name: *const c_char, value: *const c_char) -> Bool;
    fn TessBaseAPISetPageSegMode(handle: *mut TessBaseAPI, mode: c_int);
    fn TessBaseAPISetImage(
        handle: *mut TessBaseAPI,
        imagedata: *const c_uchar,
        width: c_int,
        height: c_int,
        bytes_per_pixel: c_int,
        bytes_per_line: c_int,
    );
    fn TessBaseAPISetSourceResolution(handle: *mut TessBaseAPI, ppi: c_int);
    fn TessBaseAPIGetSourceYResolution(handle: *mut TessBaseAPI) -> c_int;
    fn TessBaseAPIGetInputImage(handle: *mut TessBaseAPI) -> *mut std::ffi::c_void;
    fn TessBaseAPIRecognize(handle: *mut TessBaseAPI, monitor: *mut std::ffi::c_void) -> c_int;
    fn TessBaseAPIMeanTextConf(handle: *mut TessBaseAPI) -> c_int;
    fn TessBaseAPIGetUTF8Text(handle: *mut TessBaseAPI) -> *mut c_char;
    fn TessBaseAPIDetectOrientationScript(
        handle: *mut TessBaseAPI,
        orient_deg: *mut c_int,
        orient_conf: *mut c_float,
        script_name: *mut *const c_char,
        script_conf: *mut c_float,
    ) -> Bool;
    fn TessBaseAPIClear(handle: *mut TessBaseAPI);
    fn TessBaseAPIEnd(handle: *mut TessBaseAPI);
    fn TessDeleteText(text: *const c_char);
    fn TessVersion() -> *const c_char;
    fn TessBaseAPIGetIterator(handle: *mut TessBaseAPI) -> *mut TessResultIterator;
    fn TessResultIteratorDelete(handle: *mut TessResultIterator);
    fn TessResultIteratorNext(handle: *mut TessResultIterator, level: c_int) -> Bool;
    fn TessResultIteratorWordRecognitionLanguage(handle: *const TessResultIterator) -> *const c_char;

    fn TessPDFRendererCreate(
        outputbase: *const c_char,
        datadir: *const c_char,
        textonly: Bool,
    ) -> *mut TessResultRenderer;
    fn TessDeleteResultRenderer(renderer: *mut TessResultRenderer);
    fn TessResultRendererBeginDocument(renderer: *mut TessResultRenderer, title: *const c_char) -> Bool;
    fn TessResultRendererAddImage(renderer: *mut TessResultRenderer, api: *mut TessBaseAPI) -> Bool;
    fn TessResultRendererEndDocument(renderer: *mut TessResultRenderer) -> Bool;
}

// Leptonica message severities (environ.h).
const L_SEVERITY_WARNING: c_int = 4;
const L_SEVERITY_NONE: c_int = 6;

/// Runs `f` with Leptonica's messages muted.
///
/// Every Tesseract instance constructs a DebugPixa, which loads bitmap fonts
/// stored as TIFF. We build without libtiff (we never need TIFF), so that
/// prints a burst of harmless "Error in bmfCreate" lines per engine. The
/// setting is process-global, so callers should not recognize concurrently.
pub fn quiet_leptonica<T>(f: impl FnOnce() -> T) -> T {
    unsafe { setMsgSeverity(L_SEVERITY_NONE) };
    let r = f();
    unsafe { setMsgSeverity(L_SEVERITY_WARNING) };
    r
}

/// The linked Tesseract's version, e.g. "5.5.1".
pub fn version() -> String {
    unsafe { CStr::from_ptr(TessVersion()) }.to_string_lossy().into_owned()
}

fn cpath(p: &Path) -> Result<CString> {
    CString::new(p.as_os_str().as_encoded_bytes()).context("path contains NUL")
}

/// A grayscale (1 byte/pixel) or RGB (3 bytes/pixel) image.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bytes_per_pixel: u32,
    pub data: Vec<u8>,
}

/// One Tesseract engine instance. Not thread-safe; use one per worker.
pub struct Engine {
    api: *mut TessBaseAPI,
    // Orientation detection needs its own engine loaded with "osd", since a
    // recognition engine only has the OSD model if "osd" is in its languages,
    // which would make every page slower.
    osd: Option<*mut TessBaseAPI>,
}

// Engine owns its handles exclusively, so moving it to another thread is fine.
unsafe impl Send for Engine {}

/// What Tesseract found on a page.
pub struct PageResult {
    /// Clockwise rotation (0/90/180/270) to apply to the image so text is
    /// upright, if Tesseract is confident enough.
    pub rotate: Option<u32>,
    /// The raw orientation guess (clockwise rotation, confidence), for logs.
    pub osd: Option<(u32, f32)>,
    /// Words recognized per language model, e.g. {"swe": 120, "eng": 8}.
    pub languages: BTreeMap<String, usize>,
    pub mean_conf: i32,
    pub text: String,
}

impl Engine {
    pub fn new(tessdata: &Path, languages: &str, detect_orientation: bool) -> Result<Self> {
        let api = unsafe { TessBaseAPICreate() };
        if api.is_null() {
            bail!("cannot create a Tesseract instance");
        }
        let mut engine = Engine { api, osd: None };
        let datapath = cpath(tessdata)?;
        let lang = CString::new(languages)?;
        if unsafe { TessBaseAPIInit3(api, datapath.as_ptr(), lang.as_ptr()) } != 0 {
            bail!("failed to initialize Tesseract with languages {languages:?} from {}", tessdata.display());
        }
        unsafe { TessBaseAPISetPageSegMode(api, PSM_AUTO) };
        // Tesseract otherwise prints warnings like "Estimating resolution" to
        // stderr, which ends up in the package log for every page.
        engine.set_var("debug_file", "/dev/null")?;

        if detect_orientation {
            let osd = unsafe { TessBaseAPICreate() };
            if osd.is_null() {
                bail!("cannot create a Tesseract instance");
            }
            engine.osd = Some(osd);
            let lang = CString::new("osd")?;
            if unsafe { TessBaseAPIInit3(osd, datapath.as_ptr(), lang.as_ptr()) } != 0 {
                bail!(
                    "failed to initialize Tesseract orientation detection (osd.traineddata) from {}",
                    tessdata.display()
                );
            }
            let (name, value) = (CString::new("debug_file")?, CString::new("/dev/null")?);
            unsafe { TessBaseAPISetVariable(osd, name.as_ptr(), value.as_ptr()) };
        }
        Ok(engine)
    }

    fn set_var(&mut self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        if unsafe { TessBaseAPISetVariable(self.api, n.as_ptr(), v.as_ptr()) } == 0 {
            bail!("unknown Tesseract variable {name}");
        }
        Ok(())
    }

    fn set_image(api: *mut TessBaseAPI, img: &Image, dpi: u32) {
        // Tesseract reads width * height * bytes_per_pixel bytes.
        assert!(
            img.data.len() >= img.width as usize * img.height as usize * img.bytes_per_pixel as usize,
            "image buffer too small"
        );
        unsafe {
            TessBaseAPISetImage(
                api,
                img.data.as_ptr(),
                img.width as c_int,
                img.height as c_int,
                img.bytes_per_pixel as c_int,
                (img.width * img.bytes_per_pixel) as c_int,
            );
            TessBaseAPISetSourceResolution(api, dpi as c_int);
        }
    }

    /// Returns the clockwise rotation (in image space) needed to make the
    /// image upright, and Tesseract's confidence in it.
    fn detect_orientation(&mut self, img: &Image, dpi: u32) -> Option<(u32, f32)> {
        let osd = self.osd?;
        Self::set_image(osd, img, dpi);
        let (mut deg, mut conf, mut script, mut script_conf) = (0, 0.0f32, ptr::null(), 0.0f32);
        let ok = unsafe { TessBaseAPIDetectOrientationScript(osd, &mut deg, &mut conf, &mut script, &mut script_conf) };
        unsafe { TessBaseAPIClear(osd) };
        if ok == 0 {
            return None;
        }
        // orient_deg is the counter-clockwise orientation of the text; see
        // TessBaseAPI::GetOsdText for the conversion to a clockwise rotation.
        Some((((360 - deg) % 360) as u32, conf))
    }

    /// Counts recognized words per language model, after `Recognize`.
    fn word_languages(&mut self) -> BTreeMap<String, usize> {
        let mut out = BTreeMap::new();
        let it = unsafe { TessBaseAPIGetIterator(self.api) };
        if it.is_null() {
            return out;
        }
        loop {
            let lang = unsafe { TessResultIteratorWordRecognitionLanguage(it) };
            if !lang.is_null() {
                let lang = unsafe { CStr::from_ptr(lang) }.to_string_lossy().into_owned();
                *out.entry(lang).or_insert(0) += 1;
            }
            if unsafe { TessResultIteratorNext(it, RIL_WORD) } == 0 {
                break;
            }
        }
        unsafe { TessResultIteratorDelete(it) };
        out
    }

    /// Recognizes the image and adds a text-only page to `renderer`.
    ///
    /// Orientation is detected but not applied to the image: the text layer
    /// must stay in the coordinate system of the original image, and
    /// Tesseract's layout analysis copes with rotated text by itself.
    pub fn recognize(&mut self, img: &Image, dpi: u32, renderer: &mut PdfRenderer) -> Result<PageResult> {
        let osd = self.detect_orientation(img, dpi);
        // ocrmypdf's default --rotate-pages-threshold is 14; below it the
        // guess is unreliable (e.g. pages with little text).
        let rotate = osd.filter(|&(_, conf)| conf >= 14.0).map(|(r, _)| r);
        Self::set_image(self.api, img, dpi);
        let result = (|| {
            if unsafe { TessBaseAPIRecognize(self.api, ptr::null_mut()) } != 0 {
                bail!("Tesseract recognition failed");
            }
            let text = unsafe {
                let p = TessBaseAPIGetUTF8Text(self.api);
                if p.is_null() {
                    String::new()
                } else {
                    let s = CStr::from_ptr(p).to_string_lossy().into_owned();
                    TessDeleteText(p);
                    s
                }
            };
            let mean_conf = unsafe { TessBaseAPIMeanTextConf(self.api) };
            let languages = self.word_languages();
            // These are the renderer's preconditions; check them to give a
            // useful error instead of a bare failure.
            let (ppi, has_image) =
                unsafe { (TessBaseAPIGetSourceYResolution(self.api), !TessBaseAPIGetInputImage(self.api).is_null()) };
            if unsafe { TessResultRendererAddImage(renderer.r, self.api) } == 0 {
                bail!("Tesseract PDF renderer failed to add page (resolution {ppi}, has image {has_image})");
            }
            Ok(PageResult { rotate, osd, mean_conf, text, languages })
        })();
        unsafe { TessBaseAPIClear(self.api) };
        result
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            for api in std::iter::once(self.api).chain(self.osd) {
                TessBaseAPIEnd(api);
                TessBaseAPIDelete(api);
            }
        }
    }
}

/// A Tesseract PDF renderer in text-only mode, writing `<outputbase>.pdf`.
pub struct PdfRenderer {
    r: *mut TessResultRenderer,
    ended: bool,
}

impl PdfRenderer {
    /// `outputbase` gets ".pdf" appended by Tesseract. `tessdata` is only
    /// consulted for pdf.ttf; Tesseract falls back to a built-in glyphless font.
    pub fn new(outputbase: &Path, tessdata: &Path) -> Result<Self> {
        let (out, data) = (cpath(outputbase)?, cpath(tessdata)?);
        let r = unsafe { TessPDFRendererCreate(out.as_ptr(), data.as_ptr(), 1) };
        if r.is_null() {
            bail!("failed to create Tesseract PDF renderer");
        }
        let title = CString::new("OCR text layer")?;
        if unsafe { TessResultRendererBeginDocument(r, title.as_ptr()) } == 0 {
            unsafe { TessDeleteResultRenderer(r) };
            bail!("failed to open {}.pdf for writing", outputbase.display());
        }
        Ok(PdfRenderer { r, ended: false })
    }

    pub fn finish(mut self) -> Result<()> {
        self.ended = true;
        if unsafe { TessResultRendererEndDocument(self.r) } == 0 {
            bail!("Tesseract PDF renderer failed to finish document");
        }
        Ok(())
    }
}

impl Drop for PdfRenderer {
    fn drop(&mut self) {
        unsafe {
            if !self.ended {
                TessResultRendererEndDocument(self.r);
            }
            // Deleting the renderer closes the output file.
            TessDeleteResultRenderer(self.r);
        }
    }
}
