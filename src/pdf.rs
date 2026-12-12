//! PDF analysis and grafting of OCR text layers onto original pages.
//!
//! The output must be the original PDF plus an invisible text layer, so we
//! only ever append an incremental update: original bytes are kept verbatim,
//! and each OCR'd page gets an extra content stream drawing a Form XObject
//! made from the matching page of Tesseract's text-only PDF.

use std::collections::BTreeMap;

use anyhow::{Context, Result, anyhow, bail};
use lopdf::content::Content;
use lopdf::{Dictionary, Document, IncrementalDocument, Object, ObjectId, Stream};

use crate::image::EncodedImage;
use crate::stamp::{INFO_KEY, Stamp};

/// An affine matrix [a b c d e f], as in PDF's `cm` operator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix(pub [f64; 6]);

impl Matrix {
    pub const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// Returns `self` applied first, then `then` (PDF's `cm` pre-multiplies).
    pub fn then(&self, then: &Matrix) -> Matrix {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = then.0;
        Matrix([
            a * a2 + b * c2,
            a * b2 + b * d2,
            c * a2 + d * c2,
            c * b2 + d * d2,
            e * a2 + f * c2 + e2,
            e * b2 + f * d2 + f2,
        ])
    }

    fn apply_linear(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, _, _] = self.0;
        (a * x + c * y, b * x + d * y)
    }
}

/// Why a page is not OCR'd. Such pages are kept unchanged.
#[derive(Debug, Clone)]
pub enum Skip {
    /// The page draws text already (e.g. born-digital, or OCR'd before).
    HasText,
    /// The page is not exactly one image (vector graphics, forms, several images).
    NotSingleImage(String),
    /// The image could not be extracted.
    Unsupported(String),
}

impl std::fmt::Display for Skip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Skip::HasText => write!(f, "page already has text"),
            Skip::NotSingleImage(why) => write!(f, "not a single-image page: {why}"),
            Skip::Unsupported(why) => write!(f, "unsupported image: {why}"),
        }
    }
}

/// A page consisting of a single image that we can OCR.
pub struct ImagePage {
    pub page_id: ObjectId,
    pub image: EncodedImage,
    /// Maps the image's unit square to page user space.
    pub ctm: Matrix,
    /// Resolution (pixels per inch) along the image's vertical axis.
    pub dpi: u32,
}

pub enum PageKind {
    Image(Box<ImagePage>),
    Skip(Skip),
}

/// Operators that don't draw anything or change geometry relevant to us.
/// Anything else (paths, text, shading, inline images) disqualifies a page.
const NEUTRAL_OPS: &[&str] = &["gs", "w", "J", "j", "M", "d", "ri", "i", "BX", "EX", "MP", "DP", "BMC", "BDC", "EMC"];

/// Decides whether a page can be OCR'd.
///
/// With `ignore_text`, text objects are skipped instead of disqualifying the
/// page. That is only for re-OCR'ing already OCR'd scans (comparing with
/// another OCR tool); the output would then have two text layers.
pub fn classify_page(doc: &Document, page_id: ObjectId, ignore_text: bool) -> PageKind {
    match classify(doc, page_id, ignore_text) {
        Ok(k) => k,
        Err(e) => PageKind::Skip(Skip::Unsupported(format!("{e:#}"))),
    }
}

