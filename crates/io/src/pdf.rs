//! Minimal PDF writer: one page per document page, vector paths with
//! uniform fills (RGB or CMYK), axial/radial shadings for fountain fills,
//! outlines with width, caps, joins and dashes, bitmaps as images,
//! uniform transparency via ExtGState, and text as text with embedded
//! subset fonts (see `pdf_fonts.rs`). Written by hand; fonts are subset
//! with the `subsetter` crate.

use std::fmt::Write as _;
use tracedraw_core::{
    document::{Shape, ShapeKind},
    geometry::{Affine, PathEl, Rect},
    Color, Document, Fill, FountainKind, LineCap, LineJoin,
};

const MM_PT: f64 = 72.0 / 25.4;

#[path = "pdf_fonts.rs"]
mod fonts;
pub use fonts::{base14_name, font_licence, licence_of, win_ansi, FontLicence, PdfText};

/// PDF/X conformance level of the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PdfStandard {
    /// Plain PDF 1.4.
    #[default]
    None,
    /// PDF/X-1a:2003: CMYK and gray only, no transparency, output intent.
    X1a,
    /// PDF/X-3:2003: like X-1a but RGB allowed under the output intent.
    X3,
    /// PDF/X-4: transparency allowed (PDF 1.6).
    X4,
}

impl PdfStandard {
    pub fn name(self) -> &'static str {
        match self {
            PdfStandard::None => "PDF",
            PdfStandard::X1a => "PDF/X-1a:2003",
            PdfStandard::X3 => "PDF/X-3:2003",
            PdfStandard::X4 => "PDF/X-4",
        }
    }
    fn version(self) -> &'static str {
        match self {
            PdfStandard::X4 => "1.6",
            _ => "1.4",
        }
    }
    /// Every colour must be CMYK or gray.
    fn cmyk_only(self) -> bool {
        self == PdfStandard::X1a
    }
    /// Transparency has to be flattened.
    fn flatten(self) -> bool {
        matches!(self, PdfStandard::X1a | PdfStandard::X3)
    }
}

/// How bitmaps and page content go into the file (#550): pictures
/// above a resolution are downsampled to it, colour and gray ones can be
/// JPEG compressed, and the pages' text and line art compressed or not.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfImages {
    /// Downsample colour, gray and black-and-white pictures to these
    /// resolutions (dots per inch, as placed) when they have more;
    /// `None` keeps every pixel.
    pub color_dpi: Option<f64>,
    pub gray_dpi: Option<f64>,
    pub mono_dpi: Option<f64>,
    /// JPEG for colour and gray pictures (lossy), else ZIP (lossless).
    /// Black-and-white pictures, transparency masks and PDF/X-1a files
    /// stay ZIP.
    pub jpeg: bool,
    /// JPEG quality, 1 to 100.
    pub jpeg_quality: u8,
    /// Compress the pages' text and line art.
    pub compress_content: bool,
}

impl Default for PdfImages {
    fn default() -> Self {
        PdfImages {
            color_dpi: None,
            gray_dpi: None,
            mono_dpi: None,
            jpeg: false,
            jpeg_quality: 85,
            compress_content: true,
        }
    }
}

/// What a picture holds, for its resolution and how it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageKind {
    Color,
    Gray,
    Mono,
}

fn image_kind(rgb: &[u8]) -> ImageKind {
    let mut mono = true;
    for px in rgb.chunks_exact(3) {
        if px[0] != px[1] || px[1] != px[2] {
            return ImageKind::Color;
        }
        if px[0] != 0 && px[0] != 255 {
            mono = false;
        }
    }
    if mono {
        ImageKind::Mono
    } else {
        ImageKind::Gray
    }
}

/// True when `b` and `area` share no point. Bounds that are not finite
/// count as reaching it.
fn misses(b: Rect, area: Rect) -> bool {
    [b.x0, b.y0, b.x1, b.y1].iter().all(|v| v.is_finite())
        && (b.x1 < area.x0 || b.x0 > area.x1 || b.y1 < area.y0 || b.y0 > area.y1)
}

/// `data` (`channels` bytes a pixel, `w` x `h`) resized to `nw` x `nh`.
fn resample(data: &[u8], channels: u8, w: u32, h: u32, nw: u32, nh: u32) -> Option<Vec<u8>> {
    use image::imageops::{resize, FilterType};
    let out = match channels {
        1 => resize(
            &image::GrayImage::from_raw(w, h, data.to_vec())?,
            nw,
            nh,
            FilterType::Triangle,
        )
        .into_raw(),
        3 => resize(
            &image::RgbImage::from_raw(w, h, data.to_vec())?,
            nw,
            nh,
            FilterType::Triangle,
        )
        .into_raw(),
        // CMYK: each ink on its own.
        4 => {
            let planes = (0..4)
                .map(|c| {
                    let plane: Vec<u8> = data.iter().skip(c).step_by(4).copied().collect();
                    resample(&plane, 1, w, h, nw, nh)
                })
                .collect::<Option<Vec<_>>>()?;
            (0..(nw * nh) as usize)
                .flat_map(|i| planes.iter().map(move |p| p[i]))
                .collect()
        }
        _ => return None,
    };
    Some(out)
}

/// `data` as a JPEG file (gray with one channel, else RGB).
fn jpeg_bytes(data: &[u8], channels: u8, w: u32, h: u32, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    let color = if channels == 1 {
        image::ExtendedColorType::L8
    } else {
        image::ExtendedColorType::Rgb8
    };
    enc.encode(data, w, h, color).ok()?;
    Some(out)
}

/// Options for `document_to_pdf_with`.
#[derive(Debug, Clone, Default)]
pub struct PdfOptions {
    pub standard: PdfStandard,
    /// Use CMYK for process colours in a plain PDF, keeping transparency
    /// and spot inks.
    pub cmyk: bool,
    /// ICC profile embedded as the output intent's destination profile
    /// (a CMYK press profile for X-1a). Without one, the CMYK profile the
    /// drawing carries is embedded; without either, a registered
    /// characterisation name is used instead.
    pub output_profile: Option<Vec<u8>>,
    /// Output condition identifier, e.g. "FOGRA39" or "CGATS TR 001".
    /// Empty: the embedded profile's description, else "CGATS TR 001".
    pub output_condition: String,
    /// Bleed added around every page (TrimBox = page, BleedBox = page +
    /// bleed, MediaBox = page + bleed + `marks_margin_mm`).
    pub bleed_mm: f64,
    /// Room beyond the bleed for printers' marks, in mm on every side (0
    /// for none). The page and its bleed are clipped to the BleedBox so
    /// nothing of the drawing reaches the marks.
    pub marks_margin_mm: f64,
    /// Printers' marks of each page (index as in the document), drawn on
    /// top in page coordinates: they sit outside the page, in the bleed
    /// and the marks margin.
    pub page_marks: Vec<Vec<Shape>>,
    pub title: Option<String>,
    /// Flattening resolution for X-1a/X-3 transparency.
    pub flatten_dpi: f64,
    /// Document information: author, subject and keywords.
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    /// A bookmark per page (its name) that goes to the top of the page.
    pub bookmarks: bool,
    /// Open the bookmarks panel when the file opens.
    pub show_bookmarks: bool,
    /// Password protection (AES-256). PDF/X files are never protected:
    /// the standards forbid it.
    pub security: Option<crate::pdf_crypt::Security>,
    /// Text as text with fonts, or as curves.
    pub text: PdfText,
    /// Bitmap resolution and compression (#550).
    pub images: PdfImages,
    /// A plain PDF (no standard) carries `output_profile` as its output
    /// intent, the colour space its colours are meant in (#6566). Off:
    /// a plain PDF carries no profile, as before.
    pub embed_profile: bool,
    /// Every page goes in this many times smaller (10 for 1:10), its
    /// content and boxes alike: a page over [`MAX_PAGE_PT`] opens in no
    /// viewer that keeps the limit. 1 or less: the drawing's own size.
    pub page_reduction: f64,
}

/// The largest page side PDF viewers show, in points (200 inches).
pub const MAX_PAGE_PT: f64 = 14_400.0;

/// The reduction (10, 100...) that brings every page of `doc` with
/// `edge_mm` added on each side within [`MAX_PAGE_PT`]; 1 when all fit.
pub fn page_reduction_for(doc: &Document, edge_mm: f64) -> f64 {
    let edge = if edge_mm.is_finite() {
        edge_mm.max(0.0)
    } else {
        0.0
    };
    let largest = doc
        .pages
        .iter()
        .map(|p| (p.size.width.max(p.size.height) + 2.0 * edge) * MM_PT)
        .filter(|v| v.is_finite())
        .fold(0.0, f64::max);
    let mut k = 1.0;
    while largest / k > MAX_PAGE_PT + 1e-3 && k < 1e6 {
        k *= 10.0;
    }
    k
}

/// What went into a file besides the drawing: its fonts.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PdfReport {
    /// Fonts put in the file (their PostScript names).
    pub embedded: Vec<String>,
    /// Fonts only named, for the viewer to supply.
    pub named: Vec<String>,
    /// Font families whose licence forbids embedding: their text went in
    /// as curves.
    pub restricted: Vec<String>,
}

/// The key of the registration colour's colour space among the spot inks'.
const REGISTRATION_SPACE: u32 = u32::MAX;

struct Pdf {
    objects: Vec<Vec<u8>>,
    /// Separation colour space objects, by spot ink number.
    spot_spaces: std::collections::HashMap<u32, usize>,
    cmyk_only: bool,
    allow_alpha: bool,
    /// The /Encrypt dictionary's object, once the file is protected.
    encrypt_id: Option<usize>,
    /// The fonts text uses, written at the end.
    fonts: Vec<fonts::FontSlot>,
    /// Fonts that cannot go in a given way: (data address, index, kind).
    bad_fonts: Vec<(usize, u32, fonts::SlotKind)>,
    report: PdfReport,
    images: PdfImages,
    /// Whether CMYK (process or ink) and RGB colours were painted since
    /// it was last cleared: what a transparency group holds (#6462).
    painted: std::cell::Cell<Painted>,
}

/// The colours a stretch of page content paints (#6462).
#[derive(Clone, Copy, Default)]
struct Painted {
    cmyk: bool,
    rgb: bool,
}

impl Painted {
    fn and(self, other: Painted) -> Painted {
        Painted {
            cmyk: self.cmyk || other.cmyk,
            rgb: self.rgb || other.rgb,
        }
    }
}

impl Pdf {
    /// Note the colour space a colour operator `op` paints in.
    fn note_painted(&self, op: &str) {
        let mut p = self.painted.get();
        match op.rsplit(' ').next() {
            Some("k" | "K" | "scn" | "SCN") => p.cmyk = true,
            Some("rg" | "RG") => p.rgb = true,
            _ => {}
        }
        self.painted.set(p);
    }

    /// Note a picture or a shading painted in the colour space `cs`.
    fn note_space(&self, cs: &str) {
        let mut p = self.painted.get();
        match cs {
            "/DeviceCMYK" => p.cmyk = true,
            "/DeviceRGB" => p.rgb = true,
            _ => {}
        }
        self.painted.set(p);
    }

    /// The blending space of a transparency group that painted `p`:
    /// CMYK in a CMYK file, and in a plain one when the group paints
    /// only CMYK colours and inks. A group of CMYK black blended in RGB
    /// came out of a RIP as a washed-out four-colour grey (#6462).
    fn group_space(&self, p: Painted) -> &'static str {
        if self.cmyk_only || (p.cmyk && !p.rgb) {
            "/DeviceCMYK"
        } else {
            "/DeviceRGB"
        }
    }

    fn add(&mut self, body: Vec<u8>) -> usize {
        self.objects.push(body);
        self.objects.len()
    }
    fn add_str(&mut self, s: String) -> usize {
        self.add(s.into_bytes())
    }
    /// An image with a soft mask (`alpha`, one byte per pixel) for its
    /// transparent pixels, when it has any.
    fn add_image_masked(&mut self, w: u32, h: u32, rgb: &[u8], alpha: Option<&[u8]>) -> usize {
        let smask = alpha
            .map(|a| {
                let adata = flate(a);
                let id = self.stream(
                    &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode"),
                    &adata,
                );
                format!(" /SMask {id} 0 R")
            })
            .unwrap_or_default();
        self.note_space(self.color_space());
        if self.cmyk_only {
            let cmyk = rgb_to_cmyk_bytes(rgb);
            let data = flate(&cmyk);
            return self.stream(
                &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /FlateDecode{smask}"),
                &data,
            );
        }
        if self.images.jpeg {
            if let Some(data) = jpeg_bytes(rgb, 3, w, h, self.images.jpeg_quality) {
                return self.stream(
                    &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode{smask}"),
                    &data,
                );
            }
        }
        let data = flate(rgb);
        self.stream(
            &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode{smask}"),
            &data,
        )
    }
    fn color_space(&self) -> &'static str {
        if self.cmyk_only {
            "/DeviceCMYK"
        } else {
            "/DeviceRGB"
        }
    }

    fn stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let mut v = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        v.extend_from_slice(data);
        v.extend_from_slice(b"\nendstream");
        self.add(v)
    }
    /// Protect the file: every object's strings and streams encrypted, the
    /// /Encrypt dictionary added (and named in the trailer).
    fn encrypt(&mut self, security: &crate::pdf_crypt::Security, random: crate::pdf_crypt::Random) {
        let mut enc = crate::pdf_crypt::Encryptor::new(security, random);
        for body in self.objects.iter_mut() {
            *body = enc.encrypt_object(body);
        }
        let dict = std::mem::take(&mut enc.dictionary);
        self.encrypt_id = Some(self.add_str(dict));
    }
    fn finish_with(self, version: &str, info_id: Option<usize>) -> Vec<u8> {
        use std::io::Write;
        let mut out = format!("%PDF-{version}\n").into_bytes();
        out.extend_from_slice(b"%\xE2\xE3\xCF\xD3\n");
        let mut offsets = Vec::with_capacity(self.objects.len());
        for (i, body) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        let _ = write!(
            out,
            "xref\n0 {}\n0000000000 65535 f \n",
            self.objects.len() + 1
        );
        for o in offsets {
            let _ = writeln!(out, "{o:010} 00000 n ");
        }
        let id = {
            // Two FNV-1a hashes of the body as the file identifier.
            let h1 = fnv1a(&out, 0xcbf29ce484222325);
            let h2 = fnv1a(&out, 0x84222325cbf29ce4);
            format!("<{h1:016x}{h2:016x}> <{h1:016x}{h2:016x}>")
        };
        let mut info = info_id
            .map(|i| format!(" /Info {i} 0 R"))
            .unwrap_or_default();
        if let Some(e) = self.encrypt_id {
            info.push_str(&format!(" /Encrypt {e} 0 R"));
        }
        let _ = write!(
            out,
            "trailer\n<< /Size {} /Root 1 0 R{info} /ID [{id}] >>\nstartxref\n{xref}\n%%EOF\n",
            self.objects.len() + 1
        );
        out
    }
}

fn fnv1a(data: &[u8], seed: u64) -> u64 {
    let mut h = seed;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// RGB8 samples to CMYK8 with the built-in conversion.
fn rgb_to_cmyk_bytes(rgb: &[u8]) -> Vec<u8> {
    // The inks the drawing's own RGB to CMYK conversion gives (the colour
    // profiles, else the press model), as for vector colours: the plain
    // formula put every dark into black ink alone, which prints and
    // shows much lighter than the drawing (#5540).
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let ink = |r: u8, g: u8, b: u8| -> [u8; 4] {
        match Color::rgb8(r, g, b).convert_to("CMYK") {
            Color::Cmyk { c, m, y, k } => [byte(c), byte(m), byte(y), byte(k)],
            _ => plain_cmyk(r, g, b),
        }
    };
    let pixels = rgb.len() / 3;
    let mut out = Vec::with_capacity(pixels * 4);
    if pixels <= CMYK_EXACT_PIXELS {
        let mut seen: std::collections::HashMap<[u8; 3], [u8; 4]> = std::collections::HashMap::new();
        for px in rgb.chunks_exact(3) {
            let key = [px[0], px[1], px[2]];
            let v = *seen.entry(key).or_insert_with(|| ink(px[0], px[1], px[2]));
            out.extend_from_slice(&v);
        }
        return out;
    }
    // A big picture: the conversion on a grid, each pixel blended from
    // the 8 grid points around it.
    let n = CMYK_GRID;
    let step = 255.0 / (n - 1) as f32;
    let mut grid: Vec<[f32; 4]> = Vec::with_capacity(n * n * n);
    for r in 0..n {
        for g in 0..n {
            for b in 0..n {
                let q = |i: usize| (i as f32 * step).round() as u8;
                grid.push(ink(q(r), q(g), q(b)).map(f32::from));
            }
        }
    }
    let at = |r: usize, g: usize, b: usize| grid[(r * n + g) * n + b];
    let pos = |v: u8| {
        let x = f32::from(v) / step;
        let i = (x.floor() as usize).min(n - 2);
        (i, x - i as f32)
    };
    for px in rgb.chunks_exact(3) {
        let (ri, rf) = pos(px[0]);
        let (gi, gf) = pos(px[1]);
        let (bi, bf) = pos(px[2]);
        let mut acc = [0.0f32; 4];
        for (dr, wr) in [(0, 1.0 - rf), (1, rf)] {
            for (dg, wg) in [(0, 1.0 - gf), (1, gf)] {
                for (db, wb) in [(0, 1.0 - bf), (1, bf)] {
                    let w = wr * wg * wb;
                    if w == 0.0 {
                        continue;
                    }
                    let v = at(ri + dr, gi + dg, bi + db);
                    for (a, x) in acc.iter_mut().zip(v) {
                        *a += w * x;
                    }
                }
            }
        }
        out.extend(acc.map(|v| v.round().clamp(0.0, 255.0) as u8));
    }
    out
}

/// Pictures up to this many pixels have each colour converted on its
/// own; bigger ones go through a grid ([`CMYK_GRID`] points a side).
const CMYK_EXACT_PIXELS: usize = 1 << 16;
const CMYK_GRID: usize = 33;

/// CMYK of an RGB colour by the plain formula (all the grey in black).
fn plain_cmyk(r: u8, g: u8, b: u8) -> [u8; 4] {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let k = 1.0 - r.max(g).max(b);
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    if k >= 1.0 - 1e-6 {
        [0, 0, 0, 255]
    } else {
        [
            q((1.0 - r - k) / (1.0 - k)),
            q((1.0 - g - k) / (1.0 - k)),
            q((1.0 - b - k) / (1.0 - k)),
            q(k),
        ]
    }
}

/// PDF date string for now (UTC).
fn pdf_date() -> String {
    // web_time is std's clock natively and the JavaScript clock in a browser.
    let secs = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (h, mi, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("D:{y:04}{m:02}{d:02}{h:02}{mi:02}{sec:02}Z")
}

/// A text string: a literal string for plain ASCII, otherwise UTF-16BE
/// with a byte order mark (so any script survives).
fn pdf_text_any(s: &str) -> String {
    if s.chars().all(|c| (c as u32) < 128) {
        return pdf_text(s);
    }
    let mut out = String::from("<FEFF");
    for unit in s
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .encode_utf16()
    {
        let _ = write!(out, "{unit:04X}");
    }
    out.push('>');
    out
}

fn pdf_text(s: &str) -> String {
    let esc: String = s
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '(' => "\\(".to_string(),
            ')' => "\\)".to_string(),
            '\\' => "\\\\".to_string(),
            c if (c as u32) < 128 => c.to_string(),
            c => format!("\\{:03o}", (c as u32).min(255)),
        })
        .collect();
    format!("({esc})")
}

fn f(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn color_op_in(c: Color, fill: bool, cmyk_only: bool) -> String {
    let c = if cmyk_only && !matches!(c, Color::Cmyk { .. } | Color::Gray { .. }) {
        c.convert_to("CMYK")
    } else {
        c
    };
    match c {
        // Gray as gray in every file, not only CMYK ones: written as RGB
        // it printed on all four plates (a rich gray) instead of black
        // only.
        Color::Gray { v } => {
            format!("{} {}", f(v as f64), if fill { "g" } else { "G" })
        }
        Color::Cmyk { c, m, y, k } => format!(
            "{} {} {} {} {}",
            f(c as f64),
            f(m as f64),
            f(y as f64),
            f(k as f64),
            if fill { "k" } else { "K" }
        ),
        other => {
            let [r, g, b] = other.to_rgb8();
            format!(
                "{} {} {} {}",
                f(r as f64 / 255.0),
                f(g as f64 / 255.0),
                f(b as f64 / 255.0),
                if fill { "rg" } else { "RG" }
            )
        }
    }
}

fn color_array(c: Color, cmyk_only: bool) -> String {
    if cmyk_only {
        if let Color::Cmyk { c, m, y, k } = c.convert_to("CMYK") {
            return format!(
                "[{} {} {} {}]",
                f(c as f64),
                f(m as f64),
                f(y as f64),
                f(k as f64)
            );
        }
    }
    let [r, g, b] = c.to_rgb8();
    format!(
        "[{} {} {}]",
        f(r as f64 / 255.0),
        f(g as f64 / 255.0),
        f(b as f64 / 255.0)
    )
}

struct PageWriter<'a> {
    content: String,
    pdf: &'a mut Pdf,
    shadings: Vec<(String, usize)>,
    /// The tiling patterns this page uses (resource name, object).
    patterns: Vec<(String, usize)>,
    /// Which procedural fill each tiling pattern holds (resource name,
    /// the fill's debug text), so a fill used twice is written once.
    pattern_keys: Vec<(String, String)>,
    /// Where the page's origin is in the space the shapes are written in
    /// (the bleed and the marks margin move it), in mm.
    page_origin: tracedraw_core::geometry::Point,
    gstates: Vec<(String, usize)>,
    images: Vec<(String, usize)>,
    symbols: &'a [tracedraw_core::Symbol],
    /// The drawing's spot inks, and the colour spaces this page uses.
    inks: &'a [tracedraw_core::document::Ink],
    spaces: Vec<(String, usize)>,
    /// The fonts this page uses (resource name, object).
    fonts: Vec<(String, usize)>,
    /// How text is written; `None` writes it as curves.
    text: Option<TextMode>,
    /// The page's media box (the page and its bleed) in millimetres, in
    /// the space the shapes are written in.
    media: Rect,
}

/// How a writer keeps text as text.
#[derive(Debug, Clone, Copy)]
struct TextMode {
    /// Fonts go in the file.
    embed: bool,
    /// The standard fonts go in too.
    embed_base14: bool,
}

/// A PDF name: `#xx` for bytes outside `!` to `~` and for delimiters.
fn pdf_name(s: &str) -> String {
    let mut out = String::from("/");
    for b in s.bytes() {
        if (b'!'..=b'~').contains(&b) && !b"#()<>[]{}/%".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "#{b:02X}");
        }
    }
    if out.len() == 1 {
        out.push_str("Spot");
    }
    out
}

