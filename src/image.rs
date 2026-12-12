//! Decoding of PDF image XObjects into 8-bit grayscale for Tesseract.
//!
//! We decode in Rust rather than through leptonica so the static build needs
//! no libjpeg/libtiff, and so we can handle PDF-specific details (CCITT
//! parameters, /Decode arrays, JBIG2 globals) ourselves. Tesseract binarizes
//! internally, so grayscale loses nothing for OCR and uses a third of the
//! memory of RGB.

use anyhow::{Context, Result, anyhow, bail};
use lopdf::{Dictionary, Document, Object, Stream};

use crate::tess::Image;

/// Refuse images above this size, to bound memory use on a 4 GB NAS.
/// 100 Mpx is A3 at 1200 dpi, far above any sensible scan.
const MAX_PIXELS: u64 = 100_000_000;

/// The image's encoding, which determines whether we can decode it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Raw,
    Dct,
    Ccitt,
    Jbig2,
}

/// Everything needed to decode an image, owned so it can be sent to a worker
/// thread without holding on to the document.
pub struct EncodedImage {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    /// For Raw, the fully decompressed samples; otherwise the encoded data.
    pub data: Vec<u8>,
    pub bits_per_component: u32,
    pub color: Color,
    /// Whether /Decode inverts the (first) component.
    pub inverted: bool,
    pub ccitt: Option<CcittParams>,
    pub jbig2_globals: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub enum Color {
    /// One component per pixel, or an image mask.
    Gray,
    Rgb,
    Cmyk,
    /// A palette of base colors, each `base_components` bytes.
    Indexed {
        base_components: u32,
        palette: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
pub struct CcittParams {
    k: i64,
    columns: u32,
    rows: u32,
    black_is_1: bool,
    byte_align: bool,
    end_of_line: bool,
    end_of_block: bool,
}

fn filter_names(dict: &Dictionary) -> Vec<Vec<u8>> {
    match dict.get(b"Filter") {
        Ok(Object::Name(n)) => vec![n.clone()],
        Ok(Object::Array(a)) => a.iter().filter_map(|o| o.as_name().ok().map(|n| n.to_vec())).collect(),
        _ => vec![],
    }
}

fn is_image_filter(name: &[u8]) -> bool {
    matches!(name, b"DCTDecode" | b"DCT" | b"CCITTFaxDecode" | b"CCF" | b"JBIG2Decode" | b"JPXDecode")
}

/// Largest encoded (still compressed) image we accept after undoing generic
/// filters, as a guard against decompression bombs.
const MAX_ENCODED: usize = 256 * 1024 * 1024;

/// Applies the first `n` (generic) filters of `stream`'s chain, returning the
/// data still encoded with the remaining image filter.
///
/// lopdf only decodes whole chains and doesn't know image filters, so we
/// decode a copy whose /Filter and /DecodeParms are cut to the first `n`.
fn undo_generic_filters(doc: &Document, stream: &Stream, n: usize) -> Result<Vec<u8>> {
    let filters = filter_names(&stream.dict);
    let mut pre = Stream::new(stream.dict.clone(), stream.content.clone());
    pre.dict.set("Filter", Object::Array(filters[..n].iter().map(|f| Object::Name(f.clone())).collect()));
    match stream.dict.get(b"DecodeParms").ok().map(|o| doc.dereference(o).map(|(_, o)| o)) {
        Some(Ok(Object::Array(parms))) => {
            pre.dict.set("DecodeParms", Object::Array(parms.iter().take(n).cloned().collect()));
        }
        // A single dictionary belongs to a single filter; with a chain it
        // is malformed, and the image filter is the one that has parameters.
        _ => {
            pre.dict.remove(b"DecodeParms");
        }
    }
    pre.decompressed_content_with_limit(MAX_ENCODED).context("undoing filters before the image filter")
}

fn decode_parms<'a>(doc: &'a Document, dict: &'a Dictionary) -> Option<&'a Dictionary> {
    let obj = dict.get(b"DecodeParms").ok()?;
    let obj = doc.dereference(obj).ok()?.1;
    match obj {
        Object::Dictionary(d) => Some(d),
        // With an array of filters, the image filter is last, and so are
        // its parameters.
        Object::Array(a) => doc.dereference(a.last()?).ok()?.1.as_dict().ok(),
        _ => None,
    }
}

fn get_int(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<i64> {
    doc.dereference(dict.get(key).ok()?).ok()?.1.as_i64().ok()
}

fn get_bool(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<bool> {
    doc.dereference(dict.get(key).ok()?).ok()?.1.as_bool().ok()
}

fn parse_color(doc: &Document, obj: &Object) -> Result<Color> {
    let obj = doc.dereference(obj)?.1;
    match obj {
        Object::Name(n) => match n.as_slice() {
            b"DeviceGray" | b"CalGray" | b"G" => Ok(Color::Gray),
            b"DeviceRGB" | b"CalRGB" | b"RGB" => Ok(Color::Rgb),
            b"DeviceCMYK" | b"CMYK" => Ok(Color::Cmyk),
            other => bail!("unsupported color space /{}", String::from_utf8_lossy(other)),
        },
        Object::Array(a) => {
            let family = a.first().and_then(|o| o.as_name().ok()).unwrap_or(b"");
            match family {
                b"CalGray" => Ok(Color::Gray),
                b"CalRGB" | b"Lab" => Ok(Color::Rgb),
                b"ICCBased" => {
                    let stream =
                        doc.dereference(a.get(1).ok_or_else(|| anyhow!("ICCBased without stream"))?)?.1.as_stream()?;
                    match get_int(doc, &stream.dict, b"N") {
                        Some(1) => Ok(Color::Gray),
                        Some(3) => Ok(Color::Rgb),
                        Some(4) => Ok(Color::Cmyk),
                        n => bail!("unsupported ICCBased component count {n:?}"),
                    }
                }
                b"Indexed" | b"I" => {
                    let base = parse_color(doc, a.get(1).ok_or_else(|| anyhow!("Indexed without base"))?)?;
                    let base_components = match base {
                        Color::Gray => 1,
                        Color::Rgb => 3,
                        Color::Cmyk => 4,
                        Color::Indexed { .. } => bail!("nested Indexed color space"),
                    };
                    let lookup = doc.dereference(a.get(3).ok_or_else(|| anyhow!("Indexed without lookup"))?)?.1;
                    let palette = match lookup {
                        Object::String(s, _) => s.clone(),
                        Object::Stream(s) => s.decompressed_content()?,
                        _ => bail!("invalid Indexed lookup table"),
                    };
                    Ok(Color::Indexed { base_components, palette })
                }
                // Separation/DeviceN: treat the single tint as gray. Tints are
                // "amount of ink", so they read inverted, handled by the caller.
                other => bail!("unsupported color space /{}", String::from_utf8_lossy(other)),
            }
        }
        _ => bail!("invalid color space"),
    }
}

impl EncodedImage {
    /// A one-line description for logs, e.g. "DCT 2432x3431 8-bit RGB".
    pub fn describe(&self) -> String {
        let color = match &self.color {
            Color::Gray => "gray".to_owned(),
            Color::Rgb => "RGB".to_owned(),
            Color::Cmyk => "CMYK".to_owned(),
            Color::Indexed { base_components, .. } => format!("indexed ({base_components} components)"),
        };
        let inverted = if self.inverted { ", inverted" } else { "" };
        format!("{:?} {}x{} {}-bit {color}{inverted}", self.codec, self.width, self.height, self.bits_per_component)
    }

    /// Extracts an image XObject. Returns an error describing why the image
    /// cannot be used (the page is then left without OCR).
    pub fn from_stream(doc: &Document, stream: &Stream) -> Result<Self> {
        let dict = &stream.dict;
        let width = get_int(doc, dict, b"Width").context("image without /Width")? as u32;
        let height = get_int(doc, dict, b"Height").context("image without /Height")? as u32;
        if width == 0 || height == 0 || width as u64 * height as u64 > MAX_PIXELS {
            bail!("image size {width}x{height} out of range");
        }
        let is_mask = get_bool(doc, dict, b"ImageMask").unwrap_or(false);

        let filters = filter_names(dict);
        let codec = match filters.last().map(Vec::as_slice) {
            Some(b"DCTDecode" | b"DCT") => Codec::Dct,
            Some(b"CCITTFaxDecode" | b"CCF") => Codec::Ccitt,
            Some(b"JBIG2Decode") => Codec::Jbig2,
            Some(b"JPXDecode") => bail!("JPEG 2000 images are not supported"),
            _ => Codec::Raw,
        };
        if codec != Codec::Raw && filters[..filters.len() - 1].iter().any(|f| is_image_filter(f)) {
            bail!("image filter chains with several image filters are not supported");
        }

        let (color, bits_per_component) = if is_mask || matches!(codec, Codec::Ccitt | Codec::Jbig2) {
            (Color::Gray, 1)
        } else {
            let cs = dict.get(b"ColorSpace").map_err(|_| anyhow!("image without /ColorSpace"))?;
            let bpc = get_int(doc, dict, b"BitsPerComponent").unwrap_or(8) as u32;
            (parse_color(doc, cs)?, bpc)
        };

        // An image mask paints where samples are 0 by default; we treat
        // painted as black, which matches non-mask 1-bit gray (0 = black).
        let inverted = match doc.dereference(dict.get(b"Decode").unwrap_or(&Object::Null)).map(|o| o.1) {
            Ok(Object::Array(a)) if a.len() >= 2 => {
                let lo = a[0].as_float().unwrap_or(0.0);
                let hi = a[1].as_float().unwrap_or(1.0);
                lo > hi
            }
            _ => false,
        };

        let parms = decode_parms(doc, dict);
        let ccitt = (codec == Codec::Ccitt).then(|| {
            let int = |k: &[u8], d: i64| parms.and_then(|p| get_int(doc, p, k)).unwrap_or(d);
            let flag = |k: &[u8], d: bool| parms.and_then(|p| get_bool(doc, p, k)).unwrap_or(d);
            CcittParams {
                k: int(b"K", 0),
                columns: int(b"Columns", 1728) as u32,
                rows: int(b"Rows", 0) as u32,
                black_is_1: flag(b"BlackIs1", false),
                byte_align: flag(b"EncodedByteAlign", false),
                end_of_line: flag(b"EndOfLine", false),
                end_of_block: flag(b"EndOfBlock", true),
            }
        });
        let jbig2_globals = match (codec, parms.and_then(|p| p.get(b"JBIG2Globals").ok())) {
            (Codec::Jbig2, Some(g)) => Some(doc.dereference(g)?.1.as_stream()?.decompressed_content()?),
            _ => None,
        };

        let data = match codec {
            // Bound decompression by the expected sample size (plus slack for
            // row padding), so a decompression bomb fails instead of eating RAM.
            Codec::Raw => {
                let comps = match &color {
                    Color::Gray | Color::Indexed { .. } => 1,
                    Color::Rgb => 3,
                    Color::Cmyk => 4,
                } as u64;
                let row = (width as u64 * comps * bits_per_component as u64).div_ceil(8);
                stream.decompressed_content_with_limit((row * height as u64 + 4096) as usize)?
            }
            // E.g. Ghostscript writes JPEGs as [/FlateDecode /DCTDecode].
            _ if filters.len() > 1 => undo_generic_filters(doc, stream, filters.len() - 1)?,
            _ => stream.content.clone(),
        };

        Ok(EncodedImage { codec, width, height, data, bits_per_component, color, inverted, ccitt, jbig2_globals })
    }

    /// Decodes into 8-bit grayscale, 0 = black.
    pub fn decode(&self) -> Result<Image> {
        let gray = match self.codec {
            Codec::Dct => self.decode_dct()?,
            Codec::Ccitt => self.decode_ccitt()?,
            Codec::Jbig2 => self.decode_jbig2()?,
            Codec::Raw => self.decode_raw()?,
        };
        Ok(Image { width: self.width, height: self.height, bytes_per_pixel: 1, data: gray })
    }

    fn decode_dct(&self) -> Result<Vec<u8>> {
        use zune_core::bytestream::ZCursor;
        use zune_core::colorspace::ColorSpace;
        use zune_core::options::DecoderOptions;
        use zune_jpeg::JpegDecoder;

        let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
        let mut dec = JpegDecoder::new_with_options(ZCursor::new(&self.data), opts);
        let mut pixels = dec.decode().map_err(|e| anyhow!("JPEG decode failed: {e:?}"))?;
        let info = dec.info().ok_or_else(|| anyhow!("JPEG without header"))?;
        if (info.width as u32, info.height as u32) != (self.width, self.height) {
            bail!("JPEG is {}x{} but PDF says {}x{}", info.width, info.height, self.width, self.height);
        }
        let out_cs = dec.output_colorspace().unwrap_or(ColorSpace::Luma);
        if out_cs != ColorSpace::Luma {
            // Some colorspaces (e.g. CMYK) can't be converted to Luma by the
            // decoder; fall back to averaging whatever we got.
            pixels =
                to_gray(&pixels, out_cs.num_components(), out_cs == ColorSpace::CMYK || out_cs == ColorSpace::YCCK);
        }
        if self.inverted {
            pixels.iter_mut().for_each(|p| *p = 255 - *p);
        }
        Ok(pixels)
    }

    /// Converts bilevel "is black" flags to gray, honoring /Decode.
    ///
    /// The filters output 0 for black (CCITT with BlackIs1 false, JBIG2 per
    /// the PDF spec), which DeviceGray and image masks both show as black.
    /// /Decode [1 0] inverts that.
    fn bilevel_gray(&self, black: bool) -> u8 {
        if black ^ self.inverted { 0 } else { 255 }
    }

    fn decode_ccitt(&self) -> Result<Vec<u8>> {
        use hayro_ccitt::{DecodeSettings, Decoder, EncodingMode};

        let p = self.ccitt.as_ref().expect("CCITT params");
        struct Rows<'a> {
            img: &'a EncodedImage,
            out: Vec<u8>,
            width: usize,
            // BlackIs1 flips which sample value the fax "black" becomes.
            black_is_1: bool,
        }
        impl Decoder for Rows<'_> {
            fn push_row(&mut self, changes: &[u32]) {
                let (white, black) = (self.img.bilevel_gray(self.black_is_1), self.img.bilevel_gray(!self.black_is_1));
                let start = self.out.len();
                self.out.resize(start + self.width, white);
                let row = &mut self.out[start..];
                // Changes alternate white->black->white, starting from white.
                for pair in changes.chunks(2) {
                    let from = (pair[0] as usize).min(self.width);
                    let to = pair.get(1).map_or(self.width, |&x| (x as usize).min(self.width));
                    row[from..to].fill(black);
                }
            }
        }
        let settings = DecodeSettings {
            columns: p.columns,
            rows: if p.rows > 0 { p.rows } else { self.height },
            end_of_block: p.end_of_block,
            end_of_line: p.end_of_line,
            rows_are_byte_aligned: p.byte_align,
            encoding: match p.k {
                k if k < 0 => EncodingMode::Group4,
                0 => EncodingMode::Group3_1D,
                _ => EncodingMode::Group3_2D,
            },
            strict: false,
            cancel: None,
        };
        let mut rows = Rows { img: self, out: Vec::new(), width: p.columns as usize, black_is_1: p.black_is_1 };
        hayro_ccitt::decode(&self.data, &mut rows, &settings).map_err(|e| anyhow!("CCITT decode failed: {e:?}"))?;
        fit_rows(rows.out, p.columns, self.width, self.height)
    }

    fn decode_jbig2(&self) -> Result<Vec<u8>> {
        use hayro_jbig2::{DecodeSettings, Globals, Page};

        let settings = DecodeSettings::default();
        let globals = match &self.jbig2_globals {
            Some(g) => Some(Globals::new(g, &settings).map_err(|e| anyhow!("JBIG2 globals: {e:?}"))?),
            None => None,
        };
        let page = Page::new_embedded(&self.data, globals.as_ref(), &settings).map_err(|e| anyhow!("JBIG2: {e:?}"))?;
        let bitmap = page.decode().map_err(|e| anyhow!("JBIG2 decode failed: {e:?}"))?;
        // data_u8 is already black = 0, white = 255.
        let mut out = bitmap.data_u8().map_err(|e| anyhow!("JBIG2: {e:?}"))?;
        if self.inverted {
            out.iter_mut().for_each(|p| *p = 255 - *p);
        }
        fit_rows(out, bitmap.width(), self.width, self.height)
    }

    fn decode_raw(&self) -> Result<Vec<u8>> {
        let comps = match &self.color {
            Color::Gray | Color::Indexed { .. } => 1,
            Color::Rgb => 3,
            Color::Cmyk => 4,
        };
        let bpc = self.bits_per_component;
        if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
            bail!("unsupported BitsPerComponent {bpc}");
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let row_bytes = (w * comps * bpc as usize).div_ceil(8);
        if self.data.len() < row_bytes * h {
            bail!("image data too short: {} < {}", self.data.len(), row_bytes * h);
        }
        let max = (1u32 << bpc.min(8)) - 1;
        // Unpack samples to 8 bits (16-bit samples keep their high byte).
        let mut samples = Vec::with_capacity(w * h * comps);
        for row in self.data.chunks_exact(row_bytes).take(h) {
            for i in 0..w * comps {
                let v = match bpc {
                    16 => row[i * 2] as u32,
                    8 => row[i] as u32,
                    _ => {
                        let bit = i * bpc as usize;
                        ((row[bit / 8] >> (8 - bpc as usize - bit % 8)) as u32) & max
                    }
                };
                samples.push(v);
            }
        }
        let scale = |v: u32| if bpc >= 8 { v as u8 } else { (v * 255 / max) as u8 };

        let mut gray = match &self.color {
            Color::Gray => samples.into_iter().map(scale).collect(),
            Color::Rgb => to_gray(&samples.into_iter().map(scale).collect::<Vec<_>>(), 3, false),
            Color::Cmyk => to_gray(&samples.into_iter().map(scale).collect::<Vec<_>>(), 4, true),
            Color::Indexed { base_components, palette } => {
                let n = *base_components as usize;
                let mut expanded = Vec::with_capacity(w * h * n);
                for idx in samples {
                    let off = idx as usize * n;
                    match palette.get(off..off + n) {
                        Some(c) => expanded.extend_from_slice(c),
                        None => expanded.extend(std::iter::repeat_n(0u8, n)),
                    }
                }
                to_gray(&expanded, n, n == 4)
            }
        };
        // For Indexed, /Decode remaps indexes, which we don't support; it's
        // only meaningful for gray-ish images anyway.
        if self.inverted && !matches!(self.color, Color::Indexed { .. }) {
            gray.iter_mut().for_each(|p| *p = 255 - *p);
        }
        Ok(gray)
    }
}

/// Crops or pads (with white) decoded bilevel rows to the size the PDF claims.
fn fit_rows(data: Vec<u8>, src_width: u32, width: u32, height: u32) -> Result<Vec<u8>> {
    let (sw, w, h) = (src_width as usize, width as usize, height as usize);
    if sw == w && data.len() == w * h {
        return Ok(data);
    }
    if sw == 0 || data.is_empty() {
        bail!("decoded image is empty");
    }
    let mut out = vec![255u8; w * h];
    for (dst, src) in out.chunks_exact_mut(w).zip(data.chunks_exact(sw)) {
        let n = w.min(sw);
        dst[..n].copy_from_slice(&src[..n]);
    }
    Ok(out)
}

/// Converts interleaved color samples to gray (Rec. 601 luma for RGB).
fn to_gray(data: &[u8], comps: usize, cmyk: bool) -> Vec<u8> {
    data.chunks_exact(comps)
        .map(|c| match (comps, cmyk) {
            (1, _) => c[0],
            (4, true) => {
                // Naive CMYK -> RGB without color management; fine for OCR.
                let k = c[3] as u32;
                let ch = |x: u8| (255 - x as u32) * (255 - k) / 255;
                ((ch(c[0]) * 299 + ch(c[1]) * 587 + ch(c[2]) * 114) / 1000) as u8
            }
            _ => ((c[0] as u32 * 299 + c[1] as u32 * 587 + c[2] as u32 * 114) / 1000) as u8,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    #[test]
    fn generic_filters_before_image_filter() {
        let doc = Document::new();
        let stream = Stream::new(
            dictionary! {
                "Filter" => vec![Object::Name(b"ASCIIHexDecode".to_vec()), Object::Name(b"DCTDecode".to_vec())],
                "DecodeParms" => vec![Object::Null, Object::Null],
            },
            b"616263>".to_vec(),
        );
        assert_eq!(undo_generic_filters(&doc, &stream, 1).unwrap(), b"abc");
    }
}