fn classify(doc: &Document, page_id: ObjectId, ignore_text: bool) -> Result<PageKind> {
    let content = page_content(doc, page_id).context("reading page content")?;
    let content = Content::decode(&content).context("parsing page content")?;

    let mut stack = vec![Matrix::IDENTITY];
    let mut found: Option<(Vec<u8>, Matrix)> = None;
    let mut in_text = false;
    for op in &content.operations {
        if in_text {
            in_text = op.operator != "ET";
            continue;
        }
        match op.operator.as_str() {
            "q" => stack.push(*stack.last().unwrap()),
            "Q" => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            "cm" => {
                let nums: Vec<f64> = op.operands.iter().filter_map(|o| o.as_float().ok().map(f64::from)).collect();
                let m: [f64; 6] = nums.try_into().map_err(|_| anyhow!("malformed cm operator"))?;
                let top = stack.last_mut().unwrap();
                *top = Matrix(m).then(top);
            }
            "Do" => {
                if found.is_some() {
                    return Ok(PageKind::Skip(Skip::NotSingleImage("draws several XObjects".into())));
                }
                let name = op.operands.first().and_then(|o| o.as_name().ok()).ok_or_else(|| anyhow!("malformed Do"))?;
                found = Some((name.to_vec(), *stack.last().unwrap()));
            }
            "BT" if ignore_text => in_text = true,
            "BT" => return Ok(PageKind::Skip(Skip::HasText)),
            op if NEUTRAL_OPS.contains(&op) => {}
            other => return Ok(PageKind::Skip(Skip::NotSingleImage(format!("uses operator {other}")))),
        }
    }
    let Some((name, ctm)) = found else {
        return Ok(PageKind::Skip(Skip::NotSingleImage("draws no image".into())));
    };

    let stream = find_xobject(doc, page_id, &name)?;
    match stream.dict.get(b"Subtype").and_then(Object::as_name) {
        Ok(b"Image") => {}
        // A Form could contain text (e.g. our own earlier OCR layer), or anything.
        Ok(b"Form") => return Ok(PageKind::Skip(Skip::NotSingleImage("draws a form XObject".into()))),
        _ => bail!("XObject /{} has no valid /Subtype", String::from_utf8_lossy(&name)),
    }
    let image = match EncodedImage::from_stream(doc, stream) {
        Ok(i) => i,
        Err(e) => return Ok(PageKind::Skip(Skip::Unsupported(format!("{e:#}")))),
    };

    // The image's vertical extent in points; its height in pixels spans that.
    let (vx, vy) = ctm.apply_linear(0.0, 1.0);
    let extent = vx.hypot(vy);
    if extent < 1.0 {
        return Ok(PageKind::Skip(Skip::NotSingleImage("image is (nearly) invisible".into())));
    }
    let dpi = (image.height as f64 * 72.0 / extent).round() as u32;
    // Tesseract does poorly below ~100 dpi and very high values are bogus.
    if !(50..=2400).contains(&dpi) {
        return Ok(PageKind::Skip(Skip::Unsupported(format!("implausible resolution {dpi} dpi"))));
    }

    Ok(PageKind::Image(Box::new(ImagePage { page_id, image, ctm, dpi })))
}

/// Returns a copy of `bytes` that lopdf can parse, with identical length and
/// object offsets.
///
/// Brother scanners (MFC-J6920DW, at least) write "\r\n\tendstream" with a
/// /Length that excludes the "\r\n\t". lopdf's length recovery only accepts
/// "endstream" right after an EOL, so we move such indentation to after the
/// keyword. Only used for parsing; the original bytes are what we write out.
// TODO: Propose accepting whitespace before endstream in lopdf's
// recover_stream_length, then drop this.
pub fn normalize_for_parse(bytes: &[u8]) -> Vec<u8> {
    const KW: &[u8] = b"endstream";
    let mut out = bytes.to_vec();
    let mut i = 0;
    while let Some(pos) = out[i..].windows(KW.len()).position(|w| w == KW) {
        let kw = i + pos;
        let mut ws = kw;
        while ws > 0 && matches!(out[ws - 1], b' ' | b'\t') {
            ws -= 1;
        }
        if ws < kw && ws > 0 && matches!(out[ws - 1], b'\n' | b'\r') {
            let n = kw - ws;
            out.copy_within(kw..kw + KW.len(), ws);
            out[ws + KW.len()..ws + KW.len() + n].fill(b' ');
        }
        i = kw + KW.len();
    }
    out
}

/// Decompressed content allowed per page (or form), against decompression
/// bombs; a scanned page's content is a few hundred bytes.
const MAX_CONTENT: usize = 32 * 1024 * 1024;