impl PageWriter<'_> {
    /// The Separation colour space object of the drawing's spot ink
    /// `ink` (its name, its process stand-in as the alternate), made the
    /// first time; `None` for an ink the drawing does not list.
    fn spot_space(&mut self, ink: u32) -> Option<usize> {
        if let Some(id) = self.pdf.spot_spaces.get(&ink) {
            return Some(*id);
        }
        let i = self.inks.iter().find(|i| i.id == ink)?;
        let [cc, m, y, k] = i.cmyk.map(|v| f(v.clamp(0.0, 1.0) as f64));
        let id = self.pdf.add_str(format!(
            "[/Separation {} /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [{cc} {m} {y} {k}] /N 1 >>]",
            pdf_name(&i.name)
        ));
        self.pdf.spot_spaces.insert(ink, id);
        Some(id)
    }

    /// The operator setting colour `c`: a spot ink of the drawing on a
    /// Separation colour space of its own (its name, its process stand-in
    /// as the alternate), the others as before.
    fn color_op(&mut self, c: Color, fill: bool) -> String {
        if c == Color::Registration {
            // Registration colour prints on every plate: the All separation.
            let id = match self.pdf.spot_spaces.get(&REGISTRATION_SPACE) {
                Some(id) => *id,
                None => {
                    let id = self.pdf.add_str(
                        "[/Separation /All /DeviceCMYK << /FunctionType 2 /Domain [0 1] /C0 [0 0 0 0] /C1 [1 1 1 1] /N 1 >>]".into(),
                    );
                    self.pdf.spot_spaces.insert(REGISTRATION_SPACE, id);
                    id
                }
            };
            let name = "CSAll".to_string();
            if !self.spaces.iter().any(|(n, _)| *n == name) {
                self.spaces.push((name.clone(), id));
            }
            return if fill {
                format!("/{name} cs 1 scn")
            } else {
                format!("/{name} CS 1 SCN")
            };
        }
        if let Color::Spot { ink, tint, .. } = c {
            if let Some(id) = self.spot_space(ink) {
                let name = format!("CS{ink}");
                if !self.spaces.iter().any(|(n, _)| *n == name) {
                    self.spaces.push((name.clone(), id));
                }
                let t = if tint.is_finite() {
                    tint.clamp(0.0, 1.0)
                } else {
                    1.0
                };
                return if fill {
                    format!("/{name} cs {} scn", f(t as f64))
                } else {
                    format!("/{name} CS {} SCN", f(t as f64))
                };
            }
        }
        let op = color_op_in(c.process(), fill, self.pdf.cmyk_only);
        self.pdf.note_painted(&op);
        op
    }

    fn path_ops(&mut self, path: &tracedraw_core::BezPath) {
        // The current point and the start of the subpath.
        let mut cur: Option<tracedraw_core::geometry::Point> = None;
        let mut start: Option<tracedraw_core::geometry::Point> = None;
        for el in path.elements() {
            match el {
                PathEl::MoveTo(p) => {
                    cur = Some(*p);
                    start = Some(*p);
                    let _ = writeln!(self.content, "{} {} m", f(p.x * MM_PT), f(p.y * MM_PT));
                }
                PathEl::LineTo(p) => {
                    cur = Some(*p);
                    let _ = writeln!(self.content, "{} {} l", f(p.x * MM_PT), f(p.y * MM_PT));
                }
                PathEl::QuadTo(c, p) => {
                    // Raised to the cubic that is the same curve: the
                    // handles two thirds of the way to the control point.
                    let s = cur.unwrap_or(*c);
                    let c1 = s + (*c - s) * (2.0 / 3.0);
                    let c2 = *p + (*c - *p) * (2.0 / 3.0);
                    let _ = writeln!(
                        self.content,
                        "{} {} {} {} {} {} c",
                        f(c1.x * MM_PT),
                        f(c1.y * MM_PT),
                        f(c2.x * MM_PT),
                        f(c2.y * MM_PT),
                        f(p.x * MM_PT),
                        f(p.y * MM_PT)
                    );
                    cur = Some(*p);
                }
                PathEl::CurveTo(c1, c2, p) => {
                    let _ = writeln!(
                        self.content,
                        "{} {} {} {} {} {} c",
                        f(c1.x * MM_PT),
                        f(c1.y * MM_PT),
                        f(c2.x * MM_PT),
                        f(c2.y * MM_PT),
                        f(p.x * MM_PT),
                        f(p.y * MM_PT)
                    );
                    cur = Some(*p);
                }
                PathEl::ClosePath => {
                    self.content.push_str("h\n");
                    cur = start;
                }
            }
        }
    }

    /// The colour function of a fountain's shading, as the shading
    /// dictionary names it: a sampled function (type 0, a stream of
    /// [`SAMPLED_FUNCTION_SIZE`] colours) when the colours follow a hue
    /// path, a smooth transition or an acceleration, otherwise the
    /// stitching function over the stops, inline. A stepped or sharp fountain
    /// takes the stitching function too: its bands are the function's
    /// constant segments, exact where a sampled function's values would
    /// be interpolated between.
    fn fountain_function(&mut self, ft: &tracedraw_core::Fountain, cmyk: bool) -> String {
        if ft.has_blend_options() && !ft.hard_edged() {
            let id = sampled_function_in(ft, self.pdf, cmyk);
            return format!("{id} 0 R");
        }
        stitching_function_in(ft, cmyk)
    }

    /// Paint `path` (page space, mm) with `fill` spread over `bounds`:
    /// a colour, a shading for a gradient, a tiling pattern for a
    /// pattern, or the renderer's pixels clipped by the path for the
    /// rest. `nonzero` fills and clips with the non-zero rule (text,
    /// outline areas), otherwise even-odd. `object` is the object's
    /// transform (page space): a pattern set to transform with its
    /// object follows it.
    fn paint_area(
        &mut self,
        fill: &Fill,
        path: &tracedraw_core::BezPath,
        bounds: tracedraw_core::geometry::Rect,
        nonzero: bool,
        object: Affine,
    ) {
        let (fill_op, clip) = if nonzero { ("f", "W") } else { ("f*", "W*") };
        if let Fill::Pattern(p) = fill {
            if self.tiling_pattern(p, path, fill_op, object) {
                return;
            }
        }
        match fill {
            Fill::None => {}
            Fill::Solid(c) => {
                let op = self.color_op(*c, true);
                let _ = writeln!(self.content, "{op}");
                self.path_ops(path);
                let _ = writeln!(self.content, "{fill_op}");
            }
            Fill::Fountain(ft) if ft.kind != FountainKind::Shaped => {
                let cmyk = self.pdf.cmyk_only || print_colours_only(ft);
                let mut space = if cmyk { "/DeviceCMYK" } else { "/DeviceRGB" }.to_string();
                let mut func = String::new();
                // Tints of one spot ink (to white or another tint): a
                // shading on the ink's own separation, so it prints on
                // the ink's plate; it went in as its process stand-in.
                if let Some(ink) = one_spot_ink(ft) {
                    if let Some(id) = self.spot_space(ink) {
                        space = format!("{id} 0 R");
                        func = stitching_function_with(ft, &|c| format!("[{}]", f(spot_tint(c))));
                    }
                }
                if func.is_empty() {
                    func = self.fountain_function(ft, cmyk);
                }
                // A spot ink's separation counts as CMYK, its alternate.
                self.pdf.note_space(if cmyk || !space.starts_with('/') {
                    "/DeviceCMYK"
                } else {
                    "/DeviceRGB"
                });
                // Nodes placed freely (Interactive Fill): a unit shading
                // drawn through the fill's own frame.
                if let Some(frame) = ft.frame(bounds) {
                    let m = frame.as_coeffs();
                    let shading = if ft.kind == FountainKind::Radial {
                        format!(
                            "<< /ShadingType 3 /ColorSpace {} /Coords [0 0 0 0 0 1] /Function {} /Extend [true true] >>",
                            space, func
                        )
                    } else {
                        format!(
                            "<< /ShadingType 2 /ColorSpace {} /Coords [0 0 1 0] /Function {} /Extend [true true] >>",
                            space, func
                        )
                    };
                    let name = format!("Sh{}", self.shadings.len());
                    let id = self.pdf.add_str(shading);
                    self.shadings.push((name.clone(), id));
                    self.content.push_str("q\n");
                    self.path_ops(path);
                    let _ = writeln!(
                        self.content,
                        "{clip} n {} {} {} {} {} {} cm /{name} sh\nQ",
                        f(m[0] * MM_PT),
                        f(m[1] * MM_PT),
                        f(m[2] * MM_PT),
                        f(m[3] * MM_PT),
                        f(m[4] * MM_PT),
                        f(m[5] * MM_PT)
                    );
                    return;
                }
                let shading = match ft.kind {
                    FountainKind::Radial => {
                        let c = bounds.center();
                        let cx = (c.x + ft.offset.x * bounds.width() / 2.0) * MM_PT;
                        let cy = (c.y + ft.offset.y * bounds.height() / 2.0) * MM_PT;
                        let r = bounds.width().max(bounds.height()) / 2.0
                            * std::f64::consts::SQRT_2
                            * MM_PT;
                        format!(
                            "<< /ShadingType 3 /ColorSpace {} /Coords [{} {} 0 {} {} {}] /Function {} /Extend [true true] >>",
                            space, f(cx), f(cy), f(cx), f(cy), f(r), func
                        )
                    }
                    // Conical and square fountains have no PDF shading type;
                    // they are approximated by a linear axis at the same angle.
                    _ => {
                        let a = ft.angle.to_radians();
                        let c = bounds.center();
                        let half = (bounds.width() * a.cos().abs()
                            + bounds.height() * a.sin().abs())
                            / 2.0;
                        let (x0, y0) = (
                            (c.x - half * a.cos()) * MM_PT,
                            (c.y - half * a.sin()) * MM_PT,
                        );
                        let (x1, y1) = (
                            (c.x + half * a.cos()) * MM_PT,
                            (c.y + half * a.sin()) * MM_PT,
                        );
                        format!(
                            "<< /ShadingType 2 /ColorSpace {} /Coords [{} {} {} {}] /Function {} /Extend [true true] >>",
                            space, f(x0), f(y0), f(x1), f(y1), func
                        )
                    }
                };
                let name = format!("Sh{}", self.shadings.len());
                let id = self.pdf.add_str(shading);
                self.shadings.push((name.clone(), id));
                self.content.push_str("q\n");
                self.path_ops(path);
                let _ = writeln!(self.content, "{clip} n /{name} sh\nQ");
            }
            // A procedural fill: a tiling pattern holding the tile's paths
            // (and its background), the same vectors the screen draws.
            Fill::Procedural(p) => {
                let Some(name) = self.procedural_pattern(p) else {
                    let op = self.color_op(p.foreground, true);
                    let _ = writeln!(self.content, "{op}");
                    self.path_ops(path);
                    let _ = writeln!(self.content, "{fill_op}");
                    return;
                };
                self.content.push_str("q\n/Pattern cs /");
                self.content.push_str(&name);
                self.content.push_str(" scn\n");
                self.path_ops(path);
                let _ = writeln!(self.content, "{fill_op}\nQ");
            }
            // Patterns, textures, meshes and shaped gradients are
            // rasterised into an image clipped by the path; the renderer
            // produces the same pixels as the screen.
            Fill::Fountain(_) | Fill::Pattern(_) | Fill::Texture(_) | Fill::Mesh(_) => {
                // A shaped gradient covers the bounds of the path it follows.
                let bounds = if matches!(fill, Fill::Fountain(_)) {
                    use tracedraw_core::geometry::Shape as _;
                    path.bounding_box()
                } else {
                    bounds
                };
                if let Some((png, w, h)) = rasterise_fill(fill, path, bounds) {
                    if let Some((rgb, alpha)) = decode_png_rgb_alpha(&png) {
                        let name = format!("Im{}", self.images.len());
                        // A mesh keeps its nodes' own transparency
                        // (#2789, #2154) as the picture's soft mask.
                        let alpha = alpha.filter(|_| {
                            matches!(fill, Fill::Mesh(m) if m.nodes.iter().any(|n| n.alpha < 1.0))
                        });
                        let id = self.pdf.add_image_masked(w, h, &rgb, alpha.as_deref());
                        self.images.push((name.clone(), id));
                        self.content.push_str("q\n");
                        self.path_ops(path);
                        let _ = writeln!(
                            self.content,
                            "{clip} n {} 0 0 {} {} {} cm /{name} Do\nQ",
                            f(bounds.width() * MM_PT),
                            f(bounds.height() * MM_PT),
                            f(bounds.x0 * MM_PT),
                            f(bounds.y0 * MM_PT)
                        );
                    }
                } else {
                    let op = self.color_op(fill.preview_color().unwrap_or(Color::BLACK), true);
                    let _ = writeln!(self.content, "{op}");
                    self.path_ops(path);
                    let _ = writeln!(self.content, "{fill_op}");
                }
            }
        }
    }

    /// A pattern fill as a PDF tiling pattern: the block of tiles that
    /// repeats (one tile, or the mirrored and shifted tiles of the
    /// placement) is one image drawn over the pattern's unit cell, and
    /// the pattern's `/Matrix` carries the placement (tile size, offset,
    /// rotation, skew, the row or column lean) into the page, from the
    /// page origin, or from the object when the pattern transforms with
    /// it. False when the pattern could not be rasterised.
    fn tiling_pattern(
        &mut self,
        p: &tracedraw_core::Pattern,
        path: &tracedraw_core::BezPath,
        fill_op: &str,
        object: Affine,
    ) -> bool {
        let Some((pm, unit_to_page)) = tracedraw_render::render_pattern_cell(p, 150.0) else {
            return false;
        };
        let (w, h) = (pm.width(), pm.height());
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        let mut alpha = Vec::with_capacity((w * h) as usize);
        let mut clear = false;
        for px in pm.pixels() {
            let c = px.demultiply();
            rgb.extend_from_slice(&[c.red(), c.green(), c.blue()]);
            alpha.push(c.alpha());
            clear |= c.alpha() != 255;
        }
        let image = self
            .pdf
            .add_image_masked(w, h, &rgb, clear.then_some(alpha.as_slice()));
        let to_page = if p.placement().transform_with_object {
            object * unit_to_page
        } else {
            unit_to_page
        };
        // Pattern space is the page's own: from where its origin lies (the
        // bleed and the marks margin move it).
        let origin = Affine::translate(self.page_origin.to_vec2());
        let m = (Affine::scale(MM_PT) * origin * to_page).as_coeffs();
        if !m.iter().all(|v| v.is_finite()) {
            return false;
        }
        let n = self.patterns.len();
        let dict = format!(
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << /XObject << /Im {image} 0 R >> >> /Matrix [{} {} {} {} {} {}]",
            f(m[0]),
            f(m[1]),
            f(m[2]),
            f(m[3]),
            f(m[4]),
            f(m[5])
        );
        let id = self.pdf.stream(&dict, b"/Im Do");
        let name = format!("P{n}");
        self.patterns.push((name.clone(), id));
        let _ = writeln!(self.content, "/Pattern cs /{name} scn");
        self.path_ops(path);
        let _ = writeln!(self.content, "{fill_op}");
        true
    }

    /// The tiling pattern of a procedural fill, written once per fill on
    /// this page: a coloured pattern (ISO 32000 section 8.7.3) whose cell
    /// is the tile, its paths filled with the foreground over a rectangle
    /// of the background, in points, placed from the page's origin. None
    /// when the tile is degenerate.
    fn procedural_pattern(&mut self, p: &tracedraw_core::Procedural) -> Option<String> {
        let tile = tracedraw_core::procedural::procedural_tile(p);
        let (w, h) = (tile.size.width * MM_PT, tile.size.height * MM_PT);
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
            return None;
        }
        let key = format!("{p:?}");
        if let Some((name, _)) = self.pattern_keys.iter().find(|(_, k)| *k == key) {
            return Some(name.clone());
        }
        // Spot and registration colours need colour spaces the pattern's
        // own resources would have to carry: their process stand-ins go
        // in instead.
        let plain = |c: Color| match c {
            Color::Spot { .. } | Color::Registration => {
                let [r, g, b] = c.to_rgb8();
                Color::rgb8(r, g, b)
            }
            c => c,
        };
        let cmyk_only = self.pdf.cmyk_only;
        let op = |c: Color| {
            let op = color_op_in(plain(c), true, cmyk_only);
            self.pdf.note_painted(&op);
            op
        };
        let mut body = String::new();
        if let Some(bg) = p.background {
            let _ = writeln!(body, "{} 0 0 {} {} re f", op(bg), f(w), f(h));
        }
        let _ = writeln!(body, "{}", op(p.foreground));
        // The tile's paths through `path_ops`, which writes in points.
        let saved = std::mem::take(&mut self.content);
        for path in &tile.paths {
            self.path_ops(path);
            self.content.push_str("f\n");
        }
        body.push_str(&std::mem::replace(&mut self.content, saved));
        let origin = self.page_origin;
        let dict = format!(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 {w} {h}] /XStep {w} /YStep {h} /Resources << >> /Matrix [1 0 0 1 {} {}]",
            f(origin.x * MM_PT),
            f(origin.y * MM_PT),
            w = f(w),
            h = f(h)
        );
        let id = self.pdf.stream(&dict, body.as_bytes());
        let name = format!("P{}", self.patterns.len());
        self.patterns.push((name.clone(), id));
        self.pattern_keys.push((name.clone(), key));
        Some(name)
    }

    fn shape(&mut self, shape: &Shape, parent: Affine) {
        // Bitmap effects on a vector object: its picture in its place.
        if let Some(pic) = shape.drawn_as() {
            return self.shape(&pic, parent);
        }
        if !shape.visible {
            return;
        }
        // Overprint: the object's fill (`/op`) and outline (`/OP`) leave
        // the inks under them, nonzero overprint mode (`/OPM 1`) keeping
        // the process inks a colour does not use (ISO 32000-1, 8.6.7).
        // Text whose characters have their own overprint (#1209) is split
        // into its parts first, below; each part comes back here with the
        // overprint its characters say.
        if (shape.overprint_fill || shape.overprint_outline) && shape.text_parts().is_none() {
            let (op, big) = (shape.overprint_fill, shape.overprint_outline);
            let name = format!("OP{}{}", u8::from(op), u8::from(big));
            if !self.gstates.iter().any(|(n, _)| *n == name) {
                let id = self
                    .pdf
                    .add_str(format!("<< /Type /ExtGState /op {op} /OP {big} /OPM 1 >>"));
                self.gstates.push((name.clone(), id));
            }
            let _ = writeln!(self.content, "q\n/{name} gs");
            let mut inner = shape.clone();
            inner.overprint_fill = false;
            inner.overprint_outline = false;
            self.shape(&inner, parent);
            self.content.push_str("Q\n");
            return;
        }
        if !shape.effects.is_empty() {
            // A blur, an inner glow, a soft edge, a halftone or grain on
            // the object's own pixels has no PDF form: the object goes in
            // as a picture of it with its effects, as the drawing window
            // draws it (they were left out, the object sharp and plain).
            // Without transparency in the file the page flattening draws
            // it.
            if self.pdf.allow_alpha && drawn_on_its_pixels(shape) {
                let reach = crate::drawn_effects_reach(shape);
                if let Some(raster) =
                    raster_within(shape, parent, self.symbols, SHADOW_DPI, reach)
                {
                    self.shape(&raster, Affine::IDENTITY);
                }
                return;
            }
            let ev = tracedraw_core::live::evaluate_with(shape, self.symbols);
            // An object whose effects draw objects of their own (the body
            // of an extrusion, a contour's steps) casts the shadow of all
            // of it, once, beneath all of it, as the drawing window draws
            // it (#2215). The PDF drew the object's own shadow over what
            // its effects put behind it (d#2596).
            let whole = !(ev.below.is_empty() && ev.above.is_empty())
                && !matches!(ev.main.kind, ShapeKind::Bitmap { .. });
            if whole {
                self.drop_shadow(shape, parent);
            }
            // Outer shadows and glows beneath the object, as pictures
            // like its drop shadow (they were left out of the file).
            for sh in effect_shadows(&shape.effects) {
                let mut caster = ev.main.clone();
                caster.effects.clear();
                caster.shadow = Some(sh);
                caster.opacity = shape.opacity;
                self.drop_shadow(&caster, parent);
            }
            for b in &ev.below {
                let mut b = b.clone();
                b.effects.clear();
                if whole {
                    b.shadow = None;
                }
                self.shape(&b, parent);
            }
            let mut main = ev.main.clone();
            main.effects.clear();
            if whole {
                main.shadow = None;
            }
            // The merge mode goes out as the PDF blend mode when one
            // matches it.
            let mut blend = "Normal";
            // The transparency's opacity and its target (the fill, the
            // outline or the whole object, live test of 0.41).
            let mut fade: Option<(f64, u8)> = None;
            let mut mask_fill: Option<Fill> = None;
            for e in &shape.effects {
                match e {
                    tracedraw_core::live::Effect::Transparency {
                        mask,
                        merge,
                        target,
                    } => {
                        fade = Some((crate::svg::average_luminance(mask) as f64, *target));
                        mask_fill = Some(mask.clone());
                        blend = pdf_blend_mode(*merge);
                        // Invert lays the object's opposite colours over
                        // what lies beneath (#5778): its colours go out
                        // turned round and drawn normally. A picture has
                        // pixels no colour reaches, so an object holding
                        // one keeps the nearest blend.
                        if *merge == tracedraw_core::live::MergeMode::Invert
                            && !holds_picture(&main)
                        {
                            tracedraw_core::color_convert::map_shape_colors(
                                &mut main,
                                &|c: Color| {
                                    let [r, g, b] = c.to_rgb8();
                                    Color::rgb8(255 - r, 255 - g, 255 - b)
                                },
                            );
                            blend = "Normal";
                        }
                    }
                    tracedraw_core::live::Effect::Lens(
                        tracedraw_core::live::Lens::Transparency { rate, color },
                    ) => {
                        main.fill = Fill::Solid(*color);
                        main.opacity *= rate / 100.0;
                    }
                    // A Cut lens changes the objects beneath on the screen only:
                    // the lens itself shows nothing (Frozen bakes what it does).
                    tracedraw_core::live::Effect::Lens(tracedraw_core::live::Lens::Cut { .. }) => {
                        main.fill = Fill::None;
                        main.opacity = 0.0;
                    }
                    tracedraw_core::live::Effect::Lens(_) => main.opacity *= 0.5,
                    _ => {}
                }
            }
            let parts = match fade {
                Some((_, target)) => tracedraw_core::live::transparency_parts(&main, target),
                None => vec![(main, false)],
            };
            for (mut part, faded) in parts {
                if !faded {
                    self.shape(&part, parent);
                    continue;
                }
                // A mask that varies (a fountain, a pattern) goes in as a
                // luminosity soft mask painted with the mask's own fill,
                // as the drawing window applies it: white keeps the
                // object, black clears it (#2615: the PDF took one
                // average opacity for the whole object).
                if self.pdf.allow_alpha {
                    if let Some(mask) = mask_fill.as_ref().filter(|m| varies(m)) {
                        if let Some(name) = self.soft_mask(&part, parent, mask, blend) {
                            self.faded(&part, parent, &name);
                            continue;
                        }
                    }
                    // A part with its drop shadow, or with a fill and an
                    // outline that overlap, fades as one, as the drawing
                    // window fades it in a layer of its own: the shadow
                    // stays hidden under the object. Faded apart, the
                    // shadow showed dark through the see-through object
                    // (d#2596).
                    if let Some((opacity, _)) = fade.filter(|_| fades_as_one(&part)) {
                        let name = format!("GS{}", self.gstates.len());
                        let id = self.pdf.add_str(format!(
                            "<< /Type /ExtGState /CA {o} /ca {o} /BM /{blend} >>",
                            o = f(opacity)
                        ));
                        self.gstates.push((name.clone(), id));
                        self.faded(&part, parent, &name);
                        continue;
                    }
                }
                if let Some((opacity, _)) = fade {
                    part.opacity *= opacity;
                }
                if blend != "Normal" && self.pdf.allow_alpha {
                    let name = format!("GS{}", self.gstates.len());
                    let id = self
                        .pdf
                        .add_str(format!("<< /Type /ExtGState /BM /{blend} >>"));
                    self.gstates.push((name.clone(), id));
                    let _ = writeln!(self.content, "q\n/{name} gs");
                    self.shape(&part, parent);
                    self.content.push_str("Q\n");
                } else {
                    self.shape(&part, parent);
                }
            }
            // The inner shadow over the object, cut to its shape (#5226:
            // it was left out of the file).
            self.inner_shadow(&ev.main, &shape.effects, parent);
            for a in &ev.above {
                let mut a = a.clone();
                a.effects.clear();
                if whole {
                    a.shadow = None;
                }
                self.shape(&a, parent);
            }
            return;
        }
        // Characters with their own fill or outline: one text a look,
        // over the whole text's drop shadow (the first part kept it, so
        // only its characters cast one, #6408).
        if let Some(mut parts) = shape.text_parts() {
            if shape.shadow.is_some() {
                self.drop_shadow(shape, parent);
                for p in &mut parts {
                    p.shadow = None;
                }
            }
            for p in &parts {
                self.shape(p, parent);
            }
            return;
        }
        // An outline set behind the fill: the outline first, then the
        // fill over it (half the outline's width shows outside), as the
        // drawing window draws it.
        if shape.stroke.as_ref().is_some_and(|st| st.behind_fill)
            && !matches!(shape.fill, Fill::None)
        {
            let mut outline = shape.clone();
            outline.fill = Fill::None;
            if let Some(st) = outline.stroke.as_mut() {
                st.behind_fill = false;
            }
            let mut fill = shape.clone();
            fill.stroke = None;
            // The shadow goes once, beneath the outline drawn first.
            fill.shadow = None;
            self.shape(&outline, parent);
            self.shape(&fill, parent);
            return;
        }
        let transform = parent * shape.transform;
        // A group's or a clip frame's own shadow, beneath all it holds (a
        // clip frame with an opacity mask goes in as a picture, shadow
        // and all).
        if matches!(shape.kind, ShapeKind::Group { .. })
            || matches!(shape.kind, ShapeKind::ClipFrame { .. }) && shape.opacity_mask.is_none()
        {
            self.drop_shadow(shape, parent);
        }
        if let (ShapeKind::Group { .. }, Some(look)) = (&shape.kind, shape.group_look) {
            // A knockout, or a see-through group drawn as one, has no
            // plain PDF form here: it goes in as a picture with its
            // transparency, as the canvas draws it.
            if look.knockout || (look.as_one && shape.opacity < 1.0) {
                if let Some(raster) = raster_of(shape, parent, self.symbols, MASK_DPI) {
                    self.shape(&raster, Affine::IDENTITY);
                }
                return;
            }
        }
        if let ShapeKind::Group { children } = &shape.kind {
            for c in children {
                // The group's uniform transparency goes on each member.
                if shape.opacity < 1.0 && self.pdf.allow_alpha {
                    let mut c = c.clone();
                    c.absorb_opacity(shape.opacity);
                    self.shape(&c, transform);
                } else {
                    self.shape(c, transform);
                }
            }
            return;
        }
        if matches!(
            shape.kind,
            ShapeKind::Table(_) | ShapeKind::SymbolInstance { .. }
        ) {
            for c in shape.expand(self.symbols) {
                self.shape(&c, transform);
            }
            return;
        }
        if shape.opacity_mask.is_some() && matches!(shape.kind, ShapeKind::ClipFrame { .. }) {
            // An opacity mask has no plain PDF form here: it goes in as a
            // picture with its transparency.
            if let Some(raster) = raster_of(shape, parent, self.symbols, MASK_DPI) {
                self.shape(&raster, Affine::IDENTITY);
            }
            return;
        }
        if let ShapeKind::ClipFrame { frame, contents } = &shape.kind {
            // An outline behind the frame's fill goes beneath the fill and
            // the contents (#3110); any other over them.
            let behind = frame.stroke.as_ref().is_some_and(|st| st.behind_fill);
            let mut outline = (**frame).clone();
            outline.fill = Fill::None;
            if behind {
                self.shape(&outline, transform);
            }
            let mut fill_only = (**frame).clone();
            fill_only.stroke = None;
            self.shape(&fill_only, transform);
            self.content.push_str("q\n");
            if shape.opacity < 1.0 && self.pdf.allow_alpha {
                let name = format!("GS{}", self.gstates.len());
                let id = self.pdf.add_str(format!(
                    "<< /Type /ExtGState /CA {} /ca {} >>",
                    f(shape.opacity),
                    f(shape.opacity)
                ));
                self.gstates.push((name.clone(), id));
                let _ = writeln!(self.content, "/{name} gs");
            }
            self.path_ops(&(transform * frame.page_path()));
            self.content.push_str("W n\n");
            for c in contents {
                self.shape(c, transform);
            }
            self.content.push_str("Q\n");
            if outline.stroke.is_some() && !behind {
                self.shape(&outline, transform);
            }
            return;
        }
        // Further fills and outlines: the parts, bottom first.
        if let Some(parts) = shape.layers() {
            for p in &parts {
                self.shape(p, parent);
            }
            return;
        }
        let path = transform * shape.local_path();
        if path.elements().is_empty() {
            return;
        }
        use tracedraw_core::geometry::Shape as _;
        let bounds = path.bounding_box();
        // A bitmap paints inside its placed rectangle only: wholly outside
        // the media box it cannot show, so its pixels stay out of the file.
        if let ShapeKind::Bitmap { rect, .. } = &shape.kind {
            if misses(transform.transform_rect_bbox(*rect), self.media) {
                return;
            }
        }
        // Drop shadow: the blurred silhouette behind the object.
        self.drop_shadow(shape, parent);
        self.content.push_str("q\n");
        if shape.opacity < 1.0 && self.pdf.allow_alpha {
            let name = format!("GS{}", self.gstates.len());
            let id = self.pdf.add_str(format!(
                "<< /Type /ExtGState /CA {} /ca {} >>",
                f(shape.opacity),
                f(shape.opacity)
            ));
            self.gstates.push((name.clone(), id));
            let _ = writeln!(self.content, "/{name} gs");
        }

        if let ShapeKind::Bitmap {
            rect,
            width_px,
            height_px,
            png,
            fx: _,
        } = &shape.kind
        {
            let painted = crate::bitmap_fill_png(shape, parent);
            let source = painted.as_deref().unwrap_or(png);
            if let Some((mut rgb, alpha)) = decode_png_rgb_alpha(source) {
                let name = format!("Im{}", self.images.len());
                // Composited over white below when the file has no soft
                // masks: the ink channels would keep the clear parts.
                let blended = alpha.is_some() && !self.pdf.allow_alpha;
                let alpha = if self.pdf.allow_alpha {
                    alpha
                } else {
                    // No soft masks: composite over white.
                    if let Some(a) = &alpha {
                        for (px, a) in rgb.chunks_exact_mut(3).zip(a.iter()) {
                            let a = *a as u32;
                            for c in px.iter_mut() {
                                *c = ((*c as u32 * a + 255 * (255 - a)) / 255) as u8;
                            }
                        }
                    }
                    None
                };
                let opts = self.pdf.images;
                // A CMYK picture goes in with the ink bytes it was read
                // with (#1659): its screen pixels made it RGB, or in a
                // CMYK file a new mix of inks, so black ink alone came
                // out on four plates.
                let inks = (!blended && painted.is_none())
                    .then(|| process_inks(shape, png, *width_px, *height_px))
                    .flatten();
                let kind = if inks.is_some() {
                    ImageKind::Color
                } else {
                    image_kind(&rgb)
                };
                // Gray and black-and-white pictures go in with one channel.
                let (mut data, mut channels): (Vec<u8>, u8) = if let Some(cmyk) = inks {
                    (cmyk, 4)
                } else if kind == ImageKind::Color {
                    (rgb, 3)
                } else {
                    (rgb.chunks_exact(3).map(|p| p[0]).collect(), 1)
                };
                let (mut w, mut h) = (*width_px, *height_px);
                let mut alpha = alpha;
                // Downsampled to the resolution asked for its kind, as
                // placed on the page.
                let wide_mm = {
                    let c = transform.as_coeffs();
                    (c[0] * rect.width()).hypot(c[1] * rect.width())
                };
                let target = match kind {
                    ImageKind::Color => opts.color_dpi,
                    ImageKind::Gray => opts.gray_dpi,
                    ImageKind::Mono => opts.mono_dpi,
                };
                if let Some(t) = target.filter(|t| *t >= 1.0) {
                    let dpi = if wide_mm > 1e-9 {
                        w as f64 / (wide_mm / 25.4)
                    } else {
                        0.0
                    };
                    if dpi > t * 1.05 {
                        let k = t / dpi;
                        let nw = ((w as f64 * k).round() as u32).max(1);
                        let nh = ((h as f64 * k).round() as u32).max(1);
                        if let Some(d) = resample(&data, channels, w, h, nw, nh) {
                            data = d;
                            if kind == ImageKind::Mono {
                                // Back to black and white after the filter.
                                for v in data.iter_mut() {
                                    *v = if *v >= 128 { 255 } else { 0 };
                                }
                            }
                            alpha = alpha.and_then(|a| resample(&a, 1, w, h, nw, nh));
                            (w, h) = (nw, nh);
                        }
                    }
                }
                // Transparent pixels go to a soft mask.
                let smask = alpha.map(|a| {
                    let adata = flate(&a);
                    self.pdf.stream(
                        &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode"),
                        &adata,
                    )
                });
                let smask_ref = smask
                    .map(|id| format!(" /SMask {id} 0 R"))
                    .unwrap_or_default();
                let cs = if channels == 1 {
                    "/DeviceGray"
                } else if channels == 4 {
                    "/DeviceCMYK"
                } else {
                    self.pdf.color_space()
                };
                self.pdf.note_space(cs);
                if channels == 3 && self.pdf.cmyk_only {
                    data = rgb_to_cmyk_bytes(&data);
                    channels = 4;
                }
                let jpeg = (opts.jpeg && kind != ImageKind::Mono && channels != 4)
                    .then(|| jpeg_bytes(&data, channels, w, h, opts.jpeg_quality))
                    .flatten();
                let (data, filter) = match jpeg {
                    Some(j) => (j, "/DCTDecode"),
                    None => (flate(&data), "/FlateDecode"),
                };
                let id = self.pdf.stream(
                    &format!("/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace {cs} /BitsPerComponent 8 /Filter {filter}{smask_ref}"),
                    &data,
                );
                self.images.push((name.clone(), id));
                // Image space (unit square, y up) to local rect to page.
                let m = (transform
                    * Affine::new([rect.width(), 0.0, 0.0, rect.height(), rect.x0, rect.y0]))
                .as_coeffs();
                let _ = writeln!(
                    self.content,
                    "{} {} {} {} {} {} cm /{name} Do",
                    f(m[0] * MM_PT),
                    f(m[1] * MM_PT),
                    f(m[2] * MM_PT),
                    f(m[3] * MM_PT),
                    f(m[4] * MM_PT),
                    f(m[5] * MM_PT)
                );
            }
            self.content.push_str("Q\n");
            return;
        }

        // Text as text with its fonts, when it can be.
        if self.text_shape(shape, parent, transform, &path, bounds) {
            self.content.push_str("Q\n");
            return;
        }

        // Fill.
        // Text, and a curve whose fill rule says so (#1919), fill nonzero.
        let nonzero = matches!(shape.kind, ShapeKind::Text { .. })
            || shape.fill_rule == tracedraw_core::shaping::FillRule::NonZero;
        // A mesh's nodes lie in the object's own space (#1238: the meshes
        // of an object with a transform went out black, drawn off their
        // picture).
        let page_mesh = match &shape.fill {
            Fill::Mesh(m) => Some(Fill::Mesh(m.transformed(transform))),
            _ => None,
        };
        let fill = page_mesh.as_ref().unwrap_or(&shape.fill);
        self.paint_area(fill, &path, bounds, nonzero, transform);

        // Outline.
        if let Some(s) = &shape.stroke {
            self.outline(shape, s, parent, transform, &path, bounds);
        }
        self.content.push_str("Q\n");
    }

    /// `part` drawn under the graphics state `gs` (a soft mask or an
    /// opacity): as one transparency group when its parts overlap (see
    /// [`fades_as_one`]), so the state fades the group's result, not each
    /// paint on its own.
    fn faded(&mut self, part: &Shape, parent: Affine, gs: &str) {
        if !fades_as_one(part) {
            let _ = writeln!(self.content, "q\n/{gs} gs");
            self.shape(part, parent);
            self.content.push_str("Q\n");
            return;
        }
        let saved = std::mem::take(&mut self.content);
        let outside = self.pdf.painted.take();
        self.shape(part, parent);
        let body = std::mem::replace(&mut self.content, saved);
        let inside = self.pdf.painted.replace(outside);
        self.pdf.painted.set(outside.and(inside));
        let res = resource_dict(
            &self.shadings,
            &self.patterns,
            &self.spaces,
            &self.gstates,
            &self.fonts,
            &self.images,
        );
        let m = self.media;
        let dict = format!(
            "/Type /XObject /Subtype /Form /BBox [{} {} {} {}] /Group << /S /Transparency /I true /CS {} >> /Resources {res}",
            f(m.x0 * MM_PT),
            f(m.y0 * MM_PT),
            f(m.x1 * MM_PT),
            f(m.y1 * MM_PT),
            self.pdf.group_space(inside)
        );
        let form = if self.pdf.images.compress_content {
            let data = flate(body.as_bytes());
            self.pdf
                .stream(&format!("{dict} /Filter /FlateDecode"), &data)
        } else {
            self.pdf.stream(&dict, body.as_bytes())
        };
        let name = format!("Fm{}", self.images.len());
        self.images.push((name.clone(), form));
        let _ = writeln!(self.content, "q\n/{gs} gs\n/{name} Do\nQ");
    }

    /// A graphics state whose luminosity soft mask is `mask` painted over
    /// `part`'s box (page space, as the drawing window spreads it), merged
    /// by `blend`. Past the box the mask goes on as at its edge (the
    /// shadings extend), so the outer half of an outline fades with the
    /// object. `None` when the part has no area.
    fn soft_mask(
        &mut self,
        part: &Shape,
        parent: Affine,
        mask: &Fill,
        blend: &str,
    ) -> Option<String> {
        use tracedraw_core::geometry::Shape as _;
        let transform = parent * part.transform;
        let page_path = transform * part.local_path();
        let bounds = if page_path.elements().is_empty() {
            let mut placed = part.clone();
            placed.transform = transform;
            placed.bounds()
        } else {
            page_path.bounding_box()
        };
        if !(bounds.width() > 0.0 || bounds.height() > 0.0) || !bounds.area().is_finite() {
            return None;
        }
        let grow = bounds.width().max(bounds.height()).max(1.0);
        let area = bounds.inflate(grow, grow);
        let saved = std::mem::take(&mut self.content);
        // A shaped fountain follows the object's own outline.
        let shaped = matches!(mask, Fill::Fountain(ft) if ft.kind == FountainKind::Shaped)
            && !page_path.elements().is_empty();
        let path = if shaped {
            page_path
        } else {
            tracedraw_core::geometry::rect_path(area, 0.0)
        };
        self.paint_area(mask, &path, bounds, true, transform);
        let body = std::mem::replace(&mut self.content, saved);
        let res = resource_dict(
            &self.shadings,
            &self.patterns,
            &self.spaces,
            &[],
            &[],
            &self.images,
        );
        let dict = format!(
            "/Type /XObject /Subtype /Form /BBox [{} {} {} {}] /Group << /S /Transparency /CS {} >> /Resources {res}",
            f(area.x0 * MM_PT),
            f(area.y0 * MM_PT),
            f(area.x1 * MM_PT),
            f(area.y1 * MM_PT),
            self.pdf.color_space()
        );
        let form = if self.pdf.images.compress_content {
            let data = flate(body.as_bytes());
            self.pdf
                .stream(&format!("{dict} /Filter /FlateDecode"), &data)
        } else {
            self.pdf.stream(&dict, body.as_bytes())
        };
        let name = format!("GS{}", self.gstates.len());
        let id = self.pdf.add_str(format!(
            "<< /Type /ExtGState /SMask << /S /Luminosity /G {form} 0 R >> /BM /{blend} >>"
        ));
        self.gstates.push((name.clone(), id));
        Some(name)
    }

    /// Set the outline's colour, width, caps, joins and dashes.
    /// The drop shadow of `shape` (placed by `parent`) as the drawing
    /// window draws it: the blurred silhouette in the shadow's colour and
    /// opacity, as a picture with a soft mask at [`SHADOW_DPI`] (PDF has
    /// no blur of its own), merged by the shadow's merge mode. The object
    /// itself is drawn over it by the caller. Without transparency in the
    /// file (PDF/X-1a, X-3) the page flattening has drawn it already.
    fn drop_shadow(&mut self, shape: &Shape, parent: Affine) {
        let Some(sh) = shape.shadow.filter(|sh| sh.opacity > 0.0) else {
            return;
        };
        if !self.pdf.allow_alpha || shape.opacity <= 0.0 {
            return;
        }
        let mut placed = shape.clone();
        placed.transform = parent * shape.transform;
        let area = sh.bounds(placed.bounds());
        if misses(area, self.media) {
            return;
        }
        // Within 40 million pixels, as the other pictures drawn here.
        let area_in2 = (area.width() / 25.4) * (area.height() / 25.4);
        let dpi = SHADOW_DPI
            .min((40.0e6 / area_in2.max(1e-9)).sqrt())
            .max(1.0);
        let Some((rect, pm)) = tracedraw_render::render_shadow_image(&placed, dpi) else {
            return;
        };
        let Ok(png) = pm.encode_png() else {
            return;
        };
        let mut pic = Shape::new(
            shape.id,
            ShapeKind::Bitmap {
                rect,
                width_px: pm.width(),
                height_px: pm.height(),
                png: png.into(),
                fx: None,
            },
        );
        pic.fill = Fill::None;
        pic.stroke = None;
        let blend = pdf_blend_mode(sh.merge);
        if blend != "Normal" {
            let name = format!("GS{}", self.gstates.len());
            let id = self
                .pdf
                .add_str(format!("<< /Type /ExtGState /BM /{blend} >>"));
            self.gstates.push((name.clone(), id));
            let _ = writeln!(self.content, "q\n/{name} gs");
            self.shape(&pic, Affine::IDENTITY);
            self.content.push_str("Q\n");
        } else {
            self.shape(&pic, Affine::IDENTITY);
        }
    }

    /// The inner shadow of `main` (the first `Effect::InnerShadow` of
    /// `effects`, `main` placed by `parent`) as the drawing window draws
    /// it over the object: a picture with a soft mask at [`SHADOW_DPI`],
    /// cut to the object's shape, merged by the shadow's merge mode
    /// (#5226). Without transparency in the file the page flattening has
    /// drawn it already.
    fn inner_shadow(
        &mut self,
        main: &Shape,
        effects: &[tracedraw_core::live::Effect],
        parent: Affine,
    ) {
        let Some(e) = effects
            .iter()
            .find(|e| matches!(e, tracedraw_core::live::Effect::InnerShadow { .. }))
        else {
            return;
        };
        let tracedraw_core::live::Effect::InnerShadow { merge, .. } = e else {
            return;
        };
        if !self.pdf.allow_alpha || main.opacity <= 0.0 {
            return;
        }
        let mut placed = main.clone();
        placed.transform = parent * main.transform;
        placed.effects = vec![e.clone()];
        use tracedraw_core::geometry::Shape as _;
        let area = placed.page_path().bounding_box();
        if misses(area, self.media) {
            return;
        }
        let area_in2 = (area.width() / 25.4) * (area.height() / 25.4);
        let dpi = SHADOW_DPI
            .min((40.0e6 / area_in2.max(1e-9)).sqrt())
            .max(1.0);
        let Some((rect, pm)) = tracedraw_render::render_inner_shadow_image(&placed, dpi) else {
            return;
        };
        let Ok(png) = pm.encode_png() else {
            return;
        };
        let mut pic = Shape::new(
            main.id,
            ShapeKind::Bitmap {
                rect,
                width_px: pm.width(),
                height_px: pm.height(),
                png: png.into(),
                fx: None,
            },
        );
        pic.fill = Fill::None;
        pic.stroke = None;
        pic.opacity = main.opacity;
        let blend = pdf_blend_mode(*merge);
        if blend != "Normal" {
            let name = format!("GS{}", self.gstates.len());
            let id = self
                .pdf
                .add_str(format!("<< /Type /ExtGState /BM /{blend} >>"));
            self.gstates.push((name.clone(), id));
            let _ = writeln!(self.content, "q\n/{name} gs");
            self.shape(&pic, Affine::IDENTITY);
            self.content.push_str("Q\n");
        } else {
            self.shape(&pic, Affine::IDENTITY);
        }
    }

    fn stroke_state(&mut self, s: &tracedraw_core::Stroke) {
        let width = if s.width <= tracedraw_core::Stroke::HAIRLINE + 1e-9 {
            0.0
        } else {
            s.width * MM_PT
        };
        let op = self.color_op(s.color, false);
        let _ = writeln!(
            self.content,
            "{} {} w {} J {} j",
            op,
            f(width),
            match s.cap {
                LineCap::Butt => 0,
                LineCap::Round => 1,
                LineCap::Square => 2,
            },
            match s.join {
                LineJoin::Miter => 0,
                LineJoin::Round => 1,
                LineJoin::Bevel => 2,
            }
        );
        if !s.dash.is_empty() {
            let w = if width > 0.0 { width } else { 1.0 };
            let arr: Vec<String> = s.dash.iter().map(|d| f(d * w)).collect();
            let _ = writeln!(self.content, "[{}] 0 d", arr.join(" "));
        }
        let _ = writeln!(self.content, "{} M", f(s.miter_ratio()));
    }

    /// Draw the outline `s` of `shape` along `path` (page space).
    fn outline(
        &mut self,
        shape: &Shape,
        s: &tracedraw_core::Stroke,
        parent: Affine,
        transform: Affine,
        path: &tracedraw_core::BezPath,
        bounds: Rect,
    ) {
        use tracedraw_core::geometry::Shape as _;
        let (drawn, scale) = crate::svg::drawn_stroke(s, transform);
        self.stroke_state(&drawn);
        let along = if s.painterly.is_none()
            && tracedraw_core::shaping::outline_band(&shape.page_path(), s, scale).is_none()
        {
            tracedraw_core::shaping::along_slices(&shape.page_path(), s, drawn.width)
        } else {
            None
        };
        if let Some(pieces) = along {
            // A gradient along the line: each piece filled in its colour.
            for (piece, color, alpha) in pieces {
                self.content.push_str("q\n");
                if self.pdf.allow_alpha && alpha < 1.0 {
                    let a = f64::from(alpha.max(0.0));
                    let name = format!("GS{}", self.gstates.len());
                    let id = self
                        .pdf
                        .add_str(format!("<< /Type /ExtGState /CA {} /ca {} >>", f(a), f(a)));
                    self.gstates.push((name.clone(), id));
                    let _ = writeln!(self.content, "/{name} gs");
                }
                let op = self.color_op(color, true);
                let _ = writeln!(self.content, "{op}");
                self.path_ops(&(parent * piece));
                self.content.push_str("f\nQ\n");
            }
        } else if let Some(brush) = &s.painterly {
            // Painterly brush: the marks, one filled path per opacity.
            for (alpha, marks) in tracedraw_core::painterly::marks_by_opacity_along(
                &shape.page_path(),
                drawn.width,
                brush,
                12,
                &s.widths,
                s.width,
            ) {
                self.content.push_str("q\n");
                if self.pdf.allow_alpha {
                    let name = format!("GS{}", self.gstates.len());
                    let id = self.pdf.add_str(format!(
                        "<< /Type /ExtGState /CA {} /ca {} >>",
                        f(alpha),
                        f(alpha)
                    ));
                    self.gstates.push((name.clone(), id));
                    let _ = writeln!(self.content, "/{name} gs");
                }
                let op = self.color_op(s.color, true);
                let _ = writeln!(self.content, "{op}");
                self.path_ops(&(parent * marks));
                self.content.push_str("f\nQ\n");
            }
        } else if let Some(band) =
            tracedraw_core::shaping::outline_band(&shape.page_path(), s, scale)
        {
            // Calligraphic nib or variable width: the band, filled.
            let band = parent * band;
            if let Some(paint) = outline_paint(s, transform) {
                let b = band.bounding_box();
                self.paint_area(&paint, &band, b, true, transform);
            } else {
                let op = self.color_op(s.color, true);
                let _ = writeln!(self.content, "{op}");
                self.path_ops(&band);
                self.content.push_str("f\n");
            }
        } else if let Some((paint, area)) = outline_paint(s, transform)
            .map(|p| (p, tracedraw_core::shaping::stroke_area(path, &drawn)))
            .filter(|(_, a)| !a.elements().is_empty())
        {
            // The outline's own paint: the area it covers, painted
            // like a fill spread over the outline's bounds.
            let half = drawn.width / 2.0;
            self.paint_area(&paint, &area, bounds.inflate(half, half), true, transform);
        } else {
            // A line with arrowheads ends under them, as drawn (#2981).
            match tracedraw_core::arrowhead_stroke_path(&shape.page_path(), s) {
                Some(cut) => self.path_ops(&(parent * cut)),
                None => self.path_ops(path),
            }
            self.content.push_str("S\n");
        }
        // Arrowheads (presets and custom) are filled with the outline
        // colour. They are built on the page-space path, which already
        // carries the shape's own transform, so only the parent applies.
        for head in tracedraw_core::arrowhead_paths(&shape.page_path(), s) {
            let op = self.color_op(s.color, true);
            let _ = writeln!(self.content, "{op}");
            self.path_ops(&(parent * head));
            self.content.push_str("f\n");
        }
    }

    /// Text as PDF text: each glyph a font can draw is shown in its font
    /// (embedded, or named), the rest (underlines, added hyphens, glyphs
    /// of fonts that may not be embedded, synthetic bold) as curves. A
    /// solid fill and a plain outline are the text's own fill and stroke;
    /// other fills and outlines are painted on the outlines, and the text
    /// goes over them invisibly so it can still be searched and copied.
    /// False when the shape is no text or text goes as curves; `full` is
    /// the whole outline (page space) and `bounds` its bounds.
    fn text_shape(
        &mut self,
        shape: &Shape,
        parent: Affine,
        transform: Affine,
        full: &tracedraw_core::BezPath,
        bounds: Rect,
    ) -> bool {
        let Some(mode) = self.text else {
            return false;
        };
        let ShapeKind::Text { spans, .. } = &shape.kind else {
            return false;
        };
        let Some(layout) = tracedraw_core::document::text_glyph_layout(&shape.kind) else {
            return false;
        };
        if layout.glyphs.is_empty() {
            return false;
        }
        let solid_fill = matches!(shape.fill, Fill::Solid(_));
        let plain_stroke = shape.stroke.as_ref().filter(|s| {
            s.painterly.is_none()
                && s.widths.is_empty()
                && !(s.stretch < 0.999 && s.width > tracedraw_core::Stroke::HAIRLINE + 1e-9)
                && outline_paint(s, transform).is_none()
        });
        if !solid_fill && matches!(shape.fill, Fill::None) && shape.stroke.is_none() {
            // Nothing shows.
            return true;
        }
        // Each glyph: shown visibly, shown invisibly over its curves, or
        // curves only.
        let mut visible: Vec<(Affine, fonts::Shown)> = Vec::new();
        let mut hidden: Vec<(Affine, fonts::Shown)> = Vec::new();
        let mut curves = transform * layout.rest.clone();
        for g in &layout.glyphs {
            let span = spans.get(g.span);
            if self.pdf.licence(&g.font) == FontLicence::Restricted {
                if let Some(sp) = span {
                    if !self.pdf.report.restricted.contains(&sp.font_family) {
                        self.pdf.report.restricted.push(sp.font_family.clone());
                    }
                }
                curves.extend((transform * g.path.clone()).elements().iter().copied());
                continue;
            }
            let shown = self.show_glyph(g, span, mode);
            let m = transform * g.transform;
            match shown {
                Some(sh) if g.exact => visible.push((m, sh)),
                Some(sh) => {
                    curves.extend((transform * g.path.clone()).elements().iter().copied());
                    hidden.push((m, sh));
                }
                None => curves.extend((transform * g.path.clone()).elements().iter().copied()),
            }
        }
        // Fill: a colour on the curves and as the text's own; anything
        // else on every outline.
        if solid_fill {
            if !curves.elements().is_empty() {
                self.paint_area(&shape.fill, &curves, bounds, true, transform);
            }
        } else {
            self.paint_area(&shape.fill, full, bounds, true, transform);
        }
        // The text, then the outline of the curves (or of everything).
        let render = match (solid_fill, plain_stroke.is_some()) {
            (true, true) => 2,
            (true, false) => 0,
            (false, true) => 1,
            (false, false) => 3,
        };
        if let Fill::Solid(c) = shape.fill {
            let op = self.color_op(c, true);
            let _ = writeln!(self.content, "{op}");
        }
        if let Some(s) = plain_stroke {
            self.stroke_state(&crate::svg::drawn_stroke(s, transform).0);
        }
        self.show_text(&visible, render);
        self.show_text(&hidden, 3);
        if let Some(s) = &shape.stroke {
            if plain_stroke.is_some() {
                if !curves.elements().is_empty() {
                    self.path_ops(&curves);
                    self.content.push_str("S\n");
                }
            } else {
                self.outline(shape, s, parent, transform, full, bounds);
            }
        }
        true
    }

    /// The font and code that show glyph `g` of `span`: a standard font
    /// named only (unless those go in), else the embedded font, else the
    /// font named only. `None` when no font can show it here.
    fn show_glyph(
        &mut self,
        g: &tracedraw_core::document::text_outline::PlacedGlyph,
        span: Option<&tracedraw_core::TextSpan>,
        mode: TextMode,
    ) -> Option<fonts::Shown> {
        if !mode.embed_base14 {
            let base14 = span.and_then(|s| base14_name(&s.font_family, s.bold, s.italic));
            if let Some(name) = base14 {
                if let Some(sh) = self
                    .pdf
                    .show_named(&g.font, g.glyph_id, &g.text, Some(name))
                {
                    return Some(sh);
                }
            }
        }
        if mode.embed {
            self.pdf.show_embedded(&g.font, g.glyph_id, &g.text)
        } else {
            self.pdf.show_named(&g.font, g.glyph_id, &g.text, None)
        }
    }

    /// Show `glyphs` (each with its matrix from ems to page millimetres)
    /// with text render mode `render`: glyphs of one font on one line go
    /// in one run, set by one text matrix and kept in place by
    /// adjustments.
    fn show_text(&mut self, glyphs: &[(Affine, fonts::Shown)], render: u8) {
        if glyphs.is_empty() {
            return;
        }
        let _ = writeln!(self.content, "BT\n{render} Tr");
        // Clusters whose glyphs do not each stand for their own
        // characters (a vowel sign drawn before its consonant, a reph
        // after its syllable, a glyph used for other characters
        // elsewhere): their text in typed order as marked content, so
        // readers take the characters from it (#599). (first, last).
        let mut clusters: Vec<(usize, usize)> = Vec::new();
        for (i, (_, sh)) in glyphs.iter().enumerate() {
            match clusters.last_mut() {
                Some(c) if sh.text.is_empty() => c.1 = i,
                _ => clusters.push((i, i)),
            }
        }
        clusters.retain(|&(a, b)| {
            b > a
                || glyphs
                    .get(a)
                    .is_some_and(|(_, sh)| !sh.mapped && !sh.text.is_empty())
        });
        let mut font: Option<usize> = None;
        // The run: its matrix (points) and the pen along it, ems.
        let mut run: Option<(Affine, f64)> = None;
        let mut pending = String::new();
        let flush = |content: &mut String, pending: &mut String| {
            if !pending.is_empty() {
                let _ = writeln!(content, "[{}] TJ", pending.trim_end());
                pending.clear();
            }
        };
        let mut marked = clusters.into_iter().peekable();
        let mut open: Option<usize> = None;
        for (i, (m, sh)) in glyphs.iter().enumerate() {
            if let Some((_, last)) = marked.next_if(|c| c.0 == i) {
                flush(&mut self.content, &mut pending);
                let _ = writeln!(
                    self.content,
                    "/Span << /ActualText {} >> BDC",
                    pdf_text_any(&sh.text)
                );
                open = Some(last);
            }
            self.show_one(m, sh, &mut font, &mut run, &mut pending);
            if open == Some(i) {
                flush(&mut self.content, &mut pending);
                self.content.push_str("EMC\n");
                open = None;
            }
        }
        flush(&mut self.content, &mut pending);
        self.content.push_str("ET\n");
    }

    /// Show one glyph of [`Self::show_text`]: added to the pending
    /// adjustments of the current run, or a new run.
    fn show_one(
        &mut self,
        m: &Affine,
        sh: &fonts::Shown,
        font: &mut Option<usize>,
        run: &mut Option<(Affine, f64)>,
        pending: &mut String,
    ) {
        let flush = |content: &mut String, pending: &mut String| {
            if !pending.is_empty() {
                let _ = writeln!(content, "[{}] TJ", pending.trim_end());
                pending.clear();
            }
        };
        let m = Affine::scale(MM_PT) * *m;
        let c = m.as_coeffs();
        let det = c[0] * c[3] - c[1] * c[2];
        if !det.is_finite() || det.abs() < 1e-12 || c.iter().any(|v| !v.is_finite()) {
            return;
        }
        if *font != Some(sh.slot) {
            flush(&mut self.content, pending);
            let Some(slot) = self.pdf.fonts.get(sh.slot) else {
                return;
            };
            let (name, id) = (slot.name.clone(), slot.id);
            if !self.fonts.iter().any(|(n, _)| *n == name) {
                self.fonts.push((name.clone(), id));
            }
            let _ = writeln!(self.content, "/{name} 1 Tf");
            *font = Some(sh.slot);
            *run = None;
        }
        // Along the run: the glyph's origin in the run's space.
        let along = run.and_then(|(r, pen)| {
            let rc = r.as_coeffs();
            let same = (0..4).all(|i| (rc[i] - c[i]).abs() <= 1e-6 * (1.0 + rc[i].abs()));
            if !same {
                return None;
            }
            let p = r.inverse() * tracedraw_core::geometry::Point::new(c[4], c[5]);
            (p.y.abs() < 1e-3).then_some((p.x, pen))
        });
        let x = match along {
            Some((x, pen)) => {
                let adj = (pen - x) * 1000.0;
                if adj.abs() > 0.01 {
                    let _ = write!(pending, "{} ", f(adj));
                }
                x
            }
            None => {
                flush(&mut self.content, pending);
                let _ = writeln!(
                    self.content,
                    "{} {} {} {} {} {} Tm",
                    f6(c[0]),
                    f6(c[1]),
                    f6(c[2]),
                    f6(c[3]),
                    f(c[4]),
                    f(c[5])
                );
                *run = Some((m, 0.0));
                0.0
            }
        };
        pending.push('<');
        for b in &sh.code {
            let _ = write!(pending, "{b:02X}");
        }
        pending.push_str("> ");
        if let Some((_, pen)) = run.as_mut() {
            *pen = x + sh.width_em;
        }
    }
}

/// A resource dictionary naming these objects.
fn resource_dict(
    shadings: &[(String, usize)],
    patterns: &[(String, usize)],
    spaces: &[(String, usize)],
    gstates: &[(String, usize)],
    fonts: &[(String, usize)],
    images: &[(String, usize)],
) -> String {
    let mut res = String::from("<< ");
    for (key, list) in [
        ("Shading", shadings),
        ("Pattern", patterns),
        ("ColorSpace", spaces),
        ("ExtGState", gstates),
        ("Font", fonts),
        ("XObject", images),
    ] {
        if list.is_empty() {
            continue;
        }
        let _ = write!(res, "/{key} << ");
        for (n, id) in list {
            let _ = write!(res, "/{n} {id} 0 R ");
        }
        res.push_str(">> ");
    }
    res.push_str(">>");
    res
}

/// A see-through part that has to fade as one group: it casts a drop
/// shadow (hidden under the object until the whole fades), holds several
/// objects, or has a fill and an outline that overlap.
fn fades_as_one(part: &Shape) -> bool {
    part.shadow.is_some_and(|sh| sh.opacity > 0.0)
        || matches!(
            part.kind,
            ShapeKind::Group { .. }
                | ShapeKind::ClipFrame { .. }
                | ShapeKind::Table(_)
                | ShapeKind::SymbolInstance { .. }
        )
        || (!matches!(part.fill, Fill::None) && part.stroke.is_some())
}

/// A transparency mask that is not one level all over (a fountain with
/// stops of different greys, a pattern, a texture...).
pub(crate) fn varies(mask: &Fill) -> bool {
    match mask {
        Fill::None | Fill::Solid(_) => false,
        Fill::Fountain(ft) => {
            let first = ft.stops.first().map(|s| s.color.luminance());
            ft.stops.iter().any(|s| Some(s.color.luminance()) != first)
        }
        _ => true,
    }
}

/// A number with six decimals at most (text matrices hold font sizes).
fn f6(v: f64) -> String {
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Colours in a fountain's sampled function (see `sampled_function_in`).
pub const SAMPLED_FUNCTION_SIZE: usize = 64;

/// A PDF sampled function (type 0) over the fountain's span, as a stream
/// object: [`SAMPLED_FUNCTION_SIZE`] colours spaced evenly from 0 to 1,
/// one byte per component, the viewer blending between them. Returns the
/// object's number.
fn sampled_function_in(ft: &tracedraw_core::Fountain, pdf: &mut Pdf, cmyk: bool) -> usize {
    let stops = ft.resolved_stops();
    let n = SAMPLED_FUNCTION_SIZE;
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut data = Vec::with_capacity(n * 4);
    for i in 0..n {
        let pos = i as f64 / (n - 1) as f64;
        let c = tracedraw_core::style::sample_stop(&stops, pos).color;
        if cmyk {
            if let Color::Cmyk { c, m, y, k } = c.convert_to("CMYK") {
                data.extend_from_slice(&[byte(c), byte(m), byte(y), byte(k)]);
            } else {
                let [r, g, b] = c.to_rgb8();
                data.extend_from_slice(&rgb_to_cmyk_bytes(&[r, g, b]));
            }
        } else {
            data.extend_from_slice(&c.to_rgb8());
        }
    }
    let range = if cmyk {
        "[0 1 0 1 0 1 0 1]"
    } else {
        "[0 1 0 1 0 1]"
    };
    pdf.stream(
        &format!("/FunctionType 0 /Domain [0 1] /Range {range} /Size [{n}] /BitsPerSample 8"),
        &data,
    )
}

/// Every colour of the fountain is a print colour (CMYK, gray, a spot
/// ink or registration): its shading goes in CMYK in every file. In RGB a
/// CMYK blend, black to white for one, printed on all four plates.
fn print_colours_only(ft: &tracedraw_core::Fountain) -> bool {
    !ft.stops.is_empty()
        && ft.stops.iter().all(|s| {
            matches!(
                s.color,
                Color::Cmyk { .. } | Color::Gray { .. } | Color::Spot { .. } | Color::Registration
            )
        })
}

/// PDF stitching function over the fountain's stops (type 3 wrapping type 2
/// segments), or a single type 2 function for two stops.
fn stitching_function_in(ft: &tracedraw_core::Fountain, cmyk_only: bool) -> String {
    stitching_function_with(ft, &|c| color_array(c, cmyk_only))
}

/// A fountain of tints of one spot ink: every colour is that ink, or a
/// colour of no ink at all (white). Not one whose colours follow a hue
/// path or a smooth blend, which a spot tint cannot.
fn one_spot_ink(ft: &tracedraw_core::Fountain) -> Option<u32> {
    if ft.has_blend_options() && !ft.hard_edged() {
        return None;
    }
    let mut ink = None;
    for s in &ft.stops {
        match s.color {
            Color::Spot { ink: i, .. } => match ink {
                None => ink = Some(i),
                Some(j) if j == i => {}
                Some(_) => return None,
            },
            c if spot_tint(c) == 0.0 => {}
            _ => return None,
        }
    }
    ink
}

/// The tint of a stop in a fountain of one spot ink: the ink's tint, 0
/// for white (no ink).
fn spot_tint(c: Color) -> f64 {
    match c {
        Color::Spot { tint, .. } if tint.is_finite() => tint.clamp(0.0, 1.0) as f64,
        Color::Cmyk { c, m, y, k } if c == 0.0 && m == 0.0 && y == 0.0 && k == 0.0 => 0.0,
        Color::Gray { v } if v >= 1.0 => 0.0,
        Color::Rgb { r, g, b } if r >= 1.0 && g >= 1.0 && b >= 1.0 => 0.0,
        _ => -1.0,
    }
}

/// The stitching function over the fountain's stops, each colour written
/// by `array`.
fn stitching_function_with(
    ft: &tracedraw_core::Fountain,
    array: &dyn Fn(Color) -> String,
) -> String {
    let rgb_array = array;
    // One run of stops with the edge pad, repeats, mirror and inversion
    // worked in.
    let mut stops: Vec<(f64, Color)> = ft
        .resolved_stops()
        .iter()
        .map(|s| (s.pos.clamp(0.0, 1.0), s.color))
        .collect();
    stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if stops.is_empty() {
        stops.push((0.0, Color::BLACK));
    }
    if stops.len() == 1 {
        stops.push((1.0, stops[0].1));
    }
    if stops.len() == 2 {
        return format!(
            "<< /FunctionType 2 /Domain [0 1] /C0 {} /C1 {} /N 1 >>",
            rgb_array(stops[0].1),
            rgb_array(stops[1].1)
        );
    }
    // Normalise to [0,1]: pad the first and last stop to the ends.
    let first = stops[0].0;
    let last = stops[stops.len() - 1].0;
    let span = (last - first).max(1e-6);
    let mut funcs = String::new();
    let mut bounds = String::new();
    let mut encode = String::new();
    // Segments of no width (a hard edge between two colours) are left
    // out, so the bounds rise strictly; the next segment starts with the
    // new colour.
    let segments: Vec<_> = stops
        .windows(2)
        .filter(|w| w[1].0 - w[0].0 > 1e-9)
        .collect();
    if segments.is_empty() {
        return format!(
            "<< /FunctionType 2 /Domain [0 1] /C0 {} /C1 {} /N 1 >>",
            rgb_array(stops[0].1),
            rgb_array(stops[stops.len() - 1].1)
        );
    }
    for (i, w) in segments.iter().enumerate() {
        let _ = write!(
            funcs,
            "<< /FunctionType 2 /Domain [0 1] /C0 {} /C1 {} /N 1 >> ",
            rgb_array(w[0].1),
            rgb_array(w[1].1)
        );
        encode.push_str("0 1 ");
        if i + 1 < segments.len() {
            let _ = write!(bounds, "{} ", f((w[1].0 - first) / span));
        }
    }
    format!(
        "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{}] /Encode [{}] >>",
        funcs.trim_end(),
        bounds.trim_end(),
        encode.trim_end()
    )
}

/// An outline's own paint other than a plain colour, ready for page
/// space: a mesh's nodes go through the object's `transform`.
fn outline_paint(s: &tracedraw_core::Stroke, transform: Affine) -> Option<Fill> {
    match s.fill.as_deref()? {
        Fill::None | Fill::Solid(_) => None,
        Fill::Mesh(m) => Some(Fill::Mesh(m.transformed(transform))),
        other => Some(other.clone()),
    }
}

/// Rasterise a pattern, texture, mesh or shaped gradient fill over
/// `bounds` at 150 dpi (a shaped gradient follows `path`).
fn rasterise_fill(
    fill: &Fill,
    path: &tracedraw_core::BezPath,
    bounds: tracedraw_core::geometry::Rect,
) -> Option<(Vec<u8>, u32, u32)> {
    let pm = match fill {
        Fill::Fountain(_) => tracedraw_render::render_fill_image_in(fill, path, 150.0)?,
        _ => tracedraw_render::render_fill_image(fill, bounds, 150.0)?,
    };
    let (w, h) = (pm.width(), pm.height());
    Some((pm.encode_png().ok()?, w, h))
}

/// The C, M, Y and K bytes of a CMYK picture, interleaved a pixel at a
/// time, from the ink channels it keeps (`Shape::picture_inks`) while
/// they still fit its pixels; `None` for other pictures, and for ones
/// with spot ink channels.
fn process_inks(shape: &Shape, png: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    use tracedraw_core::picture_inks::PictureInk;
    let inks = shape.picture_inks.as_deref()?;
    if !inks.fits(png) || inks.inks != (0..4).map(PictureInk::Process).collect::<Vec<_>>() {
        return None;
    }
    let planes = image::load_from_memory(&inks.png).ok()?.to_luma8();
    let n = (w as usize).checked_mul(h as usize)?;
    if planes.width() != w || planes.height() as usize != h as usize * 4 {
        return None;
    }
    let raw = planes.into_raw();
    if raw.len() < n * 4 {
        return None;
    }
    let raw = &raw;
    Some(
        (0..n)
            .flat_map(|i| (0..4).map(move |c| raw[c * n + i]))
            .collect(),
    )
}

/// RGB samples and, when any pixel is not opaque, the alpha channel.
fn decode_png_rgb_alpha(png: &[u8]) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let pm = tiny_skia::Pixmap::decode_png(png).ok()?;
    let mut rgb = Vec::with_capacity((pm.width() * pm.height() * 3) as usize);
    let mut alpha = Vec::with_capacity((pm.width() * pm.height()) as usize);
    let mut any = false;
    for p in pm.pixels() {
        let c = p.demultiply();
        rgb.extend_from_slice(&[c.red(), c.green(), c.blue()]);
        alpha.push(c.alpha());
        any |= c.alpha() != 255;
    }
    Some((rgb, any.then_some(alpha)))
}

fn flate(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = e.write_all(data);
    e.finish().unwrap_or_default()
}

/// The link areas of `shapes`: each linked object's bounds (in page
/// millimetres, `parent` applied) with its link. A linked group's link
/// covers its children; hidden objects have none.
fn link_areas(
    shapes: &[Shape],
    symbols: &[tracedraw_core::Symbol],
    parent: Affine,
    out: &mut Vec<(Rect, String)>,
) {
    use tracedraw_core::geometry::Shape as _;
    for s in shapes {
        if !s.visible {
            continue;
        }
        let transform = parent * s.transform;
        if let Some(link) = s.link.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
            let r = (transform * s.local_path_with(symbols)).bounding_box();
            if r.width() > 0.0 || r.height() > 0.0 {
                out.push((r, link.to_string()));
            }
            continue;
        }
        if let ShapeKind::Group { children } = &s.kind {
            link_areas(children, symbols, transform, out);
        }
    }
}