/// The page's concatenated, decompressed content streams.
///
/// Unlike `Document::get_page_content`, this fails if a stream can't be
/// decoded, rather than silently leaving it out.
fn page_content(doc: &Document, page_id: ObjectId) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for id in doc.get_page_contents(page_id) {
        let stream = doc.get_object(id)?.as_stream()?;
        let left = MAX_CONTENT.saturating_sub(out.len());
        out.extend(stream.decompressed_content_with_limit(left).context("page content too large")?);
        // Streams are concatenated as if separated by whitespace.
        out.push(b'\n');
    }
    Ok(out)
}

/// Extracts a page's text with word and line breaks.
///
/// `Document::extract_text` joins all text runs without separators, which
/// merges e.g. "Beleg 0099184" and "01.04.2025" into "009918401.04.2025".
/// Here every text positioning operator ends a word, and every text object a
/// line, roughly like pdftotext. Form XObjects drawn by the page are
/// followed one level, which covers our own OCR layer.
pub fn page_text(doc: &Document, page_id: ObjectId) -> Result<String> {
    let fonts: Fonts = doc
        .get_page_fonts(page_id)?
        .into_iter()
        .filter_map(|(name, font)| font.get_font_encoding(doc).ok().map(|e| (name, e)))
        .collect();
    let mut out = String::new();
    show_text(doc, &page_content(doc, page_id)?, &fonts, Some(page_id), &mut out)?;
    Ok(out)
}

type Fonts<'a> = BTreeMap<Vec<u8>, lopdf::Encoding<'a>>;