/// What a link annotation does: `#page=n` goes to the top of page n of
/// the file; anything else is opened as an address (made 7-bit, as the
/// standard asks, by percent-encoding the rest).
fn link_target(
    link: &str,
    page_ids: &[usize],
    doc: &Document,
    bleed: f64,
    mm_pt: f64,
) -> Option<String> {
    if let Some(n) = link.strip_prefix("#page=") {
        let n: usize = n.trim().parse().ok()?;
        let index = n.checked_sub(1)?;
        let id = page_ids.get(index)?;
        let top = (doc.pages.get(index)?.size.height + 2.0 * bleed) * mm_pt;
        return Some(format!("/Dest [{id} 0 R /XYZ 0 {} null]", f(top)));
    }
    let mut uri = String::with_capacity(link.len());
    for b in link.bytes() {
        if b.is_ascii_graphic() {
            uri.push(b as char);
        } else {
            let _ = write!(uri, "%{b:02X}");
        }
    }
    Some(format!("/A << /S /URI /URI {} >>", pdf_text(&uri)))
}

pub fn document_to_pdf(doc: &Document) -> Vec<u8> {
    document_to_pdf_with(doc, &PdfOptions::default())
}

/// Objects that need flattening for X-1a/X-3: non-opaque ones and those
/// with transparency or lens effects.
fn needs_flattening(s: &Shape) -> bool {
    if s.opacity < 1.0 || s.opacity_mask.is_some() {
        return true;
    }
    // A drop shadow is a soft, see-through picture.
    if s.shadow.is_some_and(|sh| sh.opacity > 0.0) {
        return true;
    }
    if s.effects.iter().any(|e| {
        matches!(
            e,
            tracedraw_core::live::Effect::Transparency { .. }
                | tracedraw_core::live::Effect::Lens(_)
        )
    }) {
        return true;
    }
    match &s.kind {
        ShapeKind::Group { children } => children.iter().any(needs_flattening),
        ShapeKind::ClipFrame { frame, contents } => {
            needs_flattening(frame) || contents.iter().any(needs_flattening)
        }
        ShapeKind::Bitmap { png, .. } => {
            // Any transparent pixel.
            tiny_skia::Pixmap::decode_png(png)
                .map(|pm| pm.pixels().iter().any(|p| p.alpha() != 255))
                .unwrap_or(false)
        }
        _ => false,
    }
}

/// Replace every object that needs flattening by a raster of everything
/// drawn up to and including it, cropped to its bounds, so the composite
/// is kept without transparency in the file.
///
/// A group that is not see-through itself is opened, so only the objects
/// in it that need flattening turn into pictures, not the whole group
/// (#3929). With `inks` (PDF/X-1a) the picture also keeps the process
/// inks the objects blend to, so it prints in the drawing's own CMYK
/// colours instead of inks made again from screen colours, which came
/// out duller and put a rich black on the black plate alone (#3942,
/// #3929).
fn flatten_page(
    doc: &Document,
    page: &tracedraw_core::document::Page,
    dpi: f64,
    inks: bool,
) -> Vec<Shape> {
    let layers = doc.layers_drawn_for_page(page.id).unwrap_or_default();
    let mut ordered: Vec<Shape> = Vec::new();
    for s in layers
        .iter()
        .filter(|l| l.visible && l.printable)
        .flat_map(|l| l.shapes.iter())
    {
        open_for_flattening(s.clone(), &mut ordered);
    }
    let mut out: Vec<Shape> = Vec::with_capacity(ordered.len());
    let page_rect = page.rect();
    for (i, s) in ordered.iter().enumerate() {
        if !needs_flattening(s) {
            out.push(s.clone());
            continue;
        }
        // With the drop shadow, which reaches past the object.
        let mut b = s.bounds();
        if let Some(sh) = &s.shadow {
            b = b.union(sh.bounds(b));
        }
        let b = b.intersect(page_rect);
        if b.width() <= 0.0 || b.height() <= 0.0 {
            continue;
        }
        // A document with this page's objects up to here.
        let mut tmp = Document::new("flatten", page.size);
        tmp.symbols = doc.symbols.clone();
        tmp.pages[0].background = page.background.clone();
        tmp.pages[0].layers[0].shapes = ordered[..=i].to_vec();
        let pid = tmp.pages[0].id;
        let Some(pm) = tracedraw_render::render_page_image(&tmp, pid, dpi) else {
            out.push(s.clone());
            continue;
        };
        let zoom = dpi / 25.4;
        let x0 = (b.x0 * zoom).floor().max(0.0) as i32;
        let y0 = ((page.size.height - b.y1) * zoom).floor().max(0.0) as i32;
        let x1 = ((b.x1 * zoom).ceil() as i32).min(pm.width() as i32);
        let y1 = (((page.size.height - b.y0) * zoom).ceil() as i32).min(pm.height() as i32);
        let Some(rect) =
            tiny_skia::IntRect::from_xywh(x0, y0, (x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32)
        else {
            out.push(s.clone());
            continue;
        };
        let Some(crop) = pm.clone_rect(rect) else {
            out.push(s.clone());
            continue;
        };
        let Ok(png) = crop.encode_png() else {
            out.push(s.clone());
            continue;
        };
        let planes = if inks {
            ink_planes(&tmp, &ordered[..=i], b, dpi, rect)
        } else {
            None
        };
        let mut raster = Shape::new(
            s.id,
            ShapeKind::Bitmap {
                rect: Rect::new(
                    x0 as f64 / zoom,
                    page.size.height - y1 as f64 / zoom,
                    x1 as f64 / zoom,
                    page.size.height - y0 as f64 / zoom,
                ),
                width_px: crop.width(),
                height_px: crop.height(),
                png: png.into(),
                fx: None,
            },
        );
        raster.fill = Fill::None;
        raster.stroke = None;
        raster.name = s.name.clone();
        if let (Some(planes), ShapeKind::Bitmap { png, .. }) = (planes, &raster.kind) {
            raster.cmyk_bitmap = true;
            raster.picture_inks = Some(Box::new(tracedraw_core::picture_inks::PictureInks::cmyk(
                png,
                planes.into(),
            )));
        }
        out.push(raster);
    }
    out
}

/// The transparency masks of `orig` put back on `mapped`, its copy with
/// other colours: a mask's greys are how see-through the object is, not
/// a colour to print.
fn keep_masks(orig: &Shape, mapped: &mut Shape) {
    mapped.opacity_mask = orig.opacity_mask;
    for (e, o) in mapped.effects.iter_mut().zip(&orig.effects) {
        if let (
            tracedraw_core::live::Effect::Transparency { mask, .. },
            tracedraw_core::live::Effect::Transparency { mask: m0, .. },
        ) = (e, o)
        {
            *mask = m0.clone();
        }
    }
    match (&mut mapped.kind, &orig.kind) {
        (ShapeKind::Group { children }, ShapeKind::Group { children: c0 }) => {
            for (c, o) in children.iter_mut().zip(c0) {
                keep_masks(o, c);
            }
        }
        (
            ShapeKind::ClipFrame { frame, contents },
            ShapeKind::ClipFrame {
                frame: f0,
                contents: k0,
            },
        ) => {
            keep_masks(f0, frame);
            for (c, o) in contents.iter_mut().zip(k0) {
                keep_masks(o, c);
            }
        }
        _ => {}
    }
}

/// `s` into `out` for flattening: a group with no transparency, shadow,
/// mask or effect of its own that holds objects needing flattening as
/// its objects one by one, placed as the group placed them.
fn open_for_flattening(s: Shape, out: &mut Vec<Shape>) {
    let plain = s.opacity >= 1.0
        && s.opacity_mask.is_none()
        && s.shadow.is_none()
        && s.effects.is_empty()
        && s.visible;
    match s.kind {
        ShapeKind::Group { children } if plain && children.iter().any(needs_flattening) => {
            for mut c in children {
                c.absorb(s.transform);
                open_for_flattening(c, out);
            }
        }
        kind => out.push(Shape { kind, ..s }),
    }
}

/// Whether the process inks of `shapes` can be drawn one ink at a time
/// as grey: only flat colours, fountains and meshes blended normally,
/// no pictures, patterns, lenses or merge modes, whose look does not
/// follow from each ink alone.
fn inks_draw_alone(shapes: &[Shape]) -> bool {
    fn ok(s: &Shape) -> bool {
        if !matches!(
            s.fill,
            Fill::None | Fill::Solid(_) | Fill::Fountain(_) | Fill::Mesh(_)
        ) {
            return false;
        }
        if s.effects.iter().any(|e| match e {
            tracedraw_core::live::Effect::Transparency { merge, .. } => {
                *merge != tracedraw_core::live::MergeMode::Normal
            }
            _ => true,
        }) {
            return false;
        }
        match &s.kind {
            ShapeKind::Bitmap { .. } => false,
            ShapeKind::Group { children } => children.iter().all(ok),
            ShapeKind::ClipFrame { frame, contents } => ok(frame) && contents.iter().all(ok),
            _ => true,
        }
    }
    shapes.iter().all(ok)
}

/// The C, M, Y and K planes of the part `rect` (in pixels at `dpi`, the
/// page box `b` in mm) of `tmp`'s page, which holds `shapes`: each ink
/// drawn alone as grey, so normal blending of the objects mixes each ink
/// as it mixes the screen colours. One 8-bit grey PNG, the four planes
/// one under the other, 255 full ink; `None` when the objects' inks do
/// not draw alone.
fn ink_planes(
    tmp: &Document,
    shapes: &[Shape],
    b: tracedraw_core::geometry::Rect,
    dpi: f64,
    rect: tiny_skia::IntRect,
) -> Option<Vec<u8>> {
    let near: Vec<&Shape> = shapes
        .iter()
        .filter(|s| {
            let r = s.bounds();
            r.x1 >= b.x0 && r.x0 <= b.x1 && r.y1 >= b.y0 && r.y0 <= b.y1
        })
        .collect();
    if !inks_draw_alone(&near.into_iter().cloned().collect::<Vec<_>>()) {
        return None;
    }
    if tmp.pages[0].background.is_some() {
        return None;
    }
    let ink_of = |c: Color| -> [f32; 4] {
        match c {
            Color::Cmyk { c, m, y, k } => [c, m, y, k],
            Color::Registration => [1.0; 4],
            Color::Gray { v } => [0.0, 0.0, 0.0, 1.0 - v.clamp(0.0, 1.0)],
            Color::Spot {
                tint, c, m, y, k, ..
            } => [c * tint, m * tint, y * tint, k * tint],
            other => match other.convert_to("CMYK") {
                Color::Cmyk { c, m, y, k } => [c, m, y, k],
                _ => [0.0, 0.0, 0.0, 1.0],
            },
        }
    };
    let (w, h) = (rect.width(), rect.height());
    let n = (w as usize) * (h as usize);
    let mut planes = vec![0u8; n * 4];
    for ink in 0..4 {
        let mut one = tmp.clone();
        for (s, orig) in one.pages[0].layers[0]
            .shapes
            .iter_mut()
            .zip(&tmp.pages[0].layers[0].shapes)
        {
            tracedraw_core::color_convert::map_shape_colors(s, &|c| Color::Gray {
                v: 1.0 - ink_of(c)[ink].clamp(0.0, 1.0),
            });
            keep_masks(orig, s);
        }
        let pid = one.pages[0].id;
        let pm = tracedraw_render::render_page_image(&one, pid, dpi)?;
        let crop = pm.clone_rect(rect)?;
        if crop.width() != w || crop.height() != h {
            return None;
        }
        for (i, p) in crop.pixels().iter().enumerate() {
            // Over white paper: no ink where nothing is drawn.
            let c = p.demultiply();
            let a = c.alpha() as u32;
            let grey = (c.red() as u32 * a + 255 * (255 - a)) / 255;
            planes[ink * n + i] = 255 - grey as u8;
        }
    }
    let img = image::GrayImage::from_raw(w, h * 4, planes)?;
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageLuma8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .ok()?;
    Some(out.into_inner())
}

/// The resolution opacity masks are drawn at in PDF output.
const MASK_DPI: f64 = 300.0;

/// The resolution drop shadows are drawn at in PDF output.
const SHADOW_DPI: f64 = 300.0;

/// The outer shadows and glows among `effects`, as the drop shadows the
/// drawing window draws them with beneath the object.
pub(crate) fn effect_shadows(
    effects: &[tracedraw_core::live::Effect],
) -> Vec<tracedraw_core::Shadow> {
    use tracedraw_core::live::Effect;
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::OuterShadow {
                offset,
                color,
                opacity,
                blur,
                merge,
            } => Some(tracedraw_core::Shadow {
                offset: *offset,
                opacity: *opacity,
                blur: *blur,
                color: *color,
                merge: *merge,
                ..Default::default()
            }),
            Effect::Glow {
                inner: false,
                color,
                opacity,
                blur,
                merge,
            } => Some(tracedraw_core::Shadow {
                offset: tracedraw_core::geometry::Vec2::ZERO,
                opacity: *opacity,
                blur: *blur,
                color: *color,
                merge: *merge,
                feather_direction: tracedraw_core::shadow::FeatherDirection::Outside,
                ..Default::default()
            }),
            _ => None,
        })
        .filter(|sh| sh.opacity.is_finite() && sh.opacity > 0.0)
        .collect()
}

/// Effects drawn on the object's own pixels that a PDF has no form for:
/// a blur, an inner glow, a soft edge, a halftone, grain.
fn drawn_on_its_pixels(s: &Shape) -> bool {
    use tracedraw_core::live::Effect;
    crate::needs_picture(s)
        || s.effects.iter().any(|e| match e {
            Effect::GaussianBlur { radius, pins } => {
                tracedraw_core::live::blur_reach(*radius, pins) > 0.0
            }
            Effect::Glow { inner: true, opacity, .. } => *opacity > 0.0,
            Effect::Feather { radius } => *radius > 0.0,
            _ => false,
        })
}

/// Whether `s` is or holds a picture (at any depth).
fn holds_picture(s: &Shape) -> bool {
    match &s.kind {
        ShapeKind::Bitmap { .. } => true,
        ShapeKind::Group { children } => children.iter().any(holds_picture),
        ShapeKind::ClipFrame { frame, contents } => {
            holds_picture(frame) || contents.iter().any(holds_picture)
        }
        _ => false,
    }
}

/// The PDF blend mode closest to a merge mode (the drawing window's blend
/// for it, see `tracedraw_render::merge_blend`), of a shadow or a
/// transparency. Modes with no PDF blend draw normally.
fn pdf_blend_mode(merge: tracedraw_core::live::MergeMode) -> &'static str {
    use tracedraw_core::live::MergeMode as M;
    match merge {
        M::Multiply | M::Texturize | M::Subtract => "Multiply",
        M::Difference => "Difference",
        // Add has no PDF blend; Screen is the nearest: it lightens too
        // and black leaves the backdrop as it is (#1238, lamps whose
        // glints are added over them went out black).
        M::Add | M::Divide | M::Screen => "Screen",
        M::IfLighter => "Lighten",
        M::IfDarker => "Darken",
        M::Hue => "Hue",
        M::Saturation => "Saturation",
        M::Color => "Color",
        M::Lightness => "Luminosity",
        M::Invert | M::Exclusion => "Exclusion",
        M::Overlay => "Overlay",
        M::SoftLight => "SoftLight",
        M::HardLight => "HardLight",
        M::ColorDodge => "ColorDodge",
        M::ColorBurn => "ColorBurn",
        M::Normal | M::And | M::Or | M::Xor | M::Red | M::Green | M::Blue | M::Behind => "Normal",
    }
}

/// `shape` (placed by `parent`) drawn on its own as a bitmap object with
/// its transparency, covering its bounds; the resolution drops so the
/// picture stays within 40 million pixels.
pub(crate) fn raster_of(
    shape: &Shape,
    parent: Affine,
    symbols: &[tracedraw_core::Symbol],
    dpi: f64,
) -> Option<Shape> {
    raster_within(shape, parent, symbols, dpi, 0.0)
}

/// [`raster_of`] covering `reach` mm more each way, for what the object's
/// effects draw past its outline (a shadow, a glow, a blur).
pub(crate) fn raster_within(
    shape: &Shape,
    parent: Affine,
    symbols: &[tracedraw_core::Symbol],
    dpi: f64,
    reach: f64,
) -> Option<Shape> {
    let b = parent
        .transform_rect_bbox(shape.bounds())
        .inflate(reach.max(0.0), reach.max(0.0));
    if !(b.width() > 0.0 && b.height() > 0.0 && b.width().is_finite() && b.height().is_finite()) {
        return None;
    }
    let area_in2 = (b.width() / 25.4) * (b.height() / 25.4);
    let dpi = dpi.min((40.0e6 / area_in2.max(1e-9)).sqrt()).max(1.0);
    let mut tmp = Document::new("mask", tracedraw_core::Size::new(b.width(), b.height()));
    tmp.symbols = symbols.to_vec();
    let mut placed = shape.clone();
    placed.transform = Affine::translate((-b.x0, -b.y0)) * parent * shape.transform;
    tmp.pages[0].background = None;
    tmp.pages[0].layers[0].shapes = vec![placed];
    let pid = tmp.pages[0].id;
    // On a transparent background (not the white page of a page picture).
    let zoom = dpi / 25.4;
    let (w, h) = (
        (b.width() * zoom).ceil().max(1.0) as u32,
        (b.height() * zoom).ceil().max(1.0) as u32,
    );
    let pm = tracedraw_render::render_page(
        &tmp,
        pid,
        &tracedraw_render::RenderOptions {
            width: w,
            height: h,
            view: tracedraw_render::ViewTransform {
                zoom,
                origin_x: 0.0,
                origin_y: h as f64,
                stretch_y: 1.0,
            },
            ..Default::default()
        },
    )?;
    let png = pm.encode_png().ok()?;
    let mut raster = Shape::new(
        shape.id,
        ShapeKind::Bitmap {
            // Whole pixels: the picture reaches a little past the bounds.
            rect: Rect::new(b.x0, b.y0, b.x0 + w as f64 / zoom, b.y0 + h as f64 / zoom),
            width_px: pm.width(),
            height_px: pm.height(),
            png: png.into(),
            fx: None,
        },
    );
    raster.fill = Fill::None;
    raster.stroke = None;
    Some(raster)
}

/// Write every page with the given options (PDF/X, bleed, metadata).
pub fn document_to_pdf_with(doc: &Document, opts: &PdfOptions) -> Vec<u8> {
    document_to_pdf_report(doc, opts).0
}

/// [`document_to_pdf_with`], with what went into the file: its fonts and
/// the fonts whose text became curves.
pub fn document_to_pdf_report(doc: &Document, opts: &PdfOptions) -> (Vec<u8>, PdfReport) {
    let doc = &*crate::for_export(doc, None);
    let std_ = opts.standard;
    let mut pdf = Pdf {
        objects: Vec::new(),
        spot_spaces: std::collections::HashMap::new(),
        cmyk_only: std_.cmyk_only() || (std_ == PdfStandard::None && opts.cmyk),
        allow_alpha: !std_.flatten(),
        encrypt_id: None,
        fonts: Vec::new(),
        bad_fonts: Vec::new(),
        report: PdfReport::default(),
        images: opts.images,
        painted: Default::default(),
    };
    // PDF/X wants every font in the file.
    let text_mode = (!opts.text.as_curves).then_some(TextMode {
        embed: opts.text.embed_fonts || std_ != PdfStandard::None,
        embed_base14: opts.text.embed_base14 || std_ != PdfStandard::None,
    });
    pdf.add_str(String::new()); // 1: catalog, filled at the end
    pdf.add_str(String::new()); // 2: pages
    let bleed = if opts.bleed_mm.is_finite() {
        opts.bleed_mm.max(0.0)
    } else {
        0.0
    };
    let slug = if opts.marks_margin_mm.is_finite() {
        opts.marks_margin_mm.clamp(0.0, 100.0)
    } else {
        0.0
    };
    // From the media box's edge to the page: the marks margin and the bleed.
    let edge = slug + bleed;
    let flatten_dpi = if opts.flatten_dpi > 0.0 {
        opts.flatten_dpi
    } else {
        300.0
    };
    // Points of the file per page millimetre, for boxes and links.
    let reduction = if opts.page_reduction.is_finite() && opts.page_reduction > 1.0 {
        opts.page_reduction
    } else {
        1.0
    };
    let mm_pt = MM_PT / reduction;
    let mut page_ids = Vec::new();
    // Each page's link areas, made into annotations once every page has
    // its object (a link can go to a later page).
    let mut page_link_areas: Vec<Vec<(Rect, String)>> = Vec::new();
    for (page_no, page) in doc.pages.iter().enumerate() {
        let mut areas = Vec::new();
        // PDF/X allows no link annotations on the page.
        if std_ == PdfStandard::None {
            let offset = Affine::translate((edge, edge));
            for layer in doc
                .layers_drawn_for_page(page.id)
                .unwrap_or_default()
                .iter()
                .filter(|l| l.visible && l.printable)
            {
                link_areas(&layer.shapes, &doc.symbols, offset, &mut areas);
            }
        }
        page_link_areas.push(areas);
        let flat = if std_.flatten() {
            Some(flatten_page(doc, page, flatten_dpi, std_ == PdfStandard::X1a))
        } else {
            None
        };
        let mut w = PageWriter {
            content: String::new(),
            pdf: &mut pdf,
            shadings: Vec::new(),
            patterns: Vec::new(),
            pattern_keys: Vec::new(),
            page_origin: tracedraw_core::geometry::Point::new(edge, edge),
            gstates: Vec::new(),
            images: Vec::new(),
            symbols: &doc.symbols,
            inks: &doc.inks,
            spaces: Vec::new(),
            fonts: Vec::new(),
            text: text_mode,
            media: Rect::new(
                0.0,
                0.0,
                page.size.width + 2.0 * edge,
                page.size.height + 2.0 * edge,
            ),
        };
        let marks = opts.page_marks.get(page_no).filter(|m| !m.is_empty());
        if slug > 0.0 {
            // The drawing stops at the bleed: the marks margin stays clear.
            let _ = writeln!(
                w.content,
                "q {} {} {} {} re W n",
                f(slug * MM_PT),
                f(slug * MM_PT),
                f((page.size.width + 2.0 * bleed) * MM_PT),
                f((page.size.height + 2.0 * bleed) * MM_PT)
            );
        }
        let offset = Affine::translate((edge, edge));
        if let Some(bg) = &page.background {
            // The page's background covers its bleed too.
            let mut bg_shape = Shape::new(
                tracedraw_core::ShapeId(0),
                ShapeKind::Rect {
                    rect: page.rect().inflate(bleed, bleed),
                    radius: 0.0,
                    corners: None,
                },
            );
            bg_shape.fill = bg.clone();
            bg_shape.stroke = None;
            w.shape(&bg_shape, offset);
        }
        match &flat {
            Some(shapes) => {
                for s in shapes {
                    w.shape(s, offset);
                }
            }
            None => {
                let layers = doc.layers_drawn_for_page(page.id).unwrap_or_default();
                for layer in layers.iter().filter(|l| l.visible && l.printable) {
                    for s in &layer.shapes {
                        w.shape(s, offset);
                    }
                }
            }
        }
        if slug > 0.0 {
            w.content.push_str("Q\n");
        }
        for s in marks.into_iter().flatten() {
            w.shape(s, offset);
        }
        let PageWriter {
            content,
            shadings,
            patterns,
            gstates,
            images,
            spaces,
            fonts,
            ..
        } = w;
        let mut res = resource_dict(&shadings, &patterns, &spaces, &gstates, &fonts, &images);
        // A reduced page draws its content as one form, scaled: patterns
        // and shadings follow a form's matrix, not one set on the page.
        let form = if reduction > 1.0 {
            format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 {} {}] /Resources {res}",
                f((page.size.width + 2.0 * edge) * MM_PT),
                f((page.size.height + 2.0 * edge) * MM_PT)
            )
        } else {
            String::new()
        };
        let mut content_id = if pdf.images.compress_content {
            let data = flate(content.as_bytes());
            pdf.stream(&format!("{form} /Filter /FlateDecode"), &data)
        } else {
            pdf.stream(&form, content.as_bytes())
        };
        if reduction > 1.0 {
            res = format!("<< /XObject << /Page {content_id} 0 R >> >>");
            let k = 1.0 / reduction;
            content_id = pdf.stream("", format!("q {k} 0 0 {k} 0 0 cm /Page Do Q").as_bytes());
        }
        let (mw, mh) = (
            (page.size.width + 2.0 * edge) * mm_pt,
            (page.size.height + 2.0 * edge) * mm_pt,
        );
        let boxes = if std_ != PdfStandard::None || edge > 0.0 {
            format!(
                " /TrimBox [{} {} {} {}] /BleedBox [{} {} {} {}]",
                f(edge * mm_pt),
                f(edge * mm_pt),
                f((edge + page.size.width) * mm_pt),
                f((edge + page.size.height) * mm_pt),
                f(slug * mm_pt),
                f(slug * mm_pt),
                f((edge + bleed + page.size.width) * mm_pt),
                f((edge + bleed + page.size.height) * mm_pt)
            )
        } else {
            String::new()
        };
        let group = if pdf.cmyk_only && pdf.allow_alpha {
            " /Group << /S /Transparency /CS /DeviceCMYK >>"
        } else {
            ""
        };
        let page_id = pdf.add_str(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}]{boxes}{group} /Contents {} 0 R /Resources {} >>",
            f(mw),
            f(mh),
            content_id,
            res
        ));
        page_ids.push(page_id);
    }
    pdf.finish_fonts(&opts.text);
    // Link annotations: a web or mail address, or a page of the file.
    for (areas, &page_id) in page_link_areas.iter().zip(&page_ids) {
        let mut annots = Vec::new();
        for (rect, link) in areas {
            let Some(target) = link_target(link, &page_ids, doc, edge, mm_pt) else {
                continue;
            };
            let id = pdf.add_str(format!(
                "<< /Type /Annot /Subtype /Link /Rect [{} {} {} {}] /Border [0 0 0] {target} >>",
                f(rect.x0 * mm_pt),
                f(rect.y0 * mm_pt),
                f(rect.x1 * mm_pt),
                f(rect.y1 * mm_pt)
            ));
            annots.push(format!("{id} 0 R"));
        }
        if annots.is_empty() {
            continue;
        }
        let body = &mut pdf.objects[page_id - 1];
        if body.ends_with(b" >>") {
            body.truncate(body.len() - 3);
            body.extend_from_slice(format!(" /Annots [{}] >>", annots.join(" ")).as_bytes());
        }
    }
    let kids: Vec<String> = page_ids.iter().map(|id| format!("{id} 0 R")).collect();
    pdf.objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids.join(" "),
        page_ids.len()
    )
    .into_bytes();
    // Info dictionary and metadata.
    let title = opts
        .title
        .clone()
        .unwrap_or_else(|| doc.title.clone())
        .trim()
        .to_string();
    let title = if title.is_empty() {
        "Untitled".to_string()
    } else {
        title
    };
    let date = pdf_date();
    let mut info = format!(
        "<< /Title {} /Creator (TraceDraw) /Producer (TraceDraw) /CreationDate {} /ModDate {}",
        pdf_text_any(&title),
        pdf_text(&date),
        pdf_text(&date)
    );
    // Author, subject and keywords: the options', else the document's
    // properties; an empty value leaves the entry out.
    let pick = |given: &Option<String>, own: &str| -> String {
        given.as_deref().unwrap_or(own).trim().to_string()
    };
    let author = pick(&opts.author, &doc.metadata.author);
    let subject = pick(&opts.subject, &doc.metadata.subject);
    let keywords = pick(&opts.keywords, &doc.metadata.keywords);
    for (key, value) in [
        ("Author", &author),
        ("Subject", &subject),
        ("Keywords", &keywords),
    ] {
        if !value.is_empty() {
            let _ = write!(info, " /{key} {}", pdf_text_any(value));
        }
    }
    if std_ != PdfStandard::None {
        let _ = write!(
            info,
            " /Trapped /False /GTS_PDFXVersion {}",
            pdf_text(std_.name())
        );
        if std_ == PdfStandard::X1a {
            let _ = write!(info, " /GTS_PDFXConformance {}", pdf_text(std_.name()));
        }
    }
    info.push_str(" >>");
    let info_id = pdf.add_str(info);
    let mut catalog = String::from("<< /Type /Catalog /Pages 2 0 R");
    // Bookmarks: one per page, in page order, each to the page's top.
    if opts.bookmarks && !page_ids.is_empty() {
        let outlines = pdf.add_str(String::new());
        let first = pdf.objects.len() + 1;
        let n = page_ids.len();
        for (i, (page, &page_id)) in doc.pages.iter().zip(&page_ids).enumerate() {
            let id = first + i;
            let name = page.name.trim();
            let title = if name.is_empty() {
                format!("Page {}", i + 1)
            } else {
                name.to_string()
            };
            let top = (page.size.height + 2.0 * edge) * mm_pt;
            let mut item = format!(
                "<< /Title {} /Parent {outlines} 0 R /Dest [{page_id} 0 R /XYZ 0 {} null]",
                pdf_text_any(&title),
                f(top)
            );
            if i > 0 {
                let _ = write!(item, " /Prev {} 0 R", id - 1);
            }
            if i + 1 < n {
                let _ = write!(item, " /Next {} 0 R", id + 1);
            }
            item.push_str(" >>");
            pdf.add_str(item);
        }
        pdf.objects[outlines - 1] = format!(
            "<< /Type /Outlines /First {first} 0 R /Last {} 0 R /Count {n} >>",
            first + n - 1
        )
        .into_bytes();
        let _ = write!(catalog, " /Outlines {outlines} 0 R");
        if opts.show_bookmarks {
            catalog.push_str(" /PageMode /UseOutlines");
        }
    }
    let security = opts.security.as_ref().filter(|_| std_ == PdfStandard::None);
    if security.is_some() {
        // AES-256 (revision 6) came with PDF 1.7, extension level 8.
        catalog.push_str(" /Extensions << /ADBE << /BaseVersion /1.7 /ExtensionLevel 8 >> >>");
    }
    if std_ == PdfStandard::None && opts.embed_profile {
        if let Some(icc) = opts.output_profile.as_deref().filter(|i| icc_channels(i) > 0) {
            let condition = profile_condition(icc);
            let n = icc_channels(icc);
            let id = pdf.stream(&format!("/N {n}"), icc);
            let intent = pdf.add_str(format!(
                "<< /Type /OutputIntent /S /GTS_PDFA1 /OutputConditionIdentifier {} /Info {} /DestOutputProfile {id} 0 R >>",
                pdf_text_any(&condition),
                pdf_text_any(&condition),
            ));
            let _ = write!(catalog, " /OutputIntents [{intent} 0 R]");
        }
    }
    if std_ != PdfStandard::None {
        let profile = output_profile(opts, doc);
        let condition = if !opts.output_condition.trim().is_empty() {
            opts.output_condition.trim().to_string()
        } else if let Some(icc) = profile {
            // The embedded profile is the condition: a registered name
            // would describe another press.
            profile_condition(icc)
        } else {
            DEFAULT_CONDITION.to_string()
        };
        let profile_ref = profile.map(|icc| {
            let n = icc_channels(icc);
            let id = pdf.stream(&format!("/N {n}"), icc);
            format!(" /DestOutputProfile {id} 0 R")
        });
        // A press the ICC registry names goes by its registered name, the
        // condition as given (a profile's name, say) staying beside it
        // (#3829).
        // Without a profile the identifier must be a press the registry
        // names, or the file is no PDF/X (#5545): a condition that names
        // none (the built-in "Generic CMYK (open)" conversion, a profile
        // whose file is not on this computer) goes out for the default
        // press, its own name kept as the condition.
        let identifier = match (registered_condition(&condition), profile) {
            (Some(id), _) => id,
            (None, Some(_)) => condition.as_str(),
            (None, None) => DEFAULT_CONDITION,
        };
        let intent = pdf.add_str(format!(
            "<< /Type /OutputIntent /S /GTS_PDFX /OutputConditionIdentifier {} /OutputCondition {} /RegistryName (http://www.color.org) /Info {}{} >>",
            pdf_text_any(identifier),
            pdf_text_any(&condition),
            pdf_text_any(&condition),
            profile_ref.unwrap_or_default()
        ));
        let _ = write!(catalog, " /OutputIntents [{intent} 0 R]");
        // XMP metadata (required by X-4, harmless elsewhere).
        let xmp = xmp_packet(
            &XmpText {
                title: &title,
                author: &author,
                subject: &subject,
                keywords: &keywords,
            },
            std_,
            &date,
        );
        let meta = pdf.stream("/Type /Metadata /Subtype /XML", xmp.as_bytes());
        let _ = write!(catalog, " /Metadata {meta} 0 R");
    }
    // The drawing's language (Document Properties), for readers and
    // screen readers.
    let lang = doc.metadata.language.trim();
    if !lang.is_empty() && lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        let _ = write!(catalog, " /Lang ({lang})");
    }
    catalog.push_str(" >>");
    pdf.objects[0] = catalog.into_bytes();
    let report = std::mem::take(&mut pdf.report);
    let bytes = match security {
        Some(sec) => {
            let random: crate::pdf_crypt::Random = Box::new(|buf: &mut [u8]| {
                if getrandom::fill(buf).is_err() {
                    // No system randomness: a time-seeded generator.
                    let mut x = web_time::SystemTime::now()
                        .duration_since(web_time::UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(0x9E37_79B9_7F4A_7C15)
                        | 1;
                    for b in buf.iter_mut() {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        *b = (x >> 32) as u8;
                    }
                }
            });
            pdf.encrypt(sec, random);
            pdf.finish_with("1.7", Some(info_id))
        }
        None => pdf.finish_with(std_.version(), Some(info_id)),
    };
    (bytes, report)
}

/// The output intent's profile: the one given, else the CMYK profile the
/// drawing carries, the profile its CMYK values are in.
fn output_profile<'a>(opts: &'a PdfOptions, doc: &'a Document) -> Option<&'a [u8]> {
    opts.output_profile.as_deref().or_else(|| {
        doc.cmyk_profile
            .as_ref()
            .map(|p| p.data.as_slice())
            .filter(|icc| icc_channels(icc) == 4)
    })
}

/// The press a PDF/X file is made for when none is given, or the one
/// given is not registered and no profile goes with it (#5545).
const DEFAULT_CONDITION: &str = "CGATS TR 001";

/// The name the ICC characterization data registry gives the printing
/// condition `name` stands for: a registered name itself, or the name of
/// a well-known CMYK profile made for one ("U.S. Web Coated (SWOP) v2"
/// is "CGATS TR 001", "Coated FOGRA39 (ISO 12647-2:2004)" and "ISO Coated
/// v2" are "FOGRA39"). `None` for others: they go by their own name,
/// with their profile embedded (#3829).
pub fn registered_condition(name: &str) -> Option<&'static str> {
    const FOGRA: [&str; 12] = [
        "FOGRA27", "FOGRA28", "FOGRA29", "FOGRA30", "FOGRA39", "FOGRA40", "FOGRA45", "FOGRA47",
        "FOGRA51", "FOGRA52", "FOGRA53", "FOGRA54",
    ];
    let n = name.trim().to_ascii_uppercase();
    let compact: String = n.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    for f in FOGRA {
        if compact.contains(f) {
            return Some(f);
        }
    }
    for id in [
        "CGATS TR 001",
        "CGATS TR 002",
        "CGATS TR 003",
        "CGATS TR 005",
        "CGATS TR 006",
    ] {
        if compact.contains(&id.replace(' ', "")) {
            return Some(id);
        }
    }
    let by_profile: [(&str, &str); 9] = [
        ("ISOCOATEDV2", "FOGRA39"),
        ("PSOCOATEDV3", "FOGRA51"),
        ("PSOUNCOATEDV3", "FOGRA52"),
        ("SWOP2006COATED3", "CGATS TR 003"),
        ("SWOP2006COATED5", "CGATS TR 005"),
        ("GRACOL2006", "CGATS TR 006"),
        ("WEBCOATEDSWOPV2", "CGATS TR 001"),
        ("JAPANCOLOR2001COATED", "JC200103"),
        ("JC200103", "JC200103"),
    ];
    by_profile
        .iter()
        .find(|(k, _)| compact.contains(k))
        .map(|(_, id)| *id)
}

/// The output condition an embedded profile stands for: its description,
/// else "Custom".
fn profile_condition(icc: &[u8]) -> String {
    tracedraw_core::icc::Profile::parse(icc)
        .ok()
        .and_then(|p| p.description().map(|d| d.trim().to_string()))
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "Custom".to_string())
}

/// Channel count of an ICC profile from its colour space signature.
fn icc_channels(icc: &[u8]) -> u32 {
    match icc.get(16..20) {
        Some(b"GRAY") => 1,
        Some(b"CMYK") => 4,
        _ => 3,
    }
}

/// The document information the XMP packet repeats.
struct XmpText<'a> {
    title: &'a str,
    author: &'a str,
    subject: &'a str,
    keywords: &'a str,
}