/// Appends the text shown by `content` to `out`. With `page`, Form XObjects
/// from the page's resources are followed (once: forms' own forms are not).
fn show_text(doc: &Document, content: &[u8], fonts: &Fonts, page: Option<ObjectId>, out: &mut String) -> Result<()> {
    let content = Content::decode(content)?;
    let brk = |out: &mut String, c: char| {
        if !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(c);
        }
    };
    let mut encoding = None;
    // The y of the last Tm, to tell new lines from moves along a line.
    let mut line_y: Option<f32> = None;
    for op in &content.operations {
        let show = |out: &mut String, obj: &Object, enc: Option<&lopdf::Encoding>| {
            if let (Some(enc), Ok(bytes)) = (enc, obj.as_str()) {
                out.push_str(&Document::decode_text(enc, bytes).unwrap_or_default());
            }
        };
        match op.operator.as_str() {
            "Tf" => encoding = op.operands.first().and_then(|o| o.as_name().ok()).and_then(|n| fonts.get(n)),
            "Tj" => op.operands.iter().for_each(|o| show(out, o, encoding)),
            "'" | "\"" => {
                brk(out, '\n');
                if let Some(o) = op.operands.last() {
                    show(out, o, encoding);
                }
            }
            "TJ" => {
                for el in op.operands.iter().filter_map(|o| o.as_array().ok()).flatten() {
                    match el.as_float() {
                        // A large negative adjustment is a gap between words.
                        Ok(n) if n < -200.0 => brk(out, ' '),
                        Ok(_) => {}
                        Err(_) => show(out, el, encoding),
                    }
                }
            }
            // Vertical moves start a new line, keeping a label and the date
            // after it together even when a whole page is one text object.
            "Td" | "TD" => {
                let ty = op.operands.get(1).and_then(|o| o.as_float().ok()).unwrap_or(0.0);
                brk(out, if ty.abs() > 0.01 { '\n' } else { ' ' });
            }
            "Tm" => {
                let y = op.operands.get(5).and_then(|o| o.as_float().ok());
                let moved = y.zip(line_y).is_none_or(|(y, prev)| (y - prev).abs() > 0.5);
                line_y = y;
                brk(out, if moved { '\n' } else { ' ' });
            }
            "T*" | "ET" => brk(out, '\n'),
            "Do" => {
                let (Some(page_id), Some(name)) = (page, op.operands.first().and_then(|o| o.as_name().ok())) else {
                    continue;
                };
                let Ok(form) = find_xobject(doc, page_id, name) else { continue };
                if form.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Form") {
                    continue;
                }
                let form_fonts: Fonts = form
                    .dict
                    .get(b"Resources")
                    .and_then(|r| doc.dereference(r))
                    .and_then(|(_, r)| r.as_dict())
                    .and_then(|r| r.get(b"Font"))
                    .and_then(|f| doc.dereference(f))
                    .and_then(|(_, f)| f.as_dict())
                    .map(|fonts| {
                        fonts
                            .iter()
                            .filter_map(|(name, font)| {
                                let font = doc.dereference(font).ok()?.1.as_dict().ok()?;
                                Some((name.clone(), font.get_font_encoding(doc).ok()?))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                brk(out, '\n');
                show_text(doc, &form.decompressed_content_with_limit(MAX_CONTENT)?, &form_fonts, None, out)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Looks up an XObject by name in the page's resources (including inherited).
fn find_xobject<'a>(doc: &'a Document, page_id: ObjectId, name: &[u8]) -> Result<&'a Stream> {
    let (direct, inherited) = doc.get_page_resources(page_id)?;
    let resources = direct.into_iter().chain(inherited.into_iter().filter_map(|id| doc.get_dictionary(id).ok()));
    for res in resources {
        let Ok(xobjects) = res.get(b"XObject").and_then(|o| doc.dereference(o)).and_then(|(_, o)| o.as_dict()) else {
            continue;
        };
        if let Ok(obj) = xobjects.get(name) {
            return Ok(doc.dereference(obj)?.1.as_stream()?);
        }
    }
    bail!("XObject /{} not found in page resources", String::from_utf8_lossy(name))
}

/// The clockwise /Rotate for a page so that an image placed with `ctm`,
/// which needs `image_cw` degrees of clockwise rotation to be upright, is
/// displayed upright.
pub fn page_rotation(ctm: &Matrix, image_cw: u32) -> u32 {
    // The text's "up" in image space (y-up unit square): north rotated
    // counter-clockwise by the clockwise correction.
    let r = (image_cw as f64).to_radians();
    let (ux, uy) = (-r.sin(), r.cos());
    let (px, py) = ctm.apply_linear(ux, uy);
    // Rotating the page clockwise by R turns angle θ into θ - R; we want 90°.
    let theta = py.atan2(px).to_degrees();
    let rot = ((theta - 90.0) / 90.0).round() as i64 * 90;
    rot.rem_euclid(360) as u32
}

/// Copies objects from a foreign document into the update, renumbering
/// references. `map` makes objects referenced several times be copied once.
struct ForeignCopier<'a> {
    src: &'a Document,
    map: BTreeMap<ObjectId, ObjectId>,
}

impl ForeignCopier<'_> {
    fn copy_ref(&mut self, dst: &mut Document, id: ObjectId) -> Result<ObjectId> {
        if let Some(&new) = self.map.get(&id) {
            return Ok(new);
        }
        let new = dst.new_object_id();
        self.map.insert(id, new);
        let obj = self.src.get_object(id)?.clone();
        let obj = self.copy(dst, obj)?;
        dst.objects.insert(new, obj);
        Ok(new)
    }

    fn copy(&mut self, dst: &mut Document, obj: Object) -> Result<Object> {
        Ok(match obj {
            Object::Reference(id) => Object::Reference(self.copy_ref(dst, id)?),
            Object::Array(a) => Object::Array(a.into_iter().map(|o| self.copy(dst, o)).collect::<Result<_>>()?),
            Object::Dictionary(d) => Object::Dictionary(self.copy_dict(dst, d)?),
            Object::Stream(mut s) => {
                s.dict = self.copy_dict(dst, s.dict)?;
                Object::Stream(s)
            }
            o => o,
        })
    }

    fn copy_dict(&mut self, dst: &mut Document, d: Dictionary) -> Result<Dictionary> {
        let mut out = Dictionary::new();
        for (k, v) in d.into_iter() {
            // Never follow the page tree upwards.
            if k == b"Parent" {
                continue;
            }
            out.set(k, self.copy(dst, v)?);
        }
        Ok(out)
    }
}

/// The OCR result for one page, ready to be grafted.
pub struct OcrPage {
    pub page_id: ObjectId,
    pub ctm: Matrix,
    /// Tesseract's single-page text-only PDF for this page.
    pub text_doc: Document,
    /// New /Rotate value, if it should change.
    pub rotate: Option<u32>,
}

/// Appends text layers to `original` as one incremental update, recording
/// `stamp` in the document info.
pub fn graft(original: Vec<u8>, doc: Document, pages: &[OcrPage], stamp: &Stamp) -> Result<Vec<u8>> {
    let mut inc = IncrementalDocument::create_from(original, doc);
    set_stamp(&mut inc, stamp)?;

    for p in pages {
        let text_doc = &p.text_doc;
        // Each page has its own copy of the (tiny) glyphless font.
        let mut copier = ForeignCopier { src: text_doc, map: BTreeMap::new() };
        let text_page_id = *text_doc.get_pages().get(&1).ok_or_else(|| anyhow!("text layer has no page"))?;
        let text_page = text_doc.get_dictionary(text_page_id)?;

        // Tesseract's page is (image pixels * 72 / dpi) points, with the
        // image's bottom-left at the origin. Map it onto the image's unit
        // square, then to where the image is drawn on the original page.
        let mbox: Vec<f64> = text_doc
            .dereference(text_page.get(b"MediaBox")?)?
            .1
            .as_array()?
            .iter()
            .map(|o| o.as_float().map(f64::from))
            .collect::<std::result::Result<_, _>>()?;
        let [x0, y0, x1, y1]: [f64; 4] = mbox.try_into().map_err(|_| anyhow!("malformed text layer MediaBox"))?;
        let (w, h) = (x1 - x0, y1 - y0);
        let to_unit = Matrix([1.0 / w, 0.0, 0.0, 1.0 / h, -x0 / w, -y0 / h]);
        let matrix = to_unit.then(&p.ctm);

        let content = page_content(text_doc, text_page_id)?;
        let resources = text_doc.dereference(text_page.get(b"Resources")?)?.1.clone();
        let resources = copier.copy(&mut inc.new_document, resources)?;

        let mut form = Dictionary::new();
        form.set("Type", Object::Name(b"XObject".to_vec()));
        form.set("Subtype", Object::Name(b"Form".to_vec()));
        form.set("BBox", Object::Array(vec![x0.into(), y0.into(), x1.into(), y1.into()]));
        form.set("Resources", resources);
        let mut form = Stream::new(form, content);
        // Text-only content compresses well; ignore failure (stays uncompressed).
        let _ = form.compress();
        let form_id = inc.new_document.add_object(form);

        // A fixed name could collide with the page's own; ocrmypdf uses a
        // random suffix, we use the object number, which is unique in the file.
        let name = format!("OCR{}", form_id.0);
        inc.add_xobject(p.page_id, name.as_bytes(), form_id)?;

        // Wrap the original content in q/Q so whatever state it leaves
        // behind (it may be unbalanced) doesn't affect our layer.
        let m = matrix.0;
        let ours = format!(
            "Q q {} {} {} {} {} {} cm /{name} Do Q\n",
            fmt_num(m[0]),
            fmt_num(m[1]),
            fmt_num(m[2]),
            fmt_num(m[3]),
            fmt_num(m[4]),
            fmt_num(m[5])
        );
        let pre_id = inc.new_document.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
        let post_id = inc.new_document.add_object(Stream::new(Dictionary::new(), ours.into_bytes()));

        inc.opt_clone_object_to_new_document(p.page_id)?;
        let original_contents = inc.get_prev_documents().get_page_contents(p.page_id);
        let page = inc.new_document.get_object_mut(p.page_id)?.as_dict_mut()?;
        let mut contents = vec![Object::Reference(pre_id)];
        contents.extend(original_contents.into_iter().map(Object::Reference));
        contents.push(Object::Reference(post_id));
        page.set("Contents", Object::Array(contents));
        if let Some(rot) = p.rotate {
            page.set("Rotate", Object::Integer(rot as i64));
        }
    }

    let mut out = Vec::new();
    inc.save_to(&mut out).context("writing incremental update")?;
    Ok(out)
}

/// Adds the stamp to the document info, creating it if needed.
fn set_stamp(inc: &mut IncrementalDocument, stamp: &Stamp) -> Result<()> {
    let value = Object::Dictionary(stamp.to_dict());
    // The new trailer starts as a copy of the previous one.
    match inc.new_document.trailer.get(b"Info").ok().cloned() {
        Some(Object::Reference(id)) => {
            inc.opt_clone_object_to_new_document(id)?;
            inc.new_document.get_object_mut(id)?.as_dict_mut()?.set(INFO_KEY, value);
        }
        Some(Object::Dictionary(mut d)) => {
            d.set(INFO_KEY, value);
            inc.new_document.trailer.set("Info", d);
        }
        _ => {
            let mut d = Dictionary::new();
            d.set(INFO_KEY, value);
            let id = inc.new_document.add_object(d);
            inc.new_document.trailer.set("Info", Object::Reference(id));
        }
    }
    Ok(())
}

/// Formats a number compactly for content streams (no exponent notation).
fn fmt_num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// The page's current /Rotate, following inheritance.
pub fn current_rotation(doc: &Document, page_id: ObjectId) -> u32 {
    let mut id = page_id;
    for _ in 0..64 {
        let Ok(dict) = doc.get_dictionary(id) else { break };
        if let Ok(r) = dict.get(b"Rotate").and_then(|o| doc.dereference(o)).and_then(|(_, o)| o.as_i64()) {
            return r.rem_euclid(360) as u32;
        }
        match dict.get(b"Parent").and_then(Object::as_reference) {
            Ok(parent) => id = parent,
            Err(_) => break,
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_upright_image() {
        let ctm = Matrix([583.2, 0.0, 0.0, 823.68, 0.0, 0.0]);
        assert_eq!(page_rotation(&ctm, 0), 0);
        assert_eq!(page_rotation(&ctm, 90), 90);
        assert_eq!(page_rotation(&ctm, 180), 180);
        assert_eq!(page_rotation(&ctm, 270), 270);
    }

    #[test]
    fn rotation_image_drawn_rotated() {
        // Image drawn rotated 90° clockwise onto the page: its x axis points
        // down, its y axis points right. Already upright on the image means
        // the text's up points right on the page, so the page needs 270° CW...
        // i.e. rotating right->up is counter-clockwise 90° = clockwise 270°.
        let ctm = Matrix([0.0, -500.0, 800.0, 0.0, 0.0, 500.0]);
        assert_eq!(page_rotation(&ctm, 0), 270);
    }

    #[test]
    fn matrix_then() {
        let scale = Matrix([2.0, 0.0, 0.0, 3.0, 0.0, 0.0]);
        let translate = Matrix([1.0, 0.0, 0.0, 1.0, 10.0, 20.0]);
        assert_eq!(scale.then(&translate).0, [2.0, 0.0, 0.0, 3.0, 10.0, 20.0]);
        assert_eq!(translate.then(&scale).0, [2.0, 0.0, 0.0, 3.0, 20.0, 60.0]);
    }

    #[test]
    fn normalize_indented_endstream() {
        let input = b"stream\r\n\tq Q\r\n\tendstream\r\nendobj endstream x\n endstream";
        let out = normalize_for_parse(input);
        assert_eq!(out.len(), input.len());
        assert_eq!(&out[..], &b"stream\r\n\tq Q\r\nendstream \r\nendobj endstream x\nendstream "[..]);
    }

    /// A one-page PDF whose content is `content`, with a 200x200 gray image /Im0.
    fn doc_with_content(content: &[u8]) -> (Document, ObjectId) {
        use lopdf::dictionary;
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let img = Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 200, "Height" => 200,
            "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 },
            vec![255; 200 * 200],
        );
        let img_id = doc.add_object(img);
        let content_id = doc.add_object(Stream::new(Dictionary::new(), content.to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
            "MediaBox" => vec![0.into(), 0.into(), 144.into(), 144.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => img_id } },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        (doc, page_id)
    }

    #[test]
    fn classify_single_image() {
        let (doc, page) = doc_with_content(b"q 144 0 0 144 0 0 cm /Im0 Do Q");
        let PageKind::Image(p) = classify_page(&doc, page, false) else { panic!("not an image page") };
        // 200 px over 2 inches.
        assert_eq!(p.dpi, 100);
        assert_eq!(p.ctm, Matrix([144.0, 0.0, 0.0, 144.0, 0.0, 0.0]));
    }

    #[test]
    fn page_text_separates_runs() {
        use lopdf::dictionary;
        let (mut doc, page) = doc_with_content(
            b"BT /F1 12 Tf 10 700 Td (Beleg 0099184) Tj 100 0 Td (01.04.2025) Tj ET BT /F1 12 Tf 10 680 Td [(Total) -400 (160)] TJ ET",
        );
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let resources = doc.get_dictionary_mut(page).unwrap().get_mut(b"Resources").unwrap().as_dict_mut().unwrap();
        resources.set("Font", dictionary! { "F1" => font });
        assert_eq!(page_text(&doc, page).unwrap(), "Beleg 0099184 01.04.2025\nTotal 160\n");

        // One text object for the whole page, lines placed with Td and Tm.
        let (mut doc, page) = doc_with_content(
            b"BT /F1 12 Tf 10 700 Td (A) Tj 0 -20 Td (B) Tj 1 0 0 1 10 600 Tm (C) Tj 1 0 0 1 90 600 Tm (D) Tj ET",
        );
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let resources = doc.get_dictionary_mut(page).unwrap().get_mut(b"Resources").unwrap().as_dict_mut().unwrap();
        resources.set("Font", dictionary! { "F1" => font });
        assert_eq!(page_text(&doc, page).unwrap(), "A\nB\nC D\n");
    }

    #[test]
    fn page_text_follows_forms() {
        use lopdf::dictionary;
        let (mut doc, page) = doc_with_content(b"q /Im0 Do Q /Fm0 Do");
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            },
            b"BT /F1 12 Tf 3 Tr (Datum 2025-01-02) Tj ET".to_vec(),
        ));
        let resources = doc.get_dictionary_mut(page).unwrap().get_mut(b"Resources").unwrap().as_dict_mut().unwrap();
        resources.get_mut(b"XObject").unwrap().as_dict_mut().unwrap().set("Fm0", form);
        assert_eq!(page_text(&doc, page).unwrap(), "Datum 2025-01-02\n");
    }

    #[test]
    fn classify_existing_text() {
        let (doc, page) = doc_with_content(b"q 144 0 0 144 0 0 cm /Im0 Do Q BT /F1 12 Tf 3 Tr 10 10 Td (x) Tj ET");
        assert!(matches!(classify_page(&doc, page, false), PageKind::Skip(Skip::HasText)));
        assert!(matches!(classify_page(&doc, page, true), PageKind::Image(_)));
        let (doc, page) = doc_with_content(b"0 0 10 10 re f q 144 0 0 144 0 0 cm /Im0 Do Q");
        assert!(matches!(classify_page(&doc, page, true), PageKind::Skip(Skip::NotSingleImage(_))));
    }

    #[test]
    fn number_format() {
        assert_eq!(fmt_num(1.0), "1");
        assert_eq!(fmt_num(0.123456789), "0.123457");
        assert_eq!(fmt_num(-0.0000001), "0");
    }
}