fn xmp_packet(text: &XmpText, std_: PdfStandard, date: &str) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    // D:YYYYMMDDHHmmSSZ to ISO 8601.
    let iso = if date.len() >= 16 {
        format!(
            "{}-{}-{}T{}:{}:{}Z",
            &date[2..6],
            &date[6..8],
            &date[8..10],
            &date[10..12],
            &date[12..14],
            &date[14..16]
        )
    } else {
        String::new()
    };
    let (version, conformance) = match std_ {
        PdfStandard::X1a => ("PDF/X-1a:2003", "PDF/X-1a:2003"),
        PdfStandard::X3 => ("PDF/X-3:2003", ""),
        PdfStandard::X4 => ("PDF/X-4", ""),
        PdfStandard::None => ("", ""),
    };
    let mut x = String::new();
    x.push_str("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n");
    x.push_str("<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n");
    let _ = write!(
        x,
        "<rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:pdfxid=\"http://www.npes.org/pdfx/ns/id/\" xmlns:pdfx=\"http://ns.adobe.com/pdfx/1.3/\">\n<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title>\n<xmp:CreatorTool>TraceDraw</xmp:CreatorTool>\n<xmp:CreateDate>{iso}</xmp:CreateDate>\n<xmp:ModifyDate>{iso}</xmp:ModifyDate>\n<pdf:Producer>TraceDraw</pdf:Producer>\n<pdf:Trapped>False</pdf:Trapped>\n",
        esc(text.title)
    );
    // The same author, subject and keywords as the document information.
    if !text.author.is_empty() {
        let _ = writeln!(
            x,
            "<dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>",
            esc(text.author)
        );
    }
    if !text.subject.is_empty() {
        let _ = writeln!(
            x,
            "<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>",
            esc(text.subject)
        );
    }
    if !text.keywords.is_empty() {
        let _ = writeln!(x, "<pdf:Keywords>{}</pdf:Keywords>", esc(text.keywords));
    }
    if !version.is_empty() {
        let _ = write!(x, "<pdfxid:GTS_PDFXVersion>{version}</pdfxid:GTS_PDFXVersion>\n<pdfx:GTS_PDFXVersion>{version}</pdfx:GTS_PDFXVersion>\n");
    }
    if !conformance.is_empty() {
        let _ = writeln!(
            x,
            "<pdfx:GTS_PDFXConformance>{conformance}</pdfx:GTS_PDFXConformance>"
        );
    }
    x.push_str("</rdf:Description>\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>");
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracedraw_core::geometry::Rect;

    /// A CMYK picture (a `.cdr`, PSD or TIFF CMYK image keeping its ink
    /// bytes, #1659) goes in as a DeviceCMYK image of those bytes in
    /// every PDF: black ink alone stays on the black plate. Its RGB
    /// screen pixels went in instead (or, in PDF/X-1a, inks made again
    /// from them).
    #[test]
    fn a_cmyk_picture_goes_in_with_its_own_inks() {
        let (w, h) = (2u32, 2u32);
        let png = |img: image::DynamicImage| {
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, image::ImageFormat::Png)
                .expect("png");
            out.into_inner()
        };
        // Screen pixels: a dark gray; inks: black only, at four strengths.
        let pixels = png(image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            w,
            h,
            image::Rgb([60, 60, 60]),
        )));
        let k = [255u8, 200, 150, 100];
        let mut planes = vec![0u8; (w * h * 4) as usize];
        planes[(w * h * 3) as usize..].copy_from_slice(&k);
        let planes = png(image::DynamicImage::ImageLuma8(
            image::GrayImage::from_raw(w, h * 4, planes).expect("planes"),
        ));
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Bitmap {
                rect: Rect::new(10.0, 10.0, 30.0, 30.0),
                width_px: w,
                height_px: h,
                png: pixels.clone().into(),
                fx: Default::default(),
            },
        );
        s.cmyk_bitmap = true;
        s.picture_inks = Some(Box::new(tracedraw_core::picture_inks::PictureInks::cmyk(
            &pixels,
            planes.into(),
        )));
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let want: Vec<u8> = k.iter().flat_map(|k| [0, 0, 0, *k]).collect();
        for standard in [PdfStandard::None, PdfStandard::X1a] {
            let opts = PdfOptions {
                standard,
                ..Default::default()
            };
            let bytes = document_to_pdf_with(&doc, &opts);
            let pdf = lopdf::Document::load_mem(&bytes).expect("parses");
            let image = pdf
                .objects
                .values()
                .filter_map(|o| o.as_stream().ok())
                .find(|st| {
                    st.dict
                        .get(b"Subtype")
                        .and_then(|v| v.as_name())
                        .is_ok_and(|n| n == b"Image")
                })
                .expect("image");
            assert_eq!(
                image.dict.get(b"ColorSpace").and_then(|v| v.as_name()).ok(),
                Some(&b"DeviceCMYK"[..]),
                "{standard:?}"
            );
            let data = image.decompressed_content().expect("data");
            assert_eq!(data, want, "{standard:?}");
        }
    }

    /// A 600 x 600 pixel picture placed 25.4 mm wide (600 dpi): kept as
    /// it is at first; downsampled to 150 dpi (150 x 150) when asked; JPEG
    /// compressed when asked; a gray picture goes in with one channel; the
    /// page content can stay uncompressed (#550).
    #[test]
    fn pictures_are_downsampled_and_compressed_as_asked() {
        let picture = |gray: bool| {
            let img = image::RgbImage::from_fn(600, 600, |x, y| {
                let v = ((x * 7 + y * 3) % 256) as u8;
                if gray {
                    image::Rgb([v, v, v])
                } else {
                    image::Rgb([v, 255 - v, (x % 256) as u8])
                }
            });
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png)
                .expect("png");
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let id = doc.ids_mut().shape();
            let s = Shape::new(
                id,
                ShapeKind::Bitmap {
                    rect: Rect::new(10.0, 10.0, 35.4, 35.4),
                    width_px: 600,
                    height_px: 600,
                    png: png.into_inner().into(),
                    fx: Default::default(),
                },
            );
            doc.layer_mut(layer).unwrap().shapes.push(s);
            doc
        };
        let text = |doc: &Document, images: PdfImages| {
            let opts = PdfOptions {
                images,
                ..Default::default()
            };
            String::from_utf8_lossy(&document_to_pdf_with(doc, &opts)).to_string()
        };
        let color = picture(false);
        let plain = text(&color, PdfImages::default());
        assert!(plain.contains("/Width 600 /Height 600"));
        assert!(plain.contains("/DeviceRGB"));
        let small = text(
            &color,
            PdfImages {
                color_dpi: Some(150.0),
                ..Default::default()
            },
        );
        assert!(small.contains("/Width 150 /Height 150"), "downsampled");
        assert!(small.len() < plain.len());
        let jpeg = text(
            &color,
            PdfImages {
                jpeg: true,
                jpeg_quality: 60,
                ..Default::default()
            },
        );
        assert!(jpeg.contains("/DCTDecode"));
        // Below the resolution asked: left alone.
        let kept = text(
            &color,
            PdfImages {
                color_dpi: Some(1200.0),
                ..Default::default()
            },
        );
        assert!(kept.contains("/Width 600 /Height 600"));
        // Gray: one channel, its own resolution.
        let gray = picture(true);
        let g = text(
            &gray,
            PdfImages {
                color_dpi: Some(72.0),
                gray_dpi: Some(300.0),
                ..Default::default()
            },
        );
        assert!(
            g.contains("/Width 300 /Height 300 /ColorSpace /DeviceGray"),
            "gray"
        );
        // The page content uncompressed: its operators readable.
        let raw = text(
            &color,
            PdfImages {
                compress_content: false,
                ..Default::default()
            },
        );
        assert!(raw.contains("cm /Im0 Do"));
        assert!(!plain.contains("cm /Im0 Do"));
    }

    /// A picture wholly outside the page and its bleed cannot show: it
    /// stays out of the file. One in the bleed, or partly on the page,
    /// goes in (#642).
    #[test]
    fn pictures_wholly_outside_the_media_box_stay_out_of_the_file() {
        let mut doc = Document::default();
        let page = doc.pages[0].size;
        let layer = doc.pages[0].layers[0].id;
        let place = |doc: &mut Document, rect: Rect| {
            let img = image::RgbImage::from_fn(8, 8, |x, y| {
                image::Rgb([(x * 30) as u8, (y * 30) as u8, 128])
            });
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png)
                .expect("png");
            let id = doc.ids_mut().shape();
            let s = Shape::new(
                id,
                ShapeKind::Bitmap {
                    rect,
                    width_px: 8,
                    height_px: 8,
                    png: png.into_inner().into(),
                    fx: Default::default(),
                },
            );
            doc.layer_mut(layer).unwrap().shapes.push(s);
        };
        let pictures = |doc: &Document, bleed_mm: f64| {
            let opts = PdfOptions {
                bleed_mm,
                ..Default::default()
            };
            String::from_utf8_lossy(&document_to_pdf_with(doc, &opts))
                .matches("/Subtype /Image")
                .count()
        };
        // 2 mm right of the page.
        place(
            &mut doc,
            Rect::new(page.width + 2.0, 10.0, page.width + 30.0, 40.0),
        );
        assert_eq!(pictures(&doc, 0.0), 0, "outside the page");
        assert_eq!(pictures(&doc, 3.0), 1, "in the 3 mm bleed");
        // Half on the page, across its left edge.
        place(&mut doc, Rect::new(-10.0, 10.0, 10.0, 30.0));
        assert_eq!(pictures(&doc, 0.0), 1, "partly on the page");
    }

    #[test]
    fn multi_stop_fountain_uses_stitching_function() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Fountain(tracedraw_core::Fountain {
            kind: FountainKind::Linear,
            stops: vec![
                tracedraw_core::Stop::new(0.0, Color::rgb8(255, 0, 0)),
                tracedraw_core::Stop::new(0.3, Color::rgb8(0, 255, 0)),
                tracedraw_core::Stop::new(1.0, Color::rgb8(0, 0, 255)),
            ],
            angle: 90.0,
            offset: tracedraw_core::geometry::Point::ZERO,
            edge_pad: 0.0,
            ..Default::default()
        });
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        assert!(text.contains("/FunctionType 3"));
        assert!(text.contains("/Bounds [0.3]"));
    }

    /// A gradient along a hue path or with a smooth transition is a
    /// sampled function of SAMPLED_FUNCTION_SIZE colours; a stepped one
    /// keeps the stitching function, one constant segment per band
    /// (#1208).
    #[test]
    fn blend_settings_shade_through_sampled_and_stepped_functions() {
        let shade = |f: tracedraw_core::Fountain, cmyk: bool| {
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let id = doc.ids_mut().shape();
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = Fill::Fountain(f);
            doc.layer_mut(layer).unwrap().shapes.push(s);
            let bytes = if cmyk {
                document_to_pdf_with(
                    &doc,
                    &PdfOptions {
                        standard: PdfStandard::X1a,
                        ..Default::default()
                    },
                )
            } else {
                document_to_pdf(&doc)
            };
            String::from_utf8_lossy(&bytes).to_string()
        };
        let (red, blue) = (Color::rgb8(255, 0, 0), Color::rgb8(0, 0, 255));
        let mut h = tracedraw_core::Fountain::two(FountainKind::Linear, red, blue, 0.0);
        h.blend_direction = tracedraw_core::ColorBlend::Clockwise;
        let text = shade(h.clone(), false);
        assert!(text.contains("/FunctionType 0"), "{text}");
        assert!(
            text.contains(&format!(
                "/Range [0 1 0 1 0 1] /Size [{SAMPLED_FUNCTION_SIZE}] /BitsPerSample 8 /Length {}",
                SAMPLED_FUNCTION_SIZE * 3
            )),
            "{text}"
        );
        assert!(text.contains("/ShadingType 2"), "{text}");
        // CMYK only: four bytes a colour.
        let text = shade(h, true);
        assert!(
            text.contains(&format!(
                "/Range [0 1 0 1 0 1 0 1] /Size [{SAMPLED_FUNCTION_SIZE}] /BitsPerSample 8 /Length {}",
                SAMPLED_FUNCTION_SIZE * 4
            )),
            "{text}"
        );
        // Stepped: a stitching function with one segment per band, each
        // from a colour to itself.
        let mut s =
            tracedraw_core::Fountain::two(FountainKind::Linear, Color::BLACK, Color::WHITE, 0.0);
        s.steps = 4;
        let text = shade(s, false);
        assert!(!text.contains("/FunctionType 0"), "{text}");
        assert!(text.contains("/FunctionType 3"), "{text}");
        assert_eq!(text.matches("/FunctionType 2").count(), 4, "{text}");
        assert!(
            text.contains("/C0 [0.3333 0.3333 0.3333] /C1 [0.3333 0.3333 0.3333]"),
            "{text}"
        );
        assert!(text.contains("/Bounds [0.25 0.5 0.75]"), "{text}");
    }

    /// A fill whose nodes were placed freely is a unit shading drawn
    /// through its frame (#330).
    #[test]
    fn free_fill_nodes_draw_a_unit_shading_through_their_frame() {
        use tracedraw_core::style::FountainHandles;
        let mut f =
            tracedraw_core::Fountain::two(FountainKind::Linear, Color::BLACK, Color::WHITE, 0.0);
        f.handles = Some(FountainHandles {
            start: tracedraw_core::geometry::Point::new(-1.0, 0.0),
            end: tracedraw_core::geometry::Point::new(0.0, 0.0),
            skew: tracedraw_core::geometry::Point::new(-1.0, 1.0),
        });
        let text = one_rect_pdf(Fill::Fountain(f.clone()), None);
        assert!(text.contains("/Coords [0 0 1 0]"), "{text}");
        assert!(text.contains(" cm /Sh0 sh"), "{text}");
        f.kind = FountainKind::Radial;
        let text = one_rect_pdf(Fill::Fountain(f), None);
        assert!(text.contains("/Coords [0 0 0 0 0 1]"), "{text}");
    }

    fn one_rect_pdf(fill: Fill, stroke: Option<tracedraw_core::Stroke>) -> String {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = fill;
        s.stroke = stroke;
        doc.layer_mut(layer).unwrap().shapes.push(s);
        // The file as text, then every zlib stream inflated.
        let bytes = document_to_pdf(&doc);
        let mut text = String::from_utf8_lossy(&bytes).to_string();
        let mut rest: &[u8] = &bytes;
        while let Some(i) = rest.windows(7).position(|w| w == b"stream\n") {
            let data = &rest[i + 7..];
            use std::io::Read;
            let mut out = Vec::new();
            if flate2::read::ZlibDecoder::new(data)
                .read_to_end(&mut out)
                .is_ok()
            {
                text.push_str(&String::from_utf8_lossy(&out));
            }
            rest = data;
        }
        text
    }

    #[test]
    fn gradient_options_and_outline_paints_reach_the_pdf() {
        use tracedraw_core::{Fountain, FountainRepeat};
        let red = Color::rgb8(255, 0, 0);
        let blue = Color::rgb8(0, 0, 255);
        // A sawtooth: hard edges are left out of the stitching, so the
        // bounds rise strictly (0.5 once, between two runs).
        let mut saw = Fountain::two(FountainKind::Linear, red, blue, 0.0);
        saw.repeat = FountainRepeat::Repeat;
        saw.repeats = 2;
        let text = one_rect_pdf(Fill::Fountain(saw), None);
        assert!(text.contains("/Bounds [0.5]"), "{text}");
        // A shaped gradient is the renderer's picture clipped by the path.
        let shaped = Fountain::two(FountainKind::Shaped, red, blue, 0.0);
        let text = one_rect_pdf(Fill::Fountain(shaped), None);
        assert!(text.contains("/Subtype /Image"), "{text}");
        assert!(!text.contains("/ShadingType"), "{text}");
        // A gradient outline: its area clipped and shaded, not a stroke
        // in the outline colour.
        let mut st = tracedraw_core::Stroke::new(Color::rgb8(0, 255, 0), 2.0);
        st.fill = Some(Box::new(Fill::linear(red, blue, 0.0)));
        let text = one_rect_pdf(Fill::None, Some(st.clone()));
        assert!(text.contains("/ShadingType 2"), "{text}");
        assert!(text.contains("W n /Sh0 sh"), "{text}");
        assert!(!text.contains("\nS\n"), "{text}");
        // A texture outline: the renderer's pixels in the outline's area.
        st.fill = Some(Box::new(Fill::Texture(tracedraw_core::Texture {
            kind: tracedraw_core::TextureKind::Wood,
            color_a: red,
            color_b: blue,
            scale: 4.0,
            seed: 2,
        })));
        let text = one_rect_pdf(Fill::None, Some(st.clone()));
        assert!(text.contains("/Subtype /Image"), "{text}");
        // A hairline keeps its plain stroke.
        st.width = tracedraw_core::Stroke::HAIRLINE;
        let text = one_rect_pdf(Fill::None, Some(st));
        assert!(text.contains("\nS\n"), "{text}");
    }

    /// A procedural fill is a tiling pattern holding the tile's paths,
    /// written once however many objects use it, never a picture (#1212).
    #[test]
    fn procedural_fill_is_a_tiling_pattern() {
        use tracedraw_core::{Procedural, ProceduralPattern};
        let mut p = Procedural::new(ProceduralPattern::Bricks, Color::rgb8(255, 0, 0));
        p.params.size_mm = 10.0;
        let text = one_rect_pdf(Fill::Procedural(p.clone()), None);
        assert!(
            text.contains("/PatternType 1 /PaintType 1 /TilingType 1"),
            "{text}"
        );
        // The cell is the tile in points, stepping its own size.
        let step = f(10.0 * MM_PT);
        assert!(
            text.contains(&format!(
                "/BBox [0 0 {step} {step}] /XStep {step} /YStep {step}"
            )),
            "{text}"
        );
        assert!(text.contains("/Pattern << /P0 "), "{text}");
        assert!(text.contains("/Pattern cs /P0 scn"), "{text}");
        // The background rectangle, then the bricks in the foreground.
        assert!(
            text.contains(&format!("1 1 1 rg 0 0 {step} {step} re f")),
            "{text}"
        );
        assert!(text.contains("1 0 0 rg\n"), "{text}");
        assert!(!text.contains("/Subtype /Image"), "{text}");
        // Two objects with the same fill share one pattern.
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        for x in [10.0, 80.0] {
            let id = doc.ids_mut().shape();
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: Rect::new(x, 10.0, x + 50.0, 40.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = Fill::Procedural(p.clone());
            doc.layer_mut(layer).unwrap().shapes.push(s);
        }
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        assert_eq!(text.matches("/PatternType 1").count(), 1, "{text}");
        assert_eq!(text.matches("/Pattern << /P0 ").count(), 1, "{text}");
        assert!(!text.contains("/P1 "), "{text}");
        // A procedural outline paint shades the outline's area with it.
        let mut st = tracedraw_core::Stroke::new(Color::rgb8(0, 255, 0), 2.0);
        st.fill = Some(Box::new(Fill::Procedural(p)));
        let text = one_rect_pdf(Fill::None, Some(st));
        assert!(text.contains("/Pattern cs /P0 scn"), "{text}");
        assert!(!text.contains("\nS\n"), "{text}");
    }

    #[test]
    fn pattern_fill_becomes_image() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Ellipse {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                arc: None,
            },
        );
        s.fill = Fill::Pattern(tracedraw_core::Pattern::TwoColor {
            tile: tracedraw_core::PatternTile::Dots,
            front: Color::BLACK,
            back: Color::WHITE,
            size_mm: 5.0,
            placement: Default::default(),
        });
        s.stroke = Some(tracedraw_core::Stroke {
            end_arrow: tracedraw_core::Arrowhead::Arrow,
            ..tracedraw_core::Stroke::new(Color::BLACK, 1.0)
        });
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        // A tiling pattern whose cell is the tile's image.
        assert!(text.contains("/Subtype /Image"));
        assert!(
            text.contains("/PatternType 1 /PaintType 1 /TilingType 1"),
            "{text}"
        );
        assert!(text.contains("/Pattern << /P0 "), "{text}");
        // The default placement: a 5 mm tile from the page origin.
        let pt = 5.0 * MM_PT;
        let matrix = format!("/Matrix [{} 0 0 {} 0 0]", f(pt), f(pt));
        assert!(text.contains(&matrix), "{matrix}\n{text}");
    }

    /// The pattern's `/Matrix` carries the placement: mirrored tiles make
    /// the cell two tiles wide, the offset moves it, the rotation turns
    /// it, and Transform with object puts the object's transform in front.
    #[test]
    fn pattern_matrix_carries_the_placement() {
        use tracedraw_core::style::PatternPlacement;
        let pattern = |placement| {
            Fill::Pattern(tracedraw_core::Pattern::TwoColor {
                tile: tracedraw_core::PatternTile::Checker,
                front: Color::BLACK,
                back: Color::WHITE,
                size_mm: 10.0,
                placement,
            })
        };
        let text = one_rect_pdf(
            pattern(PatternPlacement {
                mirror_horizontal: true,
                offset_x: 2.0,
                offset_y: 3.0,
                ..PatternPlacement::default()
            }),
            None,
        );
        let matrix = format!(
            "/Matrix [{} 0 0 {} {} {}]",
            f(20.0 * MM_PT),
            f(10.0 * MM_PT),
            f(2.0 * MM_PT),
            f(3.0 * MM_PT)
        );
        assert!(text.contains(&matrix), "{matrix}\n{text}");
        assert!(text.contains("/Pattern cs /P0 scn"), "{text}");
        let text = one_rect_pdf(
            pattern(PatternPlacement {
                rotation: 90.0,
                ..PatternPlacement::default()
            }),
            None,
        );
        let pt = 10.0 * MM_PT;
        let matrix = format!("/Matrix [0 {} {} 0 0 0]", f(pt), f(-pt));
        assert!(text.contains(&matrix), "{matrix}\n{text}");

        // Transform with object: the rectangle is moved 5 mm right, so
        // its tiles start there.
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = pattern(PatternPlacement {
            transform_with_object: true,
            ..PatternPlacement::default()
        });
        s.stroke = None;
        s.transform = Affine::translate((5.0, 0.0));
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        let matrix = format!("/Matrix [{} 0 0 {} {} 0]", f(pt), f(pt), f(5.0 * MM_PT));
        assert!(text.contains(&matrix), "{matrix}\n{text}");
    }

    #[test]
    fn vector_pattern_fill_becomes_image() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let mut tile_square = Shape::new(
            tracedraw_core::ShapeId(7),
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 5.0, 5.0),
                radius: 0.0,
                corners: None,
            },
        );
        tile_square.fill = Fill::Solid(Color::rgb8(255, 0, 0));
        tile_square.stroke = None;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 30.0, 30.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Pattern(tracedraw_core::Pattern::Vector {
            shapes: vec![tile_square],
            tile: tracedraw_core::geometry::Size::new(10.0, 10.0),
            placement: Default::default(),
        });
        s.stroke = None;
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        // The content stream is compressed; the image resource is not. The
        // tile's image is the cell of a tiling pattern, with a soft mask
        // for the clear part of the tile.
        assert!(text.contains("/Subtype /Image"));
        assert!(text.contains("/SMask"), "{text}");
        assert!(text.contains("/XObject << /Im "), "{text}");
        assert!(text.contains("/PatternType 1"), "{text}");
    }

    /// A mesh whose nodes fade (#2789, #2154) keeps its see-through
    /// part in the PDF: its picture carries a soft mask; an opaque mesh
    /// needs none.
    #[test]
    fn a_mesh_with_see_through_nodes_exports_its_transparency() {
        let pdf_of = |alpha: f32| {
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let id = doc.ids_mut().shape();
            let r = Rect::new(10.0, 10.0, 30.0, 30.0);
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: r,
                    radius: 0.0,
                    corners: None,
                },
            );
            let mut m = tracedraw_core::Mesh::new(r, 1, 1, Color::rgb8(255, 0, 0));
            m.nodes[0].alpha = alpha;
            s.fill = Fill::Mesh(m);
            s.stroke = None;
            doc.layer_mut(layer).unwrap().shapes.push(s);
            String::from_utf8_lossy(&document_to_pdf(&doc)).to_string()
        };
        let faded = pdf_of(0.0);
        assert!(faded.contains("/Subtype /Image"), "{faded}");
        assert!(faded.contains("/SMask"), "{faded}");
        assert!(!pdf_of(1.0).contains("/SMask"));
    }

    /// #1238: a mesh's nodes lie in its object's own space, so the mesh
    /// of an object with a transform (every mesh read from a `.cdr`
    /// file) went out as a black picture, drawn off its object.
    #[test]
    fn a_mesh_on_an_object_with_a_transform_exports_its_colours() {
        // The picture of a red and blue mesh on a 20 mm square whose
        // corner the object's transform or its own rectangle puts at
        // (100, 100).
        let picture = |at: f64, shift: f64| {
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let id = doc.ids_mut().shape();
            let r = Rect::new(at, at, at + 20.0, at + 20.0);
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: r,
                    radius: 0.0,
                    corners: None,
                },
            );
            s.transform = Affine::translate((shift, shift));
            let mut m = tracedraw_core::Mesh::new(r, 1, 1, Color::rgb8(255, 0, 0));
            m.nodes[0].color = Color::rgb8(0, 0, 255);
            s.fill = Fill::Mesh(m);
            s.stroke = None;
            doc.layer_mut(layer).unwrap().shapes.push(s);
            let bytes = document_to_pdf(&doc);
            let find = |from: usize, what: &[u8]| {
                bytes[from..]
                    .windows(what.len())
                    .position(|w| w == what)
                    .map(|i| from + i)
            };
            let image = find(0, b"/Subtype /Image").expect("a picture");
            let start = find(image, b"stream").expect("its data");
            let end = find(start, b"endstream").expect("its end");
            bytes[start..end].to_vec()
        };
        assert_eq!(picture(100.0, 0.0), picture(0.0, 100.0));
    }

    #[test]
    fn custom_arrowhead_lands_at_the_line_end_in_the_content_stream() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let mut tri = tracedraw_core::BezPath::new();
        tri.move_to((0.0, 0.0));
        tri.line_to((20.0, 10.0));
        tri.line_to((0.0, 20.0));
        tri.close_path();
        let mut line = Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Path {
                path: {
                    let mut p = tracedraw_core::BezPath::new();
                    p.move_to((10.0, 50.0));
                    p.line_to((60.0, 50.0));
                    p
                },
                closed: false,
            },
        );
        line.fill = Fill::None;
        line.stroke = Some(tracedraw_core::Stroke {
            end_arrow: tracedraw_core::Arrowhead::from_shape_path(&tri, "Tri"),
            ..tracedraw_core::Stroke::new(Color::BLACK, 2.0)
        });
        line.transform = Affine::translate((0.0, 100.0));
        doc.layer_mut(layer).unwrap().shapes.push(line);
        let bytes = document_to_pdf(&doc);
        // Inflate every zlib stream and look for the head's base corner and tip.
        let mut content = String::new();
        let mut rest: &[u8] = &bytes;
        while let Some(i) = rest.windows(6).position(|w| w == b"stream") {
            let after = &rest[i + 6..];
            let start = after
                .iter()
                .position(|b| *b == b'\n')
                .map(|n| n + 1)
                .unwrap_or(0);
            let data = &after[start..];
            use std::io::Read;
            let mut out = Vec::new();
            if flate2::read::ZlibDecoder::new(data)
                .read_to_end(&mut out)
                .is_ok()
            {
                content.push_str(&String::from_utf8_lossy(&out));
            }
            rest = &after[start..];
        }
        let base = format!("{} {} m", f(52.0 * MM_PT), f(146.0 * MM_PT));
        assert!(content.contains(&base), "head base corner: {content}");
        let tip = format!("{} {} l", f(60.0 * MM_PT), f(150.0 * MM_PT));
        assert!(content.contains(&tip), "head tip: {content}");
        assert!(!content.contains(&format!("{} {} l", f(60.0 * MM_PT), f(250.0 * MM_PT))));
    }

    /// #1210: a head sized to 200 % and moved 5 mm out past the end lands
    /// where the editor put it: the tip at (65, 150), the base corners
    /// 16 mm back at x 49 and 6.4 mm either side of the line.
    #[test]
    fn a_moved_and_scaled_arrowhead_lands_where_the_editor_put_it() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let mut line = Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Path {
                path: {
                    let mut p = tracedraw_core::BezPath::new();
                    p.move_to((10.0, 50.0));
                    p.line_to((60.0, 50.0));
                    p
                },
                closed: false,
            },
        );
        line.fill = Fill::None;
        let mut stroke = tracedraw_core::Stroke {
            end_arrow: tracedraw_core::Arrowhead::Arrow,
            ..tracedraw_core::Stroke::new(Color::BLACK, 2.0)
        };
        stroke.end_head.size = 200.0;
        stroke.end_head.offset = 5.0;
        line.stroke = Some(stroke);
        line.transform = Affine::translate((0.0, 100.0));
        doc.layer_mut(layer).unwrap().shapes.push(line);
        let content = page_content(&document_to_pdf(&doc));
        let tip = format!("{} {} m", f(65.0 * MM_PT), f(150.0 * MM_PT));
        assert!(content.contains(&tip), "head tip: {content}");
        for y in [156.4, 143.6] {
            let corner = format!("{} {} l", f(49.0 * MM_PT), f(y * MM_PT));
            assert!(content.contains(&corner), "head base corner {y}: {content}");
        }
        // The plain head's base is not there: the head moved.
        assert!(!content.contains(&format!("{} {} l", f(52.0 * MM_PT), f(146.8 * MM_PT))));
    }

    /// A live test of 0.41: the transparency's target made no difference.
    /// The fill alone (0) or the outline alone (1) is painted under a
    /// see-through graphics state, the other part without one.
    #[test]
    fn a_transparency_target_fades_the_fill_or_the_outline() {
        for target in [0u8, 1] {
            let doc = crate::svg::tests::doc_with_targeted_transparency(target);
            let content = page_content(&document_to_pdf(&doc));
            let at = |s: &str| content.find(s).unwrap_or_else(|| panic!("{s}: {content}"));
            let (red, blue, gs) = (at("1 0 0 rg"), at("0 0 1 RG"), at(" gs\n"));
            assert_eq!(content.matches(" gs\n").count(), 1, "{content}");
            if target == 0 {
                assert!(gs < red && red < blue, "{content}");
            } else {
                assert!(red < gs && gs < blue, "{content}");
            }
        }
    }

    /// #2615: a fountain transparency went into the PDF as one average
    /// opacity, so the object faded evenly instead of from solid to
    /// clear. It goes in as a luminosity soft mask whose form paints the
    /// mask's fountain, and the object is drawn under it.
    #[test]
    fn a_fountain_transparency_goes_in_as_a_soft_mask() {
        let mut doc = crate::svg::tests::doc_with_targeted_transparency(2);
        let layer = doc.pages[0].layers[0].id;
        let s = &mut doc.layer_mut(layer).unwrap().shapes[0];
        s.effects = vec![tracedraw_core::live::Effect::Transparency {
            mask: Fill::Fountain(tracedraw_core::Fountain::two(
                FountainKind::Linear,
                Color::WHITE,
                Color::BLACK,
                0.0,
            )),
            merge: tracedraw_core::live::MergeMode::Normal,
            target: 2,
        }];
        let bytes = document_to_pdf(&doc);
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("/SMask << /S /Luminosity /G "),
            "a luminosity soft mask: {text}"
        );
        assert!(
            text.contains("/Subtype /Form") && text.contains("/Group << /S /Transparency"),
            "its transparency group: {text}"
        );
        let content = page_content(&bytes);
        // The mask's form shades the fountain; the page sets the mask's
        // state and paints, under it, the group of the red fill and the
        // blue outline (they overlap: they fade as one), with no average
        // opacity of its own.
        assert!(content.contains(" sh\n"), "{content}");
        assert!(content.contains(" gs\n/Fm"), "{content}");
        assert!(
            text.contains("/Group << /S /Transparency /I true"),
            "{text}"
        );
        assert!(content.contains("1 0 0 rg") && content.contains("0 0 1 RG"));
        assert!(!text.contains("/ca 0.5"), "{text}");
        // A plain grey mask stays one opacity.
        let flat = crate::svg::tests::doc_with_targeted_transparency(2);
        let text = String::from_utf8_lossy(&document_to_pdf(&flat)).into_owned();
        assert!(!text.contains("/SMask << /S /Luminosity"), "{text}");
    }

    /// #6462: in a plain PDF a transparency group that paints only CMYK
    /// colours blends in CMYK: blended in RGB, a CMYK black came out of a
    /// RIP as a washed-out four-colour grey. A group of RGB colours stays
    /// RGB.
    #[test]
    fn a_group_of_cmyk_colours_blends_in_cmyk() {
        let group_space = |cmyk: bool| {
            let mut doc = crate::svg::tests::doc_with_targeted_transparency(2);
            let layer = doc.pages[0].layers[0].id;
            let s = &mut doc.layer_mut(layer).unwrap().shapes[0];
            if cmyk {
                let cmyk = |c, m, y, k| Color::Cmyk { c, m, y, k };
                s.fill = Fill::Solid(cmyk(0.0, 0.0, 0.0, 1.0));
                if let Some(st) = s.stroke.as_mut() {
                    st.color = cmyk(0.6, 0.4, 0.4, 1.0);
                }
            }
            s.effects = vec![tracedraw_core::live::Effect::Transparency {
                mask: Fill::Fountain(tracedraw_core::Fountain::two(
                    FountainKind::Linear,
                    Color::WHITE,
                    Color::BLACK,
                    0.0,
                )),
                merge: tracedraw_core::live::MergeMode::Normal,
                target: 2,
            }];
            let text = String::from_utf8_lossy(&document_to_pdf(&doc)).into_owned();
            let group = "/Group << /S /Transparency /I true /CS ";
            let at = text.find(group).expect("the group");
            text[at..].split(" >>").next().unwrap_or("").to_string()
        };
        let (cmyk, rgb) = (group_space(true), group_space(false));
        assert!(cmyk.ends_with("/DeviceCMYK"), "{cmyk}");
        assert!(rgb.ends_with("/DeviceRGB"), "{rgb}");
    }

    /// d#2596: a see-through object with a drop shadow fades as one
    /// group, its shadow hidden under it, as the drawing window draws it
    /// in a layer of its own. Faded apart, the shadow showed dark through
    /// the object.
    #[test]
    fn a_see_through_object_and_its_shadow_fade_as_one_group() {
        let mut doc = crate::svg::tests::doc_with_targeted_transparency(2);
        let layer = doc.pages[0].layers[0].id;
        let s = &mut doc.layer_mut(layer).unwrap().shapes[0];
        s.shadow = Some(tracedraw_core::Shadow {
            offset: tracedraw_core::geometry::Vec2::new(3.0, -3.0),
            opacity: 0.8,
            blur: 1.0,
            color: Color::BLACK,
            ..Default::default()
        });
        let bytes = document_to_pdf(&doc);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(text.contains("/CA 0.5 /ca 0.5"), "one opacity: {text}");
        assert!(
            text.contains("/Group << /S /Transparency /I true"),
            "{text}"
        );
        let content = page_content(&bytes);
        assert!(
            content.contains(" gs\n/Fm"),
            "the group drawn faded: {content}"
        );
        // The shadow's picture and the object inside the group, at full
        // strength: no opacity of their own.
        assert!(content.contains("/Im0 Do"), "{content}");
        assert!(!content.contains("/ca 0.5"), "{content}");
    }

    /// d#2596: an object whose effects draw objects of their own (an
    /// extrusion's body) casts one shadow, of all of it, beneath all of
    /// it. The PDF drew the object's own shadow over the body.
    #[test]
    fn an_extruded_object_casts_one_shadow_beneath_its_body() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let mut s = Shape::new(
            doc.ids_mut().shape(),
            ShapeKind::Rect {
                rect: Rect::new(20.0, 20.0, 40.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Solid(Color::rgb8(0, 0, 255));
        s.stroke = None;
        s.effects = vec![tracedraw_core::live::Effect::Extrude {
            depth: tracedraw_core::geometry::Vec2::new(10.0, 10.0),
            vanishing: None,
            amount: 0.0,
            shade_from: None,
            shade_to: None,
            light_angle: 135.0,
            light_intensity: 50.0,
            bevel: 0.0,
            kind: None,
            on_object: false,
            solid: None,
            space: Default::default(),
        }];
        s.shadow = Some(tracedraw_core::Shadow {
            offset: tracedraw_core::geometry::Vec2::new(4.0, 0.0),
            opacity: 1.0,
            blur: 0.0,
            color: Color::BLACK,
            ..Default::default()
        });
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let bytes = document_to_pdf(&doc);
        let shadows = image_streams(&bytes)
            .iter()
            .filter(|(d, _)| d.contains("/SMask"))
            .count();
        assert_eq!(shadows, 1, "one shadow");
        let content = page_content(&bytes);
        let draw = content.find("/Im0 Do").expect("the shadow");
        let paint = content.find(" rg\n").expect("the body and the object");
        assert!(draw < paint, "the shadow beneath all: {content}");
    }

    /// The page's content streams, inflated.
    pub(super) fn page_content(bytes: &[u8]) -> String {
        let mut content = String::new();
        let mut rest: &[u8] = bytes;
        while let Some(i) = rest.windows(6).position(|w| w == b"stream") {
            let after = &rest[i + 6..];
            let start = after
                .iter()
                .position(|b| *b == b'\n')
                .map(|n| n + 1)
                .unwrap_or(0);
            let data = &after[start..];
            use std::io::Read;
            let mut out = Vec::new();
            if flate2::read::ZlibDecoder::new(data)
                .read_to_end(&mut out)
                .is_ok()
            {
                content.push_str(&String::from_utf8_lossy(&out));
            }
            rest = &after[start..];
        }
        content
    }

    /// An outline behind the fill is painted first and the fill over it,
    /// as the drawing window draws it (#235: a white outline behind black
    /// letters covered them in the PDF).
    #[test]
    fn an_outline_behind_the_fill_is_painted_first() {
        let order = |behind: bool| -> (usize, usize) {
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let mut sq = Shape::new(
                tracedraw_core::ShapeId(1),
                ShapeKind::Rect {
                    rect: tracedraw_core::Rect::new(10.0, 10.0, 60.0, 40.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            sq.fill = Fill::Solid(Color::rgb8(0, 0, 0));
            sq.stroke = Some(tracedraw_core::Stroke {
                behind_fill: behind,
                ..tracedraw_core::Stroke::new(Color::rgb8(255, 255, 255), 2.0)
            });
            doc.layer_mut(layer).unwrap().shapes.push(sq);
            let content = page_content(&document_to_pdf(&doc));
            let lines: Vec<&str> = content.lines().map(str::trim).collect();
            let stroke = lines.iter().position(|l| *l == "S").expect("a stroke");
            let fill = lines
                .iter()
                .position(|l| *l == "f" || *l == "f*")
                .expect("a fill");
            (stroke, fill)
        };
        let (s, f) = order(true);
        assert!(s < f, "behind: the outline first ({s} {f})");
        let (s, f) = order(false);
        assert!(f < s, "in front: the fill first ({s} {f})");
    }

    /// A curve whose fill rule is nonzero (overlapping parts of traced
    /// lettering, #1919) is filled with `f`; others with `f*`.
    #[test]
    fn a_curve_fills_by_its_own_fill_rule() {
        use tracedraw_core::shaping::FillRule;
        let op = |rule: FillRule| -> String {
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let mut sq = Shape::new(
                tracedraw_core::ShapeId(1),
                ShapeKind::Rect {
                    rect: tracedraw_core::Rect::new(10.0, 10.0, 60.0, 40.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            sq.fill = Fill::Solid(Color::rgb8(0, 0, 0));
            sq.stroke = None;
            sq.fill_rule = rule;
            doc.layer_mut(layer).unwrap().shapes.push(sq);
            let content = page_content(&document_to_pdf(&doc));
            content
                .lines()
                .map(str::trim)
                .find(|l| *l == "f" || *l == "f*")
                .expect("a fill")
                .to_string()
        };
        assert_eq!(op(FillRule::NonZero), "f");
        assert_eq!(op(FillRule::EvenOdd), "f*");
    }

    /// An outline that scales with its object is as wide in the PDF as in
    /// the drawing window: its width times the object's scale factor.
    #[test]
    fn an_outline_that_scales_with_its_object_takes_the_object_scale() {
        let width = |scale_with_object: bool| -> String {
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let mut sq = Shape::new(
                tracedraw_core::ShapeId(1),
                ShapeKind::Rect {
                    rect: tracedraw_core::Rect::new(0.0, 0.0, 200.0, 100.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            sq.transform = Affine::translate((20.0, 20.0)) * Affine::scale(0.25);
            sq.stroke = Some(tracedraw_core::Stroke {
                scale_with_object,
                ..tracedraw_core::Stroke::new(Color::rgb8(0, 0, 0), 10.0)
            });
            doc.layer_mut(layer).unwrap().shapes.push(sq);
            let content = page_content(&document_to_pdf(&doc));
            let line = content
                .lines()
                .find(|l| l.contains(" w "))
                .expect("a line width");
            let (before, _) = line.split_once(" w ").expect("the width");
            before.rsplit(' ').next().unwrap_or_default().to_string()
        };
        assert_eq!(width(true), f(2.5 * MM_PT));
        assert_eq!(width(false), f(10.0 * MM_PT));
    }

    #[test]
    fn overprinting_objects_get_overprint_graphics_states() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        for overprint in [true, false] {
            let id = doc.ids_mut().shape();
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = Fill::Solid(Color::cmyk_pct(0.0, 0.0, 0.0, 100.0));
            s.overprint_fill = overprint;
            doc.layer_mut(layer).unwrap().shapes.push(s);
        }
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        assert_eq!(
            text.matches("/Type /ExtGState /op true /OP false /OPM 1")
                .count(),
            1
        );
        // One state, named in the page's resources.
        assert!(text.contains("/ExtGState << /OP10 "), "{text}");
    }

    #[test]
    fn spot_colors_print_on_separation_color_spaces() {
        let mut doc = Document::default();
        doc.inks.push(tracedraw_core::document::Ink {
            id: 1,
            name: "Gold 871".into(),
            cmyk: [0.0, 0.2, 0.8, 0.1],
        });
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Solid(doc.inks[0].color(0.5));
        s.stroke = Some(tracedraw_core::Stroke::new(doc.inks[0].color(1.0), 1.0));
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let bytes = document_to_pdf(&doc);
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("[/Separation /Gold#20871 /DeviceCMYK"),
            "{text}"
        );
        assert!(text.contains("/C1 [0 0.2 0.8 0.1]"));
        assert!(text.contains("/ColorSpace << /CS1 "));
        // One colour space for both uses.
        assert_eq!(text.matches("/Separation").count(), 1);
        // A spot colour whose ink is gone prints as its process stand-in.
        doc.inks.clear();
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        assert!(!text.contains("/Separation"));
        assert_eq!(pdf_name("A/B c"), "/A#2FB#20c");
        assert_eq!(pdf_name(""), "/Spot");
    }

    #[test]
    fn knockout_groups_go_in_as_pictures() {
        use tracedraw_core::document::GroupLook;
        let pdf_of = |look: Option<GroupLook>| {
            let mut doc = Document::default();
            let layer = doc.pages[0].layers[0].id;
            let mut kids = Vec::new();
            for x in [10.0, 20.0] {
                let mut r = Shape::new(
                    doc.ids_mut().shape(),
                    ShapeKind::Rect {
                        rect: tracedraw_core::geometry::Rect::new(x, 10.0, x + 20.0, 30.0),
                        radius: 0.0,
                        corners: None,
                    },
                );
                r.fill = Fill::Solid(Color::rgb8(200, 0, 0));
                r.opacity = 0.5;
                kids.push(r);
            }
            let mut g = Shape::new(doc.ids_mut().shape(), ShapeKind::Group { children: kids });
            g.group_look = look;
            doc.layer_mut(layer).unwrap().shapes.push(g);
            String::from_utf8_lossy(&document_to_pdf(&doc)).into_owned()
        };
        let ko = pdf_of(Some(GroupLook {
            as_one: false,
            knockout: true,
        }));
        assert!(ko.contains("/Subtype /Image"), "a picture");
        let plain = pdf_of(None);
        assert!(!plain.contains("/Subtype /Image"), "vector members");
    }

    #[test]
    fn opacity_masks_go_in_as_transparent_pictures() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let mut contents = Shape::new(
            doc.ids_mut().shape(),
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 40.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        contents.fill = Fill::Solid(Color::rgb8(255, 0, 0));
        let mut frame = Shape::new(
            doc.ids_mut().shape(),
            ShapeKind::Ellipse {
                rect: Rect::new(5.0, 5.0, 35.0, 35.0),
                arc: None,
            },
        );
        frame.fill = Fill::linear(Color::WHITE, Color::BLACK, 0.0);
        let mut clip = Shape::new(
            doc.ids_mut().shape(),
            ShapeKind::ClipFrame {
                frame: Box::new(frame),
                contents: vec![contents],
            },
        );
        clip.opacity_mask = Some(tracedraw_core::document::OpacityMask::default());
        doc.layer_mut(layer).unwrap().shapes.push(clip);
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).to_string();
        assert!(text.contains("/Subtype /Image"), "a picture");
        assert!(text.contains("/SMask"), "with its transparency");
        assert!(
            !text.contains("/ShadingType"),
            "the frame's gradient is not drawn"
        );
    }

    /// The image streams of `bytes` with their dictionaries, inflated.
    fn image_streams(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut rest: &[u8] = bytes;
        while let Some(i) = rest.windows(7).position(|w| w == b"stream\n") {
            let dict_start = rest[..i].windows(2).rposition(|w| w == b"<<").unwrap_or(0);
            let dict = String::from_utf8_lossy(&rest[dict_start..i]).into_owned();
            let data = &rest[i + 7..];
            if dict.contains("/Subtype /Image") {
                use std::io::Read;
                let mut px = Vec::new();
                if flate2::read::ZlibDecoder::new(data)
                    .read_to_end(&mut px)
                    .is_ok()
                {
                    out.push((dict, px));
                }
            }
            rest = data;
        }
        out
    }

    #[test]
    fn an_inner_shadow_goes_in_over_its_object() {
        // #5226: an object's inner shadow was left out of the PDF.
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(20.0, 20.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Solid(Color::rgb8(255, 0, 0));
        s.stroke = None;
        s.effects = vec![tracedraw_core::live::Effect::InnerShadow {
            offset: tracedraw_core::geometry::Vec2::new(2.0, -2.0),
            color: Color::rgb8(0, 0, 255),
            opacity: 0.8,
            blur: 1.0,
            merge: tracedraw_core::live::MergeMode::Normal,
            spread: 0.0,
        }];
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let bytes = document_to_pdf(&doc);
        let content = page_content(&bytes);
        let fill = content.find("1 0 0 rg").expect("the object's fill");
        let draw = content.find(" cm /Im0 Do").expect("the inner shadow's picture");
        assert!(fill < draw, "the shadow over the object");
        let images = image_streams(&bytes);
        let mask = images
            .iter()
            .find(|(d, _)| d.contains("/DeviceGray"))
            .expect("a soft mask");
        assert!(mask.1.iter().any(|a| *a > 100), "the shadow shows");
    }

    /// A drop shadow reaches the PDF: a blurred picture in the shadow's
    /// colour with its opacity in a soft mask, under the object, over the
    /// shadow's area, multiplied (#1029: the shadow showed only once
    /// broken apart into a bitmap).
    #[test]
    fn a_drop_shadow_goes_in_beneath_its_object() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(20.0, 20.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Solid(Color::rgb8(255, 0, 0));
        s.stroke = None;
        s.shadow = Some(tracedraw_core::Shadow {
            offset: tracedraw_core::geometry::Vec2::new(3.0, -3.0),
            opacity: 0.6,
            blur: 1.0,
            color: Color::rgb8(0, 0, 255),
            ..Default::default()
        });
        doc.layer_mut(layer).unwrap().shapes.push(s.clone());
        let bytes = document_to_pdf(&doc);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(text.contains("/BM /Multiply"), "merged as it asks");
        let content = page_content(&bytes);
        let draw = content.find(" cm /Im0 Do").expect("the shadow's picture");
        let fill = content.find("1 0 0 rg").expect("the object's fill");
        assert!(draw < fill, "the shadow beneath the object");
        // Placed over the moved box grown by three times the feathering.
        let line = content[..draw].lines().last().unwrap_or_default();
        let m: Vec<f64> = line
            .split_whitespace()
            .filter_map(|v| v.parse().ok())
            .collect();
        assert_eq!(m.len(), 6, "{line}");
        let (x0, y0) = (m[4] / MM_PT, m[5] / MM_PT);
        let (x1, y1) = (x0 + m[0] / MM_PT, y0 + m[3] / MM_PT);
        for (got, want) in [(x0, 20.0), (y0, 14.0), (x1, 66.0), (y1, 40.0)] {
            assert!((got - want).abs() < 0.2, "{x0} {y0} {x1} {y1}");
        }
        // Blue, at most the shadow's opacity, solid in the middle.
        let images = image_streams(&bytes);
        let mask = images
            .iter()
            .find(|(d, _)| d.contains("/DeviceGray"))
            .expect("a soft mask");
        let picture = images
            .iter()
            .find(|(d, _)| d.contains("/SMask"))
            .expect("the picture");
        let top = mask.1.iter().copied().max().unwrap_or(0);
        assert!((150..=156).contains(&top), "opacity 0.6: {top}");
        let at = mask.1.iter().position(|a| *a == top).unwrap();
        assert_eq!(&picture.1[at * 3..at * 3 + 3], &[0, 0, 255]);
        assert!(mask.1.contains(&0), "feathered to nothing");

        // No shadow, no picture.
        s.shadow = None;
        doc.layer_mut(layer).unwrap().shapes = vec![s];
        assert!(!page_content(&document_to_pdf(&doc)).contains("/Im0 Do"));
    }

    /// Flattened for PDF/X-1a, a see-through object over a rich black
    /// keeps the inks the two blend to: the black is not put on the
    /// black plate alone and the colours are not made again from the
    /// screen (#3942, #3929). The opaque object grouped with it stays a
    /// vector object.
    #[test]
    fn x1a_flattening_keeps_the_drawing_s_inks() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let rect = |doc: &mut Document, r: Rect, c: Color, opacity: f64| {
            let id = doc.ids_mut().shape();
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: r,
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = Fill::Solid(c);
            s.opacity = opacity;
            s
        };
        let black = rect(
            &mut doc,
            Rect::new(10.0, 10.0, 60.0, 60.0),
            Color::Cmyk {
                c: 0.6,
                m: 0.4,
                y: 0.4,
                k: 1.0,
            },
            1.0,
        );
        let magenta = rect(
            &mut doc,
            Rect::new(20.0, 20.0, 40.0, 40.0),
            Color::Cmyk {
                c: 0.0,
                m: 1.0,
                y: 0.0,
                k: 0.0,
            },
            0.5,
        );
        let gid = doc.ids_mut().shape();
        let group = Shape::new(
            gid,
            ShapeKind::Group {
                children: vec![black, magenta],
            },
        );
        doc.layer_mut(layer).unwrap().shapes.push(group);
        let page = doc.pages[0].clone();
        let out = flatten_page(&doc, &page, 72.0, true);
        assert!(
            out.iter().any(|s| matches!(s.kind, ShapeKind::Rect { .. })),
            "the black stays a vector object: {out:?}"
        );
        let raster = out
            .iter()
            .find(|s| matches!(s.kind, ShapeKind::Bitmap { .. }))
            .expect("the flattened picture");
        let inks = raster.picture_inks.as_deref().expect("its inks");
        let planes = image::load_from_memory(&inks.png).expect("png").to_luma8();
        let (w, h) = (planes.width(), planes.height() / 4);
        let at = |ink: u32| planes.get_pixel(w / 2, ink * h + h / 2)[0] as f64 / 255.0;
        for (ink, want) in [(0, 0.3), (1, 0.7), (2, 0.2), (3, 0.5)] {
            assert!(
                (at(ink) - want).abs() < 0.02,
                "ink {ink}: {} not {want}",
                at(ink)
            );
        }
        // Without inks (other standards) the picture has none.
        let out = flatten_page(&doc, &page, 72.0, false);
        assert!(out.iter().all(|s| s.picture_inks.is_none()));
    }

    /// PDF/X-1a keeps no transparency: the shadow is flattened into the
    /// page picture with its object, over the shadow's area too.
    #[test]
    fn a_drop_shadow_is_flattened_for_x1a() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(20.0, 20.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Solid(Color::rgb8(255, 0, 0));
        s.shadow = Some(tracedraw_core::Shadow::default());
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let opts = PdfOptions {
            standard: PdfStandard::X1a,
            flatten_dpi: 72.0,
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&doc, &opts);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(!text.contains("/SMask") && !text.contains("/BM"));
        let content = page_content(&bytes);
        let draw = content.find(" cm /Im0 Do").expect("the flattened picture");
        let line = content[..draw].lines().last().unwrap_or_default();
        let m: Vec<f64> = line
            .split_whitespace()
            .filter_map(|v| v.parse().ok())
            .collect();
        assert_eq!(m.len(), 6, "{line}");
        // Down to the shadow's lower edge (2 mm down, 4.5 mm feathering).
        assert!(m[5] / MM_PT < 14.0, "{line}");
    }

    #[test]
    fn writes_a_parseable_pdf() {
        let mut doc = Document::default();
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::linear(Color::cmyk_pct(100.0, 0.0, 0.0, 0.0), Color::WHITE, 0.0);
        s.opacity = 0.5;
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let bytes = document_to_pdf(&doc);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/ShadingType 2"));
        assert!(text.contains("/ExtGState"));
        assert!(text.contains("MediaBox [0 0 595.2756 841.8898]"));
        assert!(text.trim_end().ends_with("%%EOF"));
    }
}

#[cfg(test)]
mod pdfx_tests {
    use super::tests::page_content;
    use super::*;
    use tracedraw_core::geometry::Rect;

    fn doc_with_transparent_rect() -> Document {
        let mut doc = Document::new("Flyer", tracedraw_core::Size::new(100.0, 50.0));
        let mut ids = doc.ids().clone();
        let mut base = Shape::new(
            ids.shape(),
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 100.0, 50.0),
                radius: 0.0,
                corners: None,
            },
        );
        base.fill = Fill::Solid(Color::rgb8(255, 0, 0));
        base.stroke = None;
        let mut top = Shape::new(
            ids.shape(),
            ShapeKind::Rect {
                rect: Rect::new(20.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        top.fill = Fill::Solid(Color::rgb8(0, 0, 255));
        top.stroke = None;
        top.opacity = 0.5;
        doc.pages[0].layers[0].shapes = vec![base, top];
        doc.set_ids(ids);
        doc
    }

    /// A transparency's merge mode goes out as the PDF blend mode in a
    /// graphics state around the object; modes PDF has no blend for draw
    /// normally, and PDF/X-1a flattens the object instead (#1203).
    #[test]
    fn transparency_merge_modes_go_out_as_blend_modes() {
        use tracedraw_core::live::{Effect, MergeMode};
        let doc_with = |merge: MergeMode| {
            let mut doc = doc_with_transparent_rect();
            let top = &mut doc.pages[0].layers[0].shapes[1];
            top.opacity = 1.0;
            top.effects.push(Effect::Transparency {
                mask: Fill::Solid(Color::WHITE),
                merge,
                target: 2,
            });
            doc
        };
        for (merge, name) in [
            (MergeMode::Screen, "Screen"),
            (MergeMode::Overlay, "Overlay"),
            (MergeMode::SoftLight, "SoftLight"),
            (MergeMode::HardLight, "HardLight"),
            (MergeMode::ColorDodge, "ColorDodge"),
            (MergeMode::ColorBurn, "ColorBurn"),
            (MergeMode::Exclusion, "Exclusion"),
            (MergeMode::Multiply, "Multiply"),
        ] {
            let bytes = document_to_pdf(&doc_with(merge));
            let text = String::from_utf8_lossy(&bytes).into_owned();
            assert!(text.contains(&format!("/BM /{name}")), "{merge:?}");
            let content = page_content(&bytes);
            let gs = content.find(" gs").expect("the state is set");
            let fill = content.find("0 0 1 rg").expect("the blue fill");
            assert!(gs < fill, "{merge:?}: the state before the object");
        }
        // #5778: Invert goes out as the opposite colour drawn normally
        // (the blue rectangle yellow), as the drawing window lays it over.
        let bytes = document_to_pdf(&doc_with(MergeMode::Invert));
        assert!(!String::from_utf8_lossy(&bytes).contains("/BM"));
        let content = page_content(&bytes);
        assert!(content.contains("1 1 0 rg"), "{content}");
        assert!(!content.contains("0 0 1 rg"), "{content}");
        // #1238: Add goes out as Screen, the nearest blend.
        let bytes = document_to_pdf(&doc_with(MergeMode::Add));
        assert!(String::from_utf8_lossy(&bytes).contains("/BM /Screen"));
        for merge in [MergeMode::Normal, MergeMode::Behind] {
            let bytes = document_to_pdf(&doc_with(merge));
            assert!(
                !String::from_utf8_lossy(&bytes).contains("/BM"),
                "{merge:?}"
            );
        }
        let opts = PdfOptions {
            standard: PdfStandard::X1a,
            flatten_dpi: 72.0,
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&doc_with(MergeMode::Screen), &opts);
        assert!(!String::from_utf8_lossy(&bytes).contains("/BM"));
    }

    /// An outer shadow or glow goes in as a picture beneath the object, as
    /// a drop shadow does, the object drawn over it as it is; a blur
    /// makes the object a picture of it. Both were left out of the file.
    #[test]
    fn outer_shadows_and_blurs_go_in_as_pictures() {
        use tracedraw_core::live::Effect;
        let doc_with = |e: Effect| {
            let mut doc = doc_with_transparent_rect();
            let top = &mut doc.pages[0].layers[0].shapes[1];
            top.opacity = 1.0;
            top.effects.push(e);
            doc
        };
        let images = |bytes: &[u8]| String::from_utf8_lossy(bytes).matches("/Subtype /Image").count();
        let plain = document_to_pdf(&doc_with_transparent_rect());
        assert_eq!(images(&plain), 0);
        let bytes = document_to_pdf(&doc_with(Effect::OuterShadow {
            offset: tracedraw_core::geometry::Vec2::new(2.0, -2.0),
            color: Color::BLACK,
            opacity: 0.6,
            blur: 3.0,
            merge: Default::default(),
        }));
        assert!(images(&bytes) >= 1);
        let content = page_content(&bytes);
        let pic = content.find(" Do").expect("the shadow");
        let fill = content.find("0 0 1 rg").expect("the blue object, still drawn");
        assert!(pic < fill, "the shadow beneath: {content}");
        let bytes = document_to_pdf(&doc_with(Effect::GaussianBlur { radius: 2.0, pins: Vec::new() }));
        assert!(images(&bytes) >= 1);
        assert!(!page_content(&bytes).contains("0 0 1 rg"), "the object as a picture");
    }

    /// #5540: a picture's pixels go to CMYK as the drawing's colours do,
    /// darks with colour inks under the black, not black ink alone (which
    /// shows and prints much lighter); a big picture's grid lands close.
    #[test]
    fn cmyk_pictures_get_the_drawings_own_inks() {
        let px: [[u8; 3]; 4] = [[30, 30, 30], [60, 60, 60], [200, 40, 60], [250, 250, 250]];
        let small: Vec<u8> = px.iter().flatten().copied().collect();
        let got = rgb_to_cmyk_bytes(&small);
        for (i, p) in px.iter().enumerate() {
            let Color::Cmyk { c, m, y, k } = Color::rgb8(p[0], p[1], p[2]).convert_to("CMYK")
            else {
                panic!("not CMYK");
            };
            let want = [c, m, y, k].map(|v| (v * 255.0).round() as u8);
            assert_eq!(&got[i * 4..i * 4 + 4], &want, "{p:?}");
        }
        // The darks show as dark as in the drawing: the plain formula's
        // inks show lighter.
        let shown = |v: &[u8]| {
            let f = |i: usize| f32::from(v[i]) / 255.0;
            let [r, g, b] = Color::Cmyk { c: f(0), m: f(1), y: f(2), k: f(3) }.to_rgb8();
            (i32::from(r) + i32::from(g) + i32::from(b)) / 3
        };
        for (i, p) in [[30u8, 30, 30], [60, 60, 60], [200, 40, 60]].iter().enumerate() {
            let ours = shown(&got[i * 4..i * 4 + 4]);
            let plain = shown(&plain_cmyk(p[0], p[1], p[2]));
            assert!(ours < plain, "{p:?}: {ours} vs {plain}");
            let want = (i32::from(p[0]) + i32::from(p[1]) + i32::from(p[2])) / 3;
            assert!((ours - want).abs() <= 6, "{p:?}: {ours}");
        }
        // A picture past the exact limit: the grid's inks show within a
        // few steps of the same colours.
        let mut big = Vec::with_capacity((CMYK_EXACT_PIXELS + 4) * 3);
        for _ in 0..CMYK_EXACT_PIXELS / 4 + 1 {
            big.extend_from_slice(&small);
        }
        let grid = rgb_to_cmyk_bytes(&big);
        for i in 0..4 {
            let (a, b) = (shown(&grid[i * 4..i * 4 + 4]), shown(&got[i * 4..i * 4 + 4]));
            assert!((a - b).abs() <= 4, "{:?} {:?}", &grid[..16], got);
        }
    }

    #[test]
    fn plain_cmyk_pdf_converts_gradients_and_bitmaps_without_flattening() {
        let mut doc = doc_with_transparent_rect();
        let layer = doc.pages[0].layers[0].id;
        doc.pages[0].layers[0].shapes[0].fill =
            Fill::linear(Color::rgb8(255, 0, 0), Color::rgb8(0, 128, 255), 0.0);
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([80, 170, 30, 127]))
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("PNG image");
        let id = doc.ids_mut().shape();
        let shape = Shape::new(
            id,
            ShapeKind::Bitmap {
                rect: Rect::new(60.0, 15.0, 80.0, 35.0),
                width_px: 2,
                height_px: 2,
                png: png.into_inner().into(),
                fx: Default::default(),
            },
        );
        doc.layer_mut(layer).expect("layer").shapes.push(shape);
        let bytes = document_to_pdf_with(
            &doc,
            &PdfOptions {
                cmyk: true,
                ..Default::default()
            },
        );
        let pdf = lopdf::Document::load_mem(&bytes).expect("PDF parses");
        let page = *pdf.get_pages().values().next().expect("page");
        let content = pdf.get_and_decode_page_content(page).expect("page content");
        assert!(content.operations.iter().any(|op| op.operator == "k"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Group << /S /Transparency /CS /DeviceCMYK >>"));
        assert!(text.contains("/ShadingType 2 /ColorSpace /DeviceCMYK"));
        assert!(text.contains("/Width 2 /Height 2 /ColorSpace /DeviceCMYK"));
        assert!(text.contains("/ca 0.5") && text.contains("/SMask "));
        assert!(!text.contains("/DeviceRGB") && !text.contains("/GTS_PDFXVersion"));
    }

    #[test]
    fn x1a_has_cmyk_only_output_intent_and_flattened_transparency() {
        let doc = doc_with_transparent_rect();
        let opts = PdfOptions {
            standard: PdfStandard::X1a,
            output_condition: "FOGRA39".into(),
            bleed_mm: 3.0,
            flatten_dpi: 72.0,
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&doc, &opts);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/GTS_PDFXVersion (PDF/X-1a:2003)"));
        assert!(text.contains("/GTS_PDFXConformance (PDF/X-1a:2003)"));
        assert!(text.contains("/OutputIntents ["));
        assert!(text.contains("/OutputConditionIdentifier (FOGRA39)"));
        assert!(text.contains("/Trapped /False"));
        assert!(text.contains("/ID [<"));
        assert!(text.contains("/Metadata "));
        // No RGB anywhere, no ExtGState alpha.
        assert!(!text.contains("/DeviceRGB"));
        assert!(!text.contains("/ca "));
        assert!(!text.contains("/SMask"));
        // Bleed: MediaBox is the page plus 3 mm per side; TrimBox the page.
        assert!(text.contains(&format!(
            "/MediaBox [0 0 {} {}]",
            f(106.0 * MM_PT),
            f(56.0 * MM_PT)
        )));
        assert!(text.contains(&format!(
            "/TrimBox [{} {} {} {}]",
            f(3.0 * MM_PT),
            f(3.0 * MM_PT),
            f(103.0 * MM_PT),
            f(53.0 * MM_PT)
        )));
        // The half-transparent rectangle became a CMYK image.
        assert!(text.contains("/Subtype /Image") && text.contains("/ColorSpace /DeviceCMYK"));
    }

    /// A page over the size viewers show goes in reduced: its boxes at a
    /// tenth and its content drawn as one scaled form; a page that fits
    /// is written as before.
    #[test]
    fn a_page_over_the_viewers_limit_goes_in_reduced() {
        use tracedraw_core::Size;
        let big = Document::new("Hall", Size::new(21945.6, 15748.0));
        assert_eq!(page_reduction_for(&big, 0.0), 10.0);
        let opts = PdfOptions {
            page_reduction: page_reduction_for(&big, 0.0),
            ..Default::default()
        };
        let text = String::from_utf8_lossy(&document_to_pdf_with(&big, &opts)).into_owned();
        assert!(text.contains("/MediaBox [0 0 6220.8 4464]"), "{text}");
        assert!(text.contains("q 0.1 0 0 0.1 0 0 cm /Page Do Q"), "{text}");
        assert!(text.contains("/Subtype /Form /BBox [0 0 62208 44640]"), "{text}");

        let small = Document::new("Sheet", Size::new(210.0, 297.0));
        assert_eq!(page_reduction_for(&small, 0.0), 1.0);
        // 200 inches fit; the bleed counts too.
        let edge = Document::new("Edge", Size::new(5080.0, 100.0));
        assert_eq!(page_reduction_for(&edge, 0.0), 1.0);
        assert_eq!(page_reduction_for(&edge, 3.0), 10.0);
    }

    /// Room for printers' marks: the MediaBox grows by it on every side,
    /// the BleedBox is the page and its bleed, the TrimBox the page; the
    /// drawing is clipped to the bleed and the marks are drawn after, in
    /// registration colour on the All separation.
    #[test]
    fn marks_margin_grows_the_media_box_and_keeps_trim_and_bleed() {
        let doc = doc_with_transparent_rect();
        let mut mark = Shape::new(
            tracedraw_core::ShapeId(0),
            ShapeKind::Path {
                path: {
                    let mut p = tracedraw_core::BezPath::new();
                    p.move_to((-8.0, 0.0));
                    p.line_to((-4.0, 0.0));
                    p
                },
                closed: false,
            },
        );
        mark.fill = Fill::None;
        mark.stroke = Some(tracedraw_core::Stroke::new(Color::Registration, 0.1));
        let opts = PdfOptions {
            bleed_mm: 3.0,
            marks_margin_mm: 12.0,
            page_marks: vec![vec![mark]],
            images: PdfImages {
                compress_content: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&doc, &opts);
        let text = String::from_utf8_lossy(&bytes);
        // The page is 100 x 50 mm: 15 mm of bleed and marks per side.
        assert!(
            text.contains(&format!(
                "/MediaBox [0 0 {} {}]",
                f(130.0 * MM_PT),
                f(80.0 * MM_PT)
            )),
            "{text}"
        );
        assert!(text.contains(&format!(
            "/TrimBox [{} {} {} {}]",
            f(15.0 * MM_PT),
            f(15.0 * MM_PT),
            f(115.0 * MM_PT),
            f(65.0 * MM_PT)
        )));
        assert!(text.contains(&format!(
            "/BleedBox [{} {} {} {}]",
            f(12.0 * MM_PT),
            f(12.0 * MM_PT),
            f(118.0 * MM_PT),
            f(68.0 * MM_PT)
        )));
        // The clip to the bleed, closed before the marks.
        let clip = format!(
            "q {} {} {} {} re W n",
            f(12.0 * MM_PT),
            f(12.0 * MM_PT),
            f(106.0 * MM_PT),
            f(56.0 * MM_PT)
        );
        let at_clip = text.find(&clip).expect("clipped to the bleed");
        let at_mark = text.find("/CSAll CS 1 SCN").expect("registration stroke");
        assert!(at_clip < at_mark);
        assert!(text.contains("/Separation /All /DeviceCMYK"));
        // The mark at x = -8 mm sits 7 mm from the media box's edge.
        assert!(text.contains(&format!("{} ", f(7.0 * MM_PT))));
        // Without marks nothing changes: no clip, the bleed as before.
        let plain = document_to_pdf_with(
            &doc,
            &PdfOptions {
                bleed_mm: 3.0,
                ..Default::default()
            },
        );
        let plain = String::from_utf8_lossy(&plain);
        assert!(plain.contains(&format!(
            "/BleedBox [0 0 {} {}]",
            f(106.0 * MM_PT),
            f(56.0 * MM_PT)
        )));
    }

    /// A PDF written with crop marks opens again with its marks in
    /// registration colour and its spot colours on their inks: a
    /// Separation colour at full tint is full ink, not white (#1703).
    #[test]
    fn crop_marks_and_spot_colors_come_back_from_the_pdf() {
        let mut doc = doc_with_transparent_rect();
        doc.inks.push(tracedraw_core::document::Ink {
            id: 7,
            name: "Gold 871".into(),
            cmyk: [0.0, 0.2, 0.8, 0.1],
        });
        doc.pages[0].layers[0].shapes[1].fill = Fill::Solid(doc.inks[0].color(0.5));
        doc.pages[0].layers[0].shapes[1].opacity = 1.0;
        let mut mark = Shape::new(
            tracedraw_core::ShapeId(0),
            ShapeKind::Path {
                path: {
                    let mut p = tracedraw_core::BezPath::new();
                    p.move_to((-8.0, 0.0));
                    p.line_to((-4.0, 0.0));
                    p
                },
                closed: false,
            },
        );
        mark.fill = Fill::None;
        mark.stroke = Some(tracedraw_core::Stroke::new(Color::Registration, 0.1));
        let opts = PdfOptions {
            bleed_mm: 3.0,
            marks_margin_mm: 12.0,
            page_marks: vec![vec![mark]],
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&doc, &opts);
        let mut ids = tracedraw_core::id::IdSource::default();
        let imp = crate::pdf_import::parse(&bytes, &mut ids).expect("opens");
        let back = crate::pdf_import::to_document(imp, "marks");
        fn all(shapes: &[Shape], out: &mut Vec<Shape>) {
            for s in shapes {
                out.push(s.clone());
                match &s.kind {
                    ShapeKind::Group { children } => all(children, out),
                    ShapeKind::ClipFrame { frame, contents } => {
                        all(std::slice::from_ref(frame.as_ref()), out);
                        all(contents, out);
                    }
                    _ => {}
                }
            }
        }
        let mut shapes = Vec::new();
        all(&back.pages[0].layers[0].shapes, &mut shapes);
        let strokes: Vec<Color> = shapes
            .iter()
            .filter_map(|s| s.stroke.as_ref().map(|st| st.color))
            .collect();
        assert!(
            strokes.contains(&Color::Registration),
            "the crop mark keeps registration colour: {strokes:?}"
        );
        assert!(
            !strokes.iter().any(|c| c.to_rgb8() == [255, 255, 255]),
            "no white strokes: {strokes:?}"
        );
        assert_eq!(back.inks.len(), 1, "{:?}", back.inks);
        let ink = &back.inks[0];
        assert_eq!(ink.name, "Gold 871");
        for (a, b) in ink.cmyk.iter().zip([0.0, 0.2, 0.8, 0.1]) {
            assert!((a - b).abs() < 1e-3, "{:?}", ink.cmyk);
        }
        let spot = shapes
            .iter()
            .find_map(|s| match s.fill {
                Fill::Solid(c @ Color::Spot { .. }) => Some(c),
                _ => None,
            })
            .expect("the spot fill");
        let Color::Spot { ink: id, tint, .. } = spot else {
            unreachable!()
        };
        assert_eq!(id, ink.id);
        assert!((tint - 0.5).abs() < 1e-3, "{spot:?}");
    }

    #[test]
    fn x4_keeps_transparency_and_rgb() {
        let doc = doc_with_transparent_rect();
        let opts = PdfOptions {
            standard: PdfStandard::X4,
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&doc, &opts);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("%PDF-1.6"));
        assert!(text.contains("/GTS_PDFXVersion (PDF/X-4)"));
        assert!(text.contains("/ca 0.5"));
        assert!(!text.contains("/Subtype /Image"));
        // The embedded profile's channel count follows its signature.
        let mut icc = vec![0u8; 128];
        icc[16..20].copy_from_slice(b"CMYK");
        assert_eq!(icc_channels(&icc), 4);
        let opts = PdfOptions {
            standard: PdfStandard::X3,
            output_profile: Some(icc),
            ..Default::default()
        };
        let text = String::from_utf8_lossy(&document_to_pdf_with(&doc, &opts)).into_owned();
        assert!(text.contains("/DestOutputProfile"));
        assert!(text.contains("/N 4"));
    }

    fn doc_carrying(icc: Vec<u8>) -> Document {
        let mut doc = doc_with_transparent_rect();
        doc.cmyk_profile = Some(tracedraw_core::DocumentProfile::new("carried", icc));
        doc
    }

    fn pdfx(doc: &Document, opts: PdfOptions) -> String {
        String::from_utf8_lossy(&document_to_pdf_with(doc, &opts)).into_owned()
    }

    #[test]
    fn pdfx_output_intent_embeds_the_profile_the_drawing_carries() {
        use tracedraw_core::icc::test_profiles as tp;
        let doc = doc_carrying(tp::lut16_cmyk_profile());
        for standard in [PdfStandard::X1a, PdfStandard::X3, PdfStandard::X4] {
            let text = pdfx(
                &doc,
                PdfOptions {
                    standard,
                    ..Default::default()
                },
            );
            assert!(text.contains("/DestOutputProfile"), "{standard:?}");
            assert!(text.contains("/N 4"), "{standard:?}");
            // The identifier names the embedded profile, not another press.
            assert!(
                text.contains("/OutputConditionIdentifier (Synthetic CMYK)"),
                "{standard:?}"
            );
            assert!(!text.contains("CGATS TR 001"), "{standard:?}");
        }
        // A plain PDF still has no output intent.
        let text = pdfx(&doc, PdfOptions::default());
        assert!(!text.contains("/OutputIntents"));
        // #6566: unless it is to carry its profile.
        let text = pdfx(
            &doc,
            PdfOptions {
                embed_profile: true,
                output_profile: Some(tracedraw_core::icc::srgb_icc_bytes()),
                ..Default::default()
            },
        );
        assert!(text.contains("/OutputIntents"));
        assert!(text.contains("/GTS_PDFA1"));
        assert!(text.contains("/N 3"));
        assert!(text.contains("(sRGB IEC61966-2.1)"));
    }

    #[test]
    fn pdfx_given_profile_and_condition_win_over_the_carried_profile() {
        use tracedraw_core::icc::test_profiles as tp;
        let doc = doc_carrying(tp::lut16_cmyk_profile());
        let given = tp::mba_cmyk_profile();
        let text = pdfx(
            &doc,
            PdfOptions {
                standard: PdfStandard::X1a,
                output_profile: Some(given.clone()),
                ..Default::default()
            },
        );
        // The given profile has no description: the condition is custom.
        assert!(text.contains("/OutputConditionIdentifier (Custom)"));
        assert!(text.contains(&format!("<< /N 4 /Length {} >>", given.len())));
        assert!(!text.contains("(Synthetic CMYK)"));
        let text = pdfx(
            &doc,
            PdfOptions {
                standard: PdfStandard::X4,
                output_condition: "FOGRA39".into(),
                ..Default::default()
            },
        );
        assert!(text.contains("/OutputConditionIdentifier (FOGRA39)"));
        assert!(text.contains("/DestOutputProfile"));
    }

    /// #3829: a condition named by its profile ("U.S. Web Coated (SWOP)
    /// v2", the drawing's) goes by the name the ICC registry gives that
    /// press, the profile's name kept as the condition; a registered name
    /// is its own identifier, and an unknown one goes by its own name.
    #[test]
    fn a_well_known_profile_goes_by_its_registered_condition() {
        assert_eq!(registered_condition("U.S. Web Coated (SWOP) v2"), Some("CGATS TR 001"));
        assert_eq!(
            registered_condition("Coated FOGRA39 (ISO 12647-2:2004)"),
            Some("FOGRA39")
        );
        assert_eq!(registered_condition("ISO Coated v2 (ECI)"), Some("FOGRA39"));
        assert_eq!(registered_condition("PSO Coated v3"), Some("FOGRA51"));
        assert_eq!(registered_condition("Japan Color 2001 Coated"), Some("JC200103"));
        assert_eq!(registered_condition("GRACoL2006_Coated1v2"), Some("CGATS TR 006"));
        assert_eq!(registered_condition("cgats tr 001"), Some("CGATS TR 001"));
        assert_eq!(registered_condition("FOGRA39"), Some("FOGRA39"));
        assert_eq!(registered_condition("Generic CMYK (open)"), None);
        let doc = doc_with_transparent_rect();
        let text = pdfx(
            &doc,
            PdfOptions {
                standard: PdfStandard::X1a,
                output_condition: "U.S. Web Coated (SWOP) v2".into(),
                ..Default::default()
            },
        );
        assert!(text.contains("/OutputConditionIdentifier (CGATS TR 001)"), "{text}");
        assert!(text.contains("/OutputCondition (U.S. Web Coated \\(SWOP\\) v2)"), "{text}");
        let text = pdfx(
            &doc,
            PdfOptions {
                standard: PdfStandard::X1a,
                output_condition: "House press".into(),
                ..Default::default()
            },
        );
        // A press the registry does not name, with no profile, cannot be
        // the identifier of a PDF/X file (#5545): the default press is,
        // the name staying as the condition.
        assert!(text.contains("/OutputConditionIdentifier (CGATS TR 001)"), "{text}");
        assert!(text.contains("/OutputCondition (House press)"), "{text}");
    }

    #[test]
    fn pdfx_skips_a_carried_profile_that_is_not_cmyk_or_not_readable() {
        // An RGB profile in the CMYK slot is not an output intent for CMYK
        // values: the registered name stays.
        let mut rgb = vec![0u8; 128];
        rgb[16..20].copy_from_slice(b"RGB ");
        let text = pdfx(
            &doc_carrying(rgb),
            PdfOptions {
                standard: PdfStandard::X1a,
                ..Default::default()
            },
        );
        assert!(!text.contains("/DestOutputProfile"));
        assert!(text.contains("/OutputConditionIdentifier (CGATS TR 001)"));
        // A CMYK signature on a profile that does not parse: embedded as
        // carried, named "Custom", no panic.
        let mut broken = vec![0xFFu8; 64];
        broken[16..20].copy_from_slice(b"CMYK");
        let text = pdfx(
            &doc_carrying(broken),
            PdfOptions {
                standard: PdfStandard::X4,
                ..Default::default()
            },
        );
        assert!(text.contains("/DestOutputProfile"));
        assert!(text.contains("/OutputConditionIdentifier (Custom)"));
        // Truncated before the signature: not used.
        let text = pdfx(
            &doc_carrying(vec![0u8; 10]),
            PdfOptions {
                standard: PdfStandard::X4,
                ..Default::default()
            },
        );
        assert!(!text.contains("/DestOutputProfile"));
    }

    fn two_pages() -> Document {
        let mut doc = doc_with_transparent_rect();
        doc.pages[0].name = "Cover".into();
        let mut ids = doc.ids().clone();
        let mut second = doc.pages[0].clone();
        second.id = ids.page();
        second.name = "\u{65E5}\u{672C}".into();
        doc.set_ids(ids);
        doc.pages.push(second);
        doc
    }

    #[test]
    fn bookmarks_name_every_page_and_can_open_the_panel() {
        let opts = PdfOptions {
            bookmarks: true,
            show_bookmarks: true,
            author: Some("Ada".into()),
            keywords: Some("poster, test".into()),
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&two_pages(), &opts);
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Type /Outlines") && text.contains("/Count 2"));
        assert!(text.contains("/Title (Cover)"));
        // Non-Latin names as UTF-16 with a byte order mark.
        assert!(text.contains("/Title <FEFF65E5672C>"));
        assert!(text.contains("/PageMode /UseOutlines"));
        assert!(text.contains("/Author (Ada)") && text.contains("/Keywords (poster, test)"));
        // An independent reader finds two bookmarks.
        let parsed = lopdf::Document::load_mem(&bytes).expect("parse");
        let outlines = parsed
            .get_outlines(None, None, &mut Default::default())
            .ok()
            .flatten();
        assert_eq!(outlines.map(|o| o.len()).unwrap_or(0), 2);
        // Without the option: no outline.
        let plain = String::from_utf8_lossy(&document_to_pdf(&two_pages())).into_owned();
        assert!(!plain.contains("/Outlines"));
    }

    #[test]
    fn protected_files_open_with_their_passwords_only() {
        let security = crate::pdf_crypt::Security {
            user_password: "open sesame".into(),
            owner_password: "owner".into(),
            permissions: crate::pdf_crypt::Permissions {
                copy: false,
                ..Default::default()
            },
        };
        let opts = PdfOptions {
            security: Some(security.clone()),
            title: Some("Secret plan".into()),
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&two_pages(), &opts);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(text.starts_with("%PDF-1.7"));
        assert!(text.contains("/Encrypt ") && text.contains("/R 6"));
        assert!(!text.contains("Secret plan"));
        // Another implementation of the standard accepts either password
        // and refuses a wrong one or a swapped role.
        let doc = lopdf::Document::load_mem(&bytes).expect("parse");
        assert!(doc.is_encrypted());
        assert!(doc.authenticate_raw_user_password(b"open sesame").is_ok());
        assert!(doc.authenticate_raw_owner_password(b"owner").is_ok());
        assert!(doc.authenticate_raw_user_password(b"wrong").is_err());
        assert!(doc.authenticate_raw_owner_password(b"open sesame").is_err());
        assert!(doc.clone().decrypt("wrong").is_err());
        // With the owner password it decrypts everything: the document
        // information and the page content.
        // (That reader keeps the objects of a file opened without its
        // password aside, so the password is given when it opens.)
        let d = lopdf::Document::load_mem_with_options(
            &bytes,
            lopdf::LoadOptions::with_password("owner"),
        )
        .expect("decrypt");
        let info = d
            .trailer
            .get(b"Info")
            .and_then(lopdf::Object::as_reference)
            .and_then(|id| d.get_dictionary(id))
            .expect("info");
        let title = info
            .get(b"Title")
            .and_then(lopdf::Object::as_str)
            .expect("title");
        assert_eq!(title, b"Secret plan");
        let page = *d.get_pages().values().next().expect("page");
        let content = String::from_utf8_lossy(&d.get_page_content(page)).into_owned();
        assert!(content.contains(" rg") && content.contains(" l\n"));
        // The user password unwraps the same file key from /UE, and /Perms
        // decrypts with it to the permissions. (That reader's own check of
        // /Perms is not usable, so it is done here as the standard says.)
        let state = lopdf::encryption::EncryptionState::decode(&doc, b"owner").expect("state");
        let key = state.file_encryption_key().to_vec();
        assert_eq!(key.len(), 32);
        let enc = doc.get_encrypted().expect("encrypt dictionary");
        let string = |name: &[u8]| {
            enc.get(name)
                .and_then(lopdf::Object::as_str)
                .expect("entry")
                .to_vec()
        };
        let (u, ue, perms) = (string(b"U"), string(b"UE"), string(b"Perms"));
        let wrap = crate::pdf_crypt::hash_r6(b"open sesame", &u[40..48], &[]);
        let mut unwrapped = ue.clone();
        {
            use aes::cipher::{BlockDecryptMut, KeyIvInit};
            let mut dec =
                cbc::Decryptor::<aes::Aes256>::new_from_slices(&wrap, &[0u8; 16]).expect("cbc");
            for block in unwrapped.chunks_exact_mut(16) {
                dec.decrypt_block_mut(aes::cipher::generic_array::GenericArray::from_mut_slice(
                    block,
                ));
            }
        }
        assert_eq!(unwrapped, key);
        let mut block = aes::cipher::generic_array::GenericArray::clone_from_slice(&perms);
        {
            use aes::cipher::{BlockDecrypt, KeyInit};
            aes::Aes256::new_from_slice(&key)
                .expect("aes")
                .decrypt_block(&mut block);
        }
        let p = security.permissions.p_value();
        assert_eq!(&block[..4], &p.to_le_bytes());
        assert_eq!(&block[8..12], b"Tadb");
        assert!(!state
            .permissions()
            .contains(lopdf::encryption::Permissions::COPYABLE));
        assert!(state
            .permissions()
            .contains(lopdf::encryption::Permissions::PRINTABLE));
        // PDF/X files are never protected.
        let opts = PdfOptions {
            security: Some(security),
            standard: PdfStandard::X4,
            ..Default::default()
        };
        let text = String::from_utf8_lossy(&document_to_pdf_with(&two_pages(), &opts)).into_owned();
        assert!(!text.contains("/Encrypt"));
    }

    #[test]
    fn document_properties_fill_the_information_and_the_xmp() {
        let mut doc = two_pages();
        doc.metadata.author = "Ana".into();
        doc.metadata.subject = "Spring sale".into();
        doc.metadata.keywords = "sale, poster".into();
        doc.metadata.language = "pt-BR".into();
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).into_owned();
        assert!(text.contains("/Author (Ana)") && text.contains("/Subject (Spring sale)"));
        assert!(text.contains("/Keywords (sale, poster)"));
        assert!(text.contains("/Lang (pt-BR)"));
        // An empty value given in the options leaves the entry out; PDF/X
        // repeats the rest in its metadata.
        let opts = PdfOptions {
            author: Some(String::new()),
            standard: PdfStandard::X4,
            ..Default::default()
        };
        let text = String::from_utf8_lossy(&document_to_pdf_with(&doc, &opts)).into_owned();
        assert!(!text.contains("/Author") && !text.contains("<dc:creator>"));
        assert!(text.contains(
            "<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">Spring sale</rdf:li>"
        ));
        assert!(text.contains("<pdf:Keywords>sale, poster</pdf:Keywords>"));
    }

    #[test]
    fn linked_objects_become_link_areas() {
        let mut doc = two_pages();
        // The page's red base links to a web address (é percent-encoded),
        // the blue square to the second page.
        doc.pages[0].layers[0].shapes[0].link = Some("https://example.com/caf\u{e9}".into());
        doc.pages[0].layers[0].shapes[1].link = Some("#page=2".into());
        let bytes = document_to_pdf(&doc);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(
            text.contains("/URI (https://example.com/caf%C3%A9)"),
            "{text}"
        );
        assert!(text.contains("/Rect [0 0 283.4646 141.7323]"));
        // The square: 20 to 60 by 10 to 40 mm.
        assert!(text.contains("/Rect [56.6929 28.3465 170.0787 113.3858]"));
        let parsed = lopdf::Document::load_mem(&bytes).expect("parse");
        let pages: Vec<lopdf::ObjectId> = parsed.get_pages().values().copied().collect();
        let annots = parsed
            .get_dictionary(pages[0])
            .and_then(|p| p.get(b"Annots"))
            .and_then(lopdf::Object::as_array)
            .expect("annotations");
        assert_eq!(annots.len(), 2);
        let dest = annots
            .iter()
            .filter_map(|a| a.as_reference().ok())
            .filter_map(|id| parsed.get_dictionary(id).ok())
            .find_map(|d| {
                d.get(b"Dest")
                    .and_then(lopdf::Object::as_array)
                    .ok()
                    .cloned()
            })
            .expect("page link");
        assert_eq!(dest[0].as_reference().ok(), Some(pages[1]));
        // A page that is not there, an empty link and PDF/X: none.
        doc.pages[0].layers[0].shapes[1].link = Some("#page=9".into());
        doc.pages[0].layers[0].shapes[0].link = Some("  ".into());
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).into_owned();
        assert!(!text.contains("/Annots"));
        doc.pages[0].layers[0].shapes[0].link = Some("https://example.com".into());
        let opts = PdfOptions {
            standard: PdfStandard::X4,
            ..Default::default()
        };
        let text = String::from_utf8_lossy(&document_to_pdf_with(&doc, &opts)).into_owned();
        assert!(!text.contains("/Annots"));
        // The bleed moves the area with the page.
        let opts = PdfOptions {
            bleed_mm: 3.0,
            ..Default::default()
        };
        let text = String::from_utf8_lossy(&document_to_pdf_with(&doc, &opts)).into_owned();
        assert!(
            text.contains("/Rect [8.5039 8.5039 291.9685 150.2362]"),
            "{text}"
        );
    }

    #[test]
    fn plain_pdf_is_unchanged_apart_from_info() {
        let doc = doc_with_transparent_rect();
        let text = String::from_utf8_lossy(&document_to_pdf(&doc)).into_owned();
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Title (Flyer)"));
        assert!(!text.contains("/OutputIntents"));
        assert!(text.contains("/ca 0.5"));
        assert!(pdf_date().starts_with("D:20"));
    }
}

/// Text written as PDF text, with a stand-in text engine that lays out
/// one glyph per character of a test font on one line.
#[cfg(test)]
pub(crate) mod text_tests {
    use super::*;
    use std::sync::{Arc, OnceLock};
    use tracedraw_core::document::text_outline::{
        self, GlyphFont, GlyphLayout, PlacedGlyph, TextRequest,
    };
    use tracedraw_core::geometry::{BezPath, Point};
    use tracedraw_core::{Stroke, TextSpan};

    const QUICKSAND: &[u8] = include_bytes!("../../text/testdata/Quicksand-VF.ttf");

    /// The test font, and a copy whose licence forbids embedding.
    fn font(family: &str) -> GlyphFont {
        static PLAIN: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
        static LOCKED: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
        let data = if family == "Locked Sans" {
            LOCKED
                .get_or_init(|| Arc::new(with_fs_type(QUICKSAND, 0x0002)))
                .clone()
        } else {
            PLAIN.get_or_init(|| Arc::new(QUICKSAND.to_vec())).clone()
        };
        GlyphFont {
            data,
            index: 0,
            coords: Vec::new(),
        }
    }

    /// `data` with the OS/2 embedding bits set to `fs_type`.
    fn with_fs_type(data: &[u8], fs_type: u16) -> Vec<u8> {
        let mut out = data.to_vec();
        let n = u16::from_be_bytes([data[4], data[5]]) as usize;
        for i in 0..n {
            let rec = 12 + 16 * i;
            if &data[rec..rec + 4] == b"OS/2" {
                let off = u32::from_be_bytes([
                    data[rec + 8],
                    data[rec + 9],
                    data[rec + 10],
                    data[rec + 11],
                ]) as usize;
                out[off + 8..off + 10].copy_from_slice(&fs_type.to_be_bytes());
            }
        }
        out
    }

    struct Sink(BezPath);
    impl ttf_parser::OutlineBuilder for Sink {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.move_to((x as f64, y as f64));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.line_to((x as f64, y as f64));
        }
        fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
            self.0.quad_to((x1 as f64, y1 as f64), (x as f64, y as f64));
        }
        fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
            self.0.curve_to(
                (x1 as f64, y1 as f64),
                (x2 as f64, y2 as f64),
                (x as f64, y as f64),
            );
        }
        fn close(&mut self) {
            self.0.close_path();
        }
    }

    /// One line, one glyph per character; bold spans count as synthetic
    /// bold (not the font's own glyphs).
    fn glyphs(req: &TextRequest) -> GlyphLayout {
        let mut out = GlyphLayout::default();
        let mut pen = 0.0;
        let mut char_idx = 0;
        for (si, span) in req.spans.iter().enumerate() {
            let gf = font(&span.font_family);
            let face = ttf_parser::Face::parse(&gf.data, 0).expect("test font");
            let upem = face.units_per_em() as f64;
            let size = span.size_pt * 25.4 / 72.0;
            for c in span.text.chars() {
                let gid = face.glyph_index(c).map(|g| g.0).unwrap_or(0);
                let t = Affine::translate((pen, 0.0)) * Affine::scale(size);
                let mut sink = Sink(BezPath::new());
                face.outline_glyph(ttf_parser::GlyphId(gid), &mut sink);
                out.glyphs.push(PlacedGlyph {
                    font: gf.clone(),
                    glyph_id: gid,
                    transform: t,
                    text: c.to_string(),
                    span: si,
                    char_idx,
                    path: t * Affine::scale(1.0 / upem) * sink.0,
                    exact: !span.bold,
                });
                char_idx += 1;
                pen += face
                    .glyph_hor_advance(ttf_parser::GlyphId(gid))
                    .unwrap_or(0) as f64
                    / upem
                    * size;
            }
            if span.underline.is_on() {
                out.rest.move_to((0.0, -1.0));
                out.rest.line_to((pen, -1.0));
                out.rest.line_to((pen, -1.3));
                out.rest.close_path();
            }
        }
        out
    }

    pub(crate) fn doc_with(spans: Vec<TextSpan>, fill: Fill, stroke: Option<Stroke>) -> Document {
        text_outline::set_glyphs(glyphs);
        let mut doc = Document::new("t", tracedraw_core::Size::new(100.0, 50.0));
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Text {
                spans,
                origin: Point::new(10.0, 20.0),
                frame: None,
                align: tracedraw_core::TextAlign::Left,
                para: Default::default(),
                on_path: None,
            },
        );
        s.fill = fill;
        s.stroke = stroke;
        doc.layer_mut(layer).unwrap().shapes.push(s);
        doc
    }

    fn black() -> Fill {
        Fill::Solid(Color::BLACK)
    }

    /// A gray fill and outline go to every PDF as gray (`g`, `G`), so
    /// they print on the black plate only, as in PDF/X-1a: plain PDF and
    /// PDF/X-4 wrote them as RGB.
    #[test]
    fn gray_is_written_as_gray_in_every_pdf() {
        let doc = doc_with(
            vec![TextSpan::new("ab", "Quicksand", 24.0)],
            Fill::Solid(Color::Gray { v: 0.25 }),
            Some(Stroke {
                color: Color::Gray { v: 0.5 },
                width: 1.0,
                ..Default::default()
            }),
        );
        for standard in [PdfStandard::None, PdfStandard::X4, PdfStandard::X1a] {
            let opts = PdfOptions {
                standard,
                ..Default::default()
            };
            let text = inflated(&document_to_pdf_with(&doc, &opts));
            assert!(text.contains("0.25 g"), "{standard:?}: {text}");
            assert!(text.contains("0.5 G"), "{standard:?}: {text}");
            assert!(!text.contains("0.251 0.251 0.251 rg"), "{standard:?}");
        }
    }

    /// A fountain of print colours (CMYK, gray, spot) goes in as a CMYK
    /// shading in plain PDF and PDF/X-4 too, so black to white prints on
    /// the black plate only; an RGB fountain stays RGB.
    #[test]
    fn a_cmyk_fountain_is_a_cmyk_shading_in_every_pdf() {
        let rect_with = |fill: Fill| {
            let mut doc = Document::new("t", tracedraw_core::Size::new(100.0, 50.0));
            let layer = doc.pages[0].layers[0].id;
            let id = doc.ids_mut().shape();
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: Rect::new(0.0, 0.0, 100.0, 50.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = fill;
            s.stroke = None;
            doc.layer_mut(layer).unwrap().shapes.push(s);
            doc
        };
        let k = Color::Cmyk {
            c: 0.0,
            m: 0.0,
            y: 0.0,
            k: 1.0,
        };
        let white = Color::Cmyk {
            c: 0.0,
            m: 0.0,
            y: 0.0,
            k: 0.0,
        };
        let cmyk = rect_with(Fill::linear(k, white, 0.0));
        let rgb = rect_with(Fill::linear(
            Color::rgb8(255, 0, 0),
            Color::rgb8(0, 0, 255),
            0.0,
        ));
        for standard in [PdfStandard::None, PdfStandard::X4] {
            let opts = PdfOptions {
                standard,
                ..Default::default()
            };
            let text = inflated(&document_to_pdf_with(&cmyk, &opts));
            assert!(
                text.contains("/ShadingType 2 /ColorSpace /DeviceCMYK"),
                "{standard:?}: {text}"
            );
            assert!(text.contains("/C0 [0 0 0 1] /C1 [0 0 0 0]"), "{text}");
            let text = inflated(&document_to_pdf_with(&rgb, &opts));
            assert!(
                text.contains("/ShadingType 2 /ColorSpace /DeviceRGB"),
                "{standard:?}: {text}"
            );
        }
    }

    /// A fountain of tints of one spot ink (to white) goes in as a
    /// shading on the ink's Separation, so it prints on the ink's plate:
    /// it went in as its process stand-in, in PDF/X-1a too.
    #[test]
    fn a_spot_tint_fountain_is_a_shading_on_its_separation() {
        let mut doc = Document::new("t", tracedraw_core::Size::new(100.0, 50.0));
        doc.inks.push(tracedraw_core::document::Ink {
            id: 7,
            name: "PANTONE 485 C".into(),
            cmyk: [0.0, 0.95, 1.0, 0.0],
        });
        let spot = doc.inks[0].color(1.0);
        let layer = doc.pages[0].layers[0].id;
        for (i, end) in [doc.inks[0].color(0.2), Color::WHITE]
            .into_iter()
            .enumerate()
        {
            let id = doc.ids_mut().shape();
            let x = 50.0 * i as f64;
            let mut s = Shape::new(
                id,
                ShapeKind::Rect {
                    rect: Rect::new(x, 0.0, x + 40.0, 50.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = Fill::linear(spot, end, 0.0);
            s.stroke = None;
            doc.layer_mut(layer).unwrap().shapes.push(s);
        }
        for standard in [PdfStandard::None, PdfStandard::X1a] {
            let opts = PdfOptions {
                standard,
                ..Default::default()
            };
            let text = inflated(&document_to_pdf_with(&doc, &opts));
            let sep = text
                .find("[/Separation /PANTONE#20485#20C")
                .expect("separation");
            let obj = text[..sep]
                .rfind(" 0 obj")
                .map(|e| {
                    let start = text[..e].rfind('\n').map_or(0, |n| n + 1);
                    text[start..e].to_string()
                })
                .expect("object");
            assert!(
                text.contains(&format!("/ShadingType 2 /ColorSpace {obj} 0 R")),
                "{standard:?}: {text}"
            );
            assert!(text.contains("/C0 [1] /C1 [0.2]"), "{text}");
            assert!(text.contains("/C0 [1] /C1 [0]"), "{text}");
        }
    }

    /// The colours of a CMYK fountain's stops go in as chosen: every stop
    /// after the first was mixed through RGB and turned back to CMYK, so
    /// 100 % cyan came out as a four-colour mix.
    #[test]
    fn a_cmyk_fountain_keeps_its_stop_colours() {
        let mut doc = Document::new("t", tracedraw_core::Size::new(100.0, 50.0));
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 100.0, 50.0),
                radius: 0.0,
                corners: None,
            },
        );
        let cmyk = |c, m, y, k| Color::Cmyk { c, m, y, k };
        let mut ft = tracedraw_core::Fountain::two(
            FountainKind::Linear,
            cmyk(0.0, 0.0, 0.0, 1.0),
            cmyk(0.0, 1.0, 0.0, 0.0),
            0.0,
        );
        ft.stops.insert(
            1,
            tracedraw_core::style::Stop::new(0.5, cmyk(1.0, 0.0, 0.0, 0.0)),
        );
        s.fill = Fill::Fountain(ft);
        s.stroke = None;
        doc.layer_mut(layer).unwrap().shapes.push(s);
        for standard in [PdfStandard::None, PdfStandard::X1a] {
            let opts = PdfOptions {
                standard,
                ..Default::default()
            };
            let text = inflated(&document_to_pdf_with(&doc, &opts));
            assert!(
                text.contains("/C0 [0 0 0 1] /C1 [1 0 0 0]"),
                "{standard:?}: {text}"
            );
            assert!(text.contains("/C0 [1 0 0 0] /C1 [0 1 0 0]"), "{text}");
        }
    }

    /// Overprint goes to the file as a graphics state with `OP` (the
    /// outline) and `op` (the fill); characters with their own overprint
    /// (#1209) get one of their own, as the object's where they say
    /// nothing; text without any gets none.
    #[test]
    fn overprint_is_written_for_objects_and_for_characters() {
        let plain = TextSpan::new("ab", "Quicksand", 24.0);
        let doc = doc_with(vec![plain.clone()], black(), None);
        let text = inflated(&document_to_pdf(&doc));
        assert!(!text.contains("/OPM"), "{text}");

        let mut over = TextSpan::new("cd", "Quicksand", 24.0);
        over.overprint_fill = Some(true);
        let doc = doc_with(vec![plain.clone(), over.clone()], black(), None);
        let text = inflated(&document_to_pdf(&doc));
        assert!(text.contains("/op true /OP false /OPM 1"), "{text}");
        assert!(!text.contains("/OP true"), "{text}");
        // Shown twice: the plain part has no overprint state.
        assert_eq!(text.matches("/OPM 1").count(), 1, "{text}");

        // The object overprints its outline; the characters that say
        // nothing take that, the ones that say no do not.
        let mut doc = doc_with(
            vec![plain, over],
            black(),
            Some(Stroke::new(Color::BLACK, 0.5)),
        );
        let shape = &mut doc.pages[0].layers[0].shapes[0];
        shape.overprint_outline = true;
        if let ShapeKind::Text { spans, .. } = &mut shape.kind {
            spans[0].overprint_outline = Some(false);
        }
        let text = inflated(&document_to_pdf(&doc));
        assert!(text.contains("/op true /OP true /OPM 1"), "{text}");
        assert!(!text.contains("/op false /OP true"), "{text}");
        assert_eq!(text.matches("/OPM 1").count(), 1, "{text}");

        // A plain object marked to overprint its fill.
        let mut doc = Document::new("t", tracedraw_core::Size::new(100.0, 50.0));
        let layer = doc.pages[0].layers[0].id;
        let id = doc.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.overprint_fill = true;
        doc.layer_mut(layer).unwrap().shapes.push(s);
        let text = inflated(&document_to_pdf(&doc));
        assert!(text.contains("/op true /OP false /OPM 1"), "{text}");
    }

    /// The file as text with every zlib stream inflated after it.
    fn inflated(bytes: &[u8]) -> String {
        let mut text = String::from_utf8_lossy(bytes).to_string();
        let mut rest: &[u8] = bytes;
        while let Some(i) = rest.windows(7).position(|w| w == b"stream\n") {
            let data = &rest[i + 7..];
            use std::io::Read;
            let mut out = Vec::new();
            if flate2::read::ZlibDecoder::new(data)
                .read_to_end(&mut out)
                .is_ok()
            {
                text.push_str(&String::from_utf8_lossy(&out));
            }
            rest = data;
        }
        text
    }

    fn extract(bytes: &[u8]) -> String {
        let doc = lopdf::Document::load_mem(bytes).expect("parses");
        doc.extract_text(&[1]).expect("text")
    }

    /// A PDF's text read back as curves from the font it embeds (#386):
    /// filled outlines where the letters were, no text left; read as text
    /// it stays text.
    #[test]
    fn embedded_text_reads_back_as_curves() {
        use tracedraw_core::geometry::Shape as _;
        let doc = doc_with(
            vec![TextSpan::new("Hello PDF", "Quicksand", 24.0)],
            black(),
            None,
        );
        let (bytes, _) = document_to_pdf_report(&doc, &PdfOptions::default());
        let mut ids = tracedraw_core::id::IdSource::default();
        let as_text = crate::pdf_import::parse(&bytes, &mut ids).expect("reads");
        assert!(as_text.pages[0]
            .shapes
            .iter()
            .any(|s| matches!(s.kind, tracedraw_core::ShapeKind::Text { .. })));
        let curves = crate::pdf_import::parse_with_options(
            &bytes,
            &mut ids,
            "",
            crate::pdf_import::ImportOptions {
                text_as_curves: true,
                ..Default::default()
            },
        )
        .expect("reads");
        let shapes = &curves.pages[0].shapes;
        assert!(!shapes
            .iter()
            .any(|s| matches!(s.kind, tracedraw_core::ShapeKind::Text { .. })));
        let paths: Vec<_> = shapes
            .iter()
            .filter(|s| matches!(s.kind, tracedraw_core::ShapeKind::Path { .. }))
            .collect();
        assert!(!paths.is_empty());
        // Letters fill by the nonzero rule, so overlapping letters stay
        // filled where they cross (#3525).
        // (A one-contour letter is the same under both rules.)
        let subpaths = |p: &&tracedraw_core::Shape| match &p.kind {
            tracedraw_core::ShapeKind::Path { path, .. } => path
                .elements()
                .iter()
                .filter(|e| matches!(e, tracedraw_core::geometry::PathEl::MoveTo(_)))
                .count(),
            _ => 0,
        };
        assert!(paths.iter().any(|p| subpaths(p) > 1));
        assert!(paths
            .iter()
            .filter(|p| subpaths(p) > 1)
            .all(|p| p.fill_rule == tracedraw_core::shaping::FillRule::NonZero));
        // The letters stand about as high as 24 pt capitals (8.5 mm em).
        let b = paths
            .iter()
            .map(|p| p.bounds())
            .reduce(|a, c| a.union(c))
            .expect("bounds");
        assert!(b.height() > 4.0 && b.height() < 9.0, "{b:?}");
        assert!(b.width() > 20.0, "{b:?}");
        // Where the text was in the file read as text.
        let t = as_text.pages[0].shapes[0].bounds();
        assert!((b.x0 - t.x0).abs() < 3.0, "{b:?} {t:?}");
    }

    #[test]
    fn text_goes_in_as_text_with_an_embedded_subset_font() {
        let doc = doc_with(
            vec![TextSpan::new("Hello PDF", "Quicksand", 24.0)],
            black(),
            None,
        );
        let (bytes, report) = document_to_pdf_report(&doc, &PdfOptions::default());
        let text = inflated(&bytes);
        assert!(text.contains("/Subtype /Type0"), "a font object");
        assert!(text.contains("/Encoding /Identity-H"));
        assert!(text.contains("/CIDFontType2"));
        assert!(text.contains("/FontFile2"));
        assert!(text.contains("/ToUnicode"));
        assert!(text.contains("beginbfchar"));
        assert!(text.contains("BT\n0 Tr"), "filled text");
        assert!(text.contains("/Font << /F0 "));
        // A subset: tagged name, and much smaller than the font.
        assert!(
            text.contains("+Quicksand"),
            "{}",
            &text[..2000.min(text.len())]
        );
        assert!(bytes.len() < QUICKSAND.len() / 2, "{} bytes", bytes.len());
        assert_eq!(report.embedded.len(), 1);
        assert!(report.restricted.is_empty());
        // The string comes back out of the file.
        let out = extract(&bytes);
        assert!(out.contains("Hello PDF"), "{out:?}");
        // The file opens again in our own reader.
        let mut ids = tracedraw_core::id::IdSource::default();
        assert!(crate::pdf_import::parse(&bytes, &mut ids).is_ok());
    }

    #[test]
    fn text_as_curves_keeps_the_font_curves() {
        // A round letter as curves: the glyph's own quadratic segments,
        // each raised to one cubic, not a run of short lines. (The
        // letter's outline as a curve object: what text as curves
        // writes, without registering an outliner for the other tests.)
        let spans = vec![TextSpan::new("o", "Quicksand", 72.0)];
        let l = glyphs(&TextRequest {
            spans: &spans,
            frame: None,
            align: tracedraw_core::TextAlign::Left,
            para: &Default::default(),
            on_path: None,
        });
        let mut doc = doc_with(spans.clone(), black(), None);
        let s = &mut doc.pages[0].layers[0].shapes[0];
        s.kind = ShapeKind::Path {
            path: l.glyphs[0].path.clone(),
            closed: true,
        };
        let opts = PdfOptions::default();
        let text = inflated(&document_to_pdf_with(&doc, &opts));
        let curves = text.lines().filter(|l| l.ends_with(" c")).count();
        let lines = text.lines().filter(|l| l.ends_with(" l")).count();
        assert!(curves >= 8, "{curves} curves");
        assert!(lines <= curves, "{lines} lines, {curves} curves");
    }

    #[test]
    fn quadratic_segments_become_the_same_cubic() {
        let mut pdf = Pdf {
            objects: Vec::new(),
            spot_spaces: Default::default(),
            cmyk_only: false,
            allow_alpha: true,
            encrypt_id: None,
            fonts: Vec::new(),
            bad_fonts: Vec::new(),
            report: PdfReport::default(),
            images: PdfImages::default(),
            painted: Default::default(),
        };
        let mut w = PageWriter {
            content: String::new(),
            pdf: &mut pdf,
            shadings: Vec::new(),
            patterns: Vec::new(),
            pattern_keys: Vec::new(),
            page_origin: tracedraw_core::geometry::Point::ZERO,
            gstates: Vec::new(),
            images: Vec::new(),
            symbols: &[],
            inks: &[],
            spaces: Vec::new(),
            fonts: Vec::new(),
            text: None,
            media: Rect::new(0.0, 0.0, 210.0, 297.0),
        };
        let k = 25.4 / 72.0;
        let mut p = BezPath::new();
        p.move_to((0.0, 0.0));
        p.quad_to((3.0 * k, 3.0 * k), (6.0 * k, 0.0));
        p.close_path();
        p.move_to((10.0 * k, 0.0));
        p.quad_to((13.0 * k, 3.0 * k), (16.0 * k, 0.0));
        w.path_ops(&p);
        assert!(w.content.contains("2 2 4 2 6 0 c"), "{}", w.content);
        assert!(w.content.contains("12 2 14 2 16 0 c"), "{}", w.content);
    }

    #[test]
    fn text_as_curves_writes_no_fonts() {
        let doc = doc_with(
            vec![TextSpan::new("Curves", "Quicksand", 24.0)],
            black(),
            None,
        );
        let opts = PdfOptions {
            text: PdfText {
                as_curves: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let (bytes, report) = document_to_pdf_report(&doc, &opts);
        let text = inflated(&bytes);
        assert!(!text.contains("/Font"));
        assert!(!text.contains("BT\n"));
        assert!(report.embedded.is_empty());
    }

    #[test]
    fn a_font_that_may_not_be_embedded_goes_as_curves() {
        let doc = doc_with(
            vec![
                TextSpan::new("Open ", "Quicksand", 24.0),
                TextSpan::new("Locked", "Locked Sans", 24.0),
            ],
            black(),
            None,
        );
        let (bytes, report) = document_to_pdf_report(&doc, &PdfOptions::default());
        assert_eq!(report.restricted, vec!["Locked Sans".to_string()]);
        assert_eq!(report.embedded.len(), 1, "only the open font");
        let out = extract(&bytes);
        assert!(out.contains("Open"), "{out:?}");
        assert!(!out.contains("Locked"), "{out:?}");
        // Only restricted text: no font at all, the outlines are filled.
        let doc = doc_with(
            vec![TextSpan::new("Locked", "Locked Sans", 24.0)],
            black(),
            None,
        );
        let (bytes, _) = document_to_pdf_report(&doc, &PdfOptions::default());
        let text = inflated(&bytes);
        assert!(!text.contains("/Font"));
        assert!(text.contains("\nf\n"));
    }

    #[test]
    fn outlines_fills_and_synthetic_bold_pick_the_render_mode() {
        let stroke = || {
            Some(Stroke {
                width: 0.3,
                ..Stroke::default()
            })
        };
        // Fill and outline: render mode 2, the stroke set before the text.
        let doc = doc_with(
            vec![TextSpan::new("Ab", "Quicksand", 24.0)],
            black(),
            stroke(),
        );
        let text = inflated(&document_to_pdf(&doc));
        assert!(text.contains("BT\n2 Tr"), "{text}");
        // Outline only: mode 1.
        let doc = doc_with(
            vec![TextSpan::new("Ab", "Quicksand", 24.0)],
            Fill::None,
            stroke(),
        );
        let text = inflated(&document_to_pdf(&doc));
        assert!(text.contains("BT\n1 Tr"));
        // A gradient fill is painted on the outlines; the text goes over
        // it invisibly and is still found.
        let ft =
            tracedraw_core::Fountain::two(FountainKind::Linear, Color::BLACK, Color::WHITE, 0.0);
        let doc = doc_with(
            vec![TextSpan::new("Ab", "Quicksand", 24.0)],
            Fill::Fountain(ft),
            None,
        );
        let bytes = document_to_pdf(&doc);
        let text = inflated(&bytes);
        assert!(text.contains("/ShadingType 2"));
        assert!(text.contains("BT\n3 Tr"));
        assert!(extract(&bytes).contains("Ab"));
        // Synthetic bold: curves, and invisible text over them.
        let mut bold = TextSpan::new("Bold", "Quicksand", 24.0);
        bold.bold = true;
        let doc = doc_with(vec![bold], black(), None);
        let bytes = document_to_pdf(&doc);
        let text = inflated(&bytes);
        assert!(text.contains("BT\n3 Tr") && text.contains("\nf\n"));
        assert!(extract(&bytes).contains("Bold"));
    }

    #[test]
    fn turned_text_and_cmyk_colours_keep_their_matrix_and_colour() {
        let mut doc = doc_with(
            vec![TextSpan::new("Turn", "Quicksand", 10.0)],
            Fill::Solid(Color::Cmyk {
                c: 0.0,
                m: 1.0,
                y: 0.0,
                k: 0.0,
            }),
            None,
        );
        let s = &mut doc.pages[0].layers[0].shapes[0];
        s.transform = Affine::rotate(std::f64::consts::FRAC_PI_2);
        let text = inflated(&document_to_pdf(&doc));
        assert!(text.contains("0 1 0 0 k"), "{text}");
        // A quarter turn: the matrix maps x to y.
        let size = 10.0;
        let tm = text
            .lines()
            .find(|l| l.ends_with(" Tm"))
            .expect("a text matrix");
        let v: Vec<f64> = tm
            .split_whitespace()
            .take(4)
            .map(|x| x.parse().unwrap())
            .collect();
        assert!(v[0].abs() < 1e-6 && (v[1] - size).abs() < 1e-3, "{tm}");
        assert!((v[2] + size).abs() < 1e-3 && v[3].abs() < 1e-6, "{tm}");
        // One run for the whole word: one matrix, one TJ.
        assert_eq!(text.matches(" Tm\n").count(), 1);
    }

    #[test]
    fn named_fonts_and_standard_fonts_stay_out_of_the_file() {
        // Fonts not embedded: a simple font named only, in WinAnsi.
        let doc = doc_with(
            vec![TextSpan::new("Caf\u{e9}", "Quicksand", 24.0)],
            black(),
            None,
        );
        let opts = PdfOptions {
            text: PdfText {
                embed_fonts: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let (bytes, report) = document_to_pdf_report(&doc, &opts);
        let text = inflated(&bytes);
        assert!(text.contains("/Subtype /TrueType") && text.contains("/WinAnsiEncoding"));
        assert!(!text.contains("/FontFile"));
        assert_eq!(report.named.len(), 1);
        assert!(extract(&bytes).contains("Caf\u{e9}"));
        // PDF/X wants fonts in the file whatever the choice.
        let x = PdfOptions {
            standard: PdfStandard::X4,
            ..opts.clone()
        };
        let text = inflated(&document_to_pdf_with(&doc, &x));
        assert!(text.contains("/FontFile2"));
        // A standard family is named, not embedded, unless asked.
        let doc = doc_with(vec![TextSpan::new("Std", "Helvetica", 24.0)], black(), None);
        let text = inflated(&document_to_pdf(&doc));
        assert!(text.contains("/BaseFont /Helvetica "), "{text}");
        assert!(!text.contains("/FontFile"));
        let opts = PdfOptions {
            text: PdfText {
                embed_base14: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let text = inflated(&document_to_pdf_with(&doc, &opts));
        assert!(text.contains("/FontFile2"));
    }

    #[test]
    fn subsetting_and_the_threshold_decide_how_much_goes_in() {
        let doc = doc_with(vec![TextSpan::new("abc", "Quicksand", 24.0)], black(), None);
        let small = document_to_pdf(&doc);
        let whole = document_to_pdf_with(
            &doc,
            &PdfOptions {
                text: PdfText {
                    subset: false,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(
            whole.len() > small.len() * 3,
            "{} vs {}",
            whole.len(),
            small.len()
        );
        // A threshold of 0 %: always the whole font, without a subset tag.
        let all = document_to_pdf_with(
            &doc,
            &PdfOptions {
                text: PdfText {
                    subset_below_pct: 0.0,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(!inflated(&all).contains("+Quicksand"));
        assert!(extract(&all).contains("abc"));
        // Underlines and the like stay curves.
        let mut u = TextSpan::new("u", "Quicksand", 24.0);
        u.underline = tracedraw_core::LineStyle::SingleThin;
        let text = inflated(&document_to_pdf(&doc_with(vec![u], black(), None)));
        assert!(text.contains("BT\n0 Tr") && text.contains("\nf\n"));
    }

    #[test]
    fn protected_files_keep_their_text() {
        let doc = doc_with(
            vec![TextSpan::new("Secret", "Quicksand", 24.0)],
            black(),
            None,
        );
        let opts = PdfOptions {
            security: Some(crate::pdf_crypt::Security {
                user_password: String::new(),
                owner_password: "owner".into(),
                permissions: Default::default(),
            }),
            ..Default::default()
        };
        let bytes = document_to_pdf_with(&doc, &opts);
        let mut ids = tracedraw_core::id::IdSource::default();
        let imp = crate::pdf_import::parse(&bytes, &mut ids).expect("opens");
        assert_eq!(imp.pages.len(), 1);
    }
}
