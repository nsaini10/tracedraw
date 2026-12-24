//! From RIFF chunks to a document.
//!
//! The layouts below follow the public, declarative description of the
//! format (a Kaitai Struct specification) and public reverse-engineering
//! notes. Offsets vary by version; where the spec is silent we read
//! defensively and record a warning in the [`ParseReport`] rather than guess
//! silently. `docs/cdr-format.md` lists every layout fact with its status.
//!
//! Units: from version 6 on, coordinates are signed 32-bit integers in
//! 1/254000 inch (exactly 0.0001 mm). Versions before 6 store signed 16-bit
//! values in 1/1000 inch. Angles are signed 32-bit millionths of a degree
//! (16-bit tenths of a degree before version 6). Page origin is the centre
//! of the page; we shift so the page's bottom-left is (0, 0).

use crate::container::Version;
use crate::riff::{Chunk, Tree};
use crate::text::{self, RunStyle, StyleRec};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use tracedraw_core::{
    document::{
        Corners, EllipseArc, Layer, LeadingUnit, Page, ParagraphStyle, Shape, ShapeKind, TextAlign,
        TextSpan,
    },
    geometry::{Affine, BezPath, Point, Rect, Size},
    style::{
        Arrowhead, Fountain, FountainKind, MeshHandle, Pattern, PatternTile, Stop, Texture,
        TextureKind,
    },
    Color, Document, Fill, LineCap, LineJoin, Stroke,
};

/// What the parser understood and what it skipped.
#[derive(Debug, Default, Clone)]
pub struct ParseReport {
    pub version: Option<Version>,
    pub pages: usize,
    pub layers: usize,
    pub shapes: usize,
    pub skipped_objects: usize,
    /// Per-axis scale applied when the full bitmap set could not fit.
    pub bitmap_scale: Option<f64>,
    /// Whether a bitmap effect could not be represented in the drawing.
    pub bitmap_effects_omitted: bool,
    pub warnings: Vec<String>,
    /// The chunk tags and `loda` argument types the reader left
    /// uninterpreted, with their counts (RIFF files only; see
    /// [`crate::open_bytes_keeping`] for the records themselves).
    pub unknown: tracedraw_cdr_format::raw::UnknownTags,
    /// The embedded spreadsheets read as pictures: each picture group's
    /// id with the workbook (`.xlsx` bytes) kept beside it, for the app
    /// to turn into an editable table when asked (#5375).
    pub workbooks: Vec<(tracedraw_core::ShapeId, Vec<u8>)>,
}

impl ParseReport {
    pub(crate) fn warn_bitmap_effect(&mut self, msg: impl Into<String>) {
        self.bitmap_effects_omitted = true;
        self.warn(msg);
    }

    pub(crate) fn warn(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        if self.warnings.len() < 200 && !self.warnings.contains(&msg) {
            self.warnings.push(msg);
        }
    }
}

/// Steps of a blend read from a file whose step count field holds no
/// plausible count: the default of the program that saves them, which
/// both sample files hold (#980).
const BLEND_DEFAULT_STEPS: u32 = 20;

/// The most steps all the blends of one file take together: 5000 blends
/// of the default 20 steps. Each step is drawn from its own outline, so
/// without a bound a file of many blends could take all the memory
/// (#980).
const FILE_BLEND_STEPS: u32 = 100_000;

/// Longest page side read, mm: large format work (banners, wraps) has
/// pages of 20 m and more, and a larger value means a misread record. The
/// CMX reader takes the same bound.
const MAX_PAGE_MM: f64 = 100_000.0;

/// Free physical RAM the app saw before opening, bytes; 0 = unknown.
pub static FREE_RAM: AtomicU64 = AtomicU64::new(0);

pub fn set_free_ram(bytes: u64) {
    FREE_RAM.store(bytes, Ordering::Relaxed);
}

/// The CMYK profile Colour Management names, for CMYK pictures in a file
/// that carries none (#5450): set by the program before it opens a file.
static FALLBACK_CMYK: std::sync::RwLock<Option<std::sync::Arc<Vec<u8>>>> =
    std::sync::RwLock::new(None);

pub fn set_fallback_cmyk_profile(data: Option<Vec<u8>>) {
    *FALLBACK_CMYK.write().unwrap_or_else(|e| e.into_inner()) = data.map(std::sync::Arc::new);
}

/// Colour Management's rendering intent and black point compensation,
/// for CMYK pictures as for the CMYK colours (#5450).
static PICTURE_INTENT: std::sync::RwLock<(tracedraw_core::icc::Intent, bool)> =
    std::sync::RwLock::new((tracedraw_core::icc::Intent::RelativeColorimetric, false));

pub fn set_cmyk_picture_intent(intent: tracedraw_core::icc::Intent, black_point: bool) {
    *PICTURE_INTENT.write().unwrap_or_else(|e| e.into_inner()) = (intent, black_point);
}

/// A table from `p`'s inks to the screen, with that intent.
fn picture_lut(p: &tracedraw_core::icc::Profile) -> Option<tracedraw_core::icc::CmykLut> {
    let (intent, black_point) = *PICTURE_INTENT.read().unwrap_or_else(|e| e.into_inner());
    let srgb = tracedraw_core::icc::Profile::srgb();
    let t = tracedraw_core::icc::Transform::new(p, &srgb, intent, black_point)?;
    tracedraw_core::icc::CmykLut::new(&t)
}

/// CMYK to RGB for the pictures of a file with no CMYK profile of its
/// own: through Colour Management's profile when one is set, else the
/// built-in press model the drawing's CMYK colours show with, so that a
/// picture matches the objects round it. One minus the ink times one
/// minus the black made them far brighter, golds a strong yellow and
/// rich blacks flat (#5450).
fn fallback_cmyk_lut() -> Option<tracedraw_core::icc::CmykLut> {
    let data = FALLBACK_CMYK
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let from_profile = data
        .and_then(|b| tracedraw_core::icc::Profile::parse(&b).ok())
        .filter(|p| p.color_space() == tracedraw_core::icc::ColorSpace::Cmyk)
        .and_then(|p| picture_lut(&p));
    from_profile.or_else(|| {
        tracedraw_core::icc::CmykLut::with_points(tracedraw_core::icc::CmykLut::POINTS, |[c, m, y, k]| {
            Some(tracedraw_core::Color::Cmyk { c, m, y, k }.to_rgb_f32_builtin())
        })
    })
}

/// Bytes the pictures of one file may take once decoded. `free_ram` 0
/// means unknown (2 GiB is assumed, a small desktop). Pictures together
/// may take 35% of free RAM, at most 1536 MiB, and at least 96 MiB, but
/// never more than half of what is free: less free memory never gives a
/// larger budget.
fn bitmap_budget(free_ram: u64) -> u64 {
    let free = if free_ram == 0 { 2 << 30 } else { free_ram };
    let floor = (96u64 << 20).min(free / 2);
    (free * 35 / 100).clamp(floor, 1536 << 20)
}

/// Count the decoded pixels and the largest side of the picture set.
fn bitmap_footprint(datas: &[&[u8]], v: u16) -> (usize, u64, u64) {
    let mut count = 0;
    let mut pixels = 0u64;
    let mut max_side = 0;
    for data in datas {
        if let Some(h) = bitmap_header(data, v) {
            count += 1;
            pixels = pixels.saturating_add(u64::from(h.width) * u64::from(h.height));
            max_side = max_side.max(u64::from(h.width.max(h.height)));
        }
    }
    (count, pixels, max_side)
}

/// Per-axis scale that fits the decoded pixels and the renderer's 32 768
/// pixel limit. 1.0 draws and saves the picture at its original size.
fn plan_bitmap_scale(pixels: u64, max_side: u64, budget: u64) -> f64 {
    let rgba = pixels.saturating_mul(4);
    let mut scale = if rgba > budget {
        (budget as f64 / rgba as f64).sqrt()
    } else {
        1.0
    };
    if max_side as f64 * scale > 32_768.0 {
        scale = 32_768.0 / max_side as f64;
    }
    scale.clamp(0.02, 1.0)
}

/// CDR coordinate unit (version 6 and later) to millimetres.
const UNIT_MM: f64 = 25.4 / 254000.0;
/// Coordinate unit of versions before 6 (1/1000 inch) to millimetres.
const UNIT16_MM: f64 = 25.4 / 1000.0;
/// A version 15+ rectangle radius above this is a length in coordinate
/// units, at most this a share of half the shorter side (#2333).
const RADIUS_LENGTH_FROM: f64 = 100.0;
/// Byte offset of the point count in an `arrx` record.
const ARRX_COUNT_AT: usize = 268;

/// What this reader interprets, for the table of what it leaves (see
/// [`tracedraw_cdr_format::raw`]): every chunk tag read anywhere in the
/// tree, in any version. Lists are structure, not records, so they are
/// not named here; `loda` and `lobj` are read argument by argument.
pub(crate) const KNOWN_CHUNKS: &[[u8; 4]] = &[
    *b"loda", *b"lobj", *b"trfd", *b"txsm", *b"flgs", *b"bbox", *b"spnd", *b"usdn", *b"ppdt",
    *b"vrsn", *b"mcfg", *b"fild", *b"fill", *b"outl", *b"stlt", *b"bmp ", *b"bmpf", *b"arrw",
    *b"arrx", *b"font", *b"ftbl", *b"ole2", *b"olel", *b"vpat", *b"imhd", *b"envd", *b"guid",
    *b"ppid", *b"udfe", *b"udta", *b"udtd", *b"udid",
];

/// The `loda` argument types this reader interprets, in any version.
pub(crate) const KNOWN_ARGS: &[u32] = &[
    ARG_OUTLINE,
    ARG_FILL,
    ARG_COORDS,
    ARG_LEGACY_TRANSFORM,
    ARG_STYLE,
    ARG_STYLE_STRING,
    ARG_NAME,
    ARG_OPACITY,
    ARG_POLYGON,
    ARG_CLIP_CONTENTS,
    ARG_PAGE_SIZE,
    ARG_PAGE_BACKGROUND,
    ARG_HIDDEN,
    ARG_WRAP_STYLE,
    ARG_WRAP_OFFSET,
    ARG_WINDING,
    ARG_MESH,
    ARG_GUIDE_LINE,
    ARG_BLEND_STEPS,
];

/// What this reader interprets, for [`tracedraw_cdr_format::raw::collect`].
pub fn known() -> tracedraw_cdr_format::raw::Known<'static> {
    tracedraw_cdr_format::raw::Known {
        chunks: KNOWN_CHUNKS,
        args: KNOWN_ARGS,
    }
}

/// Argument types of the `loda` argument table.
pub(crate) const ARG_OUTLINE: u32 = 0x0a;
pub(crate) const ARG_FILL: u32 = 0x14;
pub(crate) const ARG_COORDS: u32 = 0x1e;
pub(crate) const ARG_STYLE: u32 = 200;
/// The object's matrix inside its `lobj` (version 3).
const ARG_LEGACY_TRANSFORM: u32 = 100;
/// The object's style as a string (version 16 and later): fill, outline,
/// character, frame and paragraph settings (seen in a version 21 file).
pub(crate) const ARG_STYLE_STRING: u32 = 201;
pub(crate) const ARG_NAME: u32 = 1000;
pub(crate) const ARG_OPACITY: u32 = 8000;
/// Where a linear fountain fill starts and ends (versions 13 to 15).
const ARG_FILL_AXIS: u32 = 12010;
const ARG_POLYGON: u32 = 11000;
/// The contents of a clip container (versions 12, 25 and 27 seen): the
/// `spnd` number of a group in the document's `LIST clpt`, then three
/// u32 (1, 0, 1).
pub(crate) const ARG_CLIP_CONTENTS: u32 = 8005;
const ARG_PAGE_SIZE: u32 = 19130;
/// A symbol definition's record in its `sytr` group's `loda`: an
/// identifier and the symbol's name (#2177, a version 15 file).
pub(crate) const ARG_SYMBOL: u32 = 19201;
/// Master page `loda` argument holding the document's page background.
const ARG_PAGE_BACKGROUND: u32 = 17000;
/// Object argument 16016: 1 hides the object (version 21).
const ARG_HIDDEN: u32 = 16016;
/// Object argument 13001: the paragraph text wrap style around the
/// object (u32; 1 to 3 along its outline, 4 to 7 along its box), and
/// 13000: the room kept free around it (u32, coordinate units). Seen on
/// a rectangle of a version 20 file (#4142).
const ARG_WRAP_STYLE: u32 = 13001;
const ARG_WRAP_OFFSET: u32 = 13000;
/// Object argument 14001: the object's fill rule (u32; 1 fills nonzero,
/// so parts that overlap stay filled). Seen with 1 on the curves of
/// lettering turned into curves, in a version 15 file and the same
/// drawing saved as version 27, where the style string also holds
/// `winding` "1" (#6382); other curves leave it out.
const ARG_WINDING: u32 = 14001;
/// Byte 0 of an object's `flgs`: the object is locked (#2347).
pub(crate) const OBJECT_LOCKED: u8 = 0x10;
/// Bit 0 of byte 1 in an object or group state marks it hidden.
pub(crate) const OBJECT_HIDDEN: u8 = 0x01;

/// Family and size used when neither the run nor its style names one.
const DEFAULT_FAMILY: &str = "Arial";

/// The names a family takes for a face of a weight other than regular
/// and bold, the way installed fonts list such faces under their own
/// family name (name ID 1).
const WEIGHT_NAMES: [(u16, &str); 7] = [
    (100, "Thin"),
    (200, "ExtraLight"),
    (300, "Light"),
    (500, "Medium"),
    (600, "SemiBold"),
    (800, "ExtraBold"),
    (900, "Black"),
];

/// Weight names a family name can end in, run together and in lower
/// case, with their weights (the text engine reads the same names).
const NAMED_WEIGHTS: [(&str, u16); 12] = [
    ("thin", 100),
    ("hairline", 100),
    ("extralight", 200),
    ("ultralight", 200),
    ("light", 300),
    ("medium", 500),
    ("semibold", 600),
    ("demibold", 600),
    ("extrabold", 800),
    ("ultrabold", 800),
    ("black", 900),
    ("heavy", 900),
];

/// A family name ending in a weight name (the last word, or the last two
/// run together), split into the family and the weight: "Titillium Web
/// SemiBold" is ("Titillium Web", 600).
pub(crate) fn family_weight(family: &str) -> Option<(&str, u16)> {
    let weight_of = |words: &[&str]| {
        let key: String = words
            .iter()
            .flat_map(|w| w.chars())
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        NAMED_WEIGHTS
            .iter()
            .find(|(n, _)| *n == key)
            .map(|(_, w)| *w)
    };
    let (head, last) = family.trim_end().rsplit_once(' ')?;
    let head = head.trim_end();
    if let Some(w) = weight_of(&[last]).filter(|_| !head.is_empty()) {
        return Some((head, w));
    }
    let (head2, prev) = head.rsplit_once(' ')?;
    let head2 = head2.trim_end();
    weight_of(&[prev, last])
        .filter(|_| !head2.is_empty())
        .map(|w| (head2, w))
}

/// A span set in a face of a weight between or beyond regular and bold
/// (a semibold, a light): the family takes the weight's name and the
/// span is not bold, so the text draws with that face rather than the
/// bold or regular one ("Titillium Web" at 600 is "Titillium Web
/// SemiBold"). A family already named with a weight keeps its name, and
/// is not bold when the name gives the code's weight.
fn name_weight(span: &mut TextSpan, weight: Option<u16>) {
    let Some(w) = weight else {
        return;
    };
    if let Some((_, named)) = family_weight(&span.font_family) {
        // The family names the face already ("Segoe UI Semibold" at
        // 600): that face, not a bold one.
        if named == w {
            span.bold = false;
        }
        return;
    }
    if span.font_family.to_ascii_lowercase().ends_with("bold") {
        return;
    }
    let Some(&(_, name)) = WEIGHT_NAMES.iter().find(|(n, _)| *n == w) else {
        return;
    };
    span.font_family = format!("{} {name}", span.font_family.trim_end());
    span.bold = false;
}
const DEFAULT_SIZE_PT: f64 = 24.0;
/// The width of the space of the common sans faces (Arial and its
/// metric twins: 569 of 2048 units), as a share of the em: the range
/// kerning of a version 16+ file is a fraction of it (#5578).
pub(crate) const SPACE_EM: f64 = 569.0 / 2048.0;

/// Object types stored in the `loda` header.
pub(crate) const OBJ_RECT: u32 = 0x01;
pub(crate) const OBJ_ELLIPSE: u32 = 0x02;
pub(crate) const OBJ_CURVE: u32 = 0x03;
pub(crate) const OBJ_ARTISTIC_TEXT: u32 = 0x04;
pub(crate) const OBJ_BITMAP: u32 = 0x05;
pub(crate) const OBJ_PARAGRAPH_TEXT: u32 = 0x06;
const OBJ_POLYGON: u32 = 0x14;
const OBJ_PATH: u32 = 0x25;
/// The uniform cubic B-spline steered by `points` as Bezier curves
/// (#2723): closed, it runs round all of them; open, it starts at the
/// first point and ends at the last (both ends repeated three times).
/// Each piece between the knots is the Bezier curve from
/// (a + 4b + c) / 6 to (b + 4c + d) / 6 with its handles at a third and
/// two thirds of the way from b to c.
#[cfg(test)]
fn b_spline_path(points: &[Point], closed: bool) -> BezPath {
    b_spline_path_with_cusps(points, &[], closed)
}

/// The B-spline of [`plain_b_spline`] with the points `cusps` marks (by index) as cusp
/// nodes (#4825): the curve passes through each of them, with a corner
/// there, each stretch between two of them an open B-spline from the one
/// to the other.
fn b_spline_path_with_cusps(points: &[Point], cusps: &[bool], closed: bool) -> BezPath {
    let n = points.len();
    let is_cusp = |i: usize| cusps.get(i).copied().unwrap_or(false);
    let inner: Vec<usize> = (0..n)
        .filter(|i| is_cusp(*i) && (closed || (*i > 0 && *i + 1 < n)))
        .collect();
    if n < 3 || inner.is_empty() {
        return plain_b_spline(points, closed);
    }
    // The stretches from cusp to cusp (from the ends of an open one).
    let mut stops: Vec<usize> = Vec::new();
    if closed {
        stops.extend(inner.iter().copied());
        stops.push(inner[0] + n);
    } else {
        stops.push(0);
        stops.extend(inner.iter().copied());
        stops.push(n - 1);
    }
    let mut path = BezPath::new();
    for w in stops.windows(2) {
        let run: Vec<Point> = (w[0]..=w[1]).map(|i| points[i % n]).collect();
        let part = plain_b_spline(&run, false);
        // Each stretch starts where the one before ended: its move is
        // left out but for the first.
        let skip = usize::from(!path.elements().is_empty());
        for el in part.elements().iter().skip(skip) {
            path.push(*el);
        }
    }
    if closed {
        path.close_path();
    }
    path
}

fn plain_b_spline(points: &[Point], closed: bool) -> BezPath {
    let mut path = BezPath::new();
    let n = points.len();
    if n < 3 {
        if let (Some(a), Some(b)) = (points.first(), points.last()) {
            path.move_to(*a);
            path.line_to(*b);
            if closed {
                path.close_path();
            }
        }
        return path;
    }
    let ctrl: Vec<Point> = if closed {
        points.to_vec()
    } else {
        let mut c = vec![points[0]; 2];
        c.extend_from_slice(points);
        c.extend([points[n - 1]; 2]);
        c
    };
    let m = ctrl.len();
    let at = |i: usize| ctrl[i % m].to_vec2();
    let pieces = if closed { m } else { m - 3 };
    for i in 0..pieces {
        let (a, b, c, e) = (at(i), at(i + 1), at(i + 2), at(i + 3));
        if i == 0 {
            path.move_to(((a + b * 4.0 + c) / 6.0).to_point());
        }
        path.curve_to(
            ((b * 2.0 + c) / 3.0).to_point(),
            ((b + c * 2.0) / 3.0).to_point(),
            ((b + c * 4.0 + e) / 6.0).to_point(),
        );
    }
    if closed {
        path.close_path();
    }
    path
}

/// A straight connector line whose ends are in its `ppdt` record. The
/// type also marks the groups of a table (the table and each of its
/// cells), whose records are in their `LIST npps` too.
const OBJ_CONNECTOR: u32 = 0x26;
/// The `ppid` naming a table's layout record (a `ppdt` starting with 1,
/// the row count and the column count) in the table group's `LIST npps`.
const PPID_TABLE: [u8; 16] = [
    0xf8, 0xc3, 0x15, 0x2b, 0x26, 0x21, 0xa5, 0x40, 0x85, 0x15, 0x71, 0xea, 0x17, 0x43, 0xcd, 0x20,
];
/// The most rows or columns a table read from a file has.
const TABLE_MAX_LINES: usize = 1000;
/// An object embedded from another program (seen in version 12 files):
/// its name argument names the storage of an `ole2` chunk, its coordinates
/// hold its size and two opposite corners.
const OBJ_EMBEDDED: u32 = 0x0a;
/// A mesh fill object (seen in a version 11 file, #896): a curve (its
/// coordinates argument) filled with the colour grid of [`ARG_MESH`].
const OBJ_MESH: u32 = 0x20;
/// The mesh of an [`OBJ_MESH`] object: its grid lines and node colours
/// (see [`Ctx::read_mesh`]).
const ARG_MESH: u32 = 19150;
/// The merge mode a version 16+ style string's transparency `mode` names.
/// The codes are those of the merge modes of the scripting interface
/// (`cdrMergeMode` in `vg_model.js`), which the transparency record of
/// versions 13 to 15 shares (9 multiplies there, #3222). In the car
/// drawing of #1238 (version 27) the highlights hold 7 and 29, and the
/// shades 8 and 9, and drawn so they match its reference picture, where
/// drawn as Normal they lay over the paint as flat grey patches.
pub(crate) fn style_merge_mode(code: i64) -> Option<tracedraw_core::live::MergeMode> {
    use tracedraw_core::live::MergeMode as M;
    Some(match code {
        0 => M::Normal,
        1 => M::And,
        2 => M::Or,
        3 => M::Xor,
        6 => M::Invert,
        7 => M::Add,
        8 => M::Subtract,
        9 => M::Multiply,
        10 => M::Divide,
        11 => M::IfLighter,
        12 => M::IfDarker,
        13 => M::Texturize,
        14 => M::Color,
        15 => M::Hue,
        16 => M::Saturation,
        17 => M::Lightness,
        18 => M::Red,
        19 => M::Green,
        20 => M::Blue,
        24 => M::Difference,
        27 => M::Behind,
        28 => M::Screen,
        29 => M::Overlay,
        30 => M::SoftLight,
        31 => M::HardLight,
        33 => M::ColorDodge,
        34 => M::ColorBurn,
        36 => M::Exclusion,
        _ => return None,
    })
}

/// The code of a merge mode in a version 16+ style string's transparency
/// `mode` and the transparency record (the inverse of
/// [`style_merge_mode`], #5620).
pub(crate) fn merge_mode_code(m: tracedraw_core::live::MergeMode) -> i64 {
    (0..=36)
        .find(|c| style_merge_mode(*c) == Some(m))
        .unwrap_or(0)
}

/// The largest mesh read, in nodes.
const MESH_MAX_NODES: usize = 250_000;
/// The mark of mesh records whose node colours are sized records (150 in
/// version 27 files; 100 in the older layout).
const MESH_SIZED_COLOURS: u32 = 150;
/// The tag of records added by version 24 and later at the start of fill
/// records (a 16-byte id), which files saved for older versions carry too.
const NEWER_RECORD_TAG: u32 = 2400;

/// A guideline (seen in version 12 files on the guides layer).
pub(crate) const OBJ_GUIDE: u32 = 0x16;
/// Argument of a guideline: its line (see [`Ctx::read_guide`]).
pub(crate) const ARG_GUIDE_LINE: u32 = 16000;
/// The step count of a blend's linked group (its `lgob` `loda`, object
/// type 7): the first u32 of this argument.
pub(crate) const ARG_BLEND_STEPS: u32 = 3000;
/// Object type of a contour's linked group (`LIST lnkg`).
const OBJ_CONTOUR_GROUP: u32 = 15;
/// Object type of a drop shadow's linked group (`LIST lnkg`, version 15).
const OBJ_DROP_SHADOW: u32 = 23;
/// Object type of a painterly brush stroke's linked group (`LIST lnkg`,
/// version 27, #6562): it holds no objects, its style string the brush.
const OBJ_PAINTER: u32 = 39;
/// The number (`spnd`) of the object a painterly brush stroke's linked
/// group draws round (the first u32 of this argument).
const ARG_PAINTER_OBJECT: u32 = 10;
/// The object a painterly brush stroke is drawn round: the one the link
/// table (`lnkt`) links its group to, or else the number its argument 10
/// holds.
#[derive(Clone, Copy, Debug)]
enum PainterObject {
    Linked(u32),
    Named(u32),
}
/// Length of the drop shadow record (argument 3000 of its linked group).
const DROP_SHADOW_RECORD_LEN: usize = 107;
/// The margin between a paragraph text placed inside an object and the
/// object's box (#5502: the three squares of a version 27 file show their
/// texts 0.7 mm in from the square's edges at the left and top, outline
/// inside, centred or outside alike; 2 points).
const TEXT_IN_OBJECT_MARGIN_MM: f64 = 2.0 * 25.4 / 72.0;

/// Length of the newer drop shadow record (versions 23 and 24, #4301).
const DROP_SHADOW_RECORD_LEN_NEWER: usize = 111;

/// TraceDraw's perspective shadow for a drop shadow record of kind 4 in
/// a group after its object (#5506): `turn` degrees counter-clockwise
/// from straight up, the direction the object's far side falls in from
/// the middle of its bottom edge (down when past 90 and under 270, the
/// top edge then), and `reach` how far the shadow reaches across that
/// edge, as a share of the object's height. In the one file seen, 228
/// and 0.614 lay the shadow down and to the right of a spiral, about
/// 0.6 of its height deep, as the program that saved it draws it.
///
/// `edge` (the u32 at 36 of the record) 3 and 4 hang the shadow from the
/// object's left and right edges (#5999: the matrices of the shadows'
/// linked groups keep the left edge of "TRACE" and the right edge of a
/// row of digits in place and move only the far side): there `turn` is
/// the direction the far side moves in, degrees counter-clockwise from
/// the x axis, and `reach` how far it moves along the x axis for the
/// object's width, signed (-0.987 for the digits, whose far side, the
/// left edge, comes 0.987 of the width to the left of the right edge,
/// 3.9 degrees below it: an upright shadow slanting down to the left,
/// not a mirrored one). The one file with 1 is read as above.
fn perspective_shadow(
    turn: f64,
    reach: f64,
    edge: u32,
) -> Option<tracedraw_core::shadow::Perspective> {
    use tracedraw_core::shadow::{Perspective, ShadowEdge};
    if !turn.is_finite() || !reach.is_finite() {
        return None;
    }
    if let (3 | 4, angle) = (edge, turn.rem_euclid(360.0)) {
        let along = angle.to_radians().cos();
        let stretch = if along.abs() < 0.1 {
            reach.abs()
        } else {
            (reach / along).abs()
        };
        return Some(Perspective {
            edge: if edge == 3 {
                ShadowEdge::Left
            } else {
                ShadowEdge::Right
            },
            angle,
            stretch: stretch.clamp(0.0, 10.0),
            fade: 0.0,
        });
    }
    let angle = (90.0 + turn).rem_euclid(360.0);
    let across = angle.to_radians().sin();
    let edge = if across < 0.0 { ShadowEdge::Bottom } else { ShadowEdge::Top };
    let stretch = (reach.abs() / across.abs().max(0.1)).clamp(0.0, 10.0);
    Some(Perspective {
        edge,
        angle,
        stretch,
        fade: 0.0,
    })
}

/// A drop shadow record read (see `Ctx::drop_shadow_record`).
enum CdrShadow {
    Outer(tracedraw_core::document::Shadow),
    Inner(Box<tracedraw_core::live::Effect>),
    /// A record of kind 4 (versions 23 on): an inner shadow when its
    /// group stands before its object, a perspective shadow when it
    /// follows it (#5506), or a flat drop shadow there when the record's
    /// edge is 0 (#6067); both read, the place decides.
    InnerOrPerspective(Box<tracedraw_core::live::Effect>, tracedraw_core::document::Shadow),
    /// A record not read (a warning says so).
    Unread,
}

/// The object a drop shadow belongs to: by its number in the link
/// table, or the object read just before the shadow's group.
enum ShadowOwner {
    Number(u32),
    Shape(tracedraw_core::ShapeId),
    None,
}
/// Millimetres of feathering for each unit of the record's feathering
/// (its default, 15, as the 1.5 mm a new shadow takes here).
const DROP_SHADOW_FEATHER_MM: f64 = 0.1;
/// Length of the contour record (argument 3000 of a contour's linked
/// group) in the layout of version 9.
const CONTOUR_RECORD_LEN: usize = 44;
/// Length of the contour record in versions 19 and 24 (#5329): its own
/// length less 8 (u32 177) after a u32, then the version 9 fields.
const CONTOUR_RECORD_LEN_NEWER: usize = 185;
/// Bit of the contour record's flags set for an inside contour (0xc7
/// inside, 0xc3 outside in the files of #5329).
const CONTOUR_FLAG_INSIDE: u16 = 0x04;

/// Little-endian cursor over a chunk payload. `v16` selects the 16-bit
/// layouts of versions before 6 for integers, coordinates and angles.
pub(crate) struct Reader<'a> {
    pub(crate) b: &'a [u8],
    pub(crate) pos: usize,
    v16: bool,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(b: &'a [u8], v16: bool) -> Self {
        Reader { b, pos: 0, v16 }
    }
    fn at(b: &'a [u8], pos: usize, v16: bool) -> Self {
        Reader { b, pos, v16 }
    }
    pub(crate) fn remaining(&self) -> usize {
        self.b.len().saturating_sub(self.pos)
    }
    pub(crate) fn skip(&mut self, n: usize) {
        self.pos = self.pos.saturating_add(n);
    }
    pub(crate) fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }
    pub(crate) fn u16(&mut self) -> Option<u16> {
        let s = self.b.get(self.pos..self.pos.checked_add(2)?)?;
        self.pos += 2;
        Some(u16::from_le_bytes([s[0], s[1]]))
    }
    pub(crate) fn i16(&mut self) -> Option<i16> {
        self.u16().map(|v| v as i16)
    }
    pub(crate) fn u32(&mut self) -> Option<u32> {
        let s = self.b.get(self.pos..self.pos.checked_add(4)?)?;
        self.pos += 4;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub(crate) fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }
    fn f64(&mut self) -> Option<f64> {
        let s = self.b.get(self.pos..self.pos.checked_add(8)?)?;
        self.pos += 8;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Some(f64::from_le_bytes(a))
    }
    /// Unsigned integer of the version's natural width (u16 before 6).
    fn uint(&mut self) -> Option<u32> {
        if self.v16 {
            self.u16().map(u32::from)
        } else {
            self.u32()
        }
    }
    /// Signed integer of the version's natural width (i16 before 6).
    pub(crate) fn sint(&mut self) -> Option<i32> {
        if self.v16 {
            self.i16().map(i32::from)
        } else {
            self.i32()
        }
    }
    /// Coordinate in mm.
    fn coord(&mut self) -> Option<f64> {
        if self.v16 {
            self.i16().map(|v| v as f64 * UNIT16_MM)
        } else {
            self.i32().map(|v| v as f64 * UNIT_MM)
        }
    }
    /// Angle in degrees.
    fn angle(&mut self) -> Option<f64> {
        if self.v16 {
            self.i16().map(|v| v as f64 / 10.0)
        } else {
            self.i32().map(|v| v as f64 / 1_000_000.0)
        }
    }
    /// Translation stored as a double in coordinate units, in mm.
    fn f64_coord(&mut self) -> Option<f64> {
        let unit = if self.v16 { UNIT16_MM } else { UNIT_MM };
        self.f64().map(|v| v * unit)
    }
}

#[derive(Debug, Clone)]
struct FillDef {
    fill: Fill,
}

#[derive(Debug, Clone)]
struct OutlineDef {
    stroke: Option<Stroke>,
}

#[derive(Debug, Clone)]
struct BitmapDef {
    width_px: u32,
    height_px: u32,
    png: tracedraw_core::SharedBytes,
    /// A CMYK image (colour model 3, 32 bits): the object keeps that
    /// colour mode (`Shape::cmyk_bitmap`, #1254).
    cmyk: bool,
    /// A CMYK image's ink bytes, which separations print (#1659).
    inks: Option<tracedraw_core::picture_inks::PictureInks>,
    /// A black and white (1-bit) image: its two palette colours, which
    /// the object's outline and fill colour replace (#3410).
    mono: Option<[[u8; 3]; 2]>,
}

// One entry of a `loda` argument table (type, payload start and end) and
// the table itself, decoded by the format crate.
use tracedraw_cdr_format::loda::Arg;

/// What a paragraph text's frame may be worked out from when its
/// coordinates hold no size (version 16 and later).
struct FrameHints<'s> {
    /// The object's style string.
    style: Option<&'s str>,
    /// The object's box on the page (file coordinates).
    bbox: Option<Rect>,
    /// The object's transform (file coordinates).
    transform: Affine,
}

/// Decoded `loda` header and argument table.
use tracedraw_cdr_format::loda::Table as Loda;

/// Polygon parameters from the `loda` argument of type 11000.
#[derive(Debug, Clone, Copy)]
struct PolygonInfo {
    num_angles: u32,
    /// Scale factors of the base shape the object's coordinates hold.
    rx: f64,
    ry: f64,
    cx: f64,
    cy: f64,
}

struct Ctx<'a> {
    main: &'a [u8],
    tree: &'a Tree,
    /// Effective major version (7 = CDR 7, 13 = version 13, 16 = version 16 ...).
    v: u16,
    fills: HashMap<u32, FillDef>,
    outlines: HashMap<u32, OutlineDef>,
    bitmaps: HashMap<u32, BitmapDef>,
    /// Pictures of objects embedded from other programs, by storage name
    /// (`ole2` chunks).
    embedded: HashMap<String, crate::ole::Picture>,
    /// The metafile pictures embedded objects were last drawn as, by
    /// storage name (`ole2` chunks), for those without a picture above.
    embedded_metafiles: HashMap<String, Vec<u8>>,
    /// The cells of the workbooks kept beside the embedded objects'
    /// pictures, by storage name (#5375).
    embedded_workbooks: HashMap<String, Vec<String>>,
    embedded_workbook_files: HashMap<String, Vec<u8>>,
    pending_workbook: Option<String>,
    /// Labels of embedded packages (wrapped files with no picture), by
    /// storage name.
    embedded_packages: HashMap<String, String>,
    /// The `.tdraw` drawings packages wrap whole, by storage name.
    embedded_package_files: HashMap<String, Vec<u8>>,
    /// Every package's file, by storage name: an embedded file kept in
    /// the drawing, opened with its own program on a double click
    /// (#4491).
    embedded_any_files: HashMap<String, Vec<u8>>,
    /// The package (file name, storage name) of the object being read.
    pending_package: Option<(String, String)>,
    /// The embedded files of the objects read, by their shape.
    embedded_files: Vec<tracedraw_core::EmbeddedFile>,
    /// The object just read drew a metafile: its objects need ids from
    /// the document's source.
    pending_renumber: bool,
    /// Two-colour pattern tiles (`bmpf`), 1 bit per pixel: true = front.
    pattern_tiles: HashMap<u32, PatternBits>,
    /// Vector pattern drawings (`vpat`): an id, then a CMX file.
    vector_patterns: HashMap<u32, &'a [u8]>,
    /// Vector pattern fills whose drawing holds nothing (#4306).
    empty_vector_patterns: std::collections::HashSet<u32>,
    /// `font` chunks by font id: family name and character set.
    fonts: HashMap<u16, text::FontRec>,
    /// Character set of names (layers, objects) before version 12: the
    /// non-Latin set most fonts use, else Latin (0).
    name_charset: u8,
    /// `stlt` style records by style id.
    styles: HashMap<u32, StyleRec>,
    /// The drawing scale: world millimetres per page millimetre.
    world_per_page: f64,
    /// `arrw` arrowhead definitions classified into our presets.
    arrows: HashMap<u32, Arrowhead>,
    /// Crop outline of the bitmap object being read (local coordinates).
    pending_crop: Option<BezPath>,
    /// The bitmap object being read shows a CMYK image.
    pending_cmyk: bool,
    /// The ink channels of the CMYK image it shows.
    pending_inks: Option<tracedraw_core::picture_inks::PictureInks>,
    /// The palette of the 1-bit picture of the bitmap object just read.
    pending_mono: Option<[[u8; 3]; 2]>,
    /// The 1-bit pictures already coloured, by the picture they came from
    /// and the two colours: a picture placed many times is coloured once
    /// (#5164).
    mono_coloured: MonoColoured,
    /// Groups of `LIST clpt` by their `spnd` number: the contents of clip
    /// containers.
    clip_groups: HashMap<u32, &'a Chunk>,
    /// The `clpt` group the object being read holds clipped inside it.
    pending_clip: Option<u32>,
    /// The symbol table (`sblk`, #2177): each symbol's number, as its
    /// instances (`LIST symb`) give it in their `spnd`, to the `spnd`
    /// number of the `LIST sytr` group that defines it.
    symbol_defs: HashMap<u32, u32>,
    /// The groups of `LIST sytr`, the symbols' definitions, by their
    /// `spnd` number.
    symbol_groups: HashMap<u32, &'a Chunk>,
    /// The symbols read so far, for the document.
    symbols: Vec<tracedraw_core::document::Symbol>,
    /// Each symbol read, by the `spnd` number of its `sytr` group: its
    /// index in `symbols` and the inverse of the page placement its
    /// definition was read with.
    symbol_index: HashMap<u32, (usize, Affine)>,
    /// The `spnd` numbers of the `sytr` groups in file order.
    symbol_order: Vec<u32>,
    /// The symbols whose definitions are being read (one that draws
    /// itself ends there).
    symbols_reading: std::collections::HashSet<u32>,
    /// Colours of spot colour libraries met: (library, number).
    library_inks: std::collections::BTreeSet<(u16, u16)>,
    /// Named spot inks the fills name (`named_spot`): name
    /// and process stand-in, ink `i + 1` for entry `i`.
    named_spots: Vec<(String, [f32; 4])>,
    /// Seed for the identities given to paths that fitted texts are tied
    /// to, from the file's bytes, so a file opens the same each time.
    uid_seed: u64,
    /// The font names of a version 3 `ftbl`, in file order.
    v3_fonts: Vec<String>,
    v3_effect_warned: bool,
    /// Said once: an envelope of a text or picture is not applied.
    envelope_warned: bool,
    stand_in_warned: bool,
    /// Blend steps the file's blends may still take together (#980).
    blend_steps_left: u32,
    /// Guidelines of the page being read (objects of type 0x16).
    guides: Vec<tracedraw_core::document::Guide>,
    /// The last object read was a guideline, not a skipped object.
    last_was_guide: bool,
    /// The object just read draws nothing (see [`Ctx::draws_nothing`]):
    /// not an object left out.
    last_drew_nothing: bool,
    /// The transform of the linked groups (`LIST lnkg`) being read, which
    /// their objects are drawn through.
    outer_transform: Affine,
    /// The text object being read is fitted to a path (a sibling supplies
    /// the path).
    pending_on_path: Option<OnPathText>,
    /// Texts fitted to a path, by shape, until their list is read and the
    /// path found among their siblings.
    on_path: HashMap<tracedraw_core::ShapeId, OnPathText>,
    /// The transform of the paragraph text being read when its frame took
    /// the object's scale (see [`unscaled_frame`]).
    pending_text_transform: Option<Affine>,
    /// Facing pages (version 21 `mcfg` byte 26): objects are placed from
    /// the spine of the spread, not the page centre.
    facing_pages: bool,
    /// The document's link table (`lnkt`): a linked group's number to the
    /// number of the object it is linked to (see [`crate::artistic`]).
    links: HashMap<u32, u32>,
    /// Blends along a path from the link table (#5111): the blend's
    /// linked group's number to the number of the path it follows.
    blend_paths: HashMap<u32, u32>,
    /// Paragraph texts placed inside objects, from the link table
    /// (#5502): the two numbers of each pair, the text's and the object's.
    texts_in_objects: Vec<(u32, u32)>,
    /// While `links` has any: the objects read, by their numbers
    /// (`spnd`), and the file's identities (`spid`) of each.
    spnd_shapes: HashMap<u32, tracedraw_core::ShapeId>,
    /// A painterly brush stroke's linked group was read: its object is
    /// found by number (`spnd`) also without a link table (#6562).
    painter_links: bool,
    spids: HashMap<tracedraw_core::ShapeId, tracedraw_core::document::Uid>,
    /// Paragraph text running through several frames (version 16+): each
    /// frame's number (`spnd`) to the number of the frame holding the
    /// text and its place in the run (#4104, #2018).
    text_chains: HashMap<u32, (u32, usize)>,
    /// The columns of each frame a text runs on into, by its number, from
    /// the frame list of the text's record (#6639).
    chain_columns: HashMap<u32, (u32, f64)>,
    /// The paragraph frames read, with their numbers, to mark the runs
    /// once every frame is read.
    frame_shapes: Vec<(u32, tracedraw_core::ShapeId)>,
    /// The number of the paragraph frame being read.
    pending_frame_number: Option<u32>,

    /// The node types a curve's node bytes give where its handles read
    /// otherwise, for the shape being read.
    pending_node_types: std::collections::BTreeMap<usize, tracedraw_core::nodes::NodeType>,
    /// The corners of the rectangle being read whose radius the file
    /// gives as a length (version 15+), by corner: a length the corner
    /// measures on the page, not in the rectangle's own space (#4126).
    pending_length_corners: [bool; 4],
    /// The CMYK profile the file carries, for CMYK bitmaps.
    cmyk_profile: Option<tracedraw_core::icc::Profile>,
    /// CMYK to RGB through that profile, built for the first CMYK bitmap.
    cmyk_lut: Option<tracedraw_core::icc::CmykLut>,
    /// The shape each static id (`usdn`) was read as, gathered only when
    /// the package names blends by them (#986).
    static_ids: Option<HashMap<u32, tracedraw_core::ShapeId>>,
    report: ParseReport,
}

/// A text the file fits to a path: how it sits on the path and where the
/// fitted text lies on the page. The path is one of its siblings.
#[derive(Debug, Clone, Copy, Default)]
struct OnPathText {
    settings: Option<text::PathSettings>,
    /// The fitted text's box on the page (the object's `bbox`, our page
    /// coordinates).
    page_box: Option<Rect>,
}

/// A two-colour pattern tile decoded from `bmpf`.
#[derive(Debug, Clone)]
struct PatternBits {
    width: u32,
    height: u32,
    /// Row-major, top-down; true where the front colour is painted.
    front: Vec<bool>,
}

impl<'a> Ctx<'a> {
    fn new(main: &'a [u8], tree: &'a Tree, v: u16) -> Self {
        Ctx {
            main,
            tree,
            v,
            fills: HashMap::new(),
            outlines: HashMap::new(),
            bitmaps: HashMap::new(),
            embedded: HashMap::new(),
            embedded_metafiles: HashMap::new(),
            embedded_workbooks: HashMap::new(),
            embedded_workbook_files: HashMap::new(),
            pending_workbook: None,
            embedded_packages: HashMap::new(),
            embedded_package_files: HashMap::new(),
            embedded_any_files: HashMap::new(),
            pending_package: None,
            embedded_files: Vec::new(),
            pending_renumber: false,
            pattern_tiles: HashMap::new(),
            vector_patterns: HashMap::new(),
            empty_vector_patterns: std::collections::HashSet::new(),
            fonts: HashMap::new(),
            name_charset: 0,
            styles: HashMap::new(),
            world_per_page: 1.0,
            arrows: HashMap::new(),
            pending_crop: None,
            pending_cmyk: false,
            pending_inks: None,
            pending_mono: None,
            mono_coloured: HashMap::new(),
            clip_groups: HashMap::new(),
            pending_clip: None,
            symbol_defs: HashMap::new(),
            symbol_groups: HashMap::new(),
            symbols: Vec::new(),
            symbol_index: HashMap::new(),
            symbol_order: Vec::new(),
            symbols_reading: std::collections::HashSet::new(),
            guides: Vec::new(),
            last_was_guide: false,
            last_drew_nothing: false,
            outer_transform: Affine::IDENTITY,
            library_inks: Default::default(),
            named_spots: Vec::new(),
            uid_seed: main
                .iter()
                .take(1 << 16)
                .fold(0xCBF2_9CE4_8422_2325u64 ^ main.len() as u64, |h, b| {
                    (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01B3)
                }),
            v3_fonts: Vec::new(),
            v3_effect_warned: false,
            envelope_warned: false,
            stand_in_warned: false,
            blend_steps_left: FILE_BLEND_STEPS,
            pending_on_path: None,
            on_path: HashMap::new(),
            pending_text_transform: None,
            facing_pages: false,
            links: HashMap::new(),
            blend_paths: HashMap::new(),
            texts_in_objects: Vec::new(),
            spnd_shapes: HashMap::new(),
            painter_links: false,
            spids: HashMap::new(),
            text_chains: HashMap::new(),
            chain_columns: HashMap::new(),
            frame_shapes: Vec::new(),
            pending_frame_number: None,

            pending_node_types: Default::default(),
            pending_length_corners: [false; 4],
            cmyk_profile: None,
            cmyk_lut: None,
            static_ids: None,
            report: ParseReport::default(),
        }
    }
}

pub fn parse_document(tree: &Tree, main: &[u8], version: Version) -> (Document, ParseReport) {
    parse_document_with(tree, main, version, None)
}

/// [`parse_document`] with the CMYK profile the file carries (an ICC
/// profile's bytes): CMYK bitmaps are converted to RGB through it, else
/// with the plain formula.
pub fn parse_document_with(
    tree: &Tree,
    main: &[u8],
    version: Version,
    cmyk_profile: Option<&[u8]>,
) -> (Document, ParseReport) {
    parse_document_kept(tree, main, version, cmyk_profile, &[], &[])
}

/// [`parse_document_with`] that turns the groups `kept` names back into
/// live blends (see [`crate::kept_blends`]) and the objects
/// `kept_effects` names back into objects with their effects and shadows
/// (see [`crate::kept_effects`]).
pub(crate) fn parse_document_kept(
    tree: &Tree,
    main: &[u8],
    version: Version,
    cmyk_profile: Option<&[u8]>,
    kept: &[crate::kept_blends::KeptBlend],
    kept_effects: &[crate::kept_effects::KeptEffect],
) -> (Document, ParseReport) {
    parse_document_kept_data(
        tree,
        main,
        version,
        cmyk_profile,
        (kept, kept_effects),
        &[],
        false,
    )
}

/// Gives each object the Object Data the file holds for it under its
/// static id (#5302): the fields TraceDraw kept itself come first, a Name
/// value names an object without a name, and money and number fields
/// show as the file formats them.
fn give_object_data(
    doc: &mut Document,
    data: &crate::object_data::ObjectData,
    ids: &HashMap<u32, tracedraw_core::ShapeId>,
) {
    let mut given = 0;
    for (usdn, values) in &data.objects {
        let Some(s) = ids.get(usdn).and_then(|&id| doc.find_shape_mut(id)) else {
            continue;
        };
        for (k, v) in values {
            if s.data.iter().any(|(have, _)| have == k) {
                continue;
            }
            if k == "Name" && s.name.is_none() && !v.trim().is_empty() {
                s.name = Some(v.clone());
            }
            s.data.push((k.clone(), v.clone()));
        }
        given += 1;
    }
    if given == 0 {
        return;
    }
    for f in &data.fields {
        if doc.metadata.data_formats.iter().any(|g| g.field == f.name) {
            continue;
        }
        if let Some(format) = crate::object_data::field_format(&f.name, &f.format) {
            doc.metadata.data_formats.push(format);
        }
    }
}

/// [`parse_document_kept`] that also gives objects back the data
/// `kept_data` holds for them (see [`crate::kept_data`]).
pub(crate) fn parse_document_kept_data(
    tree: &Tree,
    main: &[u8],
    version: Version,
    cmyk_profile: Option<&[u8]>,
    (kept, kept_effects): (
        &[crate::kept_blends::KeptBlend],
        &[crate::kept_effects::KeptEffect],
    ),
    kept_data: &[crate::kept_data::KeptData],
    spread_previews: bool,
) -> (Document, ParseReport) {
    let mut ctx = Ctx::new(main, tree, version.0);
    // The program's own Object Data, by each object's static id (#5302).
    let object_data = crate::object_data::read(tree, main);
    if !kept.is_empty()
        || !kept_effects.is_empty()
        || !kept_data.is_empty()
        || !object_data.is_empty()
    {
        ctx.static_ids = Some(HashMap::new());
    }
    ctx.report.version = Some(version);
    ctx.cmyk_profile = cmyk_profile
        .and_then(|b| tracedraw_core::icc::Profile::parse(b).ok())
        .filter(|p| p.color_space() == tracedraw_core::icc::ColorSpace::Cmyk);

    // The `vrsn` chunk carries the version as a number (1300 = version 13, 801 =
    // CDR 8 bidi); prefer it over the form-type letter when it is sane.
    let mut vrsn: Option<u16> = None;
    tree.root.walk(&mut |c, _| {
        if vrsn.is_none() && c.is(b"vrsn") {
            let d = tree.data(main, c);
            if let Some(n) = Reader::new(d, false).u16() {
                if (100..=3000).contains(&n) {
                    vrsn = Some(n / 100);
                }
            }
        }
    });
    if let Some(nv) = vrsn {
        if nv != ctx.v {
            ctx.report.warn(format!(
                "vrsn chunk says version {nv}, form type says {}; using vrsn",
                ctx.v
            ));
            ctx.v = nv;
            ctx.report.version = Some(crate::container::Version(nv));
        }
    }

    // Pass 1: style tables and bitmaps, wherever they are in the tree.
    // Before version 7 the fill table chunk is called `fill`. Bitmaps,
    // pattern tiles and arrowheads go first because fills and outlines
    // refer to them.
    let mut bitmaps: Vec<&Chunk> = Vec::new();
    tree.root.walk(&mut |c, _| {
        if c.is(b"bmp ") {
            bitmaps.push(c);
        } else if c.is(b"bmpf") {
            ctx.read_pattern_tile(c);
        } else if c.is(b"vpat") {
            let d = ctx.data(c);
            if let (Some(id), Some(cmx)) = (ctx.reader(d).u32(), d.get(4..)) {
                ctx.vector_patterns.insert(id, cmx);
            }
        } else if c.is(b"arrw") {
            ctx.read_arrowhead(c);
        } else if c.is(b"arrx") {
            ctx.read_arrowhead_x(c);
        } else if c.is(b"font") {
            ctx.read_font(c);
        } else if c.is(b"sblk") {
            ctx.read_symbol_table(c);
        } else if c.is(b"ftbl") {
            // Version 3 font table: the font file names, NUL-terminated
            // runs of lowercase letters among other fields (assumed).
            let names = v3_font_names(ctx.data(c));
            ctx.v3_fonts = names;
        } else if c.is(b"lnkt") {
            let pairs = crate::artistic::links(ctx.data(c));
            ctx.links.extend(pairs);
            let paths = crate::artistic::blend_paths(ctx.data(c));
            ctx.blend_paths.extend(paths);
            let inside = crate::artistic::texts_in_objects(ctx.data(c));
            ctx.texts_in_objects.extend(inside);
        } else if c.is(b"ole2") {
            let pictures = crate::ole::embedded_pictures(ctx.data(c));
            ctx.embedded.extend(pictures);
            let metafiles = crate::ole::embedded_metafiles(ctx.data(c));
            ctx.embedded_metafiles.extend(metafiles);
            let workbooks = crate::ole::embedded_workbook_cells(ctx.data(c));
            ctx.embedded_workbooks.extend(workbooks);
            let books = crate::ole::embedded_workbooks(ctx.data(c));
            ctx.embedded_workbook_files.extend(books);
            let packages = crate::ole::embedded_packages(ctx.data(c));
            ctx.embedded_packages.extend(packages);
            let drawings = crate::ole::embedded_package_files(ctx.data(c), |label| {
                label.to_ascii_lowercase().ends_with(".tdraw")
            });
            ctx.embedded_package_files.extend(drawings);
            let files = crate::ole::embedded_package_files(ctx.data(c), |_| true);
            ctx.embedded_any_files.extend(files);
        }
    });
    ctx.read_bitmaps(&bitmaps);
    ctx.index_clip_groups();
    ctx.name_charset = ctx.common_charset();
    tree.root.walk(&mut |c, _| {
        if c.is(b"fild") || c.is(b"fill") {
            ctx.read_fill(c);
        } else if c.is(b"outl") {
            ctx.read_outline(c);
        } else if c.is(b"stlt") {
            ctx.read_styles(c);
        }
    });

    // Page size from the document configuration chunk, else A4.
    let mut page_size = Size::new(210.0, 297.0);
    let mut found_mcfg = false;
    let mut scale = None;
    tree.root.walk(&mut |c, _| {
        if !found_mcfg && c.is(b"mcfg") {
            if let Some(s) = ctx.read_page_size(c) {
                page_size = s;
                found_mcfg = true;
                scale = crate::drawing_scale::read(ctx.v, ctx.data(c));
                // Version 21: byte 26 is 1 for facing pages (multi-page
                // files whose objects otherwise land half a page across).
                // Before 21 the flag is not known: a package whose second
                // page is previewed as a spread is a book on facing pages
                // too (version 20, #5057).
                ctx.facing_pages = (ctx.v >= 21 && ctx.data(c).get(26) == Some(&1))
                    || (ctx.v < 21 && spread_previews);
            }
        }
    });
    if !found_mcfg {
        ctx.report.warn("no readable mcfg chunk; assuming A4");
    }

    let mut doc = Document::new("Untitled", page_size);
    doc.pages.clear();
    if let Some(scale) = scale {
        scale.apply(&mut doc.metadata.rulers);
        ctx.world_per_page = doc.metadata.rulers.world_per_page();
    }

    // The symbols the file defines (#2177), in its order, used or not, as
    // its program lists them; instances on the pages name them.
    {
        let mut ids = std::mem::take(doc.ids_mut());
        for def in ctx.symbol_order.clone() {
            ctx.symbol_def(def, &mut ids, page_size, 0);
        }
        doc.set_ids(ids);
    }

    // Pass 2: pages. Files store a master page (desktop, guides and grid
    // layers) followed by the real pages. We keep every page that has
    // visible content, and always keep at least one.
    let mut pages: Vec<&Chunk> = Vec::new();
    tree.root.walk(&mut |c, _| {
        if c.is(b"page") {
            pages.push(c);
        }
    });
    if pages.is_empty() {
        ctx.report.warn("no page chunks found");
    }

    let mut master_flags: Vec<bool> = Vec::new();
    let mut master_background: Option<Fill> = None;
    // The master page is no page of its own when the file has others: its
    // guidelines show on every page and the objects on its layers (its
    // desktop layer) go to master layers, drawn on every page (#1775).
    let has_pages = pages.iter().any(|pc| !ctx.page_is_master(pc));
    let mut master_guides: Vec<tracedraw_core::document::Guide> = Vec::new();
    // Version 7 keeps the guidelines every page shows in a `guid` chunk
    // of the document, not on the master page's guides layer (#1775).
    if ctx.v == 7 {
        tree.root.walk(&mut |c, _| {
            if c.is(b"guid") {
                master_guides.extend(ctx.read_guid_chunk(c, page_size));
            }
        });
    }
    let first_page_size = pages
        .iter()
        .find(|pc| !ctx.page_is_master(pc))
        .and_then(|pc| ctx.page_own_size(pc));
    for pc in pages.iter() {
        let page_id = doc.ids_mut().page();
        let is_master = ctx.page_is_master(pc);
        if is_master {
            master_background = ctx.page_background(pc);
        }
        // A page may carry its own size in its `loda` (argument 19130).
        // A master page has none of its own in some files, and the
        // document's size (`mcfg`) can be the other way round than the
        // pages': its objects are placed from the centre of the pages they
        // show on, so they take the size of the first page (a landscape
        // file whose master page held a grid sat 43 mm off).
        let own = ctx.page_own_size(pc);
        let size = if is_master && has_pages {
            master_page_size(own, first_page_size, page_size)
        } else {
            own.unwrap_or(page_size)
        };
        // A page the user named keeps the name in its `loda` (argument
        // 1000); the others get "Page N" once the master page is dropped.
        let mut page = Page {
            id: page_id,
            name: ctx.page_name(pc).unwrap_or_default(),
            size,
            layers: Vec::new(),
            guides: Vec::new(),
            background: None,
        };
        let mut layer_chunks: Vec<&Chunk> = Vec::new();
        pc.walk(&mut |c, _| {
            if c.is(b"layr") {
                layer_chunks.push(c);
            }
        });
        for lc in &layer_chunks {
            let default_name = format!("Layer {}", page.layers.len() + 1);
            let name = ctx.layer_name(lc).unwrap_or(default_name);
            let mut layer = Layer::new(doc.ids_mut().layer(), name);
            if let Some(f) = ctx.modern_layer_flags(lc) {
                layer.locked = f[0] & 0x10 != 0;
                layer.printable = f[0] & 0x08 == 0;
            }
            let mut ids = std::mem::take(doc.ids_mut());
            layer.shapes = ctx.read_objects(lc, &mut ids, size, 0);
            doc.set_ids(ids);
            // Guides and grid layers do not print. Empty, they are hidden;
            // a guides layer holding artwork (a part of the drawing put
            // there, one face of a cube in a version 16 file, #4331)
            // shows as the file has it, as its preview draws it.
            match ctx.layer_type(lc) {
                Some(t) if t & 0x0f == 0x0a => {
                    layer.visible = !layer.shapes.is_empty() && !ctx.layer_hidden(lc);
                    layer.printable = false;
                    // What lies on a guides layer, the master page's or a
                    // page's own, shows in the guidelines' colour, as the
                    // file's program draws it (a grid and its diagonals,
                    // the dimension lines kept there, show blue).
                    guide_coloured_outlines(&mut layer.shapes, doc.metadata.guides.color);
                }
                _ => layer.visible = !ctx.layer_hidden(lc),
            }
            // Guides, grid and desktop layers, and the master page's layers
            // each page lists again, are no drawing of their own when
            // empty.
            if layer.shapes.is_empty() && ctx.is_structural_layer(lc) {
                continue;
            }
            page.layers.push(layer);
        }
        // Files list a page's layers front to back, as they list objects
        // (a version 21 file: the layer of the lettering first, then the
        // layer whose full-page background its preview shows under it).
        page.layers.reverse();
        if is_master && has_pages {
            master_guides.append(&mut ctx.guides);
            // The master page's entries for the pages' own layers (before
            // version 14) hold nothing: no master layer of their own.
            for mut layer in page.layers.into_iter().filter(|l| !l.shapes.is_empty()) {
                layer.scope = tracedraw_core::document::MasterScope::All;
                layer.in_front = false;
                doc.master.push(layer);
            }
            continue;
        }
        master_flags.push(is_master);
        if page.layers.is_empty() {
            page.layers
                .push(Layer::new(doc.ids_mut().layer(), "Layer 1"));
        }
        page.guides = std::mem::take(&mut ctx.guides);
        // The master page's background shows on every page.
        page.background = master_background.clone();
        doc.pages.push(page);
    }

    // Drop a leading master page that carries nothing, keeping at least one
    // page; a flagged master page next to other pages was read above.
    let first_is_master = master_flags.first().copied().unwrap_or(false);
    let master_read = has_pages && pages.iter().any(|pc| ctx.page_is_master(pc));
    if !master_read
        && doc.pages.len() > 1
        && (first_is_master || doc.pages[0].layers.iter().all(|l| l.shapes.is_empty()))
        && doc.pages[0].layers.iter().all(|l| l.shapes.is_empty())
    {
        // The master page's guidelines show on every page (#1928).
        let master = doc.pages.remove(0);
        master_guides.extend(master.guides);
    }
    // The master page's guidelines are the drawing's master guidelines,
    // shown on every page and set once for all (#1928); a page's own
    // copy of one is left to the master.
    for g in master_guides {
        if !doc.master_guides.contains(&g) {
            doc.master_guides.push(g);
        }
    }
    for p in doc.pages.iter_mut() {
        p.guides.retain(|g| !doc.master_guides.contains(g));
    }
    for (i, p) in doc.pages.iter_mut().enumerate() {
        if p.name.is_empty() {
            p.name = format!("Page {}", i + 1);
        }
    }
    // Frames one text runs through are marked with their run and place,
    // as a PDF import marks its paragraph frames, so the app links them
    // and lets the text flow on from the first (#4104, #2018).
    let frames = std::mem::take(&mut ctx.frame_shapes);
    for (n, id) in frames {
        if let Some((head, place)) = ctx.text_chains.get(&n).copied() {
            if let Some(s) = doc.find_shape_mut(id) {
                s.data.retain(|(k, _)| k != FLOW_KEY);
                s.data.push((FLOW_KEY.to_string(), format!("{head}:{place}")));
                if let (Some((cols, gap)), ShapeKind::Text { para, .. }) =
                    (ctx.chain_columns.get(&n).copied(), &mut s.kind)
                {
                    para.columns = cols;
                    para.gutter = gap * 25.4 / 254000.0;
                }
            }
        }
    }
    // A book on facing pages keeps one page record per spread, its
    // objects measured from the spine between its two pages: the first
    // record is the first page alone on the right of the spine (or a
    // whole spread when the book starts on the left), every record after
    // it a left and a right page, and the last one the last page alone
    // on the left when nothing of it is on the right. Each record is
    // split into its pages here, the objects left of the spine to the
    // left page and the others to the right one, each moved from the
    // spine onto its page. Read as one page each, a book of 248 pages
    // opened as 125, every spread's two pages on top of each other
    // (#4104, also #2609, #2584, #2018, #3035).
    if ctx.facing_pages {
        let records = std::mem::take(&mut doc.pages);
        let n = records.len();
        // Whether the objects' centres of a record sit left of the spine,
        // right of it, or both.
        // Objects are placed from the record's left edge here, so the
        // spine is half a page in.
        let sides = |p: &Page| {
            let spine = p.size.width / 2.0;
            let (mut left, mut right) = (false, false);
            for b in p
                .layers
                .iter()
                .flat_map(|l| l.shapes.iter())
                .map(|s| s.bounds())
                .filter(|b| b.x0.is_finite() && b.x1.is_finite())
            {
                if (b.x0 + b.x1) / 2.0 < spine - SPINE_SLACK_MM {
                    left = true;
                } else {
                    right = true;
                }
            }
            (left, right)
        };
        let starts_right = records.first().is_none_or(|p| !sides(p).0);
        // The guidelines every page shows are measured from the spine too:
        // a vertical one belongs to the side of the spread it is on, and
        // goes to the own guidelines of each page on that side, moved
        // onto it; the horizontal ones stay on every page. Left where they
        // were, the right pages showed them half a spread off (#4443).
        let spine_w = records.first().map(|p| p.size.width).unwrap_or(0.0);
        let mut side_guides: Vec<(bool, tracedraw_core::document::Guide)> = Vec::new();
        doc.master_guides.retain(|g| match guide_side(g, spine_w / 2.0) {
            Some(left) => {
                side_guides.push((left, g.clone()));
                false
            }
            None => true,
        });
        let mut pages: Vec<Page> = Vec::with_capacity(n * 2);
        // Which side of its spread each page is on.
        let mut page_left: Vec<bool> = Vec::with_capacity(n * 2);
        for (i, mut record) in records.into_iter().enumerate() {
            // The name the record was given for its place, not its own.
            if record.name == format!("Page {}", i + 1) {
                record.name.clear();
            }
            let right_of_spine = sides(&record).1;
            let (has_left, has_right) = if i == 0 {
                (!starts_right, true)
            } else if i + 1 == n {
                (true, right_of_spine)
            } else {
                (true, true)
            };
            for (k, on_left) in [(0, true), (1, false)] {
                if (on_left && !has_left) || (!on_left && !has_right) {
                    continue;
                }
                let first = k == 0 || !has_left;
                let alone = !(has_left && has_right);
                let w = record.size.width;
                let dx = spine_shift(w, !on_left);
                let mut page = record.clone();
                if !first {
                    page.id = doc.ids_mut().page();
                    page.name.clear();
                }
                // The record's own guidelines: those of this side, moved
                // onto the page, and the horizontal ones (#4443).
                let mut own: Vec<tracedraw_core::document::Guide> = Vec::new();
                for g in &record.guides {
                    match guide_side(g, w / 2.0) {
                        Some(left) if left != on_left => {}
                        _ => own.push(shifted_guide(g, dx)),
                    }
                }
                own.extend(
                    side_guides
                        .iter()
                        .filter(|(left, _)| *left == on_left)
                        .map(|(_, g)| shifted_guide(g, spine_shift(spine_w, !on_left))),
                );
                page.guides = own;
                for l in page.layers.iter_mut() {
                    if !first {
                        l.id = doc.ids_mut().layer();
                    }
                    // A page alone keeps everything of its record.
                    if !alone {
                        l.shapes.retain(|s| {
                            let b = s.bounds();
                            let c = (b.x0 + b.x1) / 2.0;
                            (c.is_finite() && c < w / 2.0 - SPINE_SLACK_MM) == on_left
                        });
                    }
                    for s in l.shapes.iter_mut() {
                        s.transform = Affine::translate((dx, 0.0)) * s.transform;
                    }
                }
                pages.push(page);
                page_left.push(on_left);
            }
        }
        split_master_layers(&mut doc, &page_left, spine_w);
        for (i, p) in pages.iter_mut().enumerate() {
            if p.name.is_empty() {
                p.name = format!("Page {}", i + 1);
            }
        }
        doc.pages = pages;
        doc.metadata.facing_pages = doc.pages.len() > 1;
        doc.metadata.facing_start = if starts_right {
            tracedraw_core::spreads::PageSide::Right
        } else {
            tracedraw_core::spreads::PageSide::Left
        };
    }
    if doc.pages.is_empty() {
        let pid = doc.ids_mut().page();
        let lid = doc.ids_mut().layer();
        doc.pages.push(Page {
            id: pid,
            name: "Page 1".into(),
            size: page_size,
            layers: vec![Layer::new(lid, "Layer 1")],
            guides: Vec::new(),
            background: None,
        });
    }

    if let Some(ids) = ctx.static_ids.take() {
        // Objects first: a blend's end may be one, and the blend then
        // takes its copy from the object put back.
        let n = crate::kept_effects::restore(&mut doc, kept_effects, &ids);
        if n < kept_effects.len() {
            log::warn!(
                "{} of the file's {} objects with effects open as drawn: they changed",
                kept_effects.len() - n,
                kept_effects.len()
            );
        }
        let n = crate::kept_blends::restore(&mut doc, kept, &ids);
        if n < kept.len() {
            log::warn!(
                "{} of the file's {} blends open as drawn: their groups changed",
                kept.len() - n,
                kept.len()
            );
        }
        crate::kept_data::restore(&mut doc, kept_data, &ids);
        give_object_data(&mut doc, &object_data, &ids);
    }
    for (i, (name, cmyk)) in ctx.named_spots.iter().enumerate() {
        doc.inks.push(tracedraw_core::document::Ink {
            id: i as u32 + 1,
            name: name.clone(),
            cmyk: *cmyk,
        });
    }
    if !ctx.library_inks.is_empty() {
        let n = ctx.library_inks.len();
        for (palette, number) in &ctx.library_inks {
            doc.inks.push(crate::spot::ink_entry(*palette, *number));
        }
        ctx.report.warn(format!(
            "{n} spot colour(s) from colour libraries: the file names them by number only"
        ));
    }
    if let Some(graphic) = ctx.default_graphic() {
        doc.defaults.graphic = graphic;
    }
    doc.symbols.extend(std::mem::take(&mut ctx.symbols));
    doc.metadata.embedded_files = std::mem::take(&mut ctx.embedded_files);
    ctx.report.pages = doc.pages.len();
    ctx.report.layers = doc.pages.iter().map(|p| p.layers.len()).sum();
    ctx.report.shapes = doc
        .pages
        .iter()
        .flat_map(|p| &p.layers)
        .map(|l| l.shapes.len())
        .sum();
    (doc, ctx.report)
}

impl<'a> Ctx<'a> {
    fn data(&self, c: &Chunk) -> &'a [u8] {
        self.tree.data(self.main, c)
    }

    fn v16(&self) -> bool {
        self.v < 6
    }

    fn reader(&self, d: &'a [u8]) -> Reader<'a> {
        Reader::new(d, self.v16())
    }

    fn reader_at(&self, d: &'a [u8], pos: usize) -> Reader<'a> {
        Reader::at(d, pos, self.v16())
    }

    /// Four-byte state flags; byte 3 identifies the record (0x90 page,
    /// 0x98 layer), and byte 2 marks master-page entries. Modern layers
    /// identify their kind in `loda`; byte 0 also holds state bits.
    fn flags(&self, list: &Chunk) -> Option<[u8; 4]> {
        let f = list.find(b"flgs")?;
        let d = self.data(f);
        let s = d.get(0..4)?;
        Some([s[0], s[1], s[2], s[3]])
    }

    /// An object locked in the program that saved the file: bit 0x10 of
    /// byte 0 of its `flgs` ([0x10, 2, 0, 8] for a locked text of a
    /// version 21 file, [0, 2, 0, 8] for the object beside it, #2347).
    fn object_locked(&self, oc: &Chunk) -> bool {
        matches!(self.flags(oc), Some(f) if f[3] & 0xf8 == 0x08 && f[0] & OBJECT_LOCKED != 0)
    }

    /// Modern object and group records share byte 1's hidden bit. A
    /// hidden text has [0, 3, 0, 8], its visible neighbour [0, 2, 0, 8];
    /// groups use record type 0x10 and keep their children's own state.
    fn shape_hidden(&self, oc: &Chunk) -> bool {
        self.v >= 16
            && matches!(self.flags(oc), Some(f) if (f[3] & 0xf8 == 0x08 || f[3] == 0x10) && f[1] & OBJECT_HIDDEN != 0)
    }

    fn page_is_master(&self, pc: &Chunk) -> bool {
        matches!(self.flags(pc), Some(f) if f[3] == 0x90 && f[2] != 0)
    }

    fn layer_type(&self, lc: &Chunk) -> Option<u8> {
        // Modern `loda` kinds distinguish an ordinary excluded layer
        // from the desktop: both can have byte-0 flag 0x08 (#2850).
        if self.v >= 16 {
            if let Some(kind) = self
                .own_loda(lc)
                .and_then(|c| tracedraw_cdr_format::loda::table(self.data(c), self.v))
                .map(|l| l.kind)
            {
                match kind {
                    0 => return Some(0),
                    11 => return Some(0x1a),
                    12 => return Some(0x0a),
                    17 => return Some(0x08),
                    _ => {}
                }
            }
        }
        self.flags(lc).filter(|f| f[3] == 0x98).map(|f| f[0])
    }

    fn modern_layer_flags(&self, lc: &Chunk) -> Option<[u8; 4]> {
        (self.v >= 16)
            .then(|| self.flags(lc))
            .flatten()
            .filter(|f| f[3] == 0x98)
    }

    /// Modern hidden layers carry bit 0 of byte 1, observed in version
    /// 27 as [0x40, 1, 0, 0x98] beside [0, 0, 0, 0x98] (#2862).
    fn layer_hidden(&self, lc: &Chunk) -> bool {
        self.modern_layer_flags(lc).is_some_and(|f| f[1] & 1 != 0)
    }

    /// A guides, grid or desktop layer (type byte not 0), or a page's
    /// entry for a layer of the master page (byte 2 set).
    fn is_structural_layer(&self, lc: &Chunk) -> bool {
        let Some(f) = self.flags(lc).filter(|f| f[3] == 0x98) else {
            return false;
        };
        let kind = self.layer_type(lc).unwrap_or(0);
        kind != 0 || f[2] != 0
    }

    /// The `loda`/`lobj` chunk of a list: a direct child, or (version 16+,
    /// seen in version 17 to 21 files) the one in its `lgob` list.
    fn own_loda<'c>(&self, list: &'c Chunk) -> Option<&'c Chunk> {
        let direct = |l: &'c Chunk| l.children.iter().find(|c| c.is(b"loda") || c.is(b"lobj"));
        direct(list).or_else(|| list.find(b"lgob").and_then(direct))
    }

    fn layer_name(&mut self, lc: &Chunk) -> Option<String> {
        let loda = self.own_loda(lc)?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let arg = l.args.iter().find(|a| a.ty == ARG_NAME)?;
        let name = self.read_name(d.get(arg.off..arg.end)?);
        if name.is_empty() {
            None
        } else {
            Some(name)
        }
    }

    /// A page's own name: argument 1000 of its `loda` (in its `lgob` in
    /// the files seen, versions 15 and 27), UTF-16LE ending in a line feed
    /// and a NUL. Only pages the user named carry it.
    fn page_name(&mut self, pc: &Chunk) -> Option<String> {
        let name = self.layer_name(pc)?;
        let name = name.trim_end_matches(['\n', '\r', '\0']);
        (!name.trim().is_empty()).then(|| name.to_string())
    }

    /// A group's name from its own `lgob` (not a child object's).
    fn group_name(&mut self, gc: &Chunk) -> Option<String> {
        let lgob = gc.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let arg = l.args.iter().find(|a| a.ty == ARG_NAME)?;
        let name = self.read_name(d.get(arg.off..arg.end)?);
        (!name.is_empty()).then_some(name)
    }

    /// A group's vector pattern transparency (a version 27 file): the
    /// group's own `loda` holds argument 8000, a record tagged 1300 of
    /// 117 bytes whose body starts with the byte 5 and the record's
    /// number, with the type (u16 10, a vector pattern) at byte 37 and a
    /// fill id at byte 105 that names a vector pattern fill. The
    /// pattern's drawing is the mask (luminance the opacity) over all the
    /// group holds, one tile over the group's box. A pattern of an empty
    /// drawing gives a black mask (the group wholly see-through). `None`
    /// for other records and for a fill that is no vector pattern.
    fn group_pattern_transparency(&mut self, gc: &Chunk) -> Option<Fill> {
        if self.v < 16 {
            return None;
        }
        let lgob = gc.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let arg = l.args.iter().find(|a| a.ty == ARG_OPACITY)?;
        if arg.end.checked_sub(arg.off)? < 8 + 117 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 0x514 || r.u32()? != 117 || r.u8()? != 5 {
            return None;
        }
        let body = r.pos - 1;
        if self.reader_at(data, body + 37).u16()? != 10 {
            return None;
        }
        let fill_id = self.reader_at(data, body + 105).u32()?;
        match self.fills.get(&fill_id).map(|f| &f.fill) {
            Some(mask @ Fill::Pattern(tracedraw_core::style::Pattern::Vector { .. })) => {
                Some(mask.clone())
            }
            // A pattern of an empty drawing: no light anywhere, so the
            // group is wholly see-through; the file's own preview of the
            // #4306 drawing leaves such groups out. Kept as a black mask,
            // so the group stays in the drawing to edit.
            // From version 27 on (the #4306 file). A version 26 file's
            // program draws such a group as it is: the pin of a legend
            // whose copy holds an empty pattern shows blue beside the
            // map's own.
            _ if self.empty_vector_patterns.contains(&fill_id) && self.v >= 27 => {
                Some(Fill::Solid(Color::Gray { v: 0.0 }))
            }
            _ if self.empty_vector_patterns.contains(&fill_id) => None,
            _ => {
                self.report.warn(format!(
                    "group transparency names fill {fill_id}, not a vector pattern; group drawn opaque"
                ));
                None
            }
        }
    }

    /// A symbol's name (#2177): in argument 19201 of its `sytr` group's
    /// `loda`, a UTF-16 string ending in a zero at byte 548 of the
    /// argument, after an identifier (one version 15 file seen; its
    /// thirteen names match its `syms` records).
    fn symbol_name(&mut self, gc: &Chunk) -> Option<String> {
        let lgob = gc.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let arg = l.args.iter().find(|a| a.ty == ARG_SYMBOL)?;
        let b = d.get(arg.off + 548..arg.end)?;
        let units: Vec<u16> = b
            .chunks_exact(2)
            .map(|u| u16::from_le_bytes([u[0], u[1]]))
            .take_while(|&u| u != 0)
            .take(256)
            .collect();
        let name = String::from_utf16(&units).ok()?;
        (!name.trim().is_empty() && !name.chars().any(char::is_control)).then_some(name)
    }

    fn page_own_size(&mut self, pc: &Chunk) -> Option<Size> {
        let loda = self.own_loda(pc)?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let arg = l.args.iter().find(|a| a.ty == ARG_PAGE_SIZE)?;
        let mut r = self.reader_at(d, arg.off);
        let w = r.coord()?;
        let h = r.coord()?;
        if w > 1.0 && h > 1.0 && w < MAX_PAGE_MM && h < MAX_PAGE_MM {
            Some(Size::new(w, h))
        } else {
            None
        }
    }

    /// The page background in a master page's `loda` (argument 17000,
    /// version 21): a record tagged 1300 with its length, 1 for a solid
    /// colour, and the colour's property list (id 1, length 12, the
    /// colour record) 576 bytes into the argument. Other kinds are not
    /// read.
    fn page_background(&mut self, pc: &Chunk) -> Option<Fill> {
        let loda = self.own_loda(pc)?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let arg = l.args.iter().find(|a| a.ty == ARG_PAGE_BACKGROUND)?;
        let body = d.get(arg.off..arg.end)?;
        let mut r = self.reader_at(body, 0);
        let (tag, _len, kind) = (r.u32()?, r.u32()?, r.u32()?);
        if tag != 0x514 || kind != 1 {
            return None;
        }
        let mut r = self.reader_at(body, 576);
        if r.u8()? != 1 || r.u32()? != 12 {
            return None;
        }
        self.read_color(&mut r).map(Fill::Solid)
    }

    /// `mcfg`: page width and height. Leading unknown bytes depend on the
    /// version: 12 (version 13+), 4 (9 to 12), 28 (6), none before.
    fn read_page_size(&mut self, c: &Chunk) -> Option<Size> {
        let d = self.data(c);
        let v = self.v;
        let off = if v >= 13 {
            12
        } else if v >= 9 {
            4
        } else if v == 6 {
            0x1c
        } else {
            0
        };
        let mut r = self.reader_at(d, off);
        let (w, h) = if v < 4 {
            // Old layout: 2 unknown bytes, then two corners.
            r.skip(2);
            let x0 = r.coord()?;
            let y0 = r.coord()?;
            let x1 = r.coord()?;
            let y1 = r.coord()?;
            // The corners run top-left to bottom-right (y down) in the
            // version 3 files seen.
            ((x1 - x0).abs(), (y1 - y0).abs())
        } else {
            (r.coord()?, r.coord()?)
        };
        if w > 1.0 && h > 1.0 && w < MAX_PAGE_MM && h < MAX_PAGE_MM {
            Some(Size::new(w, h))
        } else {
            self.report.warn(format!(
                "mcfg page size {w:.2}x{h:.2} mm looks wrong; ignored"
            ));
            None
        }
    }

    /// Colour record. From version 5: model u16, palette u16, 4 unknown
    /// bytes, 4 value bytes (12 bytes). Version 4: model u16, C M Y K as
    /// u16 each, 2 unknown bytes. Before 4: model u8, 4 value bytes.
    fn read_color(&mut self, r: &mut Reader) -> Option<Color> {
        let mut palette = 0u16;
        let (model, b) = if self.v >= 5 {
            let model = r.u16()?;
            palette = r.u16()?;
            r.skip(4);
            let raw = r.u32()?;
            (model, raw.to_le_bytes())
        } else if self.v >= 4 {
            let model = r.u16()?;
            let c = r.u16()?;
            let m = r.u16()?;
            let y = r.u16()?;
            let k = r.u16()?;
            r.skip(2);
            (model, [c as u8, m as u8, y as u8, k as u8])
        } else {
            let model = r.u8()? as u16;
            let raw = r.u32()?;
            (model, raw.to_le_bytes())
        };
        // Before version 5, model 1 is CMYK in percent (version 4 as u16s,
        // version 3 as bytes), and model 0 (version 3) a palette entry: a
        // u16 index and a u16 tint, index 0 black at the tint, 1 white (as in
        // the files of versions 1 and 2). Seen in the same drawings saved in
        // versions 3, 4 and 5. A version 4 index above 255 is not kept.
        if self.v < 5 && model == 1 {
            let p = |x: u8| (x as f32).min(100.0);
            return Some(Color::cmyk_pct(p(b[0]), p(b[1]), p(b[2]), p(b[3])));
        }
        if self.v < 5 && model == 0 {
            // Version 4 keeps the index and tint as its first two u16s.
            let (index, tint) = if self.v >= 4 {
                (b[0] as u16, b[1] as u16)
            } else {
                (
                    u16::from_le_bytes([b[0], b[1]]),
                    u16::from_le_bytes([b[2], b[3]]),
                )
            };
            return Some(match index {
                1 => Color::cmyk_pct(0.0, 0.0, 0.0, 0.0),
                0 => Color::cmyk_pct(0.0, 0.0, 0.0, (tint as f32).min(100.0)),
                // Other entries are colours of a spot colour library, by
                // number (the numbers seen match a printing ink guide's;
                // the file does not hold the colours): spot inks, coloured
                // from the drawing's thumbnail when it has one.
                number => {
                    self.library_inks.insert((crate::spot::V3_PALETTE, number));
                    crate::spot::library_color(crate::spot::V3_PALETTE, number, tint)
                }
            });
        }
        // Model 0 with a zero value is the empty colour some records keep
        // in place of one (seen in version 15 and 22 files, where nothing
        // shows it): black, as before, but without a warning.
        if model == 0 && b == [0; 4] {
            return Some(Color::BLACK);
        }
        // A colour of a spot colour library (model 1, and 0x0e for the
        // libraries numbered in hex; seen in versions 12 to 22): its number
        // in the library (u16) and a tint in percent (u16), the palette
        // field naming the library. The colour itself is not in the file:
        // it becomes a spot ink, black until the file's preview tells
        // (`spot::colours_from_preview`).
        if model == 0x01 || model == 0x0e || model == 0x19 {
            let number = u16::from_le_bytes([b[0], b[1]]);
            let tint = u16::from_le_bytes([b[2], b[3]]);
            self.library_inks.insert((palette, number));
            return Some(crate::spot::library_color(palette, number, tint));
        }
        Some(match color_from_model(model, b) {
            Some(c) => c,
            None => {
                self.report.warn(format!(
                    "colour model 0x{model:02x} (value {b:02x?}) not modelled; using black"
                ));
                Color::BLACK
            }
        })
    }

    /// `fild` (`fill` before version 7): fill definition. We model solid
    /// fills, fountain fills with all their stops, two-colour patterns,
    /// colour bitmap fills, textures (from their stored bitmap) and vector
    /// patterns (from their CMX drawing); PostScript fills become "no
    /// fill" with a warning.
    fn read_fill(&mut self, c: &Chunk) {
        let d = self.data(c);
        let mut r = self.reader(d);
        let Some(id) = r.u32() else { return };
        let v = self.v;
        let mut body_end = d.len();
        if v >= 13 {
            // version 13+: a "since version" tag (1300) and the body length.
            // Files written by version 24 and later start with a record of
            // their own (tag 2400, a 16-byte id), in files saved for older
            // versions too; it is skipped.
            for _ in 0..4 {
                let (Some(since), Some(len)) = (r.u32(), r.u32()) else {
                    return;
                };
                if since >= NEWER_RECORD_TAG {
                    r.pos = r.pos.saturating_add(len as usize);
                    continue;
                }
                body_end = body_end.min(r.pos.saturating_add(len as usize));
                break;
            }
        }
        let Some(ftype) = r.u16() else { return };
        let Some(body) = d.get(r.pos..body_end.max(r.pos)) else {
            return;
        };
        if log::log_enabled!(log::Level::Trace) {
            let hex: Vec<String> = body.iter().take(160).map(|b| format!("{b:02x}")).collect();
            log::trace!("fill {id:#x} type {ftype}: {}", hex.join(" "));
        }
        let fill = match ftype {
            0 => Fill::None,
            1 => self.read_solid_fill(body).unwrap_or_else(|| {
                self.report
                    .warn(format!("solid fill {id} has no readable colour"));
                Fill::None
            }),
            2 => self.read_fountain_fill(body).unwrap_or_else(|| {
                self.report
                    .warn(format!("fountain fill {id} has no readable stops"));
                Fill::None
            }),
            7 | 8 => self.read_pattern_fill(body, id).unwrap_or(Fill::None),
            9 | 11 => self.read_image_fill(body, id, ftype).unwrap_or_else(|| {
                self.report
                    .warn(format!("image fill {id} (type {ftype}) is unreadable"));
                Fill::None
            }),
            6 => self.stand_in_fill(6),
            10 => match self.read_vector_pattern_fill(body) {
                // A pattern whose drawing is empty paints nothing; as a
                // transparency it hides all it covers (#4306).
                Some(Fill::None) => {
                    self.empty_vector_patterns.insert(id);
                    Fill::None
                }
                Some(fill) => fill,
                None => {
                    self.report.warn(format!(
                        "vector pattern fill {id} not readable yet; no fill"
                    ));
                    Fill::None
                }
            },
            other => {
                self.report
                    .warn(format!("fill type {other} not modelled yet (fill id {id})"));
                Fill::None
            }
        };
        self.fills.insert(id, FillDef { fill });
    }

    /// Vector pattern fill body (type 10; seen in version 18): tagged
    /// records, 1600 holding the part of the pattern's drawing that makes
    /// one tile (four i32: left, top, right, bottom, from the centre of
    /// its page) and 1300 holding the tile's width and height (u32 each),
    /// 8 bytes, that box again and the id of the `vpat` that holds the
    /// drawing as a CMX file. The tile is that part of the drawing
    /// stretched to the tile's size.
    ///
    /// A version 27 file holds another layout: the 1600 record is all
    /// zeros, and the 1300 record holds the tile's width and height, 8
    /// zero bytes, a u16 (4), the box (four i32, as above) and the id of
    /// the `vpat`, two bytes past the record's stated length of 36. The
    /// layout whose id names a `vpat` of the file is taken, and the 1300
    /// record's box where the 1600 record gives none.
    fn read_vector_pattern_fill(&mut self, body: &'a [u8]) -> Option<Fill> {
        let mut r = self.reader(body);
        let mut part: Option<[i32; 4]> = None;
        let mut tile: Option<(u32, u32, u32)> = None;
        while r.remaining() >= 8 {
            let tag = r.u32()?;
            let len = r.u32()? as usize;
            let start = r.pos;
            match tag {
                1600 if len >= 16 => {
                    let b = [r.i32()?, r.i32()?, r.i32()?, r.i32()?];
                    if b[0] != b[2] && b[1] != b[3] {
                        part = Some(b);
                    }
                }
                1300 if len >= 36 => {
                    let w = r.u32()?;
                    let h = r.u32()?;
                    // (the box's place, the id's place) in the record.
                    let layout = [(16, 32), (18, 34)].into_iter().find(|&(_, at)| {
                        self.reader_at(body, start + at)
                            .u32()
                            .is_some_and(|id| self.vector_patterns.contains_key(&id))
                    });
                    let (box_at, id_at) = layout.unwrap_or((16, 32));
                    let id = self.reader_at(body, start + id_at).u32()?;
                    tile = Some((w, h, id));
                    if part.is_none() {
                        let mut b = self.reader_at(body, start + box_at);
                        let own = [b.i32()?, b.i32()?, b.i32()?, b.i32()?];
                        if own[0] != own[2] && own[1] != own[3] {
                            part = Some(own);
                        }
                    }
                }
                _ => {}
            }
            r.pos = start.checked_add(len)?;
        }
        let ([x0, top, x1, bottom], (w, h, id)) = (part?, tile?);
        let cmx = *self.vector_patterns.get(&id)?;
        let (drawing, _) = crate::cmx::open_bytes(cmx, "pattern").ok()?;
        let page = drawing.pages.first()?;
        // An empty drawing (a version 27 file holds such patterns, with a
        // page of no size): `Fill::None`, told apart from an unreadable
        // pattern (#4306).
        if page.layers.iter().all(|l| l.shapes.is_empty()) {
            return Some(Fill::None);
        }
        let centre = Point::new(page.size.width / 2.0, page.size.height / 2.0);
        let left = centre.x + x0 as f64 * UNIT_MM;
        let right = centre.x + x1 as f64 * UNIT_MM;
        let low = centre.y + bottom as f64 * UNIT_MM;
        let high = centre.y + top as f64 * UNIT_MM;
        let tile = Size::new(w as f64 * UNIT_MM, h as f64 * UNIT_MM);
        if !(right - left > 1e-6 && high - low > 1e-6 && tile.width > 1e-6 && tile.height > 1e-6) {
            return None;
        }
        let to_tile =
            Affine::scale_non_uniform(tile.width / (right - left), tile.height / (high - low))
                * Affine::translate((-left, -low));
        let shapes: Vec<Shape> = page
            .layers
            .iter()
            .flat_map(|l| l.shapes.iter().cloned())
            .map(|mut s| {
                s.transform = to_tile * s.transform;
                s
            })
            .collect();
        if shapes.is_empty() {
            return None;
        }
        Some(Fill::Pattern(tracedraw_core::style::Pattern::Vector {
            shapes,
            tile,
            placement: Default::default(),
        }))
    }

    /// Solid fill body. Before version 13: 2 unknown bytes then a colour. From version 13:
    /// a tag (1300), a length, then a property list of (type u8, len u32,
    /// body) records ending with type 0; type 1 is the colour.
    fn read_solid_fill(&mut self, body: &'a [u8]) -> Option<Fill> {
        let mut r = self.reader(body);
        if self.v < 13 {
            r.skip(2);
            return self.read_color(&mut r).map(Fill::Solid);
        }
        let _since = r.u32()?;
        let _len = r.u32()?;
        let mut color = None;
        // A colour of model 0x15 is a named spot ink (seen in version 27
        // files, with the document palette's spot colours): its process
        // stand-in in BGR and its tint, then, after its Lab colour, a
        // record (0x03) with the ink's name.
        let mut spot_tint = None;
        for _ in 0..64 {
            let Some(ptype) = r.u8() else { break };
            if ptype == 0 {
                break;
            }
            let Some(plen) = r.u32() else { break };
            let plen = plen as usize;
            let start = r.pos;
            if ptype == 0x01 && plen == 12 && color.is_none() {
                let mut cr = self.reader_at(body, start);
                color = self.read_color(&mut cr);
                let model = body.get(start..start + 2).map(|m| u16::from_le_bytes([m[0], m[1]]));
                if model == Some(0x15) {
                    spot_tint = body.get(start + 11).map(|&t| f32::from(t.min(100)) / 100.0);
                }
            } else if ptype == 0x03 && color.is_some() {
                if let (Some(tint), Some(name)) = (spot_tint, utf16_name(body.get(start..start + plen))) {
                    color = color.map(|stand_in| self.named_spot(&name, tint, stand_in));
                }
                break;
            }
            let Some(next) = start.checked_add(plen) else { break };
            r.pos = next;
            if color.is_some() && spot_tint.is_none() {
                break;
            }
        }
        color.map(Fill::Solid)
    }

    /// The spot ink `name` at `tint`, `stand_in` showing it at full
    /// strength: an ink of the drawing's own (`named_spots`), the first
    /// colour met giving its process stand-in.
    fn named_spot(&mut self, name: &str, tint: f32, stand_in: Color) -> Color {
        let i = match self
            .named_spots
            .iter()
            .position(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            Some(i) => i,
            None => {
                let cmyk = match stand_in.convert_to("CMYK") {
                    Color::Cmyk { c, m, y, k } => [c, m, y, k],
                    _ => [0.0, 0.0, 0.0, 1.0],
                };
                self.named_spots.push((name.to_string(), cmyk));
                self.named_spots.len() - 1
            }
        };
        let [c, m, y, k] = self.named_spots[i].1;
        Color::Spot {
            ink: i as u32 + 1,
            tint,
            c,
            m,
            y,
            k,
        }
    }

    /// Fountain fill body, see `docs/cdr-format.md` for the layout.
    fn read_fountain_fill(&mut self, body: &'a [u8]) -> Option<Fill> {
        let v = self.v;
        let mut r = self.reader(body);
        r.skip(if v >= 13 { 8 } else { 2 });
        let ftype = r.u8()?;
        r.skip(if v >= 13 {
            17
        } else if v >= 6 {
            19
        } else {
            11
        });
        let edge = if (6..13).contains(&v) {
            // A 32-bit field whose upper half some writers leave as stray
            // bytes (00 00 98 00, 17 00 ae 02, #6819 #6820): only the
            // lower half holds the pad, so the fills lost half their
            // radius to a solid centre.
            let raw = r.i32()?;
            if (-100..=100).contains(&raw) {
                raw
            } else {
                i32::from(raw as i16)
            }
        } else {
            r.i16()? as i32
        };
        let angle = r.angle()?;
        let cx = r.sint()?;
        let cy = r.sint()?;
        if v >= 6 {
            r.skip(2);
        }
        let _mode = r.uint()?;
        let mid_point = r.u8()?;
        r.skip(1);
        let num_stops = (r.uint()? & 0xffff) as usize;
        if v >= 13 {
            r.skip(3);
        }
        let mut stops = Vec::with_capacity(num_stops.min(64));
        for _ in 0..num_stops.min(64) {
            let color = self.read_color(&mut r)?;
            if v >= 13 {
                // The colour's palette id (property 7, 16 bytes) follows
                // in files of versions 14 and 15 saved by newer releases
                // and in every file from 15; version 13 files and version
                // 14 files of that version's own release have none.
                let id_follows = r.b.get(r.pos) == Some(&7)
                    && r.b.get(r.pos + 1..r.pos + 5) == Some(&[16, 0, 0, 0]);
                if id_follows || v >= 15 {
                    r.skip(21);
                }
                // A colour taken from a colour style names it next
                // (property 0x0a: its length, then a u32 and the name in
                // UTF-16, "ColorStyle6"; version 27, #5506). Read as the
                // stop's position before, it made the stops and every
                // colour after them garbage.
                while r.b.get(r.pos) == Some(&0x0a) {
                    let Some(len) = self.reader_at(r.b, r.pos + 1).u32() else {
                        break;
                    };
                    let len = len as usize;
                    if len > 512 || r.pos + 5 + len > r.b.len() {
                        break;
                    }
                    r.skip(5 + len);
                }
                r.skip(5);
            }
            let pos = (r.uint()? & 0xffff) as f64 / 100.0;
            if v >= 13 {
                r.skip(3);
            }
            stops.push(Stop::new(pos.clamp(0.0, 1.0), color));
        }
        if stops.is_empty() {
            return None;
        }
        if stops.len() == 1 {
            let only = stops[0];
            stops.push(Stop::new(1.0, only.color));
            stops[0].pos = 0.0;
        }
        stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        let kind = match ftype {
            2 => FountainKind::Radial,
            3 => FountainKind::Conical,
            4 => FountainKind::Square,
            _ => FountainKind::Linear,
        };
        // A two-colour linear fill mixes its colours half and half at the
        // mid point (percent of the way from the first, #1257).
        if kind == FountainKind::Linear && num_stops == 2 && (1..=99).contains(&mid_point) {
            if let Some(first) = stops.first_mut() {
                first.mid = f64::from(mid_point) / 100.0;
            }
        }
        let mut offset = Point::new(
            (cx as f64 / 100.0).clamp(-1.0, 1.0),
            (cy as f64 / 100.0).clamp(-1.0, 1.0),
        );
        let mut edge_pad = (edge as f64 / 100.0).clamp(0.0, 0.49);
        // version 16+: four doubles relative to the object (centre x, centre y,
        // width, height) follow when the body is long enough.
        let mut object_handles = None;
        if v >= 16 {
            r.skip(3);
            if kind == FountainKind::Linear {
                object_handles = linear_frame(body.get(r.pos..).unwrap_or(&[]));
            } else if kind == FountainKind::Radial {
                object_handles = radial_frame(body.get(r.pos..).unwrap_or(&[]));
            }
            if r.remaining() >= 32 {
                let (Some(ox), Some(oy), Some(w), Some(h)) = (r.f64(), r.f64(), r.f64(), r.f64())
                else {
                    return None;
                };
                if [ox, oy, w, h].iter().all(|x| x.is_finite()) {
                    if cx == 0 && cy == 0 && (ox != 0.0 || oy != 0.0) {
                        offset = Point::new(ox.clamp(-1.0, 1.0), oy.clamp(-1.0, 1.0));
                    }
                    // A fill narrower than its object leaves a padded edge.
                    let extent = w.min(h);
                    if edge == 0 && extent > 0.0 && extent < 1.0 {
                        edge_pad = ((1.0 - extent) / 2.0).clamp(0.0, 0.49);
                    } else if extent > 1.0 + 1e-9 {
                        self.report
                            .warn("fountain fill larger than its object; drawn at object size");
                    }
                }
            }
        }
        if object_handles.is_some() {
            edge_pad = 0.0;
        }
        let mut fountain = Fountain {
            kind,
            stops,
            angle,
            offset,
            edge_pad,
            handles: object_handles,
            ..Default::default()
        };
        crate::mirror_centred_stops(&mut fountain);
        Some(Fill::Fountain(fountain))
    }

    /// Colour bitmap (9) and texture (11) fill body: the pattern id, tile
    /// width and height, tile offsets or 4 unknown bytes, rcp offset,
    /// flags, 21 (17 from version 13) unknown bytes and the pattern id again
    /// (version 6+), which names a `bmp ` image. From version 13 that
    /// layout is the body of a record tagged 1300 (0x514) with its length,
    /// after other tagged records such as 1600 (0x640): a version 22 file
    /// has a 16-byte 1600 record and a 36-byte 1300 record whose last u32
    /// names the image.
    fn read_image_fill(&mut self, body: &'a [u8], id: u32, ftype: u16) -> Option<Fill> {
        let v = self.v;
        // The layout at `pos`: (image id, tile width, flags). In a record
        // of `len` bytes the image id is its last u32.
        let layout_at = |pos: usize, len: Option<usize>| -> Option<(u32, u32, u32, u8)> {
            let mut r = self.reader_at(body, pos);
            let first = r.uint()?;
            let w = r.uint()?;
            let h = r.uint()?;
            r.skip(4); // tile offsets (before 9) or unknown
            let _rcp = r.u16()?;
            let flags = r.u8()?;
            let image = match len {
                Some(l) => self.reader_at(body, (pos + l).checked_sub(4)?).u32()?,
                None => {
                    r.skip(if v >= 13 { 17 } else { 21 });
                    if v >= 6 {
                        r.u32().unwrap_or(first)
                    } else {
                        first
                    }
                }
            };
            Some((image, w, h, flags))
        };
        let reading = if v >= 13 {
            // Tagged records with their lengths, up to the 1300 one.
            let mut pos = 0;
            let mut tagged = None;
            for _ in 0..64 {
                let mut peek = self.reader_at(body, pos);
                let (Some(tag), Some(len)) = (peek.u32(), peek.u32()) else {
                    break;
                };
                let len = len as usize;
                if len > peek.remaining() || !(tag == 0x640 || tag == 0x514) {
                    break;
                }
                if tag == 0x514 {
                    tagged = layout_at(pos + 8, Some(len));
                    break;
                }
                pos += 8 + len;
            }
            // The public notes' reading: a 0x640 word followed by 0x640
            // bytes, or a bare 0x514 word, before the layout.
            let mut pos = 0;
            for _ in 0..64 {
                match self.reader_at(body, pos).u32() {
                    Some(0x640) => pos += 4 + 0x640,
                    Some(0x514) => pos += 4,
                    _ => break,
                }
            }
            let bare = layout_at(pos, None);
            match tagged {
                Some(t) if self.bitmaps.contains_key(&t.0) => Some(t),
                _ => bare.or(tagged),
            }
        } else {
            layout_at(2, None)
        };
        let (pattern_id, w, h, flags) = reading?;
        let relative = flags & 0x04 != 0 && v < 9;
        let unit = if v < 6 { UNIT16_MM } else { UNIT_MM };
        let mut size_mm = if relative { 10.0 } else { w as f64 * unit };
        if !(0.01..10_000.0).contains(&size_mm) {
            size_mm = 10.0;
        }
        let Some(bm) = self.bitmaps.get(&pattern_id) else {
            if ftype == 11 {
                self.report.warn(format!(
                    "texture fill {id} has no bitmap {pattern_id}; a built-in texture is used"
                ));
                return Some(Fill::Texture(Texture {
                    kind: TextureKind::Clouds,
                    color_a: Color::rgb8(200, 200, 200),
                    color_b: Color::rgb8(90, 90, 90),
                    scale: size_mm,
                    seed: pattern_id,
                }));
            }
            self.report.warn(format!(
                "bitmap fill {id} refers to unknown image {pattern_id}; no fill"
            ));
            return None;
        };
        if ftype == 11 {
            self.report.warn(format!(
                "texture fill {id} drawn from its stored bitmap, not regenerated"
            ));
        }
        // The tile's height (#5481): a tile stretched away from the
        // picture's own proportions keeps the file's height.
        let mut placement = tracedraw_core::style::PatternPlacement::default();
        let height_mm = h as f64 * unit;
        if !relative && v >= 6 && (0.01..10_000.0).contains(&height_mm) && bm.width_px > 0 {
            let natural = size_mm * bm.height_px as f64 / bm.width_px as f64;
            if (height_mm - natural).abs() > natural * 0.005 {
                placement.size = Some(Size::new(size_mm, height_mm));
            }
        }
        Some(Fill::Pattern(Pattern::Bitmap {
            png: bm.png.clone(),
            width_px: bm.width_px,
            height_px: bm.height_px,
            size_mm,
            placement,
        }))
    }

    /// Two-colour pattern fill body. The 1-bit tile comes from a `bmpf`
    /// chunk with the same pattern id; without it a placeholder tile is used.
    fn read_pattern_fill(&mut self, body: &'a [u8], id: u32) -> Option<Fill> {
        let v = self.v;
        let mut r = self.reader(body);
        r.skip(if v >= 13 { 8 } else { 2 });
        let pattern_id = r.u32()?;
        let w = r.sint()?;
        let _h = r.sint()?;
        // Tile offsets (before 9) or 4 unknown bytes.
        r.skip(4);
        let _rcp = r.u16()?;
        let flags = r.u8()?;
        r.skip(if v >= 13 { 6 } else { 1 });
        let front = self.read_color(&mut r)?;
        r.skip(if v >= 16 {
            31
        } else if v >= 13 {
            10
        } else {
            0
        });
        let back = self.read_color(&mut r)?;
        let relative = flags & 0x04 != 0 && v < 9;
        let size_mm = if relative {
            10.0
        } else {
            let unit = if v < 6 { UNIT16_MM } else { UNIT_MM };
            (w as f64 * unit).abs()
        };
        let size_mm = if size_mm > 0.01 { size_mm } else { 10.0 };
        // With the tile bitmap at hand, paint it in the two colours.
        if let Some(tile) = self.pattern_tiles.get(&pattern_id) {
            let f = front.to_rgb8();
            let b = back.to_rgb8();
            let mut rgba = Vec::with_capacity(tile.front.len() * 4);
            for &on in &tile.front {
                let c = if on { f } else { b };
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            return Some(Fill::Pattern(Pattern::Bitmap {
                png: encode_png(tile.width, tile.height, &rgba).into(),
                width_px: tile.width,
                height_px: tile.height,
                size_mm,
                placement: Default::default(),
            }));
        }
        self.report.warn(format!(
            "pattern {pattern_id} of fill {id} drawn with a placeholder tile"
        ));
        Some(Fill::Pattern(Pattern::TwoColor {
            tile: PatternTile::Checker,
            front,
            back,
            size_mm,
            placement: Default::default(),
        }))
    }

    /// `bmpf`: the 1-bit tile of a two-colour pattern. Layout assumed (not
    /// in the public spec): pattern id u32, then a device-independent
    /// bitmap: a 40-byte info header (size 40, width, height, planes 1,
    /// bits 1), two palette entries and 1-bit rows padded to 4 bytes,
    /// bottom-up. The header is searched for in the first 64 bytes and
    /// validated; anything else is skipped with a warning.
    fn read_pattern_tile(&mut self, c: &Chunk) {
        let d = self.data(c);
        let mut r = self.reader(d);
        let Some(pattern_id) = r.u32() else { return };
        let mut header = None;
        for off in (4..d.len().min(68)).step_by(4) {
            let mut h = Reader::new(d, false);
            h.pos = off;
            if h.u32() == Some(40) {
                let (Some(w), Some(hgt), Some(planes), Some(bpp)) =
                    (h.i32(), h.i32(), h.u16(), h.u16())
                else {
                    break;
                };
                if planes == 1
                    && bpp == 1
                    && (1..=4096).contains(&w)
                    && (1..=4096).contains(&hgt.abs())
                {
                    header = Some((off, w as u32, hgt));
                    break;
                }
            }
        }
        let Some((off, width, height_raw)) = header else {
            self.report.warn(format!(
                "pattern tile {pattern_id}: no 1-bit bitmap header; placeholder used"
            ));
            return;
        };
        let top_down = height_raw < 0;
        let height = height_raw.unsigned_abs();
        // Palette: two BGRx entries right after the header. Black (or the
        // darker entry) is the front colour.
        let pal = off + 40;
        let lum = |i: usize| -> u32 {
            let p = d.get(pal + i * 4..pal + i * 4 + 3).unwrap_or(&[0, 0, 0]);
            p[0] as u32 + p[1] as u32 + p[2] as u32
        };
        let zero_is_front = lum(0) <= lum(1);
        let pixels_start = pal + 8;
        let Some(pixels) = d.get(pixels_start..) else {
            return;
        };
        // Rows pad to 4 bytes; version 3 tiles pad them to 2 (a 16 x 16
        // tile in 32 bytes).
        let stride =
            if self.v < 4 && pixels.len() < (width as usize).div_ceil(32) * 4 * height as usize {
                (width as usize).div_ceil(16) * 2
            } else {
                (width as usize).div_ceil(32) * 4
            };
        if pixels.len() < stride * height as usize {
            self.report.warn(format!(
                "pattern tile {pattern_id}: {} pixel bytes, {} expected; placeholder used",
                pixels.len(),
                stride * height as usize
            ));
            return;
        }
        let mut front = Vec::with_capacity((width * height) as usize);
        for row in 0..height as usize {
            let src_row = if top_down {
                row
            } else {
                height as usize - 1 - row
            };
            let src = &pixels[src_row * stride..][..stride];
            for x in 0..width as usize {
                let bit = (src[x / 8] >> (7 - (x % 8))) & 1;
                front.push((bit == 0) == zero_is_front);
            }
        }
        self.pattern_tiles.insert(
            pattern_id,
            PatternBits {
                width,
                height,
                front,
            },
        );
    }

    /// `arrw`: an arrowhead definition, seen in version 11 and 12 files:
    /// id u32, 4 bytes, the point count u16 at byte 8, 4 bytes, the node
    /// types, one byte, then the points (i32 pairs) and one spare byte.
    /// The outline is classified into one of our presets by its shape.
    fn read_arrowhead(&mut self, c: &Chunk) {
        let d = self.data(c);
        if self.v < 5 {
            return self.read_arrowhead_v3(d);
        }
        let mut r = self.reader(d);
        let Some(id) = r.u32() else { return };
        let n = self.reader_at(d, 8).u16().map_or(0, usize::from);
        if n == 0 || 15 + 9 * n > d.len() {
            self.report.warn(format!(
                "arrowhead {id}: unreadable outline; drawn without arrowhead"
            ));
            return;
        }
        let Some(types) = d.get(14..14 + n).map(<[u8]>::to_vec) else {
            return;
        };
        let mut r = self.reader_at(d, 15 + n);
        let mut pts = Vec::with_capacity(n);
        for _ in 0..n {
            let (Some(x), Some(y)) = (r.i32(), r.i32()) else {
                return;
            };
            pts.push(Point::new(f64::from(x), f64::from(y)));
        }
        self.add_placed_arrowhead(id, &pts, &types);
    }

    /// `arrw` of versions 3 and 4: the id (u32; version 4 a u16 and the
    /// u16 10), a u16, the point count (u16 at 6), where the points start
    /// (u16 at 8, counted from byte 6), the node types at 10 (at 12 when
    /// the u16 at 10 is 1) and the points as i16 pairs. Seen in one drawing
    /// saved in both versions; the outlines refer to these ids.
    fn read_arrowhead_v3(&mut self, d: &'a [u8]) {
        let id = if self.v >= 4 {
            self.reader_at(d, 0).u16().map(u32::from)
        } else {
            self.reader_at(d, 0).u32()
        };
        let Some(id) = id else { return };
        let n = self.reader_at(d, 6).u16().map_or(0, usize::from);
        let points_at = 6 + self.reader_at(d, 8).u16().map_or(0, usize::from);
        let types_at = if self.reader_at(d, 10).u16() == Some(1) {
            12
        } else {
            10
        };
        if n == 0 || types_at + n > points_at || points_at + 4 * n > d.len() {
            self.report.warn(format!(
                "arrowhead {id}: unreadable outline; drawn without arrowhead"
            ));
            return;
        }
        let Some(types) = d.get(types_at..types_at + n).map(<[u8]>::to_vec) else {
            return;
        };
        let mut r = self.reader_at(d, points_at);
        let mut pts = Vec::with_capacity(n);
        for _ in 0..n {
            let (Some(x), Some(y)) = (r.i16(), r.i16()) else {
                return;
            };
            pts.push(Point::new(f64::from(x), f64::from(y)));
        }
        self.add_arrowhead(id, &pts, &types);
    }

    /// `arrx` (in the `arrt` list of newer files): an arrowhead definition.
    /// Layout from one sample file (assumed beyond it): id u32, then at
    /// byte 268 a u16 point count, 4 bytes, the node types and the points
    /// (i32 pairs).
    fn read_arrowhead_x(&mut self, c: &Chunk) {
        let d = self.data(c);
        let mut r = self.reader(d);
        let Some(id) = r.u32() else { return };
        let mut r = self.reader_at(d, ARRX_COUNT_AT);
        let n = r.u16().map_or(0, usize::from);
        if n == 0 || ARRX_COUNT_AT + 6 + 9 * n > d.len() {
            self.report.warn(format!(
                "arrowhead {id}: unreadable outline; drawn without arrowhead"
            ));
            return;
        }
        r.skip(4);
        let mut types = Vec::with_capacity(n);
        for _ in 0..n {
            let Some(t) = r.u8() else { return };
            types.push(t);
        }
        let mut pts = Vec::with_capacity(n);
        for _ in 0..n {
            let (Some(x), Some(y)) = (r.i32(), r.i32()) else {
                return;
            };
            pts.push(Point::new(f64::from(x), f64::from(y)));
        }
        self.add_placed_arrowhead(id, &pts, &types);
    }

    /// An arrowhead outline in head units (versions 5 and later, `arrw`
    /// and `arrx`): 127 000 to one outline width, the line's end at the
    /// origin, the line coming in from -x. Kept as the file draws it, its
    /// shape, size and place, open parts stroked one outline width wide,
    /// as the exchange format's heads are; it was sorted into one of our
    /// presets, redrawn at our size (#3436).
    fn add_placed_arrowhead(&mut self, id: u32, pts: &[Point], types: &[u8]) {
        let units = crate::cmx::HEAD_UNITS_PER_WIDTH;
        let (path, _) = build_path(pts, types);
        let shape = crate::cmx::stroke_open_subpaths(&path, units);
        let head = Arrowhead::from_placed_path(&shape, format!("Arrowhead {id}"), units);
        if head == Arrowhead::None {
            self.report.warn(format!(
                "arrowhead {id}: unreadable outline; drawn without arrowhead"
            ));
        }
        self.arrows.insert(id, head);
    }

    /// Classifies an arrowhead outline of versions 3 and 4 (whose head
    /// units are not known) into a preset, or keeps it as a custom head.
    fn add_arrowhead(&mut self, id: u32, pts: &[Point], types: &[u8]) {
        let (path, _) = build_path(pts, types);
        let mut head = classify_arrowhead(&path, pts, types);
        if head == Arrowhead::None {
            // Not one of our presets: keep the outline itself as a custom
            // arrowhead (assumed: the file draws the tip towards +x on a
            // line running left to right, like our custom heads).
            let unit = if self.v16() { UNIT16_MM } else { UNIT_MM };
            let mm = Affine::scale(unit) * path;
            head = Arrowhead::from_shape_path(&mm, format!("Arrowhead {id}"));
            if head == Arrowhead::None {
                self.report.warn(format!(
                    "arrowhead {id}: unreadable outline; drawn without arrowhead"
                ));
            }
        }
        self.arrows.insert(id, head);
    }

    /// `font`: id, family name and character set.
    fn read_font(&mut self, c: &Chunk) {
        let d = self.data(c);
        if let Some(f) = text::read_font(d, self.v) {
            self.fonts.insert(f.id, f);
        }
    }

    /// The non-Latin character set most fonts use (Latin, 0, when none
    /// does): the code page names were most likely typed in.
    fn common_charset(&self) -> u8 {
        let mut counts: HashMap<u8, usize> = HashMap::new();
        for f in self.fonts.values() {
            if f.charset != 2 && text::is_non_latin_charset(f.charset) {
                *counts.entry(f.charset).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .max_by_key(|(cs, n)| (*n, std::cmp::Reverse(*cs)))
            .map_or(0, |(cs, _)| cs)
    }

    /// A layer or object name: UTF-16LE from version 12, before that
    /// single-byte (or double-byte) text in the code page of the fonts.
    fn read_name(&self, b: &[u8]) -> String {
        if self.v >= 12 {
            text::decode_utf16le(b)
        } else {
            text::decode_charset(b, self.name_charset)
        }
    }

    /// The text of a run with its style resolved: before version 12 its
    /// bytes in the code page of its character set, the style's or else its
    /// font's (a non-Latin set wins: a Latin one tells nothing), unless
    /// the run is Latin text in a font of another script
    /// ([`text::decode_run`]).
    fn run_text(&self, run: &text::TextRun, style: &text::RunStyle) -> String {
        let Some(raw) = &run.raw else {
            return run.text.clone();
        };
        let font = style
            .font_id
            .and_then(|id| self.fonts.get(&id))
            .map(|f| f.charset);
        let charset = [style.charset, font]
            .into_iter()
            .flatten()
            .find(|cs| text::is_non_latin_charset(*cs));
        match charset {
            Some(cs) => text::decode_run(raw, cs),
            None => run.text.clone(),
        }
    }

    /// `stlt`: style records (default font, size, fill, alignment).
    fn read_styles(&mut self, c: &Chunk) {
        if self.v < 7 {
            // Before 7 the chunk is a list of sub-chunks the spec does not type.
            return;
        }
        let d = self.data(c);
        let mut warnings = Vec::new();
        let recs = text::read_stlt(d, self.v, &mut |w| warnings.push(w));
        for w in warnings {
            self.report.warn(w);
        }
        for (id, rec) in recs {
            log::debug!(
                "style {id}: parent {} font {:?} size {:?} align {:?} fill {:?}",
                rec.parent,
                rec.style.font_id,
                rec.style.size_pt,
                rec.style.align,
                rec.style.fill_id
            );
            self.styles.insert(id, rec);
        }
    }

    /// The fill and outline new graphics get, from the file's default
    /// graphic style: the first style of fill and outline alone with no
    /// parent (#6296: a .cdr opened with the built-in defaults whatever
    /// it held). `None` when there is no such style, when its fill or
    /// outline is not in the file, when it holds neither a fill nor an
    /// outline (files written before kept none), or when it holds the
    /// built-in defaults (which then stay as they are, following the
    /// drawing's colour mode).
    fn default_graphic(&self) -> Option<tracedraw_core::document::DefaultProperties> {
        let (_, rec) = self
            .styles
            .iter()
            .filter(|(_, r)| r.sections == 1 && r.parent == 0)
            .min_by_key(|(id, _)| **id)?;
        let fill = self.fills.get(&rec.style.fill_id?)?.fill.clone();
        let stroke = self.outlines.get(&rec.style.outl_id?)?.stroke.clone();
        // No fill and no outline is what files written before kept
        // (#6296), whatever their defaults were.
        if matches!(fill, Fill::None) && stroke.is_none() {
            return None;
        }
        let read = tracedraw_core::document::DefaultProperties {
            fill: fill.clone(),
            stroke: stroke.clone(),
            follow: None,
        };
        if crate::write::built_in_graphic_defaults(&read) {
            return None;
        }
        Some(tracedraw_core::document::DefaultProperties {
            fill,
            stroke,
            // The colours as the file gives them, not turned to the
            // drawing's black.
            follow: Some(tracedraw_core::document::FollowBlack::default()),
        })
    }

    /// Properties of a style and its ancestors, nearest first.
    fn style_defaults(&self, style_id: u32) -> RunStyle {
        let mut out = RunStyle::default();
        let mut id = style_id;
        for _ in 0..16 {
            let Some(rec) = self.styles.get(&id) else {
                break;
            };
            out = out.over(&rec.style);
            if rec.parent == id || rec.parent == 0 {
                break;
            }
            id = rec.parent;
        }
        out
    }

    /// Resolve a run's properties into a span.
    fn make_span(&mut self, text: String, style: &RunStyle, object_fill: &Fill) -> TextSpan {
        let family = style
            .family
            .clone()
            .or_else(|| {
                style
                    .font_id
                    .and_then(|id| self.fonts.get(&id).map(|f| f.name.clone()))
            })
            .unwrap_or_else(|| {
                if let Some(id) = style.font_id {
                    self.report.warn(format!(
                        "font id {id} not in the font table; default family used"
                    ));
                }
                DEFAULT_FAMILY.to_string()
            });
        let size_pt = style
            .size_pt
            .filter(|s| s.is_finite() && *s > 0.0 && *s < 10_000.0)
            .unwrap_or(DEFAULT_SIZE_PT);
        let mut span = TextSpan::new(text, family, size_pt);
        let mut weight = None;
        if let Some(f) = style.flags {
            span.bold = f.bold();
            span.italic = f.italic();
            span.underline = f.underline().into();
            span.strikethrough = f.strikethrough().into();
            weight = f.weight();
        }
        if let Some(b) = style.bold {
            span.bold = b;
            weight = style.weight;
        }
        name_weight(&mut span, weight);
        if let Some(i) = style.italic {
            span.italic = i;
        }
        if let Some(u) = style.underline {
            span.underline = u;
        }
        if let Some(t) = style.strikethrough {
            span.strikethrough = t;
        }
        if let Some(p) = style.position {
            span.position = p;
        }
        // The letters' case and capitals features (#5578): all capitals
        // are drawn so; small capitals and the others go to the font's
        // OpenType forms.
        if style.caps == Some(2) {
            span.all_caps = true;
        }
        if let Some(tags) = &style.caps_features {
            for tag in tags {
                span.set_feature(tag, Some(true));
            }
        }
        // A variable font's axes set on the text (#6364).
        for (tag, value) in style.font_axes.iter().flatten() {
            span.set_variation(tag, Some(*value));
        }
        // Range kerning (#5578), kept as a fraction of the space, the
        // span's as a share of the em: the space of the common sans faces
        // is 0.278 em wide.
        if let Some(k) = style.range_kern.filter(|k| k.is_finite()) {
            span.tracking_pct = (k * SPACE_EM * 100.0).clamp(-100.0, 1000.0);
        }
        if let Some(c) = style.char_shift {
            span.angle_deg = c.angle_deg;
            span.offset_x_pct = c.x_pct;
            span.baseline_shift_pt = c.y_pct / 100.0 * size_pt;
        }
        // The characters' own outline (version 16+ style strings,
        // #4055); width 0 leaves the object's outline on them.
        if let Some(Some(st)) = &style.outline {
            span.outline = Some(st.clone());
        }
        if let Some(inline) = style.fill_color {
            // Version 16+ files describe the run's colour inline.
            let fill = inline.map(Fill::Solid).unwrap_or(Fill::None);
            if fill != *object_fill {
                span.fill = Some(fill);
            }
        } else if let Some(fid) = style.fill_id {
            match self.fills.get(&fid) {
                Some(f) if f.fill != *object_fill => span.fill = Some(f.fill.clone()),
                Some(_) => {}
                None => self
                    .report
                    .warn(format!("text run refers to unknown fill {fid}")),
            }
        }
        span
    }

    /// Text object (artistic 0x04 or paragraph 0x06): geometry from the
    /// coordinates argument, content from the `txsm` chunk inside the
    /// object's list (assumed placement), defaults from the `stlt` style.
    #[allow(clippy::too_many_arguments)]
    fn build_text(
        &mut self,
        kind_code: u32,
        d: &'a [u8],
        coords: Option<Arg>,
        oc: &Chunk,
        style_id: Option<u32>,
        object_fill: &Fill,
        hints: FrameHints,
    ) -> Option<ShapeKind> {
        let mut origin = Point::ZERO;
        let mut frame: Option<Size> = None;
        if let Some(a) = coords {
            let data = d.get(..a.end)?;
            let mut r = self.reader_at(data, a.off);
            if kind_code == OBJ_PARAGRAPH_TEXT {
                r.skip(4);
                let w = r.coord()?;
                let h = r.coord()?;
                if w.is_finite() && h.is_finite() && w.abs() > 1e-6 && h.abs() > 1e-6 {
                    // The frame hangs from (0, 0), its top left (seen in a
                    // version 22 file: the transform moves (0, 0) to the
                    // top left of the object's box).
                    frame = Some(Size::new(w.abs(), h.abs()));
                    origin = Point::new(0.0, -h.abs());
                }
            }
            // Artistic text starts at the origin and the transform places
            // it. Before version 16 the argument holds record ids, not a
            // place (files of versions 7 to 12; in 13 to 15 (0, 0) or
            // (0, a record id), read as a point 9 to 40 m away). From 16
            // it holds a point a few hundredths of a millimetre from
            // (0, 0), growing by 0.0002 mm from one object to the next,
            // that the program which writes the files does not draw the
            // text at: its 108 texts of a version 18 file sit where its
            // transform alone puts them, and taken as a place they rose
            // by up to 0.046 mm and were saved there (#2359).
        }
        let mut txsm = None;
        oc.walk(&mut |c, _| {
            if txsm.is_none() && c.is(b"txsm") {
                txsm = Some(c);
            }
        });
        let frame_number = (kind_code == OBJ_PARAGRAPH_TEXT)
            .then(|| {
                oc.children
                    .iter()
                    .find(|k| k.is(b"spnd"))
                    .and_then(|k| self.reader(self.data(k)).u32())
            })
            .flatten();
        self.pending_frame_number = frame_number;
        let Some(tc) = txsm else {
            // A frame the text of another frame continues in keeps no text
            // record: it opens empty, and the text flows into it once the
            // frames are linked (#4104, #2018). So does a paragraph frame
            // left empty (#4330): an empty text box, not an object that
            // could not be read.
            if kind_code == OBJ_PARAGRAPH_TEXT {
                if frame.is_none() {
                    if let Some((o, size)) = self.frame_from_hints(&hints) {
                        origin = o;
                        frame = Some(size);
                    }
                }
                if let Some((t, o, s)) =
                    frame.and_then(|f| unscaled_frame(hints.transform, origin, f))
                {
                    origin = o;
                    frame = Some(s);
                    self.pending_text_transform = Some(t);
                }
                if frame.is_some() {
                    return Some(ShapeKind::Text {
                        spans: Vec::new(),
                        origin,
                        frame,
                        align: TextAlign::Left,
                        para: ParagraphStyle::default(),
                        on_path: None,
                    });
                }
            }
            // Text with no text record holds no letters: it draws
            // nothing, and nothing of the drawing is lost (#4330).
            log::debug!("text object without a txsm chunk: no text, draws nothing");
            self.last_drew_nothing = true;
            return None;
        };
        let td = self.data(tc);
        let mut warnings = Vec::new();
        let parsed = text::read_txsm(td, self.v, self.name_charset, &mut |w| warnings.push(w));
        for w in warnings {
            self.report.warn(w);
        }
        let parsed = parsed?;
        if let (Some(head), true) = (frame_number, parsed.frame_ids.len() > 1) {
            for (place, n) in parsed.frame_ids.iter().enumerate() {
                self.text_chains.insert(*n, (head, place));
                // Each frame keeps columns of its own, listed with it in
                // the record of the frame the text starts in; the frames
                // it ran on into opened with one column each (#6639).
                if let Some(c) = parsed
                    .frame_styles
                    .get(place)
                    .and_then(|s| s.as_deref())
                    .and_then(text::frame_columns)
                {
                    self.chain_columns.insert(*n, c);
                }
            }
        }
        self.pending_on_path = parsed.on_path.then_some(OnPathText {
            settings: parsed.path_settings,
            page_box: None,
        });
        // Artistic text (type 0x04) keeps its first baseline at the origin
        // even when its text record has the frame layout (version 21; the
        // object's box is then the box of its letters).
        if frame.is_none() && kind_code == OBJ_PARAGRAPH_TEXT {
            // Version 16+: the frame is the object's box in its own space,
            // its width the columns of the object's style.
            match self.frame_from_hints(&hints) {
                Some((o, size)) => {
                    origin = o;
                    frame = Some(size);
                }
                // A frame without readable size: lay the text out unframed.
                None => self
                    .report
                    .warn("paragraph text without a readable frame; treated as artistic text"),
            }
        }
        // Paragraph text keeps its letters' size when its frame is scaled:
        // the frame takes the transform's scale and the text is laid out
        // in it unscaled (a version 22 file's export draws text at its
        // point size in frames scaled to 39 % and 72 % of their height).
        if kind_code == OBJ_PARAGRAPH_TEXT {
            if let Some((t, o, s)) = frame.and_then(|f| unscaled_frame(hints.transform, origin, f))
            {
                origin = o;
                frame = Some(s);
                self.pending_text_transform = Some(t);
            }
        }
        // The object's own style string (version 16+: its paragraph
        // alignment, spacing and character settings), over the style
        // table's entry.
        let table_style = style_id
            .map(|id| self.style_defaults(id))
            .unwrap_or_default();
        let object_style = match hints.style {
            Some(st) => text::parse_style_string(st).over(&table_style),
            None => table_style,
        };
        let mut spans: Vec<TextSpan> = Vec::new();
        let mut align: Option<u32> = object_style.align;
        let mut para_fmt = ParagraphStyle {
            leading_without_gap: true,
            ..ParagraphStyle::default()
        };
        // Each paragraph's own alignment (its style string from version
        // 16, its style table entry before) and spacing, with where it
        // starts in the text.
        let mut own: Vec<(usize, Option<u32>, ParagraphStyle)> = Vec::new();
        let mut chars = 0usize;
        let n = parsed.paragraphs.len();
        for (i, para) in parsed.paragraphs.iter().enumerate() {
            let para_style = if para.style_id != 0 {
                self.style_defaults(para.style_id).over(&object_style)
            } else {
                object_style.clone()
            };
            let base = para.base.over(&para_style);
            if align.is_none() {
                align = base.align;
            }
            let own_align = para.base.align.or(if para.style_id != 0 {
                self.style_defaults(para.style_id).align
            } else {
                None
            });
            let mut fmt = paragraph_spacing(&base, &para_fmt);
            // Character and word spacing given on the paragraph's first
            // run rather than on the paragraph (they are paragraph
            // settings in CorelDRAW).
            if let Some(first) = para.runs.first().map(|r| r.style.over(&base)) {
                if base.char_spacing.is_none() {
                    if let Some(cs) = first.char_spacing {
                        fmt.char_spacing_pct = (cs * 100.0).clamp(-100.0, 2000.0);
                    }
                }
                if base.word_spacing.is_none() {
                    if let Some(ws) = first.word_spacing {
                        fmt.word_spacing_pct = (ws * 100.0).clamp(0.0, 2000.0);
                    }
                }
            }
            if i == 0 {
                // The first paragraph sets the object's formatting.
                para_fmt = fmt.clone();
            }
            own.push((chars, own_align, fmt));
            for (k, run) in para.runs.iter().enumerate() {
                let style = run.style.over(&base);
                let raw = self.run_text(run, &style);
                // A carriage return inside a paragraph of paragraph text
                // (version 16+, whose paragraphs are records of their
                // own) is the line break inside the paragraph
                // (Shift+Enter): the lines of a verse kept together, the
                // space between paragraphs only after the verse (#4162).
                let raw = if kind_code == OBJ_PARAGRAPH_TEXT && self.v >= 16 {
                    text::soft_line_breaks(&raw)
                } else {
                    raw
                };
                let mut text = text::line_breaks(&raw);
                if i + 1 < n && k + 1 == para.runs.len() {
                    text.push('\n');
                }
                chars += text.chars().count();
                // East Asian letters take the style's East Asian font
                // when it is another one (a version 14 file sets its
                // Chinese titles in a 54 pt script font with Arial at
                // 12 pt in the Latin slot, #955).
                // Arabic, Persian and Hebrew letters take its right-to-left
                // font the same way (#2886).
                let asian = style.asian.as_ref().is_some_and(|a| a.differs_from(&style));
                let rtl = style.rtl.as_ref().is_some_and(|a| a.differs_from(&style));
                let pieces = if asian || rtl {
                    text::split_scripts(&text, asian, rtl)
                } else {
                    vec![(text, text::Script::Latin)]
                };
                for (piece, script) in pieces {
                    let span = match script {
                        text::Script::EastAsian => {
                            self.make_span(piece, &style.for_east_asian(), object_fill)
                        }
                        text::Script::Rtl => self.make_span(piece, &style.for_rtl(), object_fill),
                        text::Script::Latin => self.make_span(piece, &style, object_fill),
                    };
                    match spans.last_mut() {
                        Some(last)
                            if last.font_family == span.font_family
                                && last.size_pt == span.size_pt
                                && last.bold == span.bold
                                && last.italic == span.italic
                                && last.underline == span.underline
                                && last.strikethrough == span.strikethrough
                                && last.fill == span.fill
                                && last.outline == span.outline
                                && last.angle_deg == span.angle_deg
                                && last.offset_x_pct == span.offset_x_pct
                                && last.baseline_shift_pt == span.baseline_shift_pt
                                && last.position == span.position
                                && last.all_caps == span.all_caps
                                && last.features == span.features
                                && last.tracking_pct == span.tracking_pct =>
                        {
                            last.text.push_str(&span.text)
                        }
                        _ => spans.push(span),
                    }
                }
            }
        }
        // Artistic text whose first lines are empty shows its first line
        // with letters at its origin, its box that line's alone (#3215: a
        // version 14 title starting with a paragraph break, which the
        // same drawing saved as version 13 holds as curves on that
        // baseline): the empty lines are dropped rather than pushing the
        // letters down a line each.
        if frame.is_none() && kind_code == OBJ_ARTISTIC_TEXT {
            let lead = text::leading_breaks(&spans);
            if lead > 0 && lead < spans.iter().map(|s| s.text.chars().count()).sum::<usize>() {
                text::drop_leading_chars(&mut spans, lead);
                // Paragraphs that started among the dropped lines start at
                // the text's start; the last of them is the one shown.
                let first = own
                    .iter()
                    .rposition(|(start, _, _)| *start <= lead)
                    .unwrap_or(0);
                own.drain(..first);
                for (start, _, _) in own.iter_mut() {
                    *start = start.saturating_sub(lead);
                }
                if let Some((_, _, fmt)) = own.first() {
                    para_fmt = fmt.clone();
                }
            }
        }
        if spans.is_empty() {
            // An empty text box (#4330): a paragraph frame opens as an
            // empty frame to type in; artistic text with no letters draws
            // nothing. Neither is an object that could not be read.
            if kind_code == OBJ_PARAGRAPH_TEXT && frame.is_some() {
                return Some(ShapeKind::Text {
                    spans: Vec::new(),
                    origin,
                    frame,
                    align: TextAlign::Left,
                    para: ParagraphStyle::default(),
                    on_path: None,
                });
            }
            log::debug!("text object with no content: draws nothing");
            self.last_drew_nothing = true;
            return None;
        }
        // 0 none, 1 left, 2 centre, 3 right, 4 full and 5 forced justify
        // (a centred version 12 paragraph stores 2).
        let code = |a: u32| match a {
            2 => TextAlign::Center,
            3 => TextAlign::Right,
            4 => TextAlign::Justify,
            5 => TextAlign::ForceJustify,
            _ => TextAlign::Left,
        };
        let align = code(align.unwrap_or(0));
        let mut kind = ShapeKind::Text {
            spans,
            origin,
            frame,
            align,
            para: para_fmt.clone(),
            on_path: None,
        };
        // Paragraphs formatted apart from one another keep their own
        // alignment and spacing; text whose paragraphs all agree keeps the
        // object's, as before.
        let aligns_differ = own.windows(2).any(|w| w[0].1 != w[1].1);
        let spacing_differs = own.iter().any(|(_, _, f)| *f != para_fmt);
        if aligns_differ || spacing_differs {
            for (start, own_align, fmt) in &own {
                let a = match own_align {
                    Some(a) if aligns_differ => code(*a),
                    _ => align,
                };
                let target = tracedraw_core::ParagraphFormat::of(a, fmt);
                tracedraw_core::paragraphs::edit_paragraph_formats(
                    &mut kind,
                    Some((*start, *start)),
                    |f| *f = target.clone(),
                );
            }
        }
        // A frame of several columns (its record's settings, version 16+,
        // or its frame block before).
        if kind_code == OBJ_PARAGRAPH_TEXT {
            let columns = parsed
                .frame_style
                .as_deref()
                .and_then(text::frame_columns)
                .or(parsed.columns);
            if let (Some((n, gap)), ShapeKind::Text { para, .. }) = (columns, &mut kind) {
                para.columns = n;
                para.gutter = gap * 25.4 / 254000.0;
            }
            // Where the lines sit in the frame from top to bottom (#5423).
            // The lines spread over the frame's height (3) have no
            // setting of their own here and stay at the top.
            let valign = parsed
                .frame_style
                .as_deref()
                .and_then(text::frame_v_justify)
                .map(|v| match v {
                    1 => tracedraw_core::VerticalAlign::Center,
                    2 => tracedraw_core::VerticalAlign::Bottom,
                    _ => tracedraw_core::VerticalAlign::Top,
                });
            if let (Some(va), ShapeKind::Text { para, .. }) = (valign, &mut kind) {
                para.vertical_align = va;
            }
        }
        Some(kind)
    }

    /// `outl`: outline definition, see `docs/cdr-format.md` for the layout.
    fn read_outline(&mut self, c: &Chunk) {
        let d = self.data(c);
        let mut r = self.reader(d);
        let Some(id) = r.u32() else { return };
        let v = self.v;
        if v >= 13 {
            // version 13+: tagged records (id u32, len u32, body) until id 1,
            // whose body is the outline proper.
            let mut found = false;
            for _ in 0..64 {
                let (Some(tag), Some(len)) = (r.u32(), r.u32()) else {
                    break;
                };
                if tag == 1 {
                    found = true;
                    break;
                }
                r.skip(len as usize);
            }
            if !found {
                self.report
                    .warn(format!("outline {id}: no record of type 1; skipped"));
                return;
            }
        }
        let Some(line_type) = r.u16() else { return };
        let caps = r.u16().unwrap_or(0);
        let join = r.u16().unwrap_or(0);
        if (6..13).contains(&v) {
            r.skip(2);
        }
        let width = r.coord().unwrap_or(0.0);
        let stretch = r.u16().unwrap_or(100);
        // Versions 6 to 12 put two unknown bytes before the nib angle and
        // four before the outline's matrix (six doubles); from version 13
        // the angle follows the stretch and the matrix the angle (files of
        // versions 14 to 22 have the matrix's 1.0 entries there).
        if (6..13).contains(&v) {
            r.skip(2);
        }
        let nib_angle = r.angle().unwrap_or(0.0);
        r.skip(if v >= 13 {
            48
        } else if v >= 6 {
            52
        } else {
            0
        });
        let color = self.read_color(&mut r);
        r.skip(if v < 6 { 10 } else { 16 });
        let mut dash = Vec::new();
        let mut markers = (0u32, 0u32);
        if let Some(n) = r.u16() {
            let dashes_at = r.pos;
            let n = (n as usize).min(r.remaining() / 2).min(64);
            for _ in 0..n {
                if let Some(x) = r.u16() {
                    dash.push(x as f64);
                }
            }
            // The marker ids follow a fixed dash area: 22 bytes after the
            // first dash in the untagged records before version 13 (files
            // of versions 11 and 12), 20 in the tagged ones (version 21).
            let mut m = self.reader_at(d, dashes_at + if (6..13).contains(&v) { 22 } else { 20 });
            if let (Some(s), Some(e)) = (m.u32(), m.u32()) {
                // Version 4 keeps a u16 id and the u16 10, as its `arrw`.
                markers = if v == 4 {
                    (s & 0xffff, e & 0xffff)
                } else {
                    (s, e)
                };
            }
        }
        // A dash pattern needs an even number of on/off entries.
        if dash.len() % 2 == 1 {
            dash.push(dash[dash.len() - 1]);
        }
        if dash.iter().all(|x| *x <= 0.0) {
            dash.clear();
        }
        let stroke = if line_type & 0x1 != 0 || width <= 0.0 && color.is_none() {
            // Bit 0: no outline.
            None
        } else {
            let mut s = Stroke::new(
                color.unwrap_or(Color::BLACK),
                if width <= 0.0 {
                    Stroke::HAIRLINE
                } else {
                    width
                },
            );
            s.cap = match caps {
                1 => LineCap::Round,
                2 => LineCap::Square,
                _ => LineCap::Butt,
            };
            s.join = match join {
                1 => LineJoin::Round,
                2 => LineJoin::Bevel,
                _ => LineJoin::Miter,
            };
            s.dash = dash;
            s.stretch = (stretch as f64 / 100.0).clamp(0.01, 1.0);
            s.nib_angle = crate::nib_angle_read(nib_angle, s.stretch);
            s.scale_with_object = line_type & 0x20 != 0;
            s.behind_fill = line_type & 0x10 != 0;
            // The start head is the end head's mirror image across the
            // line's normal, as in the exchange format (#5502: a hook at
            // the start of a line rose where TraceDraw turned it down).
            s.start_arrow = crate::cmx::start_head(self.marker_preset(markers.0, id));
            s.end_arrow = self.marker_preset(markers.1, id);
            Some(s)
        };
        self.outlines.insert(id, OutlineDef { stroke });
    }

    /// Arrowhead preset for a marker id; 0 means none.
    fn marker_preset(&mut self, marker: u32, outline: u32) -> Arrowhead {
        if marker == 0 {
            return Arrowhead::None;
        }
        match self.arrows.get(&marker) {
            Some(a) => a.clone(),
            None => {
                self.report.warn(format!(
                    "outline {outline} uses arrowhead {marker} that has no definition; none drawn"
                ));
                Arrowhead::None
            }
        }
    }

    /// `trfd`: object transform (2x3 matrix). Returns identity when unreadable.
    fn read_transform(&mut self, c: &Chunk) -> Affine {
        self.read_transform_chain(c, &[]).matrices()
    }

    /// A `trfd`'s entries in order: its matrices and, from version 15,
    /// its envelopes (entry type 1), each taking its frame from the next
    /// of `envds` (the `envd` chunks after the `trfd`, in the same order).
    /// An envelope that cannot be read, or has no `envd`, is left out.
    /// Version 15 envelopes are laid out as version 16's (#3222: 1087 of
    /// them in a version 15 file, the box at byte 14 of the entry and the
    /// corner indexes 0 to 3 after it; its reference pictures show the
    /// dance pads and panels bent as the envelopes then draw them).
    fn read_transform_chain(&mut self, c: &Chunk, envds: &[&Chunk]) -> TransformChain {
        let identity = TransformChain::default();
        let d = self.data(c);
        let v = self.v;
        let mut r = self.reader(d);
        // Header: length, argument count, start of the offsets table.
        let _len = r.uint();
        let num_args = r.uint().unwrap_or(0) as usize;
        let start_args = r.uint().unwrap_or(0) as usize;
        if num_args == 0 {
            return identity;
        }
        let step = if self.v16() { 2 } else { 4 };
        let mut chain = TransformChain::default();
        let mut envds = envds.iter();
        for i in 0..num_args.min(16) {
            let Some(off) = self.reader_at(d, start_args + i * step).uint() else {
                break;
            };
            let mut tr = self.reader_at(d, off as usize);
            if v >= 13 {
                tr.skip(8);
            }
            // Record type 0x08 is an affine matrix, 0x01 (version 15+) an
            // envelope, 0x10 (version 16+) a distortion; others are
            // ignored.
            match tr.u16() {
                Some(0x08) => {}
                Some(0x10) if v >= 16 => {
                    match distortion_entry(d, tr.pos) {
                        Some(_) if chain.projective.is_some() => {
                            self.report
                                .warn("a distortion after a perspective is not applied");
                        }
                        Some(_) if !chain.warps.is_empty() => {
                            self.report
                                .warn("a distortion after an envelope is not applied");
                        }
                        // A distortion applied again over the ones before
                        // (#1824): they all stay, in order.
                        Some(entry) => {
                            chain.distortions.push(Distortion {
                                entry,
                                after: Affine::IDENTITY,
                            });
                        }
                        None => self
                            .report
                            .warn("a distortion could not be read; not applied"),
                    }
                    continue;
                }
                // A perspective (#2691): the box it maps from and the
                // four corners it maps that box onto.
                Some(0x02) if v >= 16 => {
                    match perspective_entry(d, tr.pos) {
                        Some(_) if !chain.warps.is_empty() || !chain.distortions.is_empty() => {
                            self.report.warn(
                                "a perspective with an envelope or a distortion is not applied",
                            );
                        }
                        Some((rect, corners)) => chain.perspective(rect, corners),
                        None => self
                            .report
                            .warn("a perspective could not be read; not applied"),
                    }
                    continue;
                }
                // An extrusion (#5999): its vanishing point, depth and
                // colour; the faces are not stored, so they are built.
                Some(0x04) if v >= 16 => {
                    match self.extrusion_entry(d, tr.pos) {
                        Some(entry) if chain.extrusion.is_none() => {
                            chain.extrusion = Some(entry);
                            chain.after_extrusion = Affine::IDENTITY;
                        }
                        Some(_) => self.report.warn("a second extrusion is not applied"),
                        None => self
                            .report
                            .warn("an extrusion could not be read; not applied"),
                    }
                    continue;
                }
                Some(0x01) if v >= 15 => {
                    if chain.projective.is_some() {
                        self.report
                            .warn("an envelope after a perspective is not applied");
                        continue;
                    }
                    if !chain.distortions.is_empty() {
                        self.report
                            .warn("an envelope after a distortion is not applied");
                        continue;
                    }
                    let Some(envd) = envds.next() else {
                        self.report
                            .warn("an envelope without its outline record is not applied");
                        continue;
                    };
                    let envd = self.data(envd);
                    match envelope_entry(d, tr.pos)
                        .and_then(|(rect, corners)| Some((rect, envelope_frame(envd, &corners)?)))
                    {
                        Some((rect, frame)) => chain.warps.push(Warp {
                            rect,
                            frame,
                            after: Affine::IDENTITY,
                        }),
                        None => self
                            .report
                            .warn("an envelope could not be read; not applied"),
                    }
                    continue;
                }
                _ => continue,
            }
            if v >= 6 {
                tr.skip(6);
            }
            // Before version 5 the matrix is six i32: the four factors in
            // 16.16 fixed point, the offsets in coordinate units.
            if v < 5 {
                // Several matrices apply one after the other.
                match fixed_matrix(&mut tr) {
                    Some(m) => chain.then(m),
                    None => self.report.warn("trfd too short; identity used"),
                }
                continue;
            }
            let (Some(a), Some(c_), Some(e), Some(b), Some(d_), Some(f)) = (
                tr.f64(),
                tr.f64(),
                tr.f64_coord(),
                tr.f64(),
                tr.f64(),
                tr.f64_coord(),
            ) else {
                self.report.warn("trfd too short; identity used");
                return identity;
            };
            // Rows are (a c e; b d f): x' = a x + c y + e, y' = b x + d y + f.
            if ![a, b, c_, d_, e, f].iter().all(|x| x.is_finite()) {
                return identity;
            }
            // Several matrices apply one after the other (seen in a
            // version 5 file whose labels are placed by a second, moving
            // matrix after a first, scaling one).
            chain.then(Affine::new([a, b, c_, d_, e, f]));
        }
        chain
    }

    /// A version 4+ group's own matrix on the page (#5505), from the
    /// `trfd` of its own `lgob`: the turn, scale and move given to the
    /// group as a whole, which the files also hold in each of its
    /// objects' matrices. None for the identity, a matrix that cannot be
    /// undone, or a chain with envelopes or perspectives.
    fn group_own_matrix(&mut self, list: &Chunk, outer: Affine, page_size: Size) -> Option<Affine> {
        if self.v < 4 {
            return None;
        }
        let lgob = list.children.iter().find(|k| k.is(b"lgob"))?;
        let (trfd, envds) = transform_chunks(lgob);
        if !envds.is_empty() {
            return None;
        }
        let chain = self.read_transform_chain(trfd?, &[]);
        if chain.projective.is_some() || !chain.warps.is_empty() || !chain.distortions.is_empty() {
            return None;
        }
        let m = outer * chain.matrices();
        let det = m.determinant();
        let identity = m
            .as_coeffs()
            .iter()
            .zip(Affine::IDENTITY.as_coeffs())
            .all(|(a, b)| (a - b).abs() < 1e-9);
        if identity || !det.is_finite() || det.abs() < 1e-9 {
            return None;
        }
        let recenter = Affine::translate((page_size.width / 2.0, page_size.height / 2.0));
        Some(recenter * m)
    }

    /// The `trfd` of a group list's own `lgob` with the `envd` chunks
    /// after it (the list's objects are not searched); None without an
    /// `envd`.
    fn own_transform_chain(&mut self, list: &Chunk) -> Option<TransformChain> {
        let lgob = list.children.iter().find(|k| k.is(b"lgob"))?;
        let (trfd, envds) = transform_chunks(lgob);
        // Without an envelope outline there is nothing to bend (and a
        // group's own matrices are already in its objects).
        if envds.is_empty() {
            return None;
        }
        Some(self.read_transform_chain(trfd?, &envds))
    }

    /// The `trfd` of a version 16+ group list's own `lgob` when it holds a
    /// perspective (#2691); None otherwise.
    fn own_perspective_chain(&mut self, list: &Chunk) -> Option<TransformChain> {
        if self.v < 16 {
            return None;
        }
        let lgob = list.children.iter().find(|k| k.is(b"lgob"))?;
        let (trfd, envds) = transform_chunks(lgob);
        let chain = self.read_transform_chain(trfd?, &envds);
        chain.projective.is_some().then_some(chain)
    }

    /// Put `shape` (drawn through `pre` first, in page space) in the
    /// perspective of a group (#2691): `rest` is the projective map the
    /// group's perspectives make of the file's space its objects are in
    /// (from the page centre); the matrices after the last perspective
    /// become the objects' transform. Each object takes a live
    /// perspective: the corners of its box (or of the perspective it has
    /// already) carried through that map.
    fn perspective_group_object(
        &mut self,
        shape: &mut Shape,
        pre: Affine,
        rest: &[f64; 9],
        after: Affine,
        page_size: Size,
    ) {
        use tracedraw_core::geometry::Shape as _;
        let m = pre * shape.transform;
        let outer = Affine::translate((page_size.width / 2.0, page_size.height / 2.0))
            * self.outer_transform;
        match &mut shape.kind {
            ShapeKind::Group { children } => {
                for c in children.iter_mut() {
                    self.perspective_group_object(c, m, rest, after, page_size);
                }
                shape.transform = Affine::IDENTITY;
                return;
            }
            ShapeKind::ClipFrame { frame, contents } => {
                self.perspective_group_object(frame, m, rest, after, page_size);
                for c in contents.iter_mut() {
                    self.perspective_group_object(c, m, rest, after, page_size);
                }
                shape.transform = Affine::IDENTITY;
                return;
            }
            _ => {}
        }
        let to_file = outer.inverse() * m;
        let own = shape
            .effects
            .iter()
            .position(|e| matches!(e, tracedraw_core::live::Effect::Perspective { .. }));
        let start = match own.map(|i| &shape.effects[i]) {
            Some(tracedraw_core::live::Effect::Perspective { corners }) => *corners,
            _ => {
                let b = shape.local_path().bounding_box();
                if b.width() < 1e-9 || b.height() < 1e-9 {
                    shape.transform = outer * after * to_file;
                    return;
                }
                [
                    Point::new(b.x0, b.y0),
                    Point::new(b.x1, b.y0),
                    Point::new(b.x1, b.y1),
                    Point::new(b.x0, b.y1),
                ]
            }
        };
        let corners = start.map(|p| map3(rest, to_file * p));
        if !corners.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
            return;
        }
        let effect = tracedraw_core::live::Effect::Perspective { corners };
        match own {
            Some(i) => shape.effects[i] = effect,
            None => shape.effects.push(effect),
        }
        shape.transform = outer * after;
    }

    /// Bend `shape` (drawn through `pre` first, in page space) through the
    /// envelopes of a group's `chain`, from its first envelope on: the
    /// group's objects already carry the matrices before it. Groups and
    /// clip frames bend their objects; text and pictures are only moved
    /// by the matrices after the envelopes, with a warning.
    fn bend_group_object(
        &mut self,
        shape: &mut Shape,
        pre: Affine,
        chain: &TransformChain,
        page_size: Size,
    ) {
        let m = pre * shape.transform;
        // From the file's space (page centre origin) to the page.
        let outer = Affine::translate((page_size.width / 2.0, page_size.height / 2.0))
            * self.outer_transform;
        match &mut shape.kind {
            ShapeKind::Group { children } => {
                for c in children.iter_mut() {
                    self.bend_group_object(c, m, chain, page_size);
                }
                shape.transform = Affine::IDENTITY;
                return;
            }
            ShapeKind::ClipFrame { frame, contents } => {
                self.bend_group_object(frame, m, chain, page_size);
                for c in contents.iter_mut() {
                    self.bend_group_object(c, m, chain, page_size);
                }
                shape.transform = Affine::IDENTITY;
                return;
            }
            _ => {}
        }
        match bendable(&shape.kind) {
            Some(closed) => {
                use tracedraw_core::geometry::Shape as _;
                let local = Shape::new(shape.id, shape.kind.clone()).local_path();
                let path = chain.bend(&(outer.inverse() * m * local.clone()));
                let transform = outer * chain.last_after();
                // A fill placed by its own frame stays where the matrices
                // take it, as for an object's own envelope.
                if let Fill::Fountain(f) = &mut shape.fill {
                    if let Some(h) = f.handles {
                        let before = (m * local).bounding_box();
                        let after = (transform * path.clone()).bounding_box();
                        let carry = outer * chain.after_first() * outer.inverse();
                        let place = |p: Point| {
                            Fountain::page_to_rel(after, carry * Fountain::rel_to_page(before, p))
                        };
                        let placed = tracedraw_core::style::FountainHandles {
                            start: place(h.start),
                            end: place(h.end),
                            skew: place(h.skew),
                        };
                        f.set_handles(after, placed);
                    }
                }
                shape.kind = ShapeKind::Path { path, closed };
                shape.transform = transform;
            }
            None => {
                if !self.envelope_warned {
                    self.envelope_warned = true;
                    self.report
                        .warn("an envelope of a text or picture is not applied");
                }
                shape.transform = outer * chain.after_first() * outer.inverse() * m;
            }
        }
    }

    /// `loda` header and argument table. Header fields are u16 before
    /// version 6, u32 after: length, argument count, offset of the offsets
    /// table, offset of the types table, object type. The offsets table has
    /// one extra entry marking the end of the last argument, and the types
    /// table is stored in reverse order relative to the offsets.
    /// The object style string argument (version 16 and later): a u32,
    /// the length, then the text (UTF-16 before version 17, one byte per
    /// character from 17 on).
    fn read_object_style_string(&self, d: &'a [u8], arg: Arg) -> Option<String> {
        let mut r = self.reader_at(d.get(..arg.end)?, arg.off);
        r.skip(4);
        let len = r.u32()? as usize;
        let bytes = if self.v < 17 {
            len.checked_mul(2)?
        } else {
            len
        };
        let s = d.get(r.pos..r.pos.checked_add(bytes)?.min(arg.end))?;
        Some(if self.v < 17 {
            text::decode_utf16le(s)
        } else {
            // UTF-8, else the code page of the file's fonts (#898).
            text::decode_style_bytes(s, self.name_charset)
        })
    }

    /// The object's `bbox` chunk: its box on the page (file coordinates,
    /// origin at the page centre).
    /// Object type 0x26 (version 22 files) keeps its points in the `ppdt`
    /// record of its `LIST npps`, in one of two layouts:
    /// - a connector line: u32 0, u32 1, then the start and the end point
    ///   (coordinates), then what the ends attach to. The file's preview
    ///   draws each as a straight line between the two points;
    /// - a list of points: u16 count, u32 1 (closed; 0 open), the points
    ///   (coordinates), then a u32 for each point (0 or 1), 6 + 12 bytes a
    ///   point in all. The points are the control points of a B-spline
    ///   (the B-spline tool, #2723): the shape is the smooth uniform cubic
    ///   B-spline they steer, inside the polygon through them, not that
    ///   polygon. Seen too as the outlines of clip frames, closed outlines
    ///   of some hundred points close together. The u32 a point is taken
    ///   as its node's kind, 1 a cusp node the curve passes through
    ///   (#4825, assumed: the reporter's picture shows a cusp node of a
    ///   B-spline opening as a smooth one; no file).
    fn read_connector(&mut self, oc: &Chunk) -> Option<ShapeKind> {
        let mut found = None;
        oc.walk(&mut |c, _| {
            if found.is_none() && c.is(b"ppdt") {
                found = Some(c);
            }
        });
        let d = self.data(found?);
        let n = u16::from_le_bytes([*d.first()?, *d.get(1)?]) as usize;
        let closed = d.get(2..6) == Some(&[1, 0, 0, 0][..]);
        let open = d.get(2..6) == Some(&[0, 0, 0, 0][..]);
        if n >= 2 && d.len() == 6 + 12 * n && (closed || open) {
            let mut r = self.reader_at(d, 6);
            let mut points = Vec::with_capacity(n);
            for _ in 0..n {
                let p = Point::new(r.coord()?, r.coord()?);
                if !(p.x.is_finite() && p.y.is_finite()) {
                    return None;
                }
                points.push(p);
            }
            let cusps: Vec<bool> = (0..n).map(|_| r.u32() == Some(1)).collect();
            let path = b_spline_path_with_cusps(&points, &cusps, closed);
            return Some(ShapeKind::Path { path, closed });
        }
        let mut r = self.reader_at(d, 8);
        let a = Point::new(r.coord()?, r.coord()?);
        let b = Point::new(r.coord()?, r.coord()?);
        if ![a.x, a.y, b.x, b.y].iter().all(|v| v.is_finite()) {
            return None;
        }
        let mut path = BezPath::new();
        path.move_to(a);
        path.line_to(b);
        Some(ShapeKind::Path {
            path,
            closed: false,
        })
    }

    /// The record named `id` in a list's own `LIST npps`: the `ppdt`
    /// that follows that `ppid`.
    fn own_property<'c>(&self, list: &'c Chunk, id: &[u8; 16]) -> Option<&'c Chunk> {
        let npps = list
            .children
            .iter()
            .find(|k| k.list_type == Some(*b"npps"))?;
        let at = npps
            .children
            .iter()
            .position(|k| k.is(b"ppid") && self.data(k).get(..16) == Some(&id[..]))?;
        npps.children.get(at + 1).filter(|k| k.is(b"ppdt"))
    }

    /// The matrices of a group's own `trfd` (in its `lgob`, not those of
    /// its objects).
    fn own_matrices(&mut self, list: &Chunk) -> Affine {
        let trfd = list
            .children
            .iter()
            .find(|k| k.list_type == Some(*b"lgob"))
            .and_then(|lgob| transform_chunks(lgob).0);
        match trfd {
            Some(t) => self.read_transform(t),
            None => Affine::IDENTITY,
        }
    }

    /// A table (versions 14 on, #2170): a group whose own `loda` is of
    /// type 0x26 and whose `LIST npps` holds the table's layout record.
    /// Each cell is a group of the same type inside it: its `loda`'s
    /// coordinates are the cell's outline (a rectangle from its top left
    /// corner, as a curve), its `trfd` places that corner, its fill and
    /// outline ids are the cell's, and its one object is the cell's
    /// paragraph text. The grid comes from the cells' rectangles taken
    /// back through the table's own matrices, so a cell over several
    /// columns or rows spans them.
    fn read_table(
        &mut self,
        gc: &Chunk,
        ids: &mut tracedraw_core::id::IdSource,
        page_size: Size,
    ) -> Option<Shape> {
        self.own_property(gc, &PPID_TABLE)?;
        let own = self.own_loda(gc)?;
        let own_data = self.data(own);
        let own_table = self.read_loda(own_data)?;
        if own_table.kind != OBJ_CONNECTOR {
            return None;
        }
        let name = own_table
            .args
            .iter()
            .find(|a| a.ty == ARG_NAME)
            .and_then(|a| own_data.get(a.off..a.end))
            .map(|b| self.read_name(b))
            .filter(|n| !n.is_empty());
        let place = self.own_matrices(gc);
        if !(place.determinant().is_finite() && place.determinant().abs() > 1e-12) {
            return None;
        }
        let back = place.inverse();

        struct CellRead {
            rect: Rect,
            fill: Option<Fill>,
            border: Option<Stroke>,
            text: Vec<TextSpan>,
            align: TextAlign,
            valign: tracedraw_core::VerticalAlign,
            /// From the cell's edge to its text, left and top.
            inset: Option<(f64, f64)>,
        }
        let mut read: Vec<CellRead> = Vec::new();
        for c in gc.children.iter().filter(|c| c.is(b"grp ")) {
            let Some(loda) = self.own_loda(c) else {
                continue;
            };
            let d = self.data(loda);
            let Some(l) = self.read_loda(d) else {
                continue;
            };
            let Some(coords) = l.args.iter().find(|a| a.ty == ARG_COORDS).copied() else {
                continue;
            };
            if l.kind != OBJ_CONNECTOR {
                continue;
            }
            let outline = self.read_geometry(OBJ_CURVE, d, coords, None);
            self.pending_node_types.clear();
            let Some(ShapeKind::Path { path, .. }) = outline else {
                continue;
            };
            let cell_place = self.own_matrices(c);
            let rect = {
                use tracedraw_core::geometry::Shape as _;
                (back * cell_place * path).bounding_box()
            };
            let sound = [rect.x0, rect.y0, rect.x1, rect.y1]
                .iter()
                .all(|v| v.is_finite());
            if !sound || rect.width() <= 0.0 || rect.height() <= 0.0 {
                continue;
            }
            let id_of = |ty: u32| {
                let a = l.args.iter().find(|a| a.ty == ty)?;
                Some(u32::from_le_bytes(
                    d.get(a.off..a.off.checked_add(4)?)?.try_into().ok()?,
                ))
            };
            let fill = id_of(ARG_FILL)
                .and_then(|f| self.fills.get(&f))
                .map(|f| f.fill.clone())
                .filter(|f| !matches!(f, Fill::None));
            let border = id_of(ARG_OUTLINE)
                .and_then(|o| self.outlines.get(&o))
                .and_then(|o| o.stroke.clone());
            // The cell's text: an empty cell holds a text of no letters,
            // which is not a text left out.
            let mut text = Vec::new();
            let mut align = TextAlign::Left;
            let mut valign = tracedraw_core::VerticalAlign::Top;
            let mut inset = None;
            if let Some(oc) = c.children.iter().find(|k| k.is(b"obj ")) {
                let warned = self.report.warnings.len();
                let shape = self.read_object(oc, ids.shape(), page_size);
                self.pending_clip = None;
                self.pending_crop = None;
                self.pending_on_path = None;
                self.last_was_guide = false;
                // Where the text's frame starts in the cell.
                let frame = oc
                    .children
                    .iter()
                    .find(|k| k.list_type == Some(*b"lgob"))
                    .and_then(|g| transform_chunks(g).0);
                if let Some(t) = frame {
                    let p = back * self.read_transform(t) * Point::ZERO;
                    let (dx, dy) = (p.x - rect.x0, rect.y1 - p.y);
                    if (0.0..=rect.width() / 2.0).contains(&dx)
                        && (0.0..=rect.height() / 2.0).contains(&dy)
                    {
                        inset = Some((dx, dy));
                    }
                }
                match shape {
                    Some(Shape {
                        kind:
                            ShapeKind::Text {
                                mut spans,
                                align: a,
                                para,
                                ..
                            },
                        fill: colour,
                        ..
                    }) => {
                        // (A text of no letters can come as an empty run.)
                        if spans.iter().any(|s| !s.text.is_empty()) {
                            // The text object's own fill is the colour of
                            // its letters that set none of their own; a
                            // cell's text keeps only its runs, so it goes
                            // on them (white and red figures came out
                            // black, #6223).
                            for s in spans.iter_mut().filter(|s| s.fill.is_none()) {
                                s.fill = Some(colour.clone());
                            }
                            text = spans;
                        }
                        align = a;
                        valign = para.vertical_align;
                    }
                    Some(_) => {}
                    None => {
                        // An empty cell's text draws nothing: no mark left
                        // for the next object read (#4330).
                        self.last_drew_nothing = false;
                        let empty = "text object with no content; skipped";
                        if self.report.warnings.len() > warned
                            && self.report.warnings.last().map(String::as_str) == Some(empty)
                        {
                            self.report.warnings.pop();
                        }
                    }
                }
            }
            read.push(CellRead {
                rect,
                fill,
                border,
                text,
                align,
                valign,
                inset,
            });
        }
        if read.is_empty() {
            return None;
        }

        // The grid lines: every cell's top left corner, which its own
        // matrix places, those closer than a hundredth of a millimetre
        // taken as one; then the right and bottom edges that are not
        // already such a line. A cell's far edge can miss the next
        // cell's corner by a few hundredths of a millimetre (its outline
        // is rounded on its own), so edges as close as `NEAR` are the
        // same line: one stray line split each row in two and left the
        // cells' text and fill out (#6223).
        const SAME: f64 = 0.01;
        const NEAR: f64 = 0.05;
        let lines = |starts: Vec<f64>, ends: Vec<f64>| {
            let mut v = starts;
            v.sort_by(f64::total_cmp);
            v.dedup_by(|b, a| (*b - *a).abs() < SAME);
            let mut far: Vec<f64> = ends
                .into_iter()
                .filter(|e| v.iter().all(|l| (*l - *e).abs() >= NEAR))
                .collect();
            far.sort_by(f64::total_cmp);
            far.dedup_by(|b, a| (*b - *a).abs() < NEAR);
            v.extend(far);
            v.sort_by(f64::total_cmp);
            v
        };
        let xs = lines(
            read.iter().map(|c| c.rect.x0).collect(),
            read.iter().map(|c| c.rect.x1).collect(),
        );
        // Rows count down from the top edge.
        let mut ys = lines(
            read.iter().map(|c| c.rect.y1).collect(),
            read.iter().map(|c| c.rect.y0).collect(),
        );
        ys.reverse();
        if xs.len() < 2 || ys.len() < 2 || xs.len() > TABLE_MAX_LINES || ys.len() > TABLE_MAX_LINES
        {
            return None;
        }
        // The line an edge lies on: the nearest one, within `NEAR`.
        let line = |v: &[f64], x: f64| {
            v.iter()
                .enumerate()
                .map(|(i, l)| (i, (*l - x).abs()))
                .filter(|(_, d)| *d < NEAR)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };
        let (cols, rows) = (xs.len() - 1, ys.len() - 1);

        // The border most cells have is the table's; the others keep
        // their own on all four sides.
        let mut border: Option<Stroke> = None;
        let mut most = 0;
        for c in &read {
            let n = read.iter().filter(|o| o.border == c.border).count();
            if n > most {
                most = n;
                border = c.border.clone();
            }
        }
        let inset = read.iter().find_map(|c| c.inset);

        let mut taken = vec![false; rows * cols];
        let mut cells: Vec<tracedraw_core::document::TableCell> = Vec::new();
        for c in read {
            let (Some(col), Some(col_end), Some(row), Some(row_end)) = (
                line(&xs, c.rect.x0),
                line(&xs, c.rect.x1),
                line(&ys, c.rect.y1),
                line(&ys, c.rect.y0),
            ) else {
                continue;
            };
            let Some(place) = taken.get_mut(row * cols + col) else {
                continue;
            };
            if col_end <= col || row_end <= row || *place {
                continue;
            }
            *place = true;
            let mut cell = tracedraw_core::table::blank_cell(row as u32, col as u32);
            cell.row_span = (row_end - row) as u32;
            cell.col_span = (col_end - col) as u32;
            cell.text = c.text;
            cell.align = c.align;
            cell.valign = c.valign;
            cell.fill = c.fill;
            if c.border != border {
                let side = match c.border {
                    Some(s) => tracedraw_core::table::EdgeBorder::Stroke(Box::new(s)),
                    None => tracedraw_core::table::EdgeBorder::None,
                };
                cell.borders = tracedraw_core::table::CellBorders {
                    top: side.clone(),
                    right: side.clone(),
                    bottom: side.clone(),
                    left: side,
                };
            }
            cells.push(cell);
        }
        if cells.is_empty() {
            return None;
        }
        // Every place of the grid has a cell, those under a wider or
        // taller cell too.
        for (at, taken) in taken.iter().enumerate() {
            if !taken {
                cells.push(tracedraw_core::table::blank_cell(
                    (at / cols) as u32,
                    (at % cols) as u32,
                ));
            }
        }
        cells.sort_by_key(|c| (c.row, c.col));

        let (Some(left), Some(right), Some(top), Some(bottom)) =
            (xs.first(), xs.last(), ys.first(), ys.last())
        else {
            return None;
        };
        let rect = Rect::new(*left, *bottom, *right, *top);
        let mut table = tracedraw_core::document::Table::new(rect, 1, 1, border);
        table.col_widths = xs.windows(2).map(|w| w[1] - w[0]).collect();
        table.row_heights = ys.windows(2).map(|w| w[0] - w[1]).collect();
        table.cells = cells;
        if let Some((left, top)) = inset {
            table.padding = left;
            if (left - top).abs() > SAME {
                table.margins = Some(tracedraw_core::table::CellMargins {
                    left,
                    right: left,
                    top,
                    bottom: top,
                });
            }
        }
        let recenter = Affine::translate((page_size.width / 2.0, page_size.height / 2.0));
        let mut shape = Shape::new(ids.shape(), ShapeKind::Table(table));
        shape.transform = recenter * self.outer_transform * place;
        shape.fill = Fill::None;
        shape.stroke = None;
        shape.name = name;
        Some(shape)
    }

    /// The objects of the `.tdraw` drawing the package `name` wraps: those
    /// of its first page, at their own size on the page, centred on the
    /// object's rectangle `place` (in the object's own space, which
    /// `on_page` takes to the page) (#3600). Style references are the
    /// drawing's own, so they are let go and each object keeps the look
    /// it has.
    fn embedded_drawing(
        &self,
        name: &str,
        place: Option<Rect>,
        on_page: Affine,
    ) -> Option<Vec<Shape>> {
        let bytes = self.embedded_package_files.get(name)?;
        let label = self
            .embedded_packages
            .get(name)
            .cloned()
            .unwrap_or_default();
        let doc = match tracedraw_core::Document::from_tdraw_bytes(bytes) {
            Ok(doc) => doc,
            Err(e) => {
                // It is then shown as a box like any other package.
                log::warn!("embedded drawing \"{label}\" could not be read: {e}");
                return None;
            }
        };
        let mut shapes: Vec<Shape> = doc
            .pages
            .into_iter()
            .next()?
            .layers
            .into_iter()
            .filter(|l| l.visible)
            .flat_map(|l| l.shapes)
            .collect();
        let bounds = shapes
            .iter()
            .map(Shape::bounds)
            .filter(|b| b.width().is_finite() && b.height().is_finite())
            .reduce(|a, b| a.union(b))?;
        let place = place?;
        if on_page.determinant().abs() < 1e-12 {
            return None;
        }
        // Placed on the page, then brought into the object's own space,
        // which the object's transform takes back to the page.
        let shift =
            on_page.inverse() * Affine::translate(on_page * place.center() - bounds.center());
        fn let_style_go(s: &mut Shape) {
            s.style = None;
            if let ShapeKind::Group { children } = &mut s.kind {
                children.iter_mut().for_each(let_style_go);
            }
        }
        for s in &mut shapes {
            let_style_go(s);
            s.absorb(shift);
        }
        Some(shapes)
    }

    /// An embedded object drawn as its picture: coordinates are the size
    /// (two coordinates) and two opposite corners.
    fn read_embedded(
        &mut self,
        d: &[u8],
        coords: Option<Arg>,
        name: Option<&str>,
        on_page: Affine,
    ) -> Option<ShapeKind> {
        let Some(name) = name else {
            // Version 21 files keep such objects in `embed/` members that
            // hold no picture (seen: media players' saved state).
            self.report
                .warn("an object embedded from another program is not shown");
            return None;
        };
        let rect = || -> Option<Rect> {
            let mut r = self.reader_at(d, coords?.off + 8);
            let (x0, y0, x1, y1) = (r.coord()?, r.coord()?, r.coord()?, r.coord()?);
            let rect = Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
            (rect.width() > 0.0 && rect.height() > 0.0).then_some(rect)
        };
        let Some((w, h, png)) = self.embedded.get(name).cloned() else {
            // The picture the object's program last drew, a metafile
            // (barcodes, #1131), stretched over the object's rectangle.
            let drawn = self.embedded_metafiles.get(name).and_then(|m| {
                let mut ids = tracedraw_core::id::IdSource::default();
                tracedraw_core::document::metafile::play(m, &mut ids)
            });
            let Some((mut shapes, size)) = drawn else {
                // A TraceDraw drawing wrapped whole (#3600): its objects,
                // at their own size, centred on the object's place.
                if let Some(children) = self.embedded_drawing(name, rect(), on_page) {
                    self.pending_renumber = true;
                    return Some(ShapeKind::Group { children });
                }
                // A package (a wrapped file, #3083) has no picture: keep
                // its place as a grey box named after the file.
                if let Some(label) = self.embedded_packages.get(name).cloned() {
                    let rect = rect()?;
                    let mut ids = tracedraw_core::id::IdSource::default();
                    let mut b = Shape::new(
                        ids.shape(),
                        ShapeKind::Rect {
                            rect,
                            radius: 0.0,
                            corners: None,
                        },
                    );
                    b.fill = Fill::Solid(Color::rgb8(0xEE, 0xEE, 0xEE));
                    b.stroke = Some(Stroke::hairline(Color::rgb8(0x80, 0x80, 0x80)));
                    b.name = Some(label.clone());
                    self.report.warn(format!(
                        "embedded file \"{label}\" has no picture; shown as a box"
                    ));
                    self.pending_package = Some((label.clone(), name.to_string()));
                    self.pending_renumber = true;
                    return Some(ShapeKind::Group { children: vec![b] });
                }
                self.report.warn(format!(
                    "embedded object \"{name}\" has no picture we can show"
                ));
                return None;
            };
            let rect = rect()?;
            if !(size.width > 0.0 && size.height > 0.0) {
                return None;
            }
            let fit = Affine::translate((rect.x0, rect.y0))
                * Affine::scale_non_uniform(rect.width() / size.width, rect.height() / size.height);
            // The outlines shrink or grow with the picture: the player
            // gives their widths at its own size (a thick equation
            // fraction bar came out millimetres wide, #5941).
            let k = (rect.width() / size.width * rect.height() / size.height).sqrt();
            for s in &mut shapes {
                s.absorb(fit);
                scale_outlines(s, k);
            }
            // Question marks the picture's program drew for characters
            // it could not show, read back from the workbook kept with
            // the picture where one cell alone fits (#5375).
            if let Some(cells) = self.embedded_workbooks.get(name) {
                let mended = mend_question_marks(&mut shapes, cells);
                if mended > 0 {
                    self.report.warn(format!(
                        "embedded spreadsheet \"{name}\": {mended} text(s) with question marks read from its workbook"
                    ));
                }
            }
            if self.embedded_workbook_files.contains_key(name) {
                self.pending_workbook = Some(name.to_string());
            }
            self.pending_renumber = true;
            return Some(ShapeKind::Group { children: shapes });
        };
        let rect = rect()?;
        Some(ShapeKind::Bitmap {
            rect,
            width_px: w,
            height_px: h,
            png: png.into(),
            fx: None,
        })
    }

    /// A guideline's line (argument 16000, versions 6 and later): 12 bytes
    /// not used here, the angle (millionths of a degree, 90 for vertical
    /// lines; the points say the same), then two points the line passes
    /// through (and a third, the second again). Points
    /// are from the page centre like the objects'; vertical and
    /// horizontal lines become plain guidelines. Seen in version 12 files.
    fn read_guide(
        &self,
        d: &[u8],
        arg: Arg,
        page_size: Size,
    ) -> Option<tracedraw_core::document::Guide> {
        use tracedraw_core::document::{Guide, GuideLine};
        if self.v16() || arg.end.saturating_sub(arg.off) < 32 {
            return None;
        }
        let mut r = self.reader_at(d, arg.off + 16);
        let (x1, y1, x2, y2) = (r.coord()?, r.coord()?, r.coord()?, r.coord()?);
        if ![x1, y1, x2, y2].iter().all(|v| v.is_finite()) {
            return None;
        }
        let (cx, cy) = (page_size.width / 2.0, page_size.height / 2.0);
        let eps = 1e-6;
        let line = if (x1 - x2).abs() < eps && (y1 - y2).abs() >= eps {
            GuideLine::Vertical { x: x1 + cx }
        } else if (y1 - y2).abs() < eps && (x1 - x2).abs() >= eps {
            GuideLine::Horizontal { y: y1 + cy }
        } else if (x1 - x2).abs() >= eps || (y1 - y2).abs() >= eps {
            GuideLine::Angled {
                x: (x1 + x2) / 2.0 + cx,
                y: (y1 + y2) / 2.0 + cy,
                angle: (y2 - y1).atan2(x2 - x1).to_degrees(),
            }
        } else {
            return None;
        };
        Some(Guide::from(line))
    }

    /// The `guid` chunk of a version 7 file (#1775: one drawing a user
    /// saved in each version from 7 to 21, whose four guidelines around
    /// the page sit on the master page's guides layer from version 8):
    /// the number of guidelines (u32), a second u32 (the same number in
    /// the file seen), then a 40-byte record for each, laid out as
    /// argument 16000 ([`Self::read_guide`]): 12 bytes not used, the
    /// angle and three points from the page centre.
    fn read_guid_chunk(&self, c: &Chunk, page_size: Size) -> Vec<tracedraw_core::document::Guide> {
        const RECORD: usize = 40;
        let d = self.data(c);
        let Some(n) = d
            .get(..4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        else {
            return Vec::new();
        };
        let n = (n as usize).min(d.len().saturating_sub(8) / RECORD);
        (0..n)
            .filter_map(|i| {
                let off = 8 + i * RECORD;
                let arg = Arg {
                    ty: ARG_GUIDE_LINE,
                    off,
                    end: off + RECORD,
                };
                self.read_guide(d, arg, page_size)
            })
            .collect()
    }

    fn object_bbox(&self, oc: &Chunk) -> Option<Rect> {
        let c = oc.find(b"bbox")?;
        let d = self.data(c);
        let mut r = self.reader(d);
        let (x0, y0, x1, y1) = (r.coord()?, r.coord()?, r.coord()?, r.coord()?);
        let b = Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
        (b.x0.is_finite() && b.y0.is_finite() && b.width() > 0.0 && b.height() > 0.0).then_some(b)
    }

    /// The object's box is the empty one, (-2, 2, 2, -2) in coordinate
    /// units, which files from version 14 give what covers nothing (the
    /// master page, and objects that only carry a name and a style,
    /// #2022).
    fn draws_nothing(&self, oc: &Chunk) -> bool {
        let Some(c) = oc.find(b"bbox") else {
            return false;
        };
        let mut r = Reader::at(self.data(c), 0, false);
        [-2, 2, 2, -2].iter().all(|v| r.i32() == Some(*v))
    }

    /// A paragraph frame from the object's box and style, for paragraph
    /// text (type 0x06) whose coordinates hold no frame size: the box
    /// taken back through the object's transform gives the frame's place
    /// and height, the style's columns its width when present. Only for
    /// transforms that neither turn nor slant (a turned box is larger
    /// than the frame). Assumed from the version 21 layout (the style's
    /// `frame` section); not yet seen in a file.
    fn frame_from_hints(&self, h: &FrameHints) -> Option<(Point, Size)> {
        let b = h.bbox?;
        let [a, bb, c, dd, _, _] = h.transform.as_coeffs();
        if bb.abs() > 1e-9 || c.abs() > 1e-9 || a.abs() < 1e-9 || dd.abs() < 1e-9 {
            return None;
        }
        let inv = h.transform.inverse();
        let p0 = inv * Point::new(b.x0, b.y0);
        let p1 = inv * Point::new(b.x1, b.y1);
        let local = Rect::from_points(p0, p1);
        let width = h
            .style
            .and_then(text::frame_width_units)
            .map(|w| w * UNIT_MM)
            .filter(|w| *w > 0.0)
            .unwrap_or(local.width());
        let size = Size::new(width, local.height());
        let ok = local.x0.is_finite()
            && local.y0.is_finite()
            && size.width.is_finite()
            && size.height.is_finite()
            && size.width > 1e-3
            && size.height > 1e-3;
        ok.then(|| (Point::new(local.x0, local.y0), size))
    }

    /// The transformations of a version 3 object (argument 100): a u16, the
    /// count (u16 at 2), then 10 bytes each: the type (u16; 0x8c a matrix)
    /// and where its data starts (u16 at 6, from the argument's start).
    /// Matrices apply in file order; others (perspective, envelope, seen
    /// between two matrices) are not applied yet.
    fn read_transform_list_v3(&mut self, d: &'a [u8], arg: Arg) -> Option<Affine> {
        let t = self.read_transforms_v3(d, arg)?;
        if t.envelope.is_some() {
            self.warn_v3_envelope();
        }
        Some(t.after * t.before)
    }

    fn warn_v3_envelope(&mut self) {
        if !self.v3_effect_warned {
            self.v3_effect_warned = true;
            self.report
                .warn("an envelope of a version 3 text or group is not applied");
        }
    }

    /// The transformation list of a version 3 object: the matrices before
    /// an envelope (type 0x14), the envelope, and the matrices after it.
    fn read_transforms_v3(&mut self, d: &'a [u8], arg: Arg) -> Option<V3Transforms> {
        let g = d.get(arg.off..arg.end)?;
        let u = |k: usize| g.get(k..k + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let n = (u(2)? as usize).min(32);
        let mut t = V3Transforms {
            before: Affine::IDENTITY,
            envelope: None,
            after: Affine::IDENTITY,
        };
        let mut any = false;
        for i in 0..n {
            let (Some(kind), Some(at)) = (u(4 + 10 * i), u(4 + 10 * i + 6)) else {
                break;
            };
            match kind {
                0x8c => {
                    let mut r = self.reader_at(g, at as usize);
                    if let Some(m) = fixed_matrix(&mut r) {
                        any = true;
                        if t.envelope.is_some() {
                            t.after = m * t.after;
                        } else {
                            t.before = m * t.before;
                        }
                    }
                }
                0x14 if t.envelope.is_none() => match v3_envelope(g, at as usize) {
                    Some(e) => t.envelope = Some(e),
                    None => self
                        .report
                        .warn("an envelope of a version 3 object could not be read"),
                },
                other => {
                    if !self.v3_effect_warned {
                        self.v3_effect_warned = true;
                        self.report.warn(format!(
                            "a transformation of type 0x{other:02x} of a version 3 object is not applied"
                        ));
                    }
                }
            }
        }
        (any || t.envelope.is_some()).then_some(t)
    }

    /// Version 3 artistic text, in its coordinates argument: the character
    /// count (u16 at 11), the font (u16 at 15), character spacing, size in
    /// 1/1000 inch, word and line spacing (u16 at 17, 19, 21, 23; spacing
    /// in percent), the alignment (25: 1 left, 2 centre, 3 right), tab
    /// stops from 32, and from 132 one 3-byte record a character (a byte,
    /// the character in Windows-1252, a byte). The family comes from the
    /// file's font table; the font number is not matched to it yet.
    fn read_text_v3(&mut self, d: &'a [u8], arg: Arg) -> Option<ShapeKind> {
        let g = d.get(arg.off..arg.end)?;
        let u = |k: usize| g.get(k..k + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let n = u(11)? as usize;
        let size_in = u(19).unwrap_or(0) as f64 / 1000.0;
        let pct = |k: usize, lo: f64, hi: f64, def: f64| {
            u(k).map(|v| v as i16 as f64)
                .filter(|v| (lo..=hi).contains(v))
                .unwrap_or(def)
        };
        let raw: Vec<u8> = (0..n.min(32_000))
            .filter_map(|i| g.get(132 + 3 * i + 1).copied())
            .collect();
        let text = crate::text::decode_cp1252(&raw)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        if text.trim().is_empty() {
            return None;
        }
        let family = self
            .v3_fonts
            .first()
            .map(|f| crate::wl::family_of(f))
            .unwrap_or_else(|| "Arial".into());
        let size_pt = if size_in > 0.0 { size_in * 72.0 } else { 24.0 };
        let para = ParagraphStyle {
            char_spacing_pct: pct(17, -100.0, 2000.0, 0.0),
            word_spacing_pct: pct(21, 0.0, 2000.0, 100.0),
            leading_pct: pct(23, 0.0, 2000.0, 100.0),
            ..Default::default()
        };
        let align = match g.get(25) {
            Some(2) => TextAlign::Center,
            Some(3) => TextAlign::Right,
            _ => TextAlign::Left,
        };
        Some(ShapeKind::Text {
            spans: vec![TextSpan::new(text, family, size_pt)],
            origin: Point::ZERO,
            frame: None,
            align,
            para,
            on_path: None,
        })
    }

    /// Version 3 fill, inline in the object: the type (u8: 0 none,
    /// 1 uniform, 2 linear and 4 radial fountain) and its colour records.
    fn read_inline_fill(&mut self, d: &'a [u8], arg: Arg) -> Fill {
        let mut r = self.reader_at(d, arg.off);
        match r.u8() {
            Some(1) => self
                .read_color(&mut r)
                .map(Fill::Solid)
                .unwrap_or(Fill::None),
            Some(0) | None => Fill::None,
            // Fountain, linear (2) or radial (4): the angle (i16, tenths of
            // a degree), the start colour and the end colour.
            Some(t @ (2 | 4)) => {
                let angle = r.i16().map_or(0.0, |a| a as f64 / 10.0);
                let (Some(from), Some(to)) = (self.read_color(&mut r), self.read_color(&mut r))
                else {
                    return Fill::None;
                };
                Fill::Fountain(Fountain {
                    kind: if t == 4 {
                        FountainKind::Radial
                    } else {
                        FountainKind::Linear
                    },
                    stops: vec![Stop::new(0.0, from), Stop::new(1.0, to)],
                    angle,
                    ..Default::default()
                })
            }
            // Two-colour pattern: the tile (u32, a `bmpf` id), the tile's
            // width and height (u16, 1/1000 inch), 7 bytes, the front and
            // the back colour.
            Some(7) => {
                let (Some(tile_id), Some(w)) = (r.u32(), r.u16()) else {
                    return Fill::None;
                };
                r.skip(2 + 7);
                let (Some(front), Some(back)) = (self.read_color(&mut r), self.read_color(&mut r))
                else {
                    return Fill::None;
                };
                let size_mm = if w > 0 { w as f64 * UNIT16_MM } else { 10.0 };
                self.two_colour_pattern(tile_id, front, back, size_mm)
            }
            // PostScript texture (6) and vector pattern (10) fills: shown
            // with a stand-in pattern.
            Some(t @ (6 | 10)) => self.stand_in_fill(t as u16),
            Some(other) => {
                self.report.warn(format!(
                    "fill type {other} of a version 3 drawing not modelled yet"
                ));
                Fill::None
            }
        }
    }

    /// A two-colour pattern from the `bmpf` tile `tile_id`, a checker when
    /// the file has no such tile.
    fn two_colour_pattern(
        &mut self,
        tile_id: u32,
        front: Color,
        back: Color,
        size_mm: f64,
    ) -> Fill {
        if let Some(tile) = self.pattern_tiles.get(&tile_id) {
            let f = front.to_rgb8();
            let b = back.to_rgb8();
            let mut rgba = Vec::with_capacity(tile.front.len() * 4);
            for &on in &tile.front {
                let c = if on { f } else { b };
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            return Fill::Pattern(Pattern::Bitmap {
                png: encode_png(tile.width, tile.height, &rgba).into(),
                width_px: tile.width,
                height_px: tile.height,
                size_mm,
                placement: Default::default(),
            });
        }
        self.report
            .warn(format!("pattern {tile_id} drawn with a placeholder tile"));
        Fill::Pattern(Pattern::TwoColor {
            tile: PatternTile::Checker,
            front,
            back,
            size_mm,
            placement: Default::default(),
        })
    }

    /// The stand-in for fills whose look the file does not hold: PostScript
    /// textures (6, procedures of the program that wrote the file, named
    /// by number) and, in version 3, vector patterns (10). Grey diagonal
    /// stripes show where they are.
    fn stand_in_fill(&mut self, ftype: u16) -> Fill {
        if !self.stand_in_warned {
            self.stand_in_warned = true;
            let what = if ftype == 6 {
                "PostScript texture"
            } else {
                "vector pattern"
            };
            self.report.warn(format!(
                "{what} fills are shown with a stand-in pattern of grey stripes"
            ));
        }
        Fill::Pattern(Pattern::TwoColor {
            tile: PatternTile::DiagonalStripes,
            front: Color::cmyk_pct(0.0, 0.0, 0.0, 40.0),
            back: Color::cmyk_pct(0.0, 0.0, 0.0, 0.0),
            size_mm: 4.0,
            placement: Default::default(),
        })
    }

    /// Version 3 outline, inline in the object: flags (u8, bit 0 set when
    /// the object has an outline), width (u16, 1/1000 inch), stretch (u16,
    /// percent), nib angle (u16, tenths of a degree), a colour record.
    fn read_inline_outline(&mut self, d: &'a [u8], arg: Arg) -> Option<Stroke> {
        let mut r = self.reader_at(d, arg.off);
        let flags = r.u8()?;
        let width = r.u16()? as f64 * UNIT16_MM;
        let stretch = r.u16()?;
        let angle = r.i16()? as f64 / 10.0;
        let color = self.read_color(&mut r)?;
        if flags & 1 == 0 {
            return None;
        }
        let mut s = if width > 0.0 {
            Stroke::new(color, width)
        } else {
            Stroke::hairline(color)
        };
        s.stretch = (stretch as f64 / 100.0).clamp(0.01, 1.0);
        s.nib_angle = crate::nib_angle_read(angle, s.stretch);
        // Line caps at 32 and joins at 33 (0 butt or mitre, 1 round,
        // 2 square or bevel), then the start and end arrowhead ids (u32 at
        // 34 and 38, ids of the file's `arrw` chunks).
        let byte = |k: usize| {
            d.get(arg.off + k)
                .copied()
                .filter(|_| arg.off + k < arg.end)
        };
        s.cap = match byte(32) {
            Some(1) => LineCap::Round,
            Some(2) => LineCap::Square,
            _ => LineCap::Butt,
        };
        s.join = match byte(33) {
            Some(1) => LineJoin::Round,
            Some(2) => LineJoin::Bevel,
            _ => LineJoin::Miter,
        };
        if arg.end >= arg.off + 42 {
            let start = self.reader_at(d, arg.off + 34).u32().unwrap_or(0);
            let end = self.reader_at(d, arg.off + 38).u32().unwrap_or(0);
            s.start_arrow = self.marker_preset(start, 0);
            s.end_arrow = self.marker_preset(end, 0);
        }
        Some(s)
    }

    fn read_loda(&mut self, d: &'a [u8]) -> Option<Loda> {
        let mut l = tracedraw_cdr_format::loda::table(d, self.v)?;
        // Version 3 numbers the object types from 0 (rectangle, ellipse,
        // curve, text, bitmap), one below the later codes.
        if self.v < 4 && l.kind <= 4 {
            l.kind += 1;
        }
        Some(l)
    }

    /// The mesh of a mesh fill object (argument 19150, a version 11 file,
    /// #896): its byte length, 100, the number of column lines `C` and of
    /// row lines `R`; the `C + R` grid lines, each 100, a point count `n`,
    /// the `n` points and their `n` node types as a curve has them, then
    /// for each point the (row, column) of the mesh node it is (-1, -1
    /// for control points and points between nodes), for each point its
    /// place along the line (0 to 1, -1 for control points), the line's
    /// place across the grid (f64) and 1 for a column line, 0 for a row
    /// line; the object's transform (six f64, as in its `trfd`); then
    /// 100, `R`, `C` and the `R x C` node colours, column by column
    /// (12-byte colour records: the `R` colours of the first column, then
    /// the next column's). Nodes take their places from the lines
    /// through them and their handles from the control points next to
    /// them on those lines, so the cells keep the lines' curves. Also the
    /// mesh's edge (the first and last row and column lines), the
    /// object's outline. A record marked 150 instead of 100 (version 27,
    /// #1238) holds the colours as sized records.
    fn read_mesh(
        &mut self,
        d: &'a [u8],
        arg: Arg,
    ) -> Option<(tracedraw_core::Mesh, Option<BezPath>)> {
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        // The record's own length: the argument may run a little past it.
        let len = r.u32()? as usize;
        let end = arg.off.checked_add(len)?.min(arg.end);
        let tag = r.u32()?;
        let cols = r.u32()? as usize;
        let rows = r.u32()? as usize;
        if cols < 2 || rows < 2 || cols.saturating_mul(rows) > MESH_MAX_NODES {
            return None;
        }
        let mut pos: Vec<Option<Point>> = vec![None; rows * cols];
        // The handles of the grid lines at each node (see
        // `MeshNode::handles`), from the control points next to it.
        let mut handles: Vec<Option<[Point; 4]>> = vec![None; rows * cols];
        // Each line's curve, and whether it runs from its last node back
        // to its first.
        let mut lines: Vec<(BezPath, bool)> = Vec::with_capacity(rows + cols);
        for _ in 0..rows + cols {
            let _tag = r.u32()?;
            let n = r.u32()? as usize;
            // Each point takes 8 bytes, a type byte, 8 for its node and 8
            // for its place.
            if n == 0 || n > r.remaining() / 25 {
                return None;
            }
            let (pts, types) = self.read_points(&mut r, n)?;
            let mut first: Option<usize> = None;
            let mut last: Option<usize> = None;
            // The nodes along the line: (point index, row, column).
            let mut nodes_on_line: Vec<(usize, usize, usize)> = Vec::new();
            for (k, p) in pts.iter().enumerate() {
                let row = r.i32()?;
                let col = r.i32()?;
                if (0..rows as i32).contains(&row) && (0..cols as i32).contains(&col) {
                    let i = row as usize * cols + col as usize;
                    pos.get_mut(i)?.get_or_insert(*p);
                    first.get_or_insert(i);
                    last = Some(i);
                    nodes_on_line.push((k, row as usize, col as usize));
                }
            }
            r.skip(8 * n + 8 + 4);
            // Between two nodes in a row the control points next to each
            // are its handles towards the other (a segment of one cubic
            // in the file; a longer run keeps the outer control points).
            let is_control = |k: usize| types.get(k).is_some_and(|t| t >> 6 == 0b11);
            for pair in nodes_on_line.windows(2) {
                let ((i, r0, c0), (j, r1, c1)) = (pair[0], pair[1]);
                if j < i + 2 || !is_control(i + 1) || !is_control(j - 1) {
                    continue;
                }
                let (fwd, back) = match (r1 as i64 - r0 as i64, c1 as i64 - c0 as i64) {
                    (0, 1) => (MeshHandle::Right, MeshHandle::Left),
                    (0, -1) => (MeshHandle::Left, MeshHandle::Right),
                    (1, 0) => (MeshHandle::Down, MeshHandle::Up),
                    (-1, 0) => (MeshHandle::Up, MeshHandle::Down),
                    _ => continue,
                };
                let (Some(&h0), Some(&h1)) = (pts.get(i + 1), pts.get(j - 1)) else {
                    continue;
                };
                let set = |hs: &mut Option<[Point; 4]>, at: Point, h: MeshHandle, p: Point| {
                    hs.get_or_insert([at; 4])[h as usize] = p;
                };
                let (Some(&Some(p0)), Some(&Some(p1))) =
                    (pos.get(r0 * cols + c0), pos.get(r1 * cols + c1))
                else {
                    continue;
                };
                set(handles.get_mut(r0 * cols + c0)?, p0, fwd, h0);
                set(handles.get_mut(r1 * cols + c1)?, p1, back, h1);
            }
            lines.push((build_path(&pts, &types).0, first > last));
        }
        let mut colours = Vec::with_capacity(rows * cols);
        if tag >= MESH_SIZED_COLOURS {
            // Records marked 150: the transform (six f64), the mark and the
            // counts follow the lines, then each node's colour as a sized
            // record (see `read_mesh_sized_colour`); 12 bytes close it.
            r.skip(48);
            let _tag = r.u32()?;
            if r.u32()? as usize != rows || r.u32()? as usize != cols {
                return None;
            }
            for _ in 0..rows * cols {
                let size = r.u32()? as usize;
                let at = r.pos;
                if at.checked_add(size)? > end {
                    return None;
                }
                let mut c = self.reader_at(data, at);
                colours.push(self.read_mesh_sized_colour(&mut c, size)?);
                r.skip(size);
            }
        } else {
            // The colour grid closes the record.
            let grid = end.checked_sub(12 + rows * cols * 12)?;
            if grid < r.pos {
                return None;
            }
            let mut g = self.reader_at(data, grid);
            let _tag = g.u32()?;
            if g.u32()? as usize != rows || g.u32()? as usize != cols {
                return None;
            }
            for _ in 0..rows * cols {
                colours.push(self.read_color(&mut g)?);
            }
        }
        let mut nodes = Vec::with_capacity(rows * cols);
        for (i, handles) in handles.into_iter().enumerate() {
            // A node with handles on some lines only (the others left on
            // the node) draws straight thirds on the others.
            nodes.push(tracedraw_core::MeshNode {
                pos: (*pos.get(i)?)?,
                color: *colours.get((i % cols) * rows + i / cols)?,
                alpha: 1.0,
                handles,
            });
        }
        // The edge: the first row, the last column, the last row and the
        // first column, round in that order (rows follow the columns).
        let edge = [
            (lines.get(cols), false),
            (lines.get(cols - 1), false),
            (lines.get(cols + rows - 1), true),
            (lines.first(), true),
        ];
        let mut path = BezPath::new();
        for (line, back) in edge {
            let (curve, reversed) = line?;
            let mut segs: Vec<tracedraw_core::geometry::PathSeg> = curve.segments().collect();
            if back != *reversed {
                segs.reverse();
                for s in segs.iter_mut() {
                    *s = s.reverse();
                }
            }
            for s in segs {
                if path.elements().is_empty() {
                    path.move_to(tracedraw_core::geometry::ParamCurve::start(&s));
                }
                path.push(s.as_path_el());
            }
        }
        path.close_path();
        let edge = (path.elements().len() > 2).then_some(path);
        Some((
            tracedraw_core::Mesh {
                rows: rows as u32 - 1,
                cols: cols as u32 - 1,
                nodes,
                smooth: false,
            },
            edge,
        ))
    }

    /// A mesh node's colour in a record marked 150: byte 1, the colour's
    /// length (12) and the colour as everywhere else; what follows (byte 7,
    /// a length of 16 and 16 bytes, zeros in the samples) is not read.
    fn read_mesh_sized_colour(&mut self, r: &mut Reader, size: usize) -> Option<Color> {
        if size < 17 {
            return None;
        }
        let _kind = r.u8()?;
        if r.u32()? != 12 {
            return None;
        }
        self.read_color(r)
    }

    fn read_polygon_info(&mut self, d: &'a [u8], arg: Arg) -> Option<PolygonInfo> {
        let mut r = self.reader_at(d, arg.off);
        if self.v < 13 {
            r.skip(4);
        }
        let num_angles = r.u32()?;
        // "next point" fields; the second u32 is a second next point when
        // the first is 0 or 1, unknown data otherwise. Either way 4 bytes.
        let _next_point1 = r.u32()?;
        let _next_point2 = r.u32()?;
        if self.v >= 13 {
            r.skip(4);
        }
        let rx = r.f64()?;
        let ry = r.f64()?;
        let cx = r.coord()?;
        let cy = r.coord()?;
        if !rx.is_finite() || !ry.is_finite() {
            return None;
        }
        Some(PolygonInfo {
            num_angles,
            rx,
            ry,
            cx,
            cy,
        })
    }

    /// The step count of a blend's linked group (`LIST lnkg` whose own
    /// `lgob` holds a `loda` of object type 7): the first u16 of its
    /// argument of type 3000 (the u16 after it is 0 in versions 9 and 13
    /// and holds another value in version 25). `None` for other linked
    /// groups (a contour's is of type 15, and a type 7 record with a style
    /// string is an object of its own). Read from two files saved by
    /// versions 9 and 13 with the default 20 steps and the version 25 file
    /// of #980 (see CLEANROOM.md).
    ///
    /// A value outside 1..=999 is no step count the program can save: the
    /// field holds something else in this file (another version's layout),
    /// so the blend gets the default 20 steps with a warning naming the
    /// value. It used to be kept to 999, which drew such blends with 999
    /// steps each and could take all the memory (#980).
    fn blend_steps(&mut self, group: &Chunk) -> Option<(u32, crate::blend_record::Settings)> {
        let lgob = group.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        if l.kind != 7 {
            return None;
        }
        // A record with a style string of its own, as the drawing's
        // objects have, is an object the file counts, not the record of a
        // blend between its neighbours: drawn as one, it floods the
        // picture (a version 25 file, #980; that record also carries the
        // running object number of argument 100, as objects do). An empty
        // style string ("{}") alone says nothing: the blend record of a
        // version 19 file holds one and no object number, and the blend
        // was left out, only its two ends drawn (#4316).
        let counted = l.args.iter().any(|a| a.ty == ARG_LEGACY_TRANSFORM);
        let styled = l.args.iter().any(|a| {
            a.ty == ARG_STYLE_STRING
                && self.read_object_style_string(d, *a).is_none_or(|t| {
                    let t: String = t
                        .chars()
                        .filter(|c| *c != '\0' && !c.is_whitespace())
                        .collect();
                    !(t.is_empty() || t == "{}" || only_empty_sections(&t))
                })
        });
        if counted || styled {
            return None;
        }
        let arg = l.args.iter().find(|a| a.ty == ARG_BLEND_STEPS)?;
        // The count is the low 16 bits: versions 9 and 13 leave the high
        // ones 0, version 25 keeps another value there (#980).
        let raw = self.reader_at(d, arg.off).u16().map(u32::from);
        // The accelerations, rotation and colour direction (#1192).
        let settings = d
            .get(arg.off..arg.end)
            .and_then(|a| crate::blend_record::decode(a, self.v))
            .unwrap_or_default();
        let steps = match raw {
            Some(n @ 1..=tracedraw_core::live::MAX_BLEND_STEPS) => n,
            other => {
                let value = other.map_or_else(|| "nothing".to_owned(), |n| n.to_string());
                log::warn!(
                    "blend step count of a version {} file reads {value}; {BLEND_DEFAULT_STEPS} steps used",
                    self.v
                );
                self.report.warn(format!(
                    "a blend's step count reads {value}, not 1 to {}; drawn with {BLEND_DEFAULT_STEPS} steps",
                    tracedraw_core::live::MAX_BLEND_STEPS
                ));
                BLEND_DEFAULT_STEPS
            }
        };
        Some((steps, settings))
    }

    /// The extrusion entry of a version 16+ `trfd` (type 4, #5999) whose
    /// body starts at `at` (after the entry type): 6 zero bytes, then a
    /// record marked 1300 with its length less 8; from the record's
    /// start, the vanishing point (two i32) at 68, the size of the far
    /// face in percent of the near one at 80 (u16; 80 in the one file
    /// seen, whose far faces lie a fifth of the way towards the point)
    /// and the colour of the faces as a sized colour (byte 1, length 12,
    /// the colour) at 89, two more colours at 132 and 175 and a flags
    /// byte at 218: 2 in the file with one colour (#5999), 4 in the one
    /// whose faces are shaded from the second colour to the third
    /// (#6067). None when the record is not laid out so.
    fn extrusion_entry(&mut self, d: &'a [u8], at: usize) -> Option<ExtrudeEntry> {
        let rec = at.checked_add(6)?;
        if self.reader_at(d, rec).u32()? != 1300 || self.reader_at(d, rec + 4).u32()? < 98 {
            return None;
        }
        let mut r = self.reader_at(d, rec + 68);
        let x = f64::from(r.i32()?) * UNIT_MM;
        let y = f64::from(r.i32()?) * UNIT_MM;
        let size = self.reader_at(d, rec + 80).u16()?;
        if !(1..=99).contains(&size) {
            return None;
        }
        let flags = self.reader_at(d, rec + 218).u8().unwrap_or(0);
        let mut color_at = |at: usize| {
            let mut r = self.reader_at(d, at);
            if r.u8()? == 1 && r.u32()? == 12 {
                self.read_color(&mut r)
            } else {
                None
            }
        };
        let color = color_at(rec + 89);
        // Shaded faces (#6067): the flags after the third colour have 4
        // where the faces with one colour (#5999) have 2; the shade runs
        // from the second colour at the object to the third at the far
        // face.
        let shade = if flags & 0x06 == 0x04 {
            color_at(rec + 132).zip(color_at(rec + 175))
        } else {
            None
        };
        Some(ExtrudeEntry {
            vanishing: Point::new(x, y),
            share: f64::from(100 - size) / 100.0,
            color: if shade.is_some() { None } else { color },
            shade,
        })
    }

    /// The drop shadow of a linked group whose own `lgob` holds a `loda`
    /// of object type 23 ([`OBJ_DROP_SHADOW`]): an empty group that
    /// follows the object it shadows (version 15, #3222; later versions
    /// keep a picture of the shadow in the group, drawn as it is). Its
    /// argument of type 3000 is a record of 119 bytes starting with u32
    /// 0x514 and u32 111 (offsets from the record's start): the offset
    /// as two i32 in the units of the coordinates at 8 and 12, the
    /// opacity as a u32 out of 255 at 16, the feathering as a u32 at 20,
    /// the colour at 57 and the merge code at 103 (9 multiplies, 0
    /// Normal, as the transparency record's). The other fields are not
    /// read; the shadow is flat, feathered in the middle.
    ///
    /// Versions 23 and 24 start the record with u32 0x898 and u32 111
    /// and keep no picture (#4301, as the reporter's one-setting saves
    /// showed): the offset and the feathering where version 15 has them,
    /// the opacity out of 250 at 16, the kind at 24 (4 an inner shadow),
    /// the colour at 61 and the merge code at 107. Other kinds of that
    /// record (a perspective shadow among them) are not read yet: they
    /// are left out with a warning, as are records of other layouts.
    fn drop_shadow_record(&mut self, group: &Chunk) -> Option<CdrShadow> {
        let lgob = group.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        if l.kind != OBJ_DROP_SHADOW {
            return None;
        }
        let arg = l.args.iter().find(|a| a.ty == ARG_BLEND_STEPS)?;
        let rec = d.get(arg.off..arg.end)?;
        let newer = match rec.get(..8) {
            Some([0x14, 0x05, 0, 0, 0x6f, 0, 0, 0]) if rec.len() >= DROP_SHADOW_RECORD_LEN => false,
            Some([0x98, 0x08, 0, 0, 0x6f, 0, 0, 0]) if rec.len() >= DROP_SHADOW_RECORD_LEN_NEWER => {
                true
            }
            _ => {
                let head: Vec<u8> = rec.iter().copied().take(8).collect();
                self.report.warn(format!(
                    "a drop shadow record of an unknown layout ({head:02x?}, {} bytes); shadow left out",
                    rec.len()
                ));
                return Some(CdrShadow::Unread);
            }
        };
        let inner = if newer {
            match self.reader_at(rec, 24).u32()? {
                4 => true,
                kind => {
                    self.report.warn(format!(
                        "a drop shadow of kind {kind} (a perspective shadow, perhaps) is not read yet; shadow left out"
                    ));
                    return Some(CdrShadow::Unread);
                }
            }
        } else {
            false
        };
        let mut r = self.reader_at(rec, 8);
        let dx = f64::from(r.i32()?) * UNIT_MM;
        let dy = f64::from(r.i32()?) * UNIT_MM;
        let full = if newer { 250 } else { 255 };
        let opacity = f64::from(r.u32()?.min(full)) / f64::from(full);
        let feather = f64::from(r.u32()?.min(500));
        let mut r = self.reader_at(rec, if newer { 61 } else { 57 });
        let color = self.read_color(&mut r)?;
        let merge = match self.reader_at(rec, if newer { 107 } else { 103 }).u32()? {
            9 => tracedraw_core::live::MergeMode::Multiply,
            0 => tracedraw_core::live::MergeMode::Normal,
            code => {
                self.report.warn(format!(
                    "drop shadow merge mode {code} not read; the shadow multiplies"
                ));
                tracedraw_core::live::MergeMode::Multiply
            }
        };
        let offset = tracedraw_core::geometry::Vec2::new(dx, dy);
        let blur = feather * DROP_SHADOW_FEATHER_MM;
        if inner {
            // The same record serves a perspective shadow (a group after
            // its object, #5506): its direction at 40 in millionths of a
            // degree, counter-clockwise from straight up off the object's
            // bottom edge, and at 44 an f64, how far it reaches across that
            // edge for the object's height.
            let turn = f64::from(self.reader_at(rec, 40).i32()?) / 1e6;
            let reach = self.reader_at(rec, 44).f64()?;
            let edge = self.reader_at(rec, 36).u32()?;
            // Edge 0 is a flat drop shadow, cast by the record's offset
            // (#6067, a version 27 file: 0 at 36 and 40, 1.0 at 44, the
            // shadow down and to the left as its offset says); read as a
            // perspective one it stood straight up over its object.
            let (perspective, cast) = if edge == 0 {
                (None, offset)
            } else {
                (
                    perspective_shadow(turn, reach, edge),
                    tracedraw_core::geometry::Vec2::ZERO,
                )
            };
            return Some(CdrShadow::InnerOrPerspective(
                Box::new(tracedraw_core::live::Effect::InnerShadow {
                    offset,
                    color,
                    opacity,
                    blur,
                    merge,
                    spread: 0.0,
                }),
                tracedraw_core::document::Shadow {
                    offset: cast,
                    opacity,
                    blur,
                    color,
                    merge,
                    perspective,
                    ..Default::default()
                },
            ));
        }
        Some(if inner {
            CdrShadow::Inner(Box::new(tracedraw_core::live::Effect::InnerShadow {
                offset,
                color,
                opacity,
                blur,
                merge,
                spread: 0.0,
            }))
        } else {
            CdrShadow::Outer(tracedraw_core::document::Shadow {
                offset,
                opacity,
                blur,
                color,
                merge,
                ..Default::default()
            })
        })
    }

    /// A painterly brush stroke's linked group (object type 39, #6562):
    /// its colour, its size (mm), the brush, and the number of the object
    /// it is drawn round, when the record names it.
    fn painter_record(
        &mut self,
        group: &Chunk,
    ) -> Option<(Color, f64, tracedraw_core::painterly::Painterly, Option<PainterObject>)> {
        let lgob = group.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        if l.kind != OBJ_PAINTER {
            return None;
        }
        let style = *l.args.iter().find(|a| a.ty == ARG_STYLE_STRING)?;
        let style = self.read_object_style_string(d, style)?;
        let (color, size, brush) = text::painter_outline(&style)?;
        // The link table names the object when the file has one (#6946:
        // six strokes listed before their six photos, linked 1 to 2, 3 to
        // 4 and so on, while argument 10 held 3, 9, 8, 7, 8 and 6).
        let object = match self.linked_object(group) {
            Some(n) => Some(PainterObject::Linked(n)),
            None => l
                .args
                .iter()
                .find(|a| a.ty == ARG_PAINTER_OBJECT)
                .and_then(|a| self.reader_at(d.get(..a.end)?, a.off).u32())
                .map(PainterObject::Named),
        };
        self.painter_links = true;
        Some((color, size, brush, object))
    }

    /// The number (`spnd`) of the object a linked group is linked to in
    /// the link table (`lnkt`), looked up both ways.
    fn linked_object(&mut self, group: &Chunk) -> Option<u32> {
        if self.links.is_empty() {
            return None;
        }
        let sp = group.children.iter().find(|k| k.is(b"spnd"))?;
        let n = self.reader(self.data(sp)).u32()?;
        self.links.get(&n).copied().or_else(|| {
            self.links
                .iter()
                .filter(|&(_, &o)| o == n)
                .map(|(&g, _)| g)
                .min()
        })
    }

    /// The offset (mm) of a contour's linked group (`LIST lnkg` whose own
    /// `lgob` holds a `loda` of object type 15), in the units of the
    /// coordinates, and its side when the record tells it (`Some(true)`
    /// inside). The argument of type 3000 is 44 bytes in the version 9
    /// file of #597: the offset (u32), the step count (u16), a u16 of
    /// flags (0x2f there) and three colours. In versions 19 and 24 (the
    /// files of #5329) it is 185 bytes: a u32, the record's length less 8
    /// (u32 177), then the offset, the step count and the flags, whose bit
    /// 0x04 marks an inside contour, and the colours. `None` for other
    /// linked groups and other layouts, whose steps then stay plain
    /// objects.
    fn contour_record(&mut self, group: &Chunk) -> Option<(f64, Option<bool>)> {
        let lgob = group.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        if l.kind != OBJ_CONTOUR_GROUP {
            return None;
        }
        let arg = l.args.iter().find(|a| a.ty == ARG_BLEND_STEPS)?;
        let (raw, side) = match arg.end.checked_sub(arg.off)? {
            CONTOUR_RECORD_LEN => (self.reader_at(d, arg.off).u32()?, None),
            // The argument may be padded to a multiple of 4 bytes.
            CONTOUR_RECORD_LEN_NEWER..=188 => {
                let mut r = self.reader_at(d, arg.off);
                let _ = r.u32()?;
                if r.u32()? as usize != CONTOUR_RECORD_LEN_NEWER - 8 {
                    return None;
                }
                let raw = r.u32()?;
                let _steps = r.u16()?;
                let flags = r.u16()?;
                (raw, Some(flags & CONTOUR_FLAG_INSIDE != 0))
            }
            _ => return None,
        };
        let offset = raw as f64 * UNIT_MM;
        (offset > 1e-4 && offset.is_finite()).then_some((offset, side))
    }

    /// Remember that the object list `c` was read as `shape`, by its
    /// static id (`usdn`), when the package names blends (#986).
    fn note_static_id(&mut self, c: &Chunk, shape: tracedraw_core::ShapeId) {
        if self.static_ids.is_none() {
            return;
        }
        let Some(k) = c.children.iter().find(|k| k.is(b"usdn")) else {
            return;
        };
        let Some(u) = self.reader_at(self.data(k), 0).uint() else {
            return;
        };
        if let Some(m) = self.static_ids.as_mut() {
            m.insert(u, shape);
        }
    }

    /// `steps` for the next blend of the file, within what the file's
    /// blends may still take together ([`FILE_BLEND_STEPS`]); past that
    /// each blend gets one step, with a warning, so a file of thousands
    /// of blends opens without filling the memory (#980).
    fn budget_blend_steps(&mut self, steps: u32) -> u32 {
        let granted = steps.min(self.blend_steps_left).max(1);
        if granted < steps {
            log::warn!("blend steps past {FILE_BLEND_STEPS} in one file; a blend drawn with {granted} of its {steps}");
            self.report.warn(format!(
                "the file's blends ask for more than {FILE_BLEND_STEPS} steps together; the later ones are drawn with fewer"
            ));
        }
        self.blend_steps_left = self.blend_steps_left.saturating_sub(granted);
        granted
    }

    /// An object's `ftil`: six f64, the matrix its fill's tiles are laid
    /// by (rows a c e; b d f as in `trfd`, the offsets in coordinate
    /// units). `None` when it cannot be read, or leaves the tiles as they
    /// are (no turn, scale or skew).
    fn fill_transform(&self, d: &[u8]) -> Option<Affine> {
        let mut r = self.reader(d);
        let unit = if self.v16() { UNIT16_MM } else { UNIT_MM };
        let (a, c, e, b, dd, f) = (r.f64()?, r.f64()?, r.f64()?, r.f64()?, r.f64()?, r.f64()?);
        let m = Affine::new([a, b, c, dd, e * unit, f * unit]);
        let linear = [a, b, c, dd];
        if !m.as_coeffs().iter().all(|x| x.is_finite())
            || (a * dd - b * c).abs() < 1e-9
            || linear
                .iter()
                .zip([1.0, 0.0, 0.0, 1.0])
                .all(|(x, i)| (x - i).abs() < 1e-9)
        {
            return None;
        }
        Some(m)
    }

    /// `obj `: one object, built from its `loda` (attributes) and `trfd`.
    fn read_object(
        &mut self,
        oc: &Chunk,
        id: tracedraw_core::ShapeId,
        page_size: Size,
    ) -> Option<Shape> {
        let mut loda = None;
        let mut trfd = None;
        let mut ftil = None;
        let mut envds: Vec<&Chunk> = Vec::new();
        oc.walk(&mut |c, _| {
            if (c.is(b"loda") || c.is(b"lobj")) && loda.is_none() {
                loda = Some(c);
            } else if c.is(b"ftil") && ftil.is_none() {
                ftil = Some(c);
            } else if c.is(b"trfd") && trfd.is_none() {
                trfd = Some(c);
            } else if c.is(b"envd") && trfd.is_some() {
                envds.push(c);
            }
        });
        let loda = loda?;
        self.pending_clip = None;
        self.pending_on_path = None;
        self.pending_text_transform = None;
        self.pending_frame_number = None;
        self.pending_length_corners = [false; 4];
        let mut v3_envelope_of: Option<(Affine, Rect, tracedraw_core::envelope::Frame, Affine)> =
            None;
        let chain = trfd
            .map(|t| self.read_transform_chain(t, &envds))
            .unwrap_or_default();
        let mut transform = self.outer_transform * chain.matrices();
        // The matrix a fountain fill's angle turns with (see below): all
        // of them, also when an envelope bends the outline.
        let mut fill_axes: Option<Affine> = None;
        let mut unbent: Option<BezPath> = None;

        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let kind_code = l.kind;
        if kind_code == OBJ_GUIDE {
            self.last_was_guide = true;
            let line = l.args.iter().find(|a| a.ty == ARG_GUIDE_LINE);
            match line.and_then(|a| self.read_guide(d, *a, page_size)) {
                Some(g) => self.guides.push(g),
                None => self.report.warn("a guideline could not be read"),
            }
            return None;
        }
        log::debug!(
            "object type 0x{kind_code:02x}, args (type, bytes): {:?}",
            l.args
                .iter()
                .map(|a| (a.ty, a.end.saturating_sub(a.off)))
                .collect::<Vec<_>>()
        );
        if log::log_enabled!(log::Level::Trace) {
            for a in &l.args {
                let bytes = d.get(a.off..a.end.min(a.off + 192)).unwrap_or(&[]);
                let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
                log::trace!("  arg {}: {}", a.ty, hex.join(" "));
            }
        }

        let mut fill = Fill::None;
        let mut stroke: Option<Stroke> = None;
        let mut name: Option<String> = None;
        let mut hidden = false;
        let mut wrap_style: Option<u32> = None;
        let mut wrap_offset: Option<u32> = None;
        let mut winding: Option<u32> = None;
        let mut coords: Option<Arg> = None;
        let mut polygon: Option<PolygonInfo> = None;
        let mut style_id: Option<u32> = None;
        let mut style_string: Option<String> = None;
        let mut opacity = 1.0;
        let mut lens: Option<tracedraw_core::live::Lens> = None;
        let mut mesh: Option<Arg> = None;
        // A graded transparency of a version 11 or 15 file (a mask and its
        // target).
        let mut v11_mask: Option<(Fill, u8)> = None;
        // Where a version 15 graded transparency starts and ends, in the
        // object's own space.
        let mut v15_mask_axis: Option<(Point, Point)> = None;
        // A version 16+ graded transparency whose record holds no points:
        // its run in the object's box, from its greys' fill (#6407).
        let mut mask_frame: Option<tracedraw_core::style::FountainHandles> = None;
        // Where a linear fountain fill starts and ends, in the object's own
        // space (argument 12010 before version 16, #5587).
        let mut fill_axis: Option<(Point, Point)> = None;
        // A version 16+ uniform transparency held in argument 8000 (#1706).
        let mut record_opacity: Option<f64> = None;
        // A version 16+ transparency record read on its own, for a style
        // string that does not say what the transparency is (#2960).
        let mut record_transparency: Option<RecordTransparency> = None;
        // How a version 13 to 15 transparency mixes with what lies beneath.
        let mut record_merge = tracedraw_core::live::MergeMode::Normal;

        for arg in &l.args {
            match arg.ty {
                ARG_STYLE => style_id = self.reader_at(d, arg.off).uint(),
                ARG_STYLE_STRING => style_string = self.read_object_style_string(d, *arg),
                ARG_OPACITY => {
                    if let Some(axis) = self.read_graded_transparency_axis(d, *arg) {
                        v15_mask_axis = Some(axis);
                    } else {
                        mask_frame = self.read_graded_transparency_frame(d, *arg);
                    }
                    record_transparency = self.read_transparency_record_v16(d, *arg);
                    record_merge = self.read_transparency_merge(d, *arg);
                    if let Some(l) = self.read_lens(d, *arg) {
                        lens = Some(l);
                    } else if self.is_lens_record(d, *arg) {
                        // A lens of a kind not read: the object is drawn
                        // as it is, opaque. Read as a transparency, its
                        // bytes made a grey logo under a lens fully
                        // transparent, and it was missing (#4693).
                        record_transparency = None;
                    } else if let Some((o, m)) = self.read_transparency_v11(d, *arg) {
                        opacity = o;
                        v11_mask = m;
                    } else if let Some((m, axis)) = self.read_graded_transparency_v15(d, *arg) {
                        v11_mask = Some(m);
                        v15_mask_axis = axis;
                    } else if let Some(o) = self.read_uniform_transparency_record(d, *arg) {
                        record_opacity = Some(o);
                    } else if self.v < 16 && record_transparency.is_some() {
                        // Versions 13 to 15: the record read above is the
                        // transparency, not the bytes the oldest files
                        // keep their amount in (#3222).
                    } else if let Some(o) = self.read_opacity(d, *arg) {
                        opacity = o;
                    }
                }
                // Before version 4 the fill, the outline and the matrix are
                // stored inline.
                ARG_FILL if self.v < 4 => fill = self.read_inline_fill(d, *arg),
                ARG_OUTLINE if self.v < 4 => stroke = self.read_inline_outline(d, *arg),
                ARG_LEGACY_TRANSFORM if self.v < 4 => {
                    if let Some(t) = self.read_transforms_v3(d, *arg) {
                        transform = self.outer_transform * t.after * t.before;
                        v3_envelope_of = t.envelope.map(|(r, f)| (t.before, r, f, t.after));
                    }
                }
                ARG_FILL_AXIS if (13..16).contains(&self.v) => {
                    fill_axis = self.read_fill_axis(d, *arg);
                }
                ARG_FILL if self.v >= 4 => {
                    if let Some(fid) = self.reader_at(d, arg.off).u32() {
                        if let Some(f) = self.fills.get(&fid) {
                            fill = f.fill.clone();
                        }
                    }
                }
                ARG_OUTLINE if self.v >= 4 => {
                    if let Some(oid) = self.reader_at(d, arg.off).u32() {
                        if let Some(o) = self.outlines.get(&oid) {
                            stroke = o.stroke.clone();
                        }
                    }
                }
                ARG_COORDS => coords = Some(*arg),
                ARG_NAME => {
                    if let Some(s) = d.get(arg.off..arg.end) {
                        let s = self.read_name(s);
                        if !s.is_empty() {
                            name = Some(s);
                        }
                    }
                }
                ARG_POLYGON => polygon = self.read_polygon_info(d, *arg),
                ARG_CLIP_CONTENTS => self.pending_clip = self.reader_at(d, arg.off).u32(),
                ARG_HIDDEN => hidden = self.reader_at(d, arg.off).u32().is_some_and(|h| h != 0),
                ARG_WRAP_STYLE => wrap_style = self.reader_at(d, arg.off).u32(),
                ARG_WRAP_OFFSET => wrap_offset = self.reader_at(d, arg.off).u32(),
                ARG_WINDING => winding = self.reader_at(d, arg.off).u32(),
                ARG_MESH if kind_code == OBJ_MESH => mesh = Some(*arg),
                _ => {}
            }
        }

        // A shape without an outline argument takes its style's outline
        // (versions 7 to 15, whose objects name a `stlt` style): seen in
        // version 14 and 15 files whose previews and exports draw such
        // shapes with the default style's hairline.
        let shape_kind = matches!(
            kind_code,
            OBJ_RECT | OBJ_ELLIPSE | OBJ_CURVE | OBJ_POLYGON | OBJ_PATH
        );
        if shape_kind && self.v >= 7 && !l.args.iter().any(|a| a.ty == ARG_OUTLINE) {
            if let Some(o) = style_id
                .and_then(|sid| self.style_defaults(sid).outl_id)
                .and_then(|o| self.outlines.get(&o))
            {
                stroke = o.stroke.clone();
            }
        }
        let mut kind = match kind_code {
            OBJ_ARTISTIC_TEXT if self.v < 4 => coords.and_then(|a| self.read_text_v3(d, a)),
            OBJ_ARTISTIC_TEXT | OBJ_PARAGRAPH_TEXT => {
                let frame = FrameHints {
                    style: style_string.as_deref(),
                    bbox: self.object_bbox(oc),
                    transform,
                };
                self.build_text(kind_code, d, coords, oc, style_id, &fill, frame)
            }
            OBJ_CONNECTOR => self.read_connector(oc),
            OBJ_EMBEDDED => {
                let storage = name.clone().or_else(|| ole_link_storage(self, oc));
                // Where the object's own space lands on the page.
                let on_page =
                    Affine::translate((page_size.width / 2.0, page_size.height / 2.0)) * transform;
                self.read_embedded(d, coords, storage.as_deref(), on_page)
            }
            // A mesh fill object's outline is a curve.
            OBJ_MESH => coords.and_then(|a| self.read_geometry(OBJ_CURVE, d, a, polygon)),
            _ => coords.and_then(|a| self.read_geometry(kind_code, d, a, polygon)),
        };
        // Its fill is the mesh and its outline the mesh's edge (the
        // coordinates can keep the outline the object had before its
        // nodes were moved); one that cannot be read keeps the curve and
        // the fill record's colour.
        if kind_code == OBJ_MESH && kind.is_some() {
            match mesh.and_then(|a| self.read_mesh(d, a)) {
                Some((m, edge)) => {
                    fill = Fill::Mesh(m);
                    if let Some(path) = edge {
                        self.pending_node_types.clear();
                        kind = Some(ShapeKind::Path { path, closed: true });
                    }
                }
                None => self
                    .report
                    .warn("a mesh fill could not be read; the object keeps a plain fill"),
            }
        }
        if let (Some(n), Some(_)) = (self.pending_frame_number.take(), &kind) {
            self.frame_shapes.push((n, id));
        }
        let mut kind = match kind {
            Some(k) => k,
            None => {
                // (A bitmap whose picture is missing has said so already.)
                match kind_code {
                    OBJ_ARTISTIC_TEXT | OBJ_PARAGRAPH_TEXT | OBJ_EMBEDDED | OBJ_BITMAP => {}
                    other if coords.is_none() && self.draws_nothing(oc) => {
                        log::debug!("object type 0x{other:02x} with the empty box: draws nothing");
                        self.last_drew_nothing = true;
                    }
                    other => self
                        .report
                        .warn(format!("object type 0x{other:02x} not modelled yet")),
                }
                return None;
            }
        };
        // A version 3 envelope bends the shape itself: its outline goes
        // through the matrices before the envelope, is mapped from the
        // envelope's box onto its frame, and keeps the matrices after.
        if let Some((before, rect, frame, after)) = v3_envelope_of {
            let closed = match &kind {
                ShapeKind::Path { closed, .. } => Some(*closed),
                ShapeKind::Rect { .. } | ShapeKind::Ellipse { .. } => Some(true),
                _ => None,
            };
            match closed {
                Some(closed) => {
                    let local = Shape::new(id, kind.clone()).local_path();
                    let path = tracedraw_core::envelope::apply_in(
                        &(before * local),
                        rect,
                        &frame,
                        false,
                        tracedraw_core::envelope::Mapping::Putty,
                    );
                    kind = ShapeKind::Path { path, closed };
                    transform = self.outer_transform * after;
                }
                None => self.warn_v3_envelope(),
            }
        }
        let mut live_envelope = None;
        // A version 16+ envelope bends the outline the same way: through
        // the matrices before it, each envelope and the matrices between
        // them; the matrices after the last stay the object's transform.
        if !chain.warps.is_empty() {
            match bendable(&kind) {
                Some(closed) => {
                    let local = Shape::new(id, kind.clone()).local_path();
                    let path = chain.bend(&(chain.before * local.clone()));
                    kind = ShapeKind::Path { path, closed };
                    fill_axes = Some(transform);
                    unbent = Some(local);
                    transform = self.outer_transform * chain.last_after();
                }
                // Artistic text keeps its letters and takes the envelope
                // as a live one (#2368): one envelope after matrices that
                // only move and scale, so the frame can be carried into
                // the text's own space, its box mapped onto it there as
                // the file maps the box of the letters. The matrices
                // stay the text's transform.
                None => match text_envelope(&kind, &chain, {
                    use tracedraw_core::geometry::Shape as _;
                    let b = Shape::new(id, kind.clone()).local_path().bounding_box();
                    (b.width() > 1e-9 && b.height() > 1e-9).then_some(b)
                }) {
                    Some(effect) => live_envelope = Some(effect),
                    None => {
                        if !self.envelope_warned {
                            self.envelope_warned = true;
                            self.report
                                .warn("an envelope of a text or picture is not applied");
                        }
                    }
                },
            }
        }
        // A version 16+ distortion (#1715) becomes TraceDraw's live
        // distortion, in the space the matrices before it make: the
        // object keeps its kind when they only turn, move and scale it
        // evenly (the distortion is applied in its own space, the centre
        // taken back there), else it becomes its outline through them.
        // Distortions applied one over another (#1824) are baked into the
        // outline in order, each about its own centre in the space the
        // matrices before it make, and the last stays live on the result.
        let mut distortion = None;
        if let Some((dist, earlier)) = chain.distortions.split_last() {
            use tracedraw_core::geometry::Shape as _;
            let local = Shape::new(id, kind.clone()).local_path();
            match bendable(&kind) {
                Some(closed) if !earlier.is_empty() => {
                    let mut path = chain.before * local;
                    for e in earlier {
                        match live_distortion(&e.entry, e.entry.center, path.bounding_box()) {
                            Some(d) => path = tracedraw_core::distort::distort(&path, d),
                            None => self.report.warn(format!(
                                "a distortion of kind {} is not read; the object opens without it",
                                e.entry.kind
                            )),
                        }
                        path = e.after * path;
                    }
                    distortion =
                        live_distortion(&dist.entry, dist.entry.center, path.bounding_box());
                    kind = ShapeKind::Path { path, closed };
                    fill_axes = Some(transform);
                    transform = self.outer_transform * dist.after;
                }
                Some(_) if even_scale(chain.before).is_some() => {
                    let center = chain.before.inverse() * dist.entry.center;
                    distortion = live_distortion(&dist.entry, center, local.bounding_box());
                }
                Some(closed) => {
                    let path = chain.before * local;
                    distortion =
                        live_distortion(&dist.entry, dist.entry.center, path.bounding_box());
                    if distortion.is_some() {
                        kind = ShapeKind::Path { path, closed };
                        fill_axes = Some(transform);
                        transform = self.outer_transform * dist.after;
                    }
                }
                None => self
                    .report
                    .warn("a distortion of a text or picture is not applied"),
            }
            if distortion.is_none() && bendable(&kind).is_some() {
                self.report.warn(format!(
                    "a distortion of kind {} is not read; the object opens undistorted",
                    dist.entry.kind
                ));
            }
        }

        // Version 16+ perspectives (#2691) become TraceDraw's live
        // perspective: the matrices and perspectives up to the last one
        // make one projective map from the object's own space, which takes
        // the corners of its box where the file puts them; the matrices
        // after it stay the object's transform.
        let mut perspective = None;
        if let Some(g) = chain.projective {
            use tracedraw_core::geometry::Shape as _;
            let b = Shape::new(id, kind.clone()).local_path().bounding_box();
            if b.width() > 1e-9 && b.height() > 1e-9 {
                let corners = [
                    Point::new(b.x0, b.y0),
                    Point::new(b.x1, b.y0),
                    Point::new(b.x1, b.y1),
                    Point::new(b.x0, b.y1),
                ]
                .map(|p| map3(&g, p));
                if corners.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
                    perspective = Some(tracedraw_core::live::Effect::Perspective { corners });
                    fill_axes = Some(transform);
                    transform = self.outer_transform * chain.after_perspective;
                }
            }
        }

        // Version 16+: the outline's mitre limit is in the object's style
        // string (the outline record leaves it out, #384).
        if let (Some(s), Some(a)) = (
            stroke.as_mut(),
            style_string.as_deref().and_then(text::object_miter_limit),
        ) {
            s.miter_limit = a;
        }

        // Version 16+: the outline's place (inside, centred, outside) is
        // in the style string only (#5502).
        if let (Some(s), Some(p)) = (
            stroke.as_mut(),
            style_string.as_deref().and_then(text::object_outline_position),
        ) {
            s.position = p;
        }

        // Version 16+: a graded transparency in the object's style string
        // becomes a mask; otherwise its uniform transparency an opacity.
        let style_fill_type = style_string
            .as_deref()
            .and_then(text::object_transparency_fill_type);
        // A transparency section whose fill is of type 0 (none, as in fill
        // sections) on an object without a transparency record is a
        // transparency that was taken off: its amounts are leftovers
        // (#1238: a version 27 mesh object left with "uniformTransparency 1"
        // is drawn whole in its reference picture).
        let transparency_off = self.v >= 16
            && style_fill_type == Some(0)
            && !l.args.iter().any(|a| a.ty == ARG_OPACITY);
        let style_transparency = style_string.as_deref().filter(|_| !transparency_off);
        // Version 16+: how the transparency mixes with what lies beneath
        // is the style string's `mode` (see `style_merge_mode`); a code
        // without a mode here is named, so a report can say which one
        // the file uses (#1666).
        if let Some(code) = style_transparency.and_then(text::object_transparency_merge_code) {
            match style_merge_mode(code) {
                Some(m) => record_merge = m,
                None => self.report.warn(format!(
                    "transparency merge mode {code} not read; object merged as Normal"
                )),
            }
        }
        let style_merges = self.v >= 16 && record_merge != tracedraw_core::live::MergeMode::Normal;
        let mut mask =
            v11_mask.or_else(|| style_transparency.and_then(text::object_transparency_mask));
        // A pattern transparency in the style string (a fill type other
        // than uniform or fountain) is the pattern its record names, not
        // the mean of its two amounts (#2960).
        if mask.is_none() && style_fill_type.is_some_and(|t| !matches!(t, 0..=2)) {
            if let Some(RecordTransparency::Mask(m @ (Fill::Pattern(_), _))) = &record_transparency
            {
                mask = Some(m.clone());
            }
        }
        // A fountain transparency the style string names without nodes
        // this reader takes is the fountain its record names, not the
        // mean of its two amounts drawn uniform (#3095).
        if mask.is_none() && style_fill_type == Some(2) {
            if let Some(RecordTransparency::Mask(m @ (Fill::Fountain(_), _))) = &record_transparency
            {
                mask = Some(m.clone());
            }
        }
        if opacity >= 1.0 && mask.is_none() {
            if let Some(o) = style_transparency.and_then(text::object_opacity) {
                opacity = o;
            } else if let Some(o) = record_opacity.filter(|_| {
                style_string
                    .as_deref()
                    .is_some_and(text::object_transparency_is_uniform_fill)
            }) {
                // The style string names a uniform transparency without its
                // amount; the record in argument 8000 holds it (#1706).
                opacity = o;
            }
        }
        // The style string does not give the transparency (a pattern
        // transparency, a fountain of colours other than greys, or no
        // transparency section at all, #2960): the record's own type,
        // amount and fill.
        // An empty transparency section is no transparency (#1706).
        if opacity >= 1.0
            && mask.is_none()
            && !style_string
                .as_deref()
                .is_some_and(text::object_transparency_is_empty)
        {
            match record_transparency {
                Some(RecordTransparency::Mask(m)) => mask = Some(m),
                Some(RecordTransparency::Opacity(o)) => opacity = o,
                None => {}
            }
        }

        // The page origin is the page centre; ours is the bottom-left.
        let recenter = Affine::translate((page_size.width / 2.0, page_size.height / 2.0));
        let mut transform = self.pending_text_transform.take().unwrap_or(transform);
        // Text set in a font named with a leading `@` (the vertical form of
        // an East Asian face, #1544) is vertical text.
        if let Some(turn) = vertical_font_text(&mut kind) {
            transform *= turn;
        }
        // The fill's angle as the file gives it, in the object's own
        // space, where its two points are (#5587).
        let fill_angle = match &fill {
            Fill::Fountain(f) => Some(f.angle),
            _ => None,
        };
        // The fill's angle is measured from the object's x axis (#1257).
        if let Fill::Fountain(f) = &mut fill {
            crate::turn_fountain(f, fill_axes.unwrap_or(transform), 1.0, self.v >= 16);
        }
        let mut shape = Shape::new(id, kind);
        if matches!(shape.kind, ShapeKind::Path { .. }) {
            shape.node_types = std::mem::take(&mut self.pending_node_types);
        }
        shape.transform = recenter * transform;
        // A linear fill placed by its own frame in the object's box
        // (version 16+): the same places in the box on the page. An
        // envelope's object keeps the fill of its outline before the
        // envelope, through all its matrices.
        if let Fill::Fountain(f) = &mut fill {
            if let Some(h) = f.handles {
                use tracedraw_core::geometry::Shape as _;
                let local = shape.local_path();
                let pb = (shape.transform * local.clone()).bounding_box();
                let (lb, m) = match (&unbent, fill_axes) {
                    (Some(u), Some(t)) => (u.bounding_box(), recenter * t),
                    _ => (local.bounding_box(), shape.transform),
                };
                // The bands run along the fill frame's second axis, in
                // units of the object's box like the first.
                let start = Fountain::rel_to_page(lb, h.start);
                let end = Fountain::rel_to_page(lb, h.end);
                let skew = Fountain::rel_to_page(lb, h.skew);
                let place = |p: Point| Fountain::page_to_rel(pb, m * p);
                let placed = tracedraw_core::style::FountainHandles {
                    start: place(start),
                    end: place(end),
                    skew: place(skew),
                };
                f.set_handles(pb, placed);
            }
        }
        // A hidden object (a version 21 template: the white page-sized
        // rectangle its preview leaves out, over the page's dark
        // background) is kept but not drawn.
        shape.visible = !hidden;
        // Paragraph text keeps away from an object that wraps it (#4142):
        // the text ran under such objects.
        // A version 27 file keeps no style for the first one, round both
        // sides, and names only the room kept free (#1238: a picture at
        // the right edge of its frame, the text beside it on its left in
        // the program that saved it, left running under it).
        let wrap_style = wrap_style.or(wrap_offset.map(|_| 1));
        if let Some(code) = wrap_style.filter(|&c| c != 0) {
            use tracedraw_core::text_flow::{TextWrap, WrapMode, WrapSide};
            // 1 to 3 along the outline, 4 to 7 along the bounding box;
            // round both sides, then the left, then the right, then above
            // and below (1, 2 and 4 seen, #4142 and #4162). 3 puts the text
            // on the object's left as well: a version 27 picture at the
            // right edge of its frame with 3 has the lines beside it on its
            // left in the program that saved it, where text on its right
            // alone would have run below it (#1238); so it goes round both
            // sides until a file shows it on one side only.
            let (mode, side) = match code {
                1 => (WrapMode::Contour, WrapSide::Straddle),
                2 => (WrapMode::Contour, WrapSide::Left),
                3 => (WrapMode::Contour, WrapSide::Straddle),
                4 => (WrapMode::Square, WrapSide::Straddle),
                5 => (WrapMode::Square, WrapSide::Left),
                6 => (WrapMode::Square, WrapSide::Right),
                7 => (WrapMode::Square, WrapSide::AboveBelow),
                _ => {
                    self.report.warn(format!(
                        "text wrap style {code} not read; the text wraps round both sides"
                    ));
                    (WrapMode::Contour, WrapSide::Straddle)
                }
            };
            shape.wrap_text = true;
            shape.wrap_style = TextWrap {
                mode,
                side,
                offset: wrap_offset
                    .map(|o| f64::from(o) * UNIT_MM)
                    .unwrap_or(TextWrap::default().offset),
            };
        }
        shape.fill = fill;
        // A vector pattern's tiles laid by the object's fill transform
        // (#6437: the tiles of a version 13 label, scaled to a third,
        // opened at their full size).
        if let (Fill::Pattern(tracedraw_core::style::Pattern::Vector { .. }), Some(ftil)) =
            (&shape.fill, ftil)
        {
            let d = self.data(ftil);
            if let Some(m) = self.fill_transform(d) {
                let on_page = Affine::translate((page_size.width / 2.0, page_size.height / 2.0))
                    * self.outer_transform
                    * m;
                if let Fill::Pattern(p) = &mut shape.fill {
                    lay_vector_pattern(p, on_page);
                }
            }
        }
        // Version 16+: a fountain's colours with their own transparency
        // (#3866): the alphas are in the style string only.
        if let (Fill::Fountain(f), Some(alphas)) = (
            &mut shape.fill,
            style_string.as_deref().and_then(text::object_fill_stop_opacity),
        ) {
            apply_stop_opacity(f, &alphas);
        }
        shape.stroke = stroke;
        // A calligraphic nib that scales with the object goes through the
        // object's matrix, stretch and all (#5427).
        if let Some(st) = shape.stroke.as_mut() {
            crate::nib_on_page(st, shape.transform);
        }
        // A drawn embedded object's objects carry their own colours.
        if matches!(shape.kind, ShapeKind::Group { .. }) {
            shape.fill = Fill::None;
            shape.stroke = None;
        }
        // A corner the file gives as a length measures that on the page,
        // whatever the rectangle's transform scales it by: a rectangle
        // enlarged with its corners kept opened with corners enlarged
        // with it (#4126).
        let lengths = std::mem::take(&mut self.pending_length_corners);
        if lengths.contains(&true) {
            let (sx, sy) = tracedraw_core::document::axis_scale(shape.transform);
            let k = sx.min(sy);
            if let (Some((rect, mut c)), true) = (shape.kind.rect_corners(), k > 1e-12) {
                if !c.fixed {
                    for (r, length) in c.radii.iter_mut().zip(lengths) {
                        if length {
                            *r /= k;
                        }
                    }
                    shape.kind = ShapeKind::rect_with_corners(rect, c);
                }
            }
        }
        // Rounded corners keep their size when the rectangle is resized,
        // as new rectangles do, rather than stretch with it (#619); after
        // the outline, which decides whether the stretch may move.
        shape.keep_corner_size();
        shape.name = name;
        shape.opacity = opacity;
        if let Some(style) = style_string.as_deref() {
            crate::bitmap_effects::apply(style, self.v, &mut shape, &mut self.report);
        }
        // Version 16+: the fill's winding (#1919): "1" fills nonzero.
        // Argument 14001 says the same, also before version 16, where
        // there is no style string (#6382).
        if style_string.as_deref().and_then(text::object_fill_winding) == Some(true)
            || winding == Some(1)
        {
            shape.fill_rule = tracedraw_core::shaping::FillRule::NonZero;
        }
        if let Some(d) = distortion {
            shape.effects.push(tracedraw_core::live::Effect::Distort(d));
        }
        if let Some(e) = live_envelope {
            shape.effects.push(e);
        }
        if let Some(e) = perspective {
            shape.effects.push(e);
        }
        // An extrusion (#5999): the file keeps no faces (its linked group
        // is empty), so they are built as TraceDraw's live extrusion
        // towards the vanishing point, which moves with the object.
        if let Some(x) = chain.extrusion {
            let on_page = recenter * self.outer_transform * chain.after_extrusion * x.vanishing;
            let det = shape.transform.determinant();
            if det.is_finite() && det.abs() > 1e-12 {
                shape.effects.push(tracedraw_core::live::Effect::Extrude {
                    depth: tracedraw_core::geometry::Vec2::ZERO,
                    vanishing: Some(shape.transform.inverse() * on_page),
                    amount: x.share,
                    shade_from: x.shade.map(|s| s.0),
                    shade_to: x.shade.map(|s| s.1),
                    light_angle: 135.0,
                    light_intensity: 0.0,
                    bevel: 0.0,
                    kind: Some(tracedraw_core::extrude::ExtrudeKind::SmallBack),
                    on_object: true,
                    solid: x.color,
                    space: Default::default(),
                });
            }
        }
        let axis_transform = fill_axes.map_or(shape.transform, |t| recenter * t);
        // The fill runs between the points its object keeps for it
        // (#5587), when they agree with the fill's own angle: the edge
        // pad only says how long the run is, not where it lies.
        if let Some((start, end)) = fill_axis {
            use tracedraw_core::geometry::Shape as _;
            let d = end - start;
            // A mirrored object keeps its points as they were before
            // the mirror and its fill's angle with the sign turned
            // (#5723: a bar mirrored left to right, angle -90 with the
            // points running up; its copy that is not mirrored holds
            // the same points and the angle as it is).
            let mirrored = axis_transform.determinant() < 0.0;
            let own_angle = fill_angle.map(|a| if mirrored { -a } else { a });
            let turn = (d.y.atan2(d.x).to_degrees() - own_angle.unwrap_or(f64::NAN))
                .rem_euclid(360.0);
            let pb = (shape.transform * shape.local_path()).bounding_box();
            let (s, e) = (axis_transform * start, axis_transform * end);
            // An object turned, slanted or stretched keeps its fill's angle
            // as the run lies on the page less the object's own turn
            // (#5807: rays slanted and stretched, their points 4.7
            // degrees off the angle in the object's own space and 4.8
            // off it on the page, the object being turned by -4.8).
            let [a, b, ..] = axis_transform.as_coeffs();
            let page_turn = ((e - s).y.atan2((e - s).x).to_degrees()
                - b.atan2(a).to_degrees()
                - fill_angle.unwrap_or(f64::NAN))
            .rem_euclid(360.0);
            // Points whose run lies away from the object are not its
            // run (#5942: letters whose outline lies 50 mm from their
            // own origin held points by that origin, angle agreeing;
            // placed there, the fill showed one colour all over, while
            // the angle, edge pad and middle of the fill record give the
            // colours where the program that saved the file shows them).
            let near = pb.inflate(pb.width() / 2.0, pb.height() / 2.0);
            let plain = shape.effects.is_empty()
                && pb.width() > 1e-9
                && pb.height() > 1e-9
                && (e - s).hypot() > 1e-9
                && near.contains(s.midpoint(e))
                && (!(0.5..=359.5).contains(&turn) || !(0.5..=359.5).contains(&page_turn));
            if let Fill::Fountain(f) = &mut shape.fill {
                if f.kind == FountainKind::Linear && f.handles.is_none() && plain {
                    let place = |p: Point| Fountain::page_to_rel(pb, p);
                    f.edge_pad = 0.0;
                    f.set_handles(
                        pb,
                        tracedraw_core::style::FountainHandles {
                            start: place(s),
                            end: place(e),
                            skew: place(s + (e - s).turn_90()),
                        },
                    );
                }
            }
        }
        // A version 15 graded transparency runs between its record's two
        // points: they become the mask's nodes on the page.
        // A version 16+ record's points place the linear mask of the
        // style string the same way (#1544).
        let mask_axis = v15_mask_axis.filter(
            |_| matches!(&mask, Some((Fill::Fountain(f), _)) if f.kind == FountainKind::Linear),
        );
        if let (Some((Fill::Fountain(f), _)), Some((start, end))) = (&mut mask, mask_axis) {
            use tracedraw_core::geometry::Shape as _;
            let pb = (shape.transform * shape.local_path()).bounding_box();
            let (s, e) = (axis_transform * start, axis_transform * end);
            let place = |p: Point| Fountain::page_to_rel(pb, p);
            f.edge_pad = 0.0;
            f.set_handles(
                pb,
                tracedraw_core::style::FountainHandles {
                    start: place(s),
                    end: place(e),
                    skew: place(s + (e - s).turn_90()),
                },
            );
        }
        // A version 16+ record without points: the run its greys' fill
        // holds in the object's own box, placed on the page (#6407).
        let frame = mask_frame.filter(|_| {
            mask_axis.is_none()
                && matches!(&mask, Some((Fill::Fountain(f), _)) if f.kind == FountainKind::Linear)
        });
        if let (Some((Fill::Fountain(f), _)), Some(h)) = (&mut mask, frame) {
            use tracedraw_core::geometry::Shape as _;
            let lb = shape.local_path().bounding_box();
            let pb = (shape.transform * shape.local_path()).bounding_box();
            let on_page = |p: Point| {
                Fountain::page_to_rel(pb, shape.transform * Fountain::rel_to_page(lb, p))
            };
            f.edge_pad = 0.0;
            f.set_handles(
                pb,
                tracedraw_core::style::FountainHandles {
                    start: on_page(h.start),
                    end: on_page(h.end),
                    skew: on_page(h.skew),
                },
            );
        }
        if let Some((mut mask, target)) = mask {
            // A pattern transparency's tiles start at the bottom-left
            // corner of the object's box, at their own size (#2960: the
            // tiles of the file's bitmap and vector patterns lie so in its
            // page preview; from the page's corner they did not).
            // The tiles follow the object (#5481: a rectangle scaled
            // down to 64% after its bitmap pattern transparency was given
            // shows one tile over the whole rectangle in the file's
            // picture, the tile scaled with it; at its own size on the
            // page the tile ran past the rectangle and its edge showed).
            if let Fill::Pattern(p) = &mut mask {
                use tracedraw_core::geometry::Shape as _;
                let b = shape.local_path().bounding_box();
                let pl = p.placement_mut();
                pl.offset_x = b.x0;
                pl.offset_y = b.y0;
                pl.transform_with_object = true;
            }
            shape
                .effects
                .push(tracedraw_core::live::Effect::Transparency {
                    mask,
                    merge: record_merge,
                    target,
                });
        } else if record_merge != tracedraw_core::live::MergeMode::Normal
            && (shape.opacity < 1.0 || style_merges)
        {
            // A uniform transparency that does not merge as Normal: a
            // mask of one grey, whose lightness is the opacity.
            let grey = Color::Gray {
                v: shape.opacity as f32,
            };
            shape.opacity = 1.0;
            shape
                .effects
                .push(tracedraw_core::live::Effect::Transparency {
                    mask: Fill::Solid(grey),
                    merge: record_merge,
                    target: 2,
                });
        }
        if let Some(l) = lens {
            shape.effects.push(tracedraw_core::live::Effect::Lens(l));
        }
        dash_character_outlines(&mut shape);
        if let Some(mut fitted) = self.pending_on_path.take() {
            fitted.page_box = self
                .object_bbox(oc)
                .map(|b| recenter.transform_rect_bbox(b));
            log::debug!("text fitted to a path: {fitted:?}");
            self.on_path.insert(id, fitted);
        }
        Some(shape)
    }

    /// The symbol table `sblk` (#2177): 12-byte entries of a u32 (0 in
    /// the file seen), the symbol's number and the `spnd` number of the
    /// `LIST sytr` group that defines it.
    fn read_symbol_table(&mut self, c: &Chunk) {
        let d = self.data(c);
        for e in d.chunks_exact(12) {
            let id = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
            let def = u32::from_le_bytes([e[8], e[9], e[10], e[11]]);
            self.symbol_defs.insert(id, def);
        }
    }

    /// The document symbol of symbol number `sym` (#2177), read from its
    /// `sytr` group the first time an instance names it: its index and
    /// the inverse of the page placement its definition was read with.
    /// `None` (with a warning) when the file lacks the definition, it is
    /// empty or it draws itself.
    fn symbol(
        &mut self,
        sym: u32,
        ids: &mut tracedraw_core::id::IdSource,
        page_size: Size,
        depth: usize,
    ) -> Option<(usize, Affine)> {
        // The table names the definition; a number it lacks is taken as
        // the definition's own (assumed).
        let def = self.symbol_defs.get(&sym).copied().unwrap_or(sym);
        self.symbol_def(def, ids, page_size, depth)
    }

    /// [`Self::symbol`] by the `spnd` number of its `sytr` group.
    fn symbol_def(
        &mut self,
        def: u32,
        ids: &mut tracedraw_core::id::IdSource,
        page_size: Size,
        depth: usize,
    ) -> Option<(usize, Affine)> {
        let sym = def;
        if let Some(found) = self.symbol_index.get(&def) {
            return Some(*found);
        }
        let Some(group) = self.symbol_groups.get(&def).copied() else {
            self.report
                .warn(format!("symbol {sym:#x} has no definition in the file"));
            return None;
        };
        if !self.symbols_reading.insert(sym) {
            self.report
                .warn(format!("symbol {sym:#x} draws itself; left out there"));
            return None;
        }
        // The definition stands in the file at its own place: read it
        // without the matrices of the instance that named it.
        let saved = self.outer_transform;
        self.outer_transform = Affine::IDENTITY;
        let mut children = self.read_objects(group, ids, page_size, depth + 1);
        self.outer_transform = saved;
        self.symbols_reading.remove(&sym);
        let mut shape = match children.len() {
            0 => {
                self.report
                    .warn(format!("symbol {sym:#x} draws nothing; left out"));
                return None;
            }
            1 => children.remove(0),
            _ => {
                let mut g = Shape::new(ids.shape(), ShapeKind::Group { children });
                g.fill = Fill::None;
                g.stroke = None;
                g
            }
        };
        shape.id = tracedraw_core::id::ShapeId(0);
        let index = self.symbols.len();
        let name = self
            .symbol_name(group)
            .or_else(|| self.group_name(group))
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("Symbol {}", index + 1));
        self.symbols
            .push(tracedraw_core::document::Symbol { name, shape });
        let placed = Affine::translate((page_size.width / 2.0, page_size.height / 2.0));
        let found = (index, placed.inverse());
        self.symbol_index.insert(def, found);
        Some(found)
    }

    /// Index the groups of `LIST clpt` and of `LIST sytr` by the number
    /// in their `spnd`.
    fn index_clip_groups(&mut self) {
        let tree = self.tree;
        let mut found = Vec::new();
        tree.root.walk(&mut |c, _| {
            if c.is(b"clpt") {
                found.extend(c.children.iter().filter(|g| g.is(b"grp ")));
            }
        });
        for g in found {
            let Some(sp) = g.children.iter().find(|c| c.is(b"spnd")) else {
                continue;
            };
            if let Some(n) = self.reader(self.data(sp)).u32() {
                self.clip_groups.insert(n, g);
            }
        }
        // The symbols' definitions (#2177), kept the same way.
        let mut found = Vec::new();
        tree.root.walk(&mut |c, _| {
            if c.is(b"sytr") {
                found.extend(c.children.iter().filter(|g| g.is(b"grp ")));
            }
        });
        for g in found {
            let Some(sp) = g.children.iter().find(|c| c.is(b"spnd")) else {
                continue;
            };
            if let Some(n) = self.reader(self.data(sp)).u32() {
                self.symbol_groups.insert(n, g);
                self.symbol_order.push(n);
            }
        }
    }

    /// A clip container: `shape` with the objects of the `clpt` group
    /// numbered `clip` drawn inside it (the container's fill under them,
    /// its outline over them). A number naming no group leaves the shape.
    ///
    /// A transparency read on the container is the frame's alone
    /// (#4360): the clip frame takes its amount, so the property bar
    /// shows it, and is marked so that the objects inside keep their own
    /// opacity, as the program that saves the files draws them; a graded
    /// transparency stays on the frame inside and fades its fill. (Taken
    /// at first, without a file, as the whole container's, #2515.)
    fn with_clip_contents(
        &mut self,
        shape: Shape,
        clip: u32,
        ids: &mut tracedraw_core::id::IdSource,
        page_size: Size,
        depth: usize,
    ) -> Shape {
        // Taken out while read, so a group naming itself ends there.
        let Some(group) = self.clip_groups.remove(&clip) else {
            self.report.warn(format!(
                "clip container names contents {clip:#x} the file lacks"
            ));
            return shape;
        };
        let mut contents = self.read_objects(group, ids, page_size, depth + 1);
        // The contents' group may carry an envelope of its own (version
        // 15+), as other groups do.
        if self.v >= 15 {
            if let Some(chain) = self.own_transform_chain(group) {
                if !chain.warps.is_empty() {
                    for child in contents.iter_mut() {
                        self.bend_group_object(child, Affine::IDENTITY, &chain, page_size);
                    }
                }
            }
        }
        self.clip_groups.insert(clip, group);
        if contents.is_empty() {
            return shape;
        }
        let mut outer = Shape::new(
            ids.shape(),
            ShapeKind::Group {
                children: Vec::new(),
            },
        );
        outer.name = shape.name.clone();
        outer.fill = Fill::None;
        outer.stroke = None;
        // The frame keeps the amount as well, as a frame made in the
        // application does, so Extract Contents gives it back.
        outer.opacity = shape.opacity;
        // The amount fades the frame's own fill and outline, not the
        // objects inside, which keep their own (#4360); a graded
        // transparency stays on the frame for the same reason.
        if outer.opacity < 1.0 {
            outer.data.push((
                tracedraw_core::document::CLIP_CONTENTS_OPAQUE.into(),
                "1".into(),
            ));
        }
        outer.kind = ShapeKind::ClipFrame {
            frame: Box::new(shape),
            contents,
        };
        outer
    }

    /// The objects of a layer or group list, bottom to top. Files store
    /// them front to back (confirmed with a version 21 file: text, then a patch,
    /// then the full-page picture underneath). `grp ` lists become groups.
    /// Texts fitted to a path are placed on their path, one of the other
    /// objects of the list.
    fn read_objects(
        &mut self,
        list: &Chunk,
        ids: &mut tracedraw_core::id::IdSource,
        page_size: Size,
        depth: usize,
    ) -> Vec<Shape> {
        let mut out: Vec<Shape> = Vec::new();
        self.collect_objects(list, ids, page_size, depth, &mut out);
        out.reverse();
        self.fit_texts_to_paths(&mut out, list.is(b"grp "));
        self.place_texts_in_objects(&mut out);
        out
    }

    /// A paragraph text placed inside an object (#5502) lies in the
    /// object's box less [`TEXT_IN_OBJECT_MARGIN_MM`] on every side (or,
    /// in a closed one, inside its outline, as text put inside a shape): the
    /// file keeps its frame as large as the object with its outline, so
    /// the text of a square with a 2.5 mm outline outside it started on
    /// the outline. Texts turned or skewed keep their frame.
    fn place_texts_in_objects(&mut self, shapes: &mut [Shape]) {
        if self.texts_in_objects.is_empty() {
            return;
        }
        let index = |n: u32| {
            let id = self.spnd_shapes.get(&n)?;
            shapes.iter().position(|s| s.id == *id)
        };
        let pairs: Vec<(usize, usize)> = self
            .texts_in_objects
            .iter()
            .filter_map(|&(a, b)| {
                let (i, j) = (index(a)?, index(b)?);
                let is_text = |k: usize| {
                    matches!(shapes[k].kind, ShapeKind::Text { frame: Some(_), on_path: None, .. })
                };
                match (is_text(i), is_text(j)) {
                    (true, false) => Some((i, j)),
                    (false, true) => Some((j, i)),
                    _ => None,
                }
            })
            .collect();
        for (t, o) in pairs {
            use tracedraw_core::geometry::Shape as _;
            let b = shapes[o].page_path().bounding_box();
            let [a, bb, c, d, ..] = shapes[t].transform.as_coeffs();
            if (a - 1.0).abs() > 1e-9 || bb.abs() > 1e-9 || c.abs() > 1e-9 || (d - 1.0).abs() > 1e-9 {
                continue;
            }
            // A closed object: the lines follow its outline, not only its
            // box, kept off the outline as text put inside a shape is (the
            // texts of a version 25 file's speech balloons ran over the
            // balloons' tails and out of their round corners, discussion
            // #5749). The frame is then the object's whole box, as there.
            let object = shapes[o].id;
            let closed = shapes[o]
                .page_path()
                .elements()
                .iter()
                .any(|e| matches!(e, tracedraw_core::geometry::PathEl::ClosePath));
            let m = if closed { 0.0 } else { TEXT_IN_OBJECT_MARGIN_MM };
            let (w, h) = (b.width() - 2.0 * m, b.height() - 2.0 * m);
            if !(w > 0.0 && h > 0.0) {
                continue;
            }
            let text = &mut shapes[t];
            if let ShapeKind::Text { origin, frame, para, .. } = &mut text.kind {
                *frame = Some(Size::new(w, h));
                *origin = Point::new(0.0, -h);
                if closed {
                    para.inside = Some(object);
                }
                text.transform = Affine::translate((b.x0 + m, b.y1 - m));
            }
        }
    }

    /// The objects of a list front to back, nested lists other than
    /// groups taken in place.
    fn collect_objects(
        &mut self,
        list: &Chunk,
        ids: &mut tracedraw_core::id::IdSource,
        page_size: Size,
        depth: usize,
        out: &mut Vec<Shape>,
    ) {
        if depth > 64 {
            self.report
                .warn("group nesting deeper than 64; inner objects skipped");
            return;
        }
        // Blends found in this list: where their linked group stood among
        // the objects read, and their step count (see `blend_steps`).
        let first = out.len();
        let mut blends: Vec<(usize, u32, crate::blend_record::Settings, Option<u32>)> = Vec::new();
        // Contours found in this list: where their steps start and end
        // among the objects read, their offset and the side the record
        // gives (see `contour_record`).
        let mut contours: Vec<(usize, usize, f64, Option<bool>)> = Vec::new();
        // Brush strokes: where their objects start and end, and
        // their linked group's number (see `crate::artistic`).
        let mut strokes: Vec<(usize, usize, u32)> = Vec::new();
        // Drop shadows found in this list, and the object of each.
        let mut shadows: Vec<(ShadowOwner, CdrShadow, usize)> = Vec::new();
        // Linear dimensions: what each measures and the lines drawn for it.
        let mut dimensions: Vec<(crate::dimensions::Record, Vec<tracedraw_core::ShapeId>)> =
            Vec::new();
        // Painterly brush strokes: their settings, the number of their
        // object and where they stood among the objects read.
        let mut painters = Vec::new();
        for c in &list.children {
            if c.is(b"obj ") {
                let id = ids.shape();
                match self.read_object(c, id, page_size) {
                    Some(mut shape) => {
                        // Both the older hidden-object argument and the
                        // modern flag apply to the whole object, also
                        // when a crop or clip wraps it in a new shape.
                        let visible = shape.visible && !self.shape_hidden(c);
                        if std::mem::take(&mut self.pending_renumber) {
                            renumber(&mut shape, ids);
                        }
                        // A wrapped file: kept with its object, to open
                        // with its own program (#4491).
                        if let Some((label, name)) = self.pending_package.take() {
                            if let Some(bytes) = self.embedded_any_files.get(&name) {
                                self.embedded_files.push(tracedraw_core::EmbeddedFile {
                                    shape: shape.id,
                                    name: label,
                                    data: bytes.clone().into(),
                                });
                            }
                        }
                        // An embedded spreadsheet's picture: its workbook
                        // kept for an editable table (#5375).
                        if let Some(name) = self.pending_workbook.take() {
                            if let Some(bytes) = self.embedded_workbook_files.get(&name) {
                                self.report.workbooks.push((shape.id, bytes.clone()));
                            }
                        }
                        if std::mem::take(&mut self.pending_cmyk) {
                            shape.cmyk_bitmap = true;
                        }
                        if let Some(inks) = self.pending_inks.take() {
                            if matches!(shape.kind, ShapeKind::Bitmap { .. }) {
                                shape.picture_inks = Some(Box::new(inks));
                            }
                        }
                        if let Some(palette) = self.pending_mono.take() {
                            colour_mono_bitmap(&mut shape, palette, &mut self.mono_coloured);
                        }
                        if let Some(crop) = self.pending_crop.take() {
                            shape = crop_to_clip_frame(shape, crop, ids);
                        }
                        if let Some(clip) = self.pending_clip.take() {
                            shape = self.with_clip_contents(shape, clip, ids, page_size, depth);
                        }
                        // Locked in the file: locked here (#2347).
                        if self.object_locked(c) {
                            shape.locked = true;
                        }
                        shape.visible &= visible;
                        self.note_static_id(c, shape.id);
                        self.note_link_number(c, shape.id);
                        out.push(shape);
                    }
                    None if std::mem::take(&mut self.last_was_guide) => {}
                    None if std::mem::take(&mut self.last_drew_nothing) => {}
                    None => self.report.skipped_objects += 1,
                }
            } else if c.is(b"grp ") {
                let hidden = self.shape_hidden(c);
                // A table (versions 14 on) is a group of cell groups.
                if let Some(mut table) = self.read_table(c, ids, page_size) {
                    table.visible = !hidden;
                    self.note_static_id(c, table.id);
                    out.push(table);
                    continue;
                }
                // Version 3: the group's own `lobj` holds a matrix that
                // places all its objects; later versions store whole
                // transforms.
                let own = if self.v < 4 {
                    c.children.iter().find(|k| k.is(b"lobj")).and_then(|k| {
                        let d = self.data(k);
                        let l = self.read_loda(d)?;
                        let arg = *l.args.iter().find(|a| a.ty == ARG_LEGACY_TRANSFORM)?;
                        self.read_transform_list_v3(d, arg)
                    })
                } else {
                    None
                };
                let saved = self.outer_transform;
                if let Some(m) = own {
                    self.outer_transform = saved * m;
                }
                let mut children = self.read_objects(c, ids, page_size, depth + 1);
                // The group's own matrix (#5505): its objects carry it in
                // theirs, so the group takes it and they keep only their
                // own part; a turned group then shows its angle.
                let mut group_transform = self.group_own_matrix(c, saved, page_size);
                // A version 15+ group with an envelope (#3222 for version
                // 15): its objects carry the matrices before the envelope;
                // the envelope and the matrices after it are the group's
                // own.
                if self.v >= 15 {
                    if let Some(chain) = self.own_transform_chain(c) {
                        if !chain.warps.is_empty() {
                            group_transform = None;
                            for child in children.iter_mut() {
                                self.bend_group_object(child, Affine::IDENTITY, &chain, page_size);
                            }
                        }
                    }
                }
                // A version 16+ group in perspective (#2691): its objects
                // carry the matrices before the first perspective; the
                // perspectives and the matrices after them are the group's.
                if let Some(chain) = self.own_perspective_chain(c) {
                    if let Some(g) = chain.projective {
                        group_transform = None;
                        let rest = mul3(&g, &affine3(chain.before.inverse()));
                        for child in children.iter_mut() {
                            self.perspective_group_object(
                                child,
                                Affine::IDENTITY,
                                &rest,
                                chain.after_perspective,
                                page_size,
                            );
                        }
                    }
                }
                self.outer_transform = saved;
                // A vector pattern transparency over the group: a mask
                // over all it holds, so the group stays a group.
                let mask = self.group_pattern_transparency(c);
                match children.len() {
                    0 => {}
                    1 if mask.is_none() && !hidden => {
                        // The link table may name the group (the object
                        // of a drop shadow, #5698): its one object then.
                        // The object keeps its own identity.
                        if !self.links.is_empty() {
                            if let Some(n) = c
                                .children
                                .iter()
                                .find(|k| k.is(b"spnd"))
                                .and_then(|k| self.reader(self.data(k)).u32())
                            {
                                self.spnd_shapes.entry(n).or_insert(children[0].id);
                            }
                        }
                        out.extend(children)
                    }
                    _ => {
                        if let Some(t) = group_transform {
                            let back = t.inverse();
                            for child in children.iter_mut() {
                                child.transform = back * child.transform;
                            }
                        }
                        let mut g = Shape::new(ids.shape(), ShapeKind::Group { children });
                        g.transform = group_transform.unwrap_or(Affine::IDENTITY);
                        g.visible = !hidden;
                        g.fill = Fill::None;
                        g.stroke = None;
                        if let Some(mask) = mask {
                            g.effects.push(pattern_mask_over(&g, mask));
                        }
                        // The group's own name (argument 1000 of its
                        // `loda`), as objects carry theirs.
                        g.name = self.group_name(c);
                        self.note_static_id(c, g.id);
                        // A drop shadow of the group names it in the link
                        // table (#5698): the shadow found no object and
                        // was left out.
                        self.note_link_number(c, g.id);
                        out.push(g);
                    }
                }
            } else if c.is(b"symb") {
                // An instance of a symbol (#2177): its `spnd` names the
                // symbol, its `trfd` places the definition.
                let sym = c
                    .children
                    .iter()
                    .find(|k| k.is(b"spnd"))
                    .and_then(|k| self.reader(self.data(k)).u32());
                let Some(sym) = sym else {
                    self.report.warn("a symbol instance without its symbol");
                    continue;
                };
                let own = c
                    .children
                    .iter()
                    .find(|k| k.is(b"lgob"))
                    .and_then(|lgob| {
                        let mut t = None;
                        lgob.walk(&mut |k, _| {
                            if k.is(b"trfd") && t.is_none() {
                                t = Some(k);
                            }
                        });
                        t
                    })
                    .map(|t| self.read_transform(t))
                    .unwrap_or(Affine::IDENTITY);
                if let Some((index, unplace)) = self.symbol(sym, ids, page_size, depth) {
                    let placed = Affine::translate((page_size.width / 2.0, page_size.height / 2.0));
                    let mut inst = Shape::new(ids.shape(), ShapeKind::SymbolInstance { index });
                    inst.transform = placed * self.outer_transform * own * unplace;
                    inst.fill = Fill::None;
                    inst.stroke = None;
                    inst.name = self.group_name(c);
                    self.note_static_id(c, inst.id);
                    out.push(inst);
                }
            } else if c.is(b"lnkg") {
                // A linked group (the strokes an artistic brush makes from
                // a curve, in a version 10 file): its own `lgob` holds the
                // transform its objects are drawn through (theirs is the
                // identity there).
                let own = c
                    .children
                    .iter()
                    .find(|k| k.is(b"lgob"))
                    .and_then(|lgob| {
                        let mut t = None;
                        lgob.walk(&mut |k, _| {
                            if k.is(b"trfd") && t.is_none() {
                                t = Some(k);
                            }
                        });
                        t
                    })
                    .map(|t| self.read_transform(t))
                    .unwrap_or(Affine::IDENTITY);
                // In perspective (#2691), its objects are drawn through
                // the perspectives as well, after they are read.
                let perspective = self.own_perspective_chain(c);
                let saved = self.outer_transform;
                // A contour's steps carry their whole transform; the
                // group's own places the group (#5506: a move of 39, -2 mm
                // in a version 27 file put the step that far off its
                // object).
                let contour = self.contour_record(c).is_some();
                if perspective.is_none() && !contour {
                    self.outer_transform = saved * own;
                }
                let before = out.len();
                self.collect_objects(c, ids, page_size, depth + 1, out);
                if let Some(g) = perspective.as_ref().and_then(|p| p.projective) {
                    let after = perspective
                        .as_ref()
                        .map_or(Affine::IDENTITY, |p| p.after_perspective);
                    for child in out[before..].iter_mut() {
                        self.perspective_group_object(
                            child,
                            Affine::IDENTITY,
                            &g,
                            after,
                            page_size,
                        );
                    }
                }
                if perspective.is_none() && out.len() > before {
                    if let Some(r) = self.dimension_record(c) {
                        let placed =
                            Affine::translate((page_size.width / 2.0, page_size.height / 2.0));
                        let r = r.transformed(placed * self.outer_transform);
                        if r.drawn_by(&out[before..]) {
                            dimensions.push((r, out[before..].iter().map(|s| s.id).collect()));
                        }
                    }
                }
                self.outer_transform = saved;
                // A blend keeps no steps of its own: an empty linked group
                // between its two end objects, its `loda` of object type 7
                // holding the step count (#597).
                if out.len() == before {
                    // A drop shadow: an empty linked group, its record
                    // holding the settings. The link table names its
                    // object (versions 23 and 24 put an inner shadow's
                    // group before it, #4301); without one, the object
                    // just before it (version 15).
                    if let Some(shadow) = self.drop_shadow_record(c) {
                        let owner = match self.linked_object(c) {
                            Some(n) => ShadowOwner::Number(n),
                            None => match out.last() {
                                Some(s) => ShadowOwner::Shape(s.id),
                                None => ShadowOwner::None,
                            },
                        };
                        shadows.push((owner, shadow, before));
                    } else if let Some((steps, settings)) = self.blend_steps(c) {
                        let steps = self.budget_blend_steps(steps);
                        // The path a blend follows, from the link table
                        // (#5111).
                        let path = c
                            .children
                            .iter()
                            .find(|k| k.is(b"spnd"))
                            .and_then(|sp| self.reader(self.data(sp)).u32())
                            .and_then(|n| self.blend_paths.get(&n).copied());
                        blends.push((before, steps, settings, path));
                    } else if let Some(p) = self.painter_record(c) {
                        painters.push((p, before));
                    }
                } else if let Some((offset, side)) = self.contour_record(c) {
                    // A contour keeps its steps as objects of its linked
                    // group, which stands just before its object (#1031),
                    // or just after it (an outside contour in versions 19
                    // and 24, #5329).
                    contours.push((before, out.len(), offset, side));
                } else if let Some(number) = self.artistic_group(c) {
                    strokes.push((before, out.len(), number));
                }
            } else if c.list_type.is_some() {
                // Other lists (`lgob`, `spnd`, ...) are not objects, but
                // older files nest the object lists one level down.
                let before = out.len();
                self.collect_objects(c, ids, page_size, depth + 1, out);
                if out.len() > before + 1 {
                    log::debug!(
                        "{} objects in a nested {:?} list",
                        out.len() - before,
                        c.list_type
                            .map(|t| String::from_utf8_lossy(&t).into_owned())
                            .unwrap_or_default()
                    );
                }
            }
        }
        for (owner, shadow, at) in shadows {
            let id = match owner {
                ShadowOwner::Number(n) => self.spnd_shapes.get(&n).copied(),
                ShadowOwner::Shape(id) => Some(id),
                ShadowOwner::None => None,
            };
            let index = id.and_then(|id| out.iter().position(|s| s.id == id));
            let Some(s) = index.and_then(|i| out.get_mut(i)) else {
                if !matches!(shadow, CdrShadow::Unread) {
                    self.report.warn("a drop shadow whose object was not found; left out");
                }
                continue;
            };
            // The record's offset is in the object's own coordinates, as
            // they are before its transform: a curve drawn large and
            // scaled to a tenth casts its shadow a tenth as far (#5482:
            // 6.9 mm in the record, 0.84 mm on the page, as the linked
            // group's own transform also places it).
            let [a, b, c, d, _, _] = s.transform.as_coeffs();
            let carry = |v: tracedraw_core::geometry::Vec2| {
                let w = tracedraw_core::geometry::Vec2::new(a * v.x + c * v.y, b * v.x + d * v.y);
                if w.x.is_finite() && w.y.is_finite() {
                    w
                } else {
                    v
                }
            };
            match shadow {
                CdrShadow::Outer(mut sh) => {
                    sh.offset = carry(sh.offset);
                    s.shadow = Some(sh);
                }
                // Kind 4 in a group after its object: a perspective shadow,
                // laid on the page from the object's edge (#5506).
                CdrShadow::InnerOrPerspective(_, mut sh) if index.is_some_and(|i| i < at) => {
                    sh.offset = carry(sh.offset);
                    s.shadow = Some(sh);
                }
                CdrShadow::Inner(mut effect) | CdrShadow::InnerOrPerspective(mut effect, _) => {
                    if let tracedraw_core::live::Effect::InnerShadow { offset, .. } = effect.as_mut() {
                        *offset = carry(*offset);
                    }
                    s.effects.push(*effect);
                }
                CdrShadow::Unread => {}
            }
        }
        for (at, steps, set, path_number) in blends {
            // The objects on either side of the group are its ends.
            if at <= first || at >= out.len() {
                self.report
                    .warn("a blend without both end objects; left out");
                continue;
            }
            // The steps pair the two outlines from their first nodes, as
            // the file's program draws them (twists and folds included),
            // and lie between the two (#597). The record counts the
            // steps, their accelerations and their turn from the lower
            // object (#1192), read later: that object is the start and
            // holds the blend, its steps drawn above it.
            let end = out[at - 1].clone();
            // Paragraph text takes no blend in the file's program: a blend
            // record beside a text frame is left over from objects no
            // longer there and draws nothing (#6562: steps from a page
            // number into a list of names blurred the names).
            if paragraph_text(&out[at]) || paragraph_text(&end) {
                self.report
                    .warn("a blend with a paragraph text at an end; left out");
                continue;
            }
            let end_id = end.id;
            // Ends whose outlines run opposite ways round fold flat in
            // the middle in versions 9 and 13 (#597); later versions pair
            // the end the other way round instead (#6067, version 27: a
            // triangle, top point toward the right, into a circle, top
            // toward the left, rounds evenly; #1192 likewise).
            let map_nodes = match (blend_nodes(&out[at]), blend_nodes(&end)) {
                (Some(start), Some(mut to)) => {
                    if self.v > 13 && blend_turn(&out[at], start) * blend_turn(&end, to) < 0.0 {
                        if let Some(back) = blend_nodes_back(&end) {
                            to = back;
                        }
                    }
                    Some(tracedraw_core::live::BlendNodes { start, end: to })
                }
                _ => None,
            };
            // A blend along a path (#5111): its steps follow the curve
            // the link table names, from where the start object sits on
            // it to where the end object does.
            let path = path_number
                .and_then(|n| self.spnd_shapes.get(&n).copied())
                .and_then(|id| out.iter().find(|s| s.id == id))
                .map(|s| s.page_path())
                .filter(|p| p.elements().len() > 1);
            let path_range = path.as_ref().map(|p| {
                use tracedraw_core::geometry::Shape as _;
                let centre = |s: &Shape| s.page_path().bounding_box().center();
                [
                    share_nearest(p, centre(&out[at])),
                    share_nearest(p, centre(&end)),
                ]
            });
            if path_number.is_some() && path.is_none() {
                self.report
                    .warn("a blend along a path whose path was not found; its steps go straight");
            }
            out[at].effects.push(tracedraw_core::live::Effect::Blend {
                end: Box::new(end),
                steps,
                accel_objects: set.accel_objects,
                accel_colors: set.accel_colors,
                rotation: set.rotation,
                path,
                rotate_on_path: false,
                end_id: Some(end_id),
                options: tracedraw_core::live::BlendOptions {
                    map_nodes,
                    loop_rotation: set.loop_rotation,
                    accel_sizing: set.accel_sizing,
                    color_blend: set.color_blend,
                    path_range,
                    ..Default::default()
                },
            });
        }
        self.mark_brush_strokes(out, first, &strokes);
        self.make_contours_live(out, first, &contours);
        // Last: the curves it adds move the objects after them.
        self.draw_painters(out, first, ids, painters);
        for (record, lines) in dimensions {
            self.live_dimension(&record, &lines, first, ids, out);
        }
    }

    /// Painterly brush strokes (#6562): each drawn round its object, the
    /// one the record names or else the next one read. An object with an
    /// outline of its own takes the brush as its outline; a picture or a
    /// group gets a curve of its edge above it, drawn with the brush. They
    /// were left out, so a photo's painted border did not show.
    #[allow(clippy::type_complexity)]
    fn draw_painters(
        &mut self,
        out: &mut Vec<Shape>,
        first: usize,
        ids: &mut tracedraw_core::id::IdSource,
        painters: Vec<((Color, f64, tracedraw_core::painterly::Painterly, Option<PainterObject>), usize)>,
    ) {
        // Inserted curves move the later objects down one place each.
        let mut added = 0;
        for ((color, size, brush, number), at) in painters {
            let at = at + added;
            let found = |n: u32| {
                self.spnd_shapes
                    .get(&n)
                    .and_then(|id| out[first..].iter().position(|s| s.id == *id))
                    .map(|i| i + first)
            };
            // An object the link table names and that was not read (a
            // picture whose image is missing) gets no stroke: the next
            // object is not its object.
            let index = match number {
                Some(PainterObject::Linked(n)) => found(n),
                Some(PainterObject::Named(n)) => found(n).or_else(|| (at < out.len()).then_some(at)),
                None => (at < out.len()).then_some(at),
            };
            let Some(i) = index else {
                self.report
                    .warn("a painterly brush stroke whose object was not found; left out");
                continue;
            };
            let mut stroke = tracedraw_core::Stroke::new(color, size);
            stroke.painterly = Some(brush);
            let own_outline = !matches!(
                out[i].kind,
                ShapeKind::Bitmap { .. }
                    | ShapeKind::Group { .. }
                    | ShapeKind::ClipFrame { .. }
                    | ShapeKind::Table(_)
            ) && !paragraph_text(&out[i]);
            if own_outline {
                out[i].stroke = Some(stroke);
                continue;
            }
            let edge = {
                use tracedraw_core::geometry::Shape as _;
                let p = out[i].page_path();
                if matches!(out[i].kind, ShapeKind::Bitmap { .. }) && p.elements().len() > 1 {
                    p
                } else {
                    p.bounding_box().to_path(0.1)
                }
            };
            let mut curve = Shape::new(ids.shape(), ShapeKind::Path { path: edge, closed: true });
            curve.fill = tracedraw_core::Fill::None;
            curve.stroke = Some(stroke);
            curve.visible = out[i].visible;
            curve.locked = out[i].locked;
            // The file lists its objects from the top: the stroke goes
            // just above its object.
            out.insert(i, curve);
            added += 1;
        }
    }

    /// The lines `drawn` of a dimension in `out[first..]` and the label
    /// beside them made one live dimension; left as they are without a
    /// label.
    fn live_dimension(
        &mut self,
        record: &crate::dimensions::Record,
        drawn: &[tracedraw_core::ShapeId],
        first: usize,
        ids: &mut tracedraw_core::id::IdSource,
        out: &mut Vec<Shape>,
    ) {
        let Some(at) = drawn
            .first()
            .and_then(|id| out[first..].iter().position(|s| s.id == *id))
            .map(|i| i + first)
        else {
            return;
        };
        let end = at + drawn.len();
        let in_place = out
            .get(at..end)
            .is_some_and(|s| s.iter().zip(drawn).all(|(s, id)| s.id == *id));
        if !in_place {
            return;
        }
        // The label stands beside the group; of a text on either side the
        // one nearer the line's middle.
        let label = [Some(end), at.checked_sub(1).filter(|i| *i >= first)]
            .into_iter()
            .flatten()
            .filter_map(|i| Some((i, record.label_distance(out.get(i)?)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i);
        let Some(label) = label else {
            return;
        };
        let text = out[label].clone();
        if let Some(g) =
            crate::dimensions::group(record, &out[at..end], text, self.world_per_page, ids)
        {
            let from = at.min(label);
            let to = end.max(label + 1);
            out.splice(from..to, [g]);
        }
    }

    /// What a linear dimension's linked group measures (its own `loda`,
    /// argument 3000), from the page centre.
    fn dimension_record(&mut self, group: &Chunk) -> Option<crate::dimensions::Record> {
        if self.v < 6 {
            return None;
        }
        let lgob = group.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let d = self.data(loda);
        let l = self.read_loda(d)?;
        let arg = l.args.iter().find(|a| a.ty == ARG_BLEND_STEPS)?;
        crate::dimensions::Record::read(d.get(arg.off..arg.end)?)
    }

    /// Keep the number (`spnd`) and identity (`spid`) of the object list
    /// `c` read as `shape`, while the file links objects (`lnkt`).
    fn note_link_number(&mut self, c: &Chunk, shape: tracedraw_core::ShapeId) {
        if self.links.is_empty() && !self.painter_links {
            return;
        }
        if let Some(n) = c
            .children
            .iter()
            .find(|k| k.is(b"spnd"))
            .and_then(|k| self.reader(self.data(k)).u32())
        {
            self.spnd_shapes.insert(n, shape);
        }
        if let Some(u) = c
            .children
            .iter()
            .find(|k| k.is(b"spid"))
            .and_then(|k| crate::artistic::uid_of_spid(self.data(k)))
        {
            self.spids.insert(shape, u);
        }
    }

    /// The number (`spnd`) of a linked group that is a brush
    /// stroke (its own `lgob` holds a `loda` of object type 28) linked
    /// to a guide in the link table.
    fn artistic_group(&mut self, group: &Chunk) -> Option<u32> {
        if self.links.is_empty() {
            return None;
        }
        let lgob = group.children.iter().find(|k| k.is(b"lgob"))?;
        let loda = lgob.children.iter().find(|k| k.is(b"loda"))?;
        let l = self.read_loda(self.data(loda))?;
        if l.kind != crate::artistic::OBJ_ARTISTIC_GROUP {
            return None;
        }
        let sp = group.children.iter().find(|k| k.is(b"spnd"))?;
        let n = self.reader(self.data(sp)).u32()?;
        self.links.contains_key(&n).then_some(n)
    }

    /// Mark the guide of each brush stroke of `strokes` (its
    /// objects `out[start..end]`) with them, the guide being among the
    /// objects of this list read from `first` (see `crate::artistic`).
    /// The objects stay as the file draws them.
    fn mark_brush_strokes(&mut self, out: &mut [Shape], first: usize, strokes: &[(usize, usize, u32)]) {
        for &(start, end, number) in strokes {
            let guide = self
                .links
                .get(&number)
                .and_then(|g| self.spnd_shapes.get(g))
                .and_then(|id| {
                    out.iter()
                        .enumerate()
                        .skip(first)
                        .find(|(i, s)| (*i < start || *i >= end) && s.id == *id)
                        .map(|(i, _)| i)
                })
                .filter(|&i| matches!(out[i].kind, ShapeKind::Path { .. }));
            let Some(gi) = guide else {
                continue;
            };
            let all_known = out[start..end].iter().all(|s| self.spids.contains_key(&s.id));
            if end - start < 2 || !all_known || !self.spids.contains_key(&out[gi].id) {
                continue;
            }
            for i in (start..end).chain(std::iter::once(gi)) {
                if out[i].uid.is_none() {
                    out[i].uid = self.spids.get(&out[i].id).copied();
                }
            }
            let objects = out[start..end].to_vec();
            if crate::artistic::mark(&mut out[gi], &objects) {
                log::debug!("Brush stroke of {} objects on a guide", objects.len());
            }
        }
    }

    /// Make each contour of `contours` live: the object right after its
    /// steps gets the contour, else the one right before them (from
    /// `first`, where this list's objects start: an outside contour in
    /// versions 19 and 24 follows its object, #5329), and the steps the
    /// file keeps go (the effect draws them). Taken from the last so the
    /// places of the earlier ones stay right.
    fn make_contours_live(
        &mut self,
        out: &mut Vec<Shape>,
        first: usize,
        contours: &[(usize, usize, f64, Option<bool>)],
    ) {
        for &(start, end, offset, side) in contours.iter().rev() {
            let Some(steps) = out.get(start..end) else {
                continue;
            };
            let after = out
                .get(end)
                .and_then(|object| contour_effect(object, steps, offset, side))
                .map(|e| (end, e));
            let before = || {
                let i = start.checked_sub(1).filter(|i| *i >= first)?;
                contour_effect(out.get(i)?, steps, offset, side).map(|e| (i, e))
            };
            let Some((owner, effect)) = after.or_else(before) else {
                self.report
                    .warn("a contour whose object or steps were not found; kept as drawn");
                continue;
            };
            out[owner].effects.push(effect);
            out.drain(start..end);
        }
    }

    /// Place each text of `shapes` that the file fits to a path on its
    /// path: in a group of one text and one curve that curve, otherwise
    /// the curve along which the fitted text's box lies (see
    /// [`path_for_text`]). Texts whose path is not found stay plain text.
    fn fit_texts_to_paths(&mut self, shapes: &mut [Shape], group: bool) {
        let texts: Vec<(usize, OnPathText)> = shapes
            .iter()
            .enumerate()
            .filter_map(|(i, s)| self.on_path.remove(&s.id).map(|f| (i, f)))
            .filter(|(i, _)| matches!(shapes[*i].kind, ShapeKind::Text { .. }))
            .collect();
        if texts.is_empty() {
            return;
        }
        let curves: Vec<usize> = shapes
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                matches!(
                    s.kind,
                    ShapeKind::Path { .. }
                        | ShapeKind::Ellipse { .. }
                        | ShapeKind::Rect { .. }
                        | ShapeKind::Polygon { .. }
                )
            })
            .map(|(i, _)| i)
            .collect();
        for (ti, fitted) in texts {
            let found = match curves.as_slice() {
                [only] if group => Some((*only, None)),
                _ => path_for_text(shapes, ti, &curves, &fitted)
                    .map(|ci| (ci, None))
                    .or_else(|| {
                        let cap = shapes.get(ti).map(cap_height_mm).unwrap_or(0.0);
                        anchored_path_for_text(shapes, &curves, &fitted, cap)
                    }),
            };
            let Some((ci, curve, anchor)) =
                found.and_then(|(ci, a)| shapes.get(ci).cloned().map(|c| (ci, c, a)))
            else {
                self.report
                    .warn("text fitted to a path whose path was not found; drawn straight");
                continue;
            };
            let fits = shapes
                .get_mut(ti)
                .map(|t| match anchor {
                    Some(a) => fit_text_at(t, &curve, a),
                    None => fit_text(t, &curve, &fitted),
                })
                .unwrap_or(false);
            if !fits {
                self.report
                    .warn("text fitted to a path that could not be placed on it; drawn straight");
                continue;
            }
            // The text stays tied to its path, as in the file: editing or
            // moving the path after opening takes the text with it
            // (#6812). The path gets its identity here for the link.
            let uid = *shapes[ci].uid.get_or_insert_with(|| {
                let mut state = self.uid_seed ^ curve.id.0.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                tracedraw_core::document::Uid::next(&mut state)
            });
            if let ShapeKind::Text {
                on_path: Some(tp), ..
            } = &mut shapes[ti].kind
            {
                tp.source = Some(tracedraw_core::text_path::PathSource {
                    shape: curve.id,
                    uid,
                });
            }
        }
    }

    /// Opacity argument (8000): 10 unknown bytes (14 from version 13), then a u16
    /// in thousandths. The spec does not say whether the value is opacity
    /// or transparency; files observed so far store a transparency
    /// (0 = opaque), so we read it that way. Values above 1.0 are taken as
    /// percent in thousandths.
    /// A lens in the transparency argument of a version 13+ object: a
    /// record tagged 1300 whose body starts with 1, then a u32 id and the
    /// lens type (u8), then two colour slots. Only type 3 is known: an
    /// invert lens (a version 15 file whose preview shows each colour
    /// beneath the object as its complement). Other types are reported and
    /// read as before, as a transparency.
    fn read_lens(&mut self, d: &'a [u8], arg: Arg) -> Option<tracedraw_core::live::Lens> {
        let body = self.lens_body(d, arg)?;
        match body.get(5).copied()? {
            3 => Some(tracedraw_core::live::Lens::Invert),
            // A tinted grayscale lens (#4252: the reporter's version 22
            // file, a green rectangle over a black and white drawing that
            // shows it in shades of that green): its colour in the first
            // slot.
            5 => match self.lens_colour(body) {
                Some(color) => Some(tracedraw_core::live::Lens::TintedGrayscale { color }),
                None => {
                    self.report
                        .warn("tinted grayscale lens without its colour; drawn without its lens");
                    None
                }
            },
            other => {
                log::debug!("lens type {other}: {body:02x?}");
                self.report.warn(format!(
                    "lens type {other} not read; drawn without its lens"
                ));
                None
            }
        }
    }

    /// The first colour slot of a lens record: after the type, two bytes
    /// and the slot's head (1, then its length 12 as a u32), a colour
    /// record of 12 bytes.
    fn lens_colour(&mut self, body: &'a [u8]) -> Option<Color> {
        let head = [1u8, 12, 0, 0, 0];
        let at = body
            .get(6..)?
            .windows(head.len())
            .take(4)
            .position(|w| w == head)?
            + 6
            + head.len();
        body.get(at..at + 12)?;
        let mut r = self.reader_at(body, at);
        self.read_color(&mut r)
    }

    /// Whether the transparency argument holds a lens (of any type).
    fn is_lens_record(&self, d: &'a [u8], arg: Arg) -> bool {
        self.lens_body(d, arg).is_some_and(|b| b.len() > 5)
    }

    /// The body of a lens record (tag 0x514, length, body starting with
    /// 1) in a version 13+ transparency argument.
    fn lens_body(&self, d: &'a [u8], arg: Arg) -> Option<&'a [u8]> {
        if self.v < 13 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 0x514 {
            return None;
        }
        let len = r.u32()? as usize;
        let body = data.get(r.pos..r.pos.checked_add(len)?)?;
        if body.first() != Some(&1) {
            return None;
        }
        Some(body)
    }

    /// The 120-byte transparency record of a version 11 file (#896): u32
    /// 5, the record's number, 8 zero bytes, the object's box (four i32,
    /// zeros for a uniform transparency), u32 1 for a graded transparency
    /// (0 uniform), the fountain's number and type and its start and end
    /// points (two i32 pairs), u32 0, the start and end transparency in
    /// percent (two f64; the end 100 in every record seen), u32 0 or 9,
    /// u32 2, 24 zero bytes, a fill id and u32 0. The fill id names a
    /// `fild` record of the fill table: for a uniform transparency the
    /// object's own fill; for a graded one a fountain fill whose grey
    /// stops are the transparency (model 9: 255 opaque, 0 see-through,
    /// as the reporter's screenshot of the drawing's shadow shows), read
    /// here as a mask whose luminance is the opacity. Returns the opacity
    /// and the mask.
    fn read_transparency_v11(
        &mut self,
        d: &'a [u8],
        arg: Arg,
    ) -> Option<(f64, Option<(Fill, u8)>)> {
        // Seen in a version 11 file only; version 12 is not checked.
        if self.v != 11 || arg.end.checked_sub(arg.off)? != 120 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 5 {
            return None;
        }
        r.skip(28);
        let graded = r.u32()? == 1;
        r.skip(28);
        let start = r.f64()?;
        let _end = r.f64()?;
        r.skip(32);
        let fill_id = r.u32()?;
        if !graded {
            if !(0.0..=100.0).contains(&start) {
                self.report.warn(format!(
                    "transparency value {start} out of range; object drawn opaque"
                ));
                return None;
            }
            return Some((1.0 - start / 100.0, None));
        }
        let Some(Fill::Fountain(f)) = self.fills.get(&fill_id).map(|f| &f.fill) else {
            self.report.warn(format!(
                "graded transparency names fill {fill_id}, not a fountain fill; object drawn opaque"
            ));
            return None;
        };
        Some((1.0, Some((grey_mask(f), 2))))
    }

    /// Where a linear fountain fill runs (#5587, a version 15 file): an
    /// object's argument 12010 holds 24 bytes, a u32 and two u16 (21, 1
    /// and a number that differs between objects; not understood) and
    /// two points in the object's own space, the fill's first colour at
    /// the first and its last at the second. The reporter's logo, 97 by
    /// 50 mm with a fill at 103 degrees and an edge pad of 45 %, holds a
    /// run of 8.3 mm at 103.0 degrees that lies 10.6 mm below the middle
    /// of its box; the screenshot of the program that wrote the file
    /// shows the colours changing exactly there. Read from the angle and
    /// the edge pad alone the run lay in the middle.
    fn read_fill_axis(&mut self, d: &'a [u8], arg: Arg) -> Option<(Point, Point)> {
        if arg.end.checked_sub(arg.off)? != 24 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off + 8);
        let start = Point::new(r.coord()?, r.coord()?);
        let end = Point::new(r.coord()?, r.coord()?);
        ([start.x, start.y, end.x, end.y].iter().all(|x| x.is_finite())
            && (end - start).hypot() > 1e-6)
            .then_some((start, end))
    }

    /// The graded transparency record of a version 15 file (#1257, two
    /// files saved by the program that wrote them, a sky blue to white and
    /// a red to white background): argument 8000 holds a record tagged
    /// 1300 of 117 bytes, the version 11 record with a one-byte head (the
    /// byte 5, then the record's number): the object's box at byte 13, u32
    /// 1 at 29, the fountain's number at 33, its type (u16) at 37, its
    /// start and end points at 41 and 49 (coordinates in the object's own
    /// space: the opaque end first), the start and end transparency in
    /// percent (f64, 0 and 100) at 61 and 69, u32 2 at 81, the fill id
    /// at 105 (20 zero bytes before it, 8 after), which names a fountain
    /// fill of greys (255 to 0), the transparency, as in version 11. The points place the fountain
    /// (the fill's own angle and edge pad only approximate them: the
    /// files' previews draw the band between the points). Returns the
    /// mask and, for a linear fountain, its start and end, when the
    /// record names such a fill; other records (not seen in version 15)
    /// keep the reading of the opacity argument. Version 13 files hold the
    /// same record (#1257, pages 1 and 2 of the reporter's version 13
    /// file, a fountain of greys in colour model 9), and version 14 is
    /// read the same.
    fn read_graded_transparency_v15(
        &mut self,
        d: &'a [u8],
        arg: Arg,
    ) -> Option<(Mask, Option<(Point, Point)>)> {
        // Seen in versions 13 and 15 alike; version 14, between them,
        // is read the same (no version 14 file seen; TraceDraw writes
        // the record in 13 to 15, #5725).
        if !(13..=15).contains(&self.v) || arg.end.checked_sub(arg.off)? < 8 + 117 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 0x514 || r.u32()? != 117 || r.u8()? != 5 {
            return None;
        }
        r.skip(28);
        if r.u32()? != 1 {
            return None;
        }
        r.skip(8);
        let start = Point::new(r.coord()?, r.coord()?);
        let end = Point::new(r.coord()?, r.coord()?);
        r.skip(48);
        let fill_id = r.u32()?;
        let Some(Fill::Fountain(f)) = self.fills.get(&fill_id).map(|f| &f.fill) else {
            return None;
        };
        let axis = (f.kind == FountainKind::Linear
            && (end - start).hypot() > 1e-6
            && [start.x, start.y, end.x, end.y]
                .iter()
                .all(|x| x.is_finite()))
        .then_some((start, end));
        Some(((grey_mask(f), 2), axis))
    }

    /// Where a version 16+ graded transparency runs (#1544, a version 22
    /// file): argument 8000 holds the record of versions 13 and 15 (see
    /// `read_graded_transparency_v15`), u32 1 at byte 29 of the body, the
    /// type u16 1 (linear) at 37 and the start and end points in the
    /// object's own space at 41 and 49, the opaque end first. The style
    /// string holds the mask's greys, angle and a centred run that does
    /// not say where the run lies (a bitmap fading out over the top third
    /// of its height in the file's page preview; read from the style
    /// string alone it faded over the middle fifth). `None` for other
    /// records and versions.
    fn read_graded_transparency_axis(&mut self, d: &'a [u8], arg: Arg) -> Option<(Point, Point)> {
        if self.v < 16 || arg.end.checked_sub(arg.off)? < 8 + 117 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 0x514 || r.u32()? != 117 || r.u8()? != 5 {
            return None;
        }
        r.skip(28);
        if r.u32()? != 1 {
            return None;
        }
        r.skip(4);
        if r.u16()? != 1 {
            return None;
        }
        r.skip(2);
        let start = Point::new(r.coord()?, r.coord()?);
        let end = Point::new(r.coord()?, r.coord()?);
        let finite = [start.x, start.y, end.x, end.y]
            .iter()
            .all(|x| x.is_finite());
        (finite && (end - start).hypot() > 1e-6).then_some((start, end))
    }

    /// Where a version 16+ graded transparency runs when its record
    /// holds no points (#6407, a version 23 file of the program that
    /// reads the files: u32 1 at byte 29 of the body, -1 at 33, the type
    /// u16 1 at 37, zeros at 41 to 57): the run its greys' fill (the id
    /// at 105) holds in the object's box, as a linear fill's own frame.
    /// `None` for other records and versions, or a fill without a frame.
    fn read_graded_transparency_frame(
        &mut self,
        d: &'a [u8],
        arg: Arg,
    ) -> Option<tracedraw_core::style::FountainHandles> {
        if self.v < 16 || arg.end.checked_sub(arg.off)? < 8 + 117 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 0x514 || r.u32()? != 117 || r.u8()? != 5 {
            return None;
        }
        r.skip(28);
        if r.u32()? != 1 {
            return None;
        }
        r.skip(4);
        if r.u16()? != 1 {
            return None;
        }
        r.skip(2 + 16 + 48);
        let fill_id = r.u32()?;
        match self.fills.get(&fill_id).map(|f| &f.fill) {
            Some(Fill::Fountain(f)) if f.kind == FountainKind::Linear => f.handles,
            _ => None,
        }
    }

    /// The uniform transparency record of a version 16+ object (#1706, a
    /// version 24 file): argument 8000 holds a record tagged 1300 of 117
    /// bytes whose body starts with the byte 5 and the record's number,
    /// with the transparency in percent as an f64 at byte 61 of the body
    /// (50 in all eight records of the file, whose preview draws those
    /// objects at half their colour over what lies beneath). The object's
    /// style string then has a `transparency` fill of type 1 and no amount
    /// of its own; the caller only uses the value then. Returns the
    /// opacity, `None` for other records.
    fn read_uniform_transparency_record(&mut self, d: &'a [u8], arg: Arg) -> Option<f64> {
        if self.v < 16 || arg.end.checked_sub(arg.off)? < 8 + 117 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 0x514 || r.u32()? != 117 || r.u8()? != 5 {
            return None;
        }
        r.skip(60);
        let percent = r.f64()?;
        if !(0.0..=100.0).contains(&percent) {
            self.report.warn(format!(
                "transparency value {percent} out of range; object drawn opaque"
            ));
            return None;
        }
        Some(1.0 - percent / 100.0)
    }

    /// A version 16+ object's transparency record on its own (#2960, a
    /// version 18 file with each kind of transparency): argument 8000
    /// holds the record tagged 1300 of 117 bytes read for versions 13 and
    /// 15 (`read_graded_transparency_v15`), the byte 5 and the record's
    /// number first, the transparency's type (u16) at byte 37 of the
    /// body, its start amount in percent (f64) at 61 and a fill id at 105.
    /// Type 0 is a uniform transparency of the start amount (the fill id
    /// then names the object's own fill, as in version 11); otherwise the
    /// fill id names the transparency's fill: a fountain of greys (as in
    /// version 15), whose lightness is the opacity, or a pattern (types
    /// 7, 9 and 10: two-colour, bitmap and vector), whose lightness runs
    /// the transparency from the end amount (at f64 69; black) to the
    /// start amount (white): 100 and 0 in the file of #2960, whose page
    /// preview shows the pattern's light parts see-through and its dark
    /// ones nearly solid, at the pattern's own tile size. Versions 16 and later
    /// mostly say the same in the object's style string, which wins;
    /// this is for a style string that does not. `None` for other
    /// records.
    ///
    /// Versions 13 to 15 have no style string, and the record is all
    /// there is (#3222, a version 15 file of 19 pages whose reference
    /// pictures show its panels and pads see-through): a uniform type 0
    /// with its amount (33, 44 and 66 percent in that file, which before
    /// came out solid; 0 at byte 29 marks it) and patterns of type 9
    /// read the same way.
    fn read_transparency_record_v16(
        &mut self,
        d: &'a [u8],
        arg: Arg,
    ) -> Option<RecordTransparency> {
        if self.v < 13 || arg.end.checked_sub(arg.off)? < 8 + 117 {
            return None;
        }
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        if r.u32()? != 0x514 || r.u32()? != 117 || r.u8()? != 5 {
            return None;
        }
        let body = r.pos - 1;
        let mut kind = self.reader_at(data, body + 37).u16()?;
        // Versions 13 to 15 mark a uniform transparency with 0 at byte
        // 29 (1 for the others), whatever byte 37 holds.
        if self.v < 16 && self.reader_at(data, body + 29).u32()? == 0 {
            kind = 0;
        }
        let percent = self.reader_at(data, body + 61).f64()?;
        let end = self.reader_at(data, body + 69).f64()?;
        let fill_id = self.reader_at(data, body + 105).u32()?;
        if kind == 0 {
            return ((0.0..=100.0).contains(&percent) && percent > 0.0)
                .then(|| RecordTransparency::Opacity(1.0 - percent / 100.0));
        }
        match self.fills.get(&fill_id).map(|f| &f.fill) {
            Some(Fill::Fountain(f)) => Some(RecordTransparency::Mask((grey_mask(f), 2))),
            Some(Fill::Pattern(p)) => {
                let (start, end) = (percent, end);
                if !(0.0..=100.0).contains(&start) || !(0.0..=100.0).contains(&end) {
                    return None;
                }
                Some(RecordTransparency::Mask((
                    Fill::Pattern(pattern_mask(p, start, end)),
                    2,
                )))
            }
            _ => {
                self.report.warn(format!(
                    "transparency of type {kind} names fill {fill_id}, not a fountain or pattern; object drawn opaque"
                ));
                None
            }
        }
    }

    /// The merge mode of a version 13 to 15 transparency record (see
    /// `read_transparency_record_v16`): a u32 at byte 77 of the body
    /// (#3222). Code 0 is Normal. Code 9 darkens what lies beneath by
    /// the object's colour: the version 15 file of #3222 holds it on
    /// two light grey panels at 50 percent over teal, and its reference
    /// pictures show them as a darker teal of the same hue (each channel
    /// about 0.89 of the teal beneath, which a 50 percent multiply by a
    /// grey of 0.78 gives; a Normal mix gave a pale grey). The codes are
    /// the style string's ([`style_merge_mode`]): 6 is Invert, which the
    /// version 15 file of #5778 holds on a black rectangle under a bitmap
    /// pattern transparency, a white glow in its reference picture (read
    /// as Normal it came out black). Codes outside that list are named in
    /// a warning and merge as Normal. Later versions keep the mode in the
    /// style string.
    fn read_transparency_merge(
        &mut self,
        d: &'a [u8],
        arg: Arg,
    ) -> tracedraw_core::live::MergeMode {
        use tracedraw_core::live::MergeMode;
        if !(13..16).contains(&self.v) || arg.end.saturating_sub(arg.off) < 8 + 117 {
            return MergeMode::Normal;
        }
        let Some(data) = d.get(..arg.end) else {
            return MergeMode::Normal;
        };
        let mut r = self.reader_at(data, arg.off);
        if r.u32() != Some(0x514) || r.u32() != Some(117) || r.u8() != Some(5) {
            return MergeMode::Normal;
        }
        let body = r.pos - 1;
        match self.reader_at(data, body + 77).u32() {
            None | Some(0) => MergeMode::Normal,
            Some(code) => match style_merge_mode(i64::from(code)) {
                Some(m) => m,
                None => {
                    self.report.warn(format!(
                        "transparency merge mode {code} not read; object merged as Normal"
                    ));
                    MergeMode::Normal
                }
            },
        }
    }

    fn read_opacity(&mut self, d: &'a [u8], arg: Arg) -> Option<f64> {
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        r.skip(if self.v >= 13 { 14 } else { 10 });
        let raw = r.u16()? as f64;
        let mut t = raw / 1000.0;
        if t > 1.0 {
            t /= 100.0;
        }
        if !(0.0..=1.0).contains(&t) {
            self.report.warn(format!(
                "opacity value {raw} out of range; object drawn opaque"
            ));
            return None;
        }
        Some(1.0 - t)
    }

    /// Point list: `n` points of (x, y) followed by one type byte each.
    /// `n` is clamped to what the payload can hold.
    fn read_points(&mut self, r: &mut Reader, n: usize) -> Option<(Vec<Point>, Vec<u8>)> {
        let point_size = if self.v16() { 4 } else { 8 };
        let n = n.min(r.remaining() / (point_size + 1)).min(1_000_000);
        if n == 0 {
            return None;
        }
        let mut pts = Vec::with_capacity(n);
        for _ in 0..n {
            pts.push(Point::new(r.coord()?, r.coord()?));
        }
        let mut types = Vec::with_capacity(n);
        for _ in 0..n {
            types.push(r.u8()?);
        }
        Some((pts, types))
    }

    fn read_geometry(
        &mut self,
        kind_code: u32,
        d: &'a [u8],
        arg: Arg,
        polygon: Option<PolygonInfo>,
    ) -> Option<ShapeKind> {
        let v = self.v;
        self.pending_node_types.clear();
        let data = d.get(..arg.end)?;
        let mut r = self.reader_at(data, arg.off);
        match kind_code {
            // Rectangle: width, height from (0,0), then corner radii.
            OBJ_RECT => {
                let mut corner_kind = None;
                let (w, h, radii) = if v < 15 {
                    let w = r.coord()?;
                    let h = r.coord()?;
                    let mut radii = vec![r.coord().unwrap_or(0.0)];
                    if v >= 9 {
                        for _ in 0..3 {
                            if let Some(x) = r.coord() {
                                radii.push(x);
                            }
                        }
                    }
                    (w, h, radii)
                } else {
                    // version 15+: width and height as doubles in coordinate
                    // units, the scale the transform applies (it is in
                    // `trfd` too, so it is not applied again), a flag, and
                    // four radii each followed by corner data we skip. A
                    // radius is a share of half the shorter side (1.0 =
                    // half of it): a version 22 file's preview shows a
                    // 0.0929 corner on a 369.8 x 499.0 mm frame drawn at
                    // 17.2 mm, and a version 17 file's 2.7604 on a 36.8 mm
                    // side is exactly 2 inches. Or it is a length in
                    // coordinate units, as the width: the version 15 form
                    // of #2333 (its flag after the scale set) holds 20000
                    // (2 mm) on boxes 7 to 70 mm high, drawn with 2 mm
                    // corners in the program that saved it, and read as a
                    // share it gave capsules. A share past 100 or a length
                    // under 100 units (0.01 mm) means nothing, so the size
                    // of the number tells which it is.
                    let w = r.f64_coord()?;
                    let h = r.f64_coord()?;
                    let sx = r.f64().filter(|x| x.is_finite() && x.abs() > 1e-9).map_or(1.0, f64::abs);
                    let sy = r.f64().filter(|x| x.is_finite() && x.abs() > 1e-9).map_or(1.0, f64::abs);
                    let _scale_with = r.u8();
                    r.skip(7);
                    // The share is of half the shorter side as drawn,
                    // after the scale: a rectangle stretched 6.6 times
                    // along its width (and turned) holds 0.976 for a
                    // capsule's round ends, which half its own shorter
                    // side made into small corners (#5101). The radius
                    // is kept in the rectangle's units, which the
                    // transform scales by the smaller of the two.
                    let half = (w.abs() * sx).min(h.abs() * sy) / 2.0 / sx.min(sy);
                    // Each radius is followed by 16 bytes of corner data
                    // except the last (which has its first 4 at least):
                    // the corner's kind as a 32-bit number, then fields
                    // not read. The kind: 0 round, 1 scalloped, 2
                    // chamfered, as a version 21 file of three equal
                    // rectangles shows next to the PDF the program saved
                    // of it (#4752).
                    let mut radii = Vec::new();
                    let mut lengths = Vec::new();
                    let mut kinds = Vec::new();
                    for gap in [16usize, 16, 16, 0] {
                        let Some(raw) = r.f64() else { break };
                        let kind = if r.remaining() >= 4 { r.u32() } else { None };
                        if raw.is_finite() {
                            let length = raw > RADIUS_LENGTH_FROM;
                            radii.push(if length { raw * UNIT_MM } else { raw * half });
                            lengths.push(if length { 1.0 } else { 0.0 });
                            kinds.push(kind.unwrap_or(0));
                        }
                        r.skip(gap.saturating_sub(4));
                    }
                    // One kind for the rectangle: that of its first
                    // corner with a size.
                    corner_kind = radii
                        .iter()
                        .zip(&kinds)
                        .find(|(r, _)| **r > 1e-9)
                        .and_then(|(_, k)| match k {
                            1 => Some(tracedraw_core::CornerKind::Scallop),
                            2 => Some(tracedraw_core::CornerKind::Chamfer),
                            _ => None,
                        });
                    // A length is the corner's size on the page: a
                    // rectangle the file scales keeps it (#4126).
                    if lengths.contains(&1.0) {
                        let mask = file_corners(&lengths, w, h);
                        self.pending_length_corners = mask.radii.map(|m| m > 0.5);
                    }
                    (w, h, radii)
                };
                let rect = Rect::new(
                    0.0_f64.min(w),
                    0.0_f64.min(h),
                    0.0_f64.max(w),
                    0.0_f64.max(h),
                );
                let mut corners = file_corners(&radii, w, h);
                if let Some(kind) = corner_kind {
                    corners.kind = kind;
                }
                Some(ShapeKind::rect_with_corners(rect, corners))
            }
            // Ellipse: width, height, start/end angle, pie flag.
            OBJ_ELLIPSE => {
                let w = r.coord()?;
                let h = r.coord()?;
                let a1 = r.angle().unwrap_or(0.0);
                let a2 = r.angle().unwrap_or(0.0);
                let pie = r.uint().unwrap_or(0) != 0;
                let rect = Rect::new(
                    0.0_f64.min(w),
                    0.0_f64.min(h),
                    0.0_f64.max(w),
                    0.0_f64.max(h),
                );
                // The angles turn from the ellipse's own axes: with a
                // negative height (drawn downwards, as files store most
                // ellipses) its y axis points down and an arc from 0 to
                // 180 degrees is the lower half (a version 20 file: the
                // smiles of its faces, as its preview shows them); a
                // negative width mirrors it left to right.
                let (mut a1, mut a2) = (a1, a2);
                if h < 0.0 {
                    (a1, a2) = (-a2, -a1);
                }
                if w < 0.0 {
                    (a1, a2) = (180.0 - a2, 180.0 - a1);
                }
                let norm = |a: f64| a.rem_euclid(360.0);
                let (a1, a2) = (norm(a1), norm(a2));
                let arc = if (a1 - a2).abs() > 1e-9 {
                    Some(EllipseArc {
                        start_deg: a1,
                        end_deg: a2,
                        pie,
                        inner: 0.0,
                    })
                } else {
                    None
                };
                Some(ShapeKind::Ellipse { rect, arc })
            }
            // Curve: u32 count, points, one type byte per point.
            OBJ_CURVE => {
                // Before version 6 the count is a u16 followed by a u16 that
                // is 1 in some curves of versions 3 and 4 (glyph outlines),
                // not part of the count.
                let n = if self.v16() {
                    let n = r.u16()? as usize;
                    r.skip(2);
                    n
                } else {
                    r.u32()? as usize
                };
                let (pts, types) = self.read_points(&mut r, n)?;
                let (path, closed) = build_path(&pts, &types);
                if path.elements().is_empty() {
                    return None;
                }
                self.pending_node_types = file_node_types(&path, &pts, &types);
                Some(ShapeKind::Path { path, closed })
            }
            // Path (version 16+): 4 unknown, two u16 counts, 16 unknown, points.
            OBJ_PATH => {
                r.skip(4);
                let n1 = r.u16()? as usize;
                let n2 = r.u16()? as usize;
                r.skip(16);
                let (pts, types) = self.read_points(&mut r, n1 + n2)?;
                let (path, closed) = build_path(&pts, &types);
                if path.elements().is_empty() {
                    return None;
                }
                self.pending_node_types = file_node_types(&path, &pts, &types);
                Some(ShapeKind::Path { path, closed })
            }
            // Polygon: the coordinates hold the base curve; the polygon
            // argument gives the number of angles, radii and centre.
            // Polygon: the coordinates hold one segment of a base shape
            // centred on the origin (its first point the top vertex, then
            // the middle of the side or the inner point of a star, then
            // the next vertex clockwise); argument 11000 scales it and
            // places its centre (seen in a version 19 file: a base radius
            // of 1000 mm scaled by 0.0445 to a 44.5 mm pentagon).
            OBJ_POLYGON => {
                let n = r.u32()? as usize;
                let (pts, _types) = self.read_points(&mut r, n)?;
                let radius = pts.first().map(|p| p.to_vec2().hypot()).unwrap_or(0.0);
                let inner = pts
                    .get(1)
                    .map(|p| p.to_vec2().hypot() / radius)
                    .filter(|k| k.is_finite());
                let (rect, points) = match polygon {
                    Some(p)
                        if radius > 1e-9
                            && (p.rx * radius).abs() > 1e-6
                            && (p.ry * radius).abs() > 1e-6 =>
                    {
                        let (hx, hy) = ((p.rx * radius).abs(), (p.ry * radius).abs());
                        (
                            Rect::new(p.cx - hx, p.cy - hy, p.cx + hx, p.cy + hy),
                            p.num_angles.clamp(3, 500),
                        )
                    }
                    Some(p) => (bounds_of(&pts)?, p.num_angles.clamp(3, 500)),
                    None => (bounds_of(&pts)?, 5),
                };
                // An inner point closer than the middle of a side: a star.
                let side_middle = (std::f64::consts::PI / points as f64).cos();
                let sharpness = match inner {
                    Some(k) if k < side_middle - 1e-3 => (1.0 - k).clamp(0.0, 1.0),
                    _ => 0.0,
                };
                Some(ShapeKind::Polygon {
                    rect,
                    points,
                    sharpness,
                    complex: None,
                    twist: 0.0,
                    bend: 0.0,
                })
            }
            // Bitmap: two corners, 32 unknown bytes, image id, a version
            // dependent gap, then the crop outline as a point list. When the
            // outline is not the full rectangle the object is cropped
            // (confirmed with a version 21 file: a patch cut from a larger image).
            OBJ_BITMAP if v < 6 => {
                // Before version 6 (seen in version 5): the corner
                // opposite the origin, then the image id (u16); the
                // picture spans from (0, 0) to that corner and the
                // object's transform places it.
                let x1 = r.coord()?;
                let y1 = r.coord()?;
                let image_id = r.u16()? as u32;
                let rect = Rect::new(x1.min(0.0), y1.min(0.0), x1.max(0.0), y1.max(0.0));
                self.pending_crop = None;
                let Some(bm) = self.bitmaps.get(&image_id) else {
                    self.report
                        .warn(format!("bitmap object refers to unknown image {image_id}"));
                    return None;
                };
                self.pending_cmyk = bm.cmyk;
                self.pending_inks = bm.inks.clone();
                self.pending_mono = bm.mono;
                Some(ShapeKind::Bitmap {
                    rect,
                    width_px: bm.width_px,
                    height_px: bm.height_px,
                    png: bm.png.clone(),
                    fx: None,
                })
            }
            OBJ_BITMAP => {
                let x1 = r.coord()?;
                let y1 = r.coord()?;
                let x2 = r.coord()?;
                let y2 = r.coord()?;
                r.skip(32);
                let image_id = r.u32()?;
                let v = self.v;
                r.skip(if v < 4 {
                    8
                } else if v == 8 {
                    12
                } else {
                    20
                });
                let rect = Rect::new(x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2));
                self.pending_crop = None;
                if let Some(n) = r.u32() {
                    let n = n as usize;
                    if (3..=100_000).contains(&n) {
                        if let Some((pts, types)) = self.read_points(&mut r, n) {
                            let (path, _closed) = build_path(&pts, &types);
                            let b = bounds_of(&pts);
                            // The tolerance follows the picture's own size:
                            // a picture drawn in a unit rectangle (a version
                            // 26 file's scaled photograph) is cropped by a
                            // few hundredths of it, far below a fixed 0.05.
                            let tol = (rect.width().max(rect.height()) * 0.0005).max(1e-6);
                            let full = b
                                .map(|b| {
                                    (b.x0 - rect.x0).abs() < tol
                                        && (b.y0 - rect.y0).abs() < tol
                                        && (b.x1 - rect.x1).abs() < tol
                                        && (b.y1 - rect.y1).abs() < tol
                                        && n <= 5
                                })
                                .unwrap_or(true);
                            if !full && !path.elements().is_empty() {
                                self.pending_crop = Some(path);
                            }
                        }
                    }
                }
                let Some(bm) = self.bitmaps.get(&image_id) else {
                    self.report
                        .warn(format!("bitmap object refers to unknown image {image_id}"));
                    self.pending_crop = None;
                    return None;
                };
                self.pending_cmyk = bm.cmyk;
                self.pending_inks = bm.inks.clone();
                self.pending_mono = bm.mono;
                Some(ShapeKind::Bitmap {
                    rect,
                    width_px: bm.width_px,
                    height_px: bm.height_px,
                    png: bm.png.clone(),
                    fx: None,
                })
            }
            _ => None,
        }
    }

    /// `bmp `: embedded bitmap. Header fields are at fixed positions after
    /// a version dependent gap; pixels are a device-independent bitmap body
    /// (rows padded to 4 bytes, bottom-up). We re-encode as PNG.
    /// A single queue admits pictures by CPU slots and estimated active
    /// buffers, keeping the file order for duplicate image IDs and reports.
    fn read_bitmaps(&mut self, chunks: &[&Chunk]) {
        self.read_bitmaps_with_available(chunks, FREE_RAM.load(Ordering::Relaxed));
    }

    fn read_bitmaps_with_available(&mut self, chunks: &[&Chunk], available: u64) {
        let v = self.v;
        let datas: Vec<&'a [u8]> = chunks.iter().map(|c| self.data(c)).collect();
        let budget = bitmap_budget(available);
        let (mut count, mut pixels, mut max_side) = bitmap_footprint(&datas, v);
        // Large drawings may store the same pixels thousands of times.
        // Count and decode exact copies once before reducing resolution.
        let unique = (v >= 16 && count > 1 && pixels.saturating_mul(4) > budget)
            .then(|| unique_bitmap_records(&datas));
        let sources = unique.as_ref().map_or(datas.as_slice(), |(records, _)| {
            (count, pixels, max_side) = bitmap_footprint(records, v);
            records.as_slice()
        });
        let scale = plan_bitmap_scale(pixels, max_side, budget);
        if scale < 1.0 {
            log::warn!(
                "bitmaps: {count} distinct picture(s), {pixels} px, sampling to {scale:.2} (free {available} bytes)"
            );
            self.report.bitmap_scale = Some(scale);
        }
        let cmyk = sources
            .iter()
            .any(|d| bitmap_header(d, v).is_some_and(|h| h.model == BITMAP_CMYK && h.bpp == 32));
        if cmyk && self.cmyk_lut.is_none() {
            self.cmyk_lut = self.cmyk_profile.as_ref().and_then(picture_lut);
            if self.cmyk_profile.is_none() {
                self.cmyk_lut = fallback_cmyk_lut();
            }
        }
        let lut = self.cmyk_lut.as_ref();
        let decoded = ordered_bitmap_queue(
            sources,
            bitmap_worker_count(),
            bitmap_parallel_bytes(available),
            |d| bitmap_work_bytes(d, v, scale),
            |d, row_workers| decode_bitmap(d, v, lut, scale, row_workers),
            |_| Some(Err("bitmap decode worker failed".into())),
        );
        if let Some((_, indices)) = unique {
            // Replay IDs in file order, even when a later record gives
            // a new picture to an ID that already exists.
            for (data, index) in datas.iter().zip(indices) {
                match decoded.get(index).and_then(Option::as_ref) {
                    Some(Ok((_, def))) => {
                        if let Some(id) = data.first_chunk::<4>() {
                            self.bitmaps.insert(u32::from_le_bytes(*id), def.clone());
                        }
                    }
                    Some(Err(note)) => self.report.warn(note.clone()),
                    None => {}
                }
            }
        } else {
            for result in decoded.into_iter().flatten() {
                match result {
                    Ok((id, def)) => {
                        self.bitmaps.insert(id, def);
                    }
                    Err(note) => self.report.warn(note),
                }
            }
        }
    }

    #[cfg(test)]
    fn read_bitmap(&mut self, c: &Chunk) {
        self.read_bitmaps(&[c]);
    }
}

/// Leave the leading image ID out of the comparison. A checksum only
/// picks a candidate: byte equality includes the palette, ink and mask.
fn unique_bitmap_records<'a>(data: &[&'a [u8]]) -> (Vec<&'a [u8]>, Vec<usize>) {
    let mut records: Vec<&[u8]> = Vec::new();
    let mut candidate = HashMap::new();
    let mut indices = Vec::with_capacity(data.len());
    for &record in data {
        let index = records.len();
        if let Some(body) = record.get(4..) {
            let first = *candidate
                .entry((body.len(), crc32fast::hash(body)))
                .or_insert(index);
            if records.get(first).and_then(|other| other.get(4..)) == Some(body) {
                indices.push(first);
                continue;
            }
        }
        records.push(record);
        indices.push(index);
    }
    (records, indices)
}

/// The header of a `bmp ` chunk.
struct BitmapHeader {
    id: u32,
    model: u32,
    width: u32,
    height: u32,
    bpp: u32,
    size: u32,
    /// Where the palette (if any) and the pixels start.
    body: usize,
}

/// Image id (u32; u16 before 6), a version dependent gap, colour model,
/// 4, width, height, 4, bits per pixel, 4, size, 32.
fn bitmap_header(d: &[u8], v: u16) -> Option<BitmapHeader> {
    let mut r = Reader::new(d, v < 6);
    let id = r.uint()?;
    r.skip(if v < 6 {
        14
    } else if v < 7 {
        46
    } else {
        50
    });
    // From version 7 the u32 at byte 20 is where the image block starts
    // (counted from byte 8), 32 for most pictures; a picture printed in a
    // spot ink keeps the ink's description before it, and starts later
    // (#3996).
    if v >= 7 {
        let place = d
            .get(20..24)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
            .unwrap_or(32);
        if place > 32 && 8 + place + 14 < d.len() {
            r.skip(place - 32);
        }
    }
    let model = r.u32()?;
    r.skip(4);
    let width = r.u32()?;
    let height = r.u32()?;
    r.skip(4);
    let bpp = r.u32()?;
    r.skip(4);
    let size = r.u32()?;
    r.skip(32);
    Some(BitmapHeader {
        id,
        model,
        width,
        height,
        bpp,
        size,
        body: r.pos,
    })
}

fn bitmap_buffer(image_id: u32, bytes: usize, kind: &str) -> Result<Vec<u8>, String> {
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(bytes).map_err(|_| {
        format!("bitmap {image_id}: could not allocate {bytes} bytes for {kind}; skipped")
    })?;
    pixels.resize(bytes, 0);
    Ok(pixels)
}

#[test]
fn bitmap_buffer_reports_refused_reservations() {
    assert_eq!(bitmap_buffer(42, 8, "RGBA").expect("small buffer"), [0; 8]);
    let warning = bitmap_buffer(42, usize::MAX, "CMYK").expect_err("capacity overflow");
    assert!(warning.contains("bitmap 42") && warning.contains("CMYK"));
}

/// The decode and its queue must agree on output dimensions and whether
/// full-size separation planes are needed. Width and height are nonzero.
fn bitmap_output_size(width: u32, height: u32, scale: f64) -> (u32, u32, bool) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale.min(1.0)
    } else {
        1.0
    };
    let full = scale >= 1.0;
    let scaled = |side| ((f64::from(side) * scale).ceil() as u32).clamp(1, side);
    (scaled(width), scaled(height), full)
}

/// An estimate of active decode memory, not the total document footprint.
/// Charge pixels, full-size CMYK planes, row scratch and both forms of
/// the PNG data: the growing compressed vector and the final PNG copy.
fn bitmap_work_bytes(d: &[u8], v: u16, scale: f64) -> u64 {
    let Some(h) = bitmap_header(d, v)
        .filter(|h| h.width > 0 && h.height > 0 && matches!(h.bpp, 64 | 48 | 32 | 24 | 8 | 1))
    else {
        return 0;
    };
    let (width, height, full) = bitmap_output_size(h.width, h.height, scale);
    let (w, h_out) = (u64::from(width), u64::from(height));
    let rgba = w.saturating_mul(h_out).saturating_mul(4);
    let cmyk = full && h.model == BITMAP_CMYK && h.bpp == 32;
    let planes = if cmyk { rgba } else { 0 };
    let png_work = |raw: u64, rows| {
        let filtered = raw.saturating_add(rows);
        // Allow for compression overhead and vector growth as well as the
        // final copy. The CMYK encoder also keeps the color PNG live.
        filtered
            .saturating_add(filtered.div_ceil(8))
            .saturating_add(64 << 10)
            .saturating_mul(3)
    };
    let planes_png = if cmyk { png_work(planes, h_out * 4) } else { 0 };
    rgba.saturating_add(planes)
        .saturating_add(png_work(rgba, h_out))
        .saturating_add(planes_png)
        .saturating_add(w * (8 + std::mem::size_of::<usize>() as u64))
        .saturating_add(512 << 10)
}

/// A `bmp ` chunk's picture as (image id, picture), a note on why it is
/// left out, or `None` for a chunk too short to tell. Rows are padded to 4
/// bytes and stored bottom-up; 64 and 48 bits are BGR(x) of 16 bits a
/// channel (#4440), 32 and 24 bits are BGR(x), colour model 3
/// with 32 bits is CMYK (bytes C, M, Y, K with 0 for no ink, converted
/// through `lut`), 8 and 1 bits index the palette.
fn decode_bitmap(
    d: &[u8],
    v: u16,
    lut: Option<&tracedraw_core::icc::CmykLut>,
    scale: f64,
    row_workers: usize,
) -> Option<Result<(u32, BitmapDef), String>> {
    let h = bitmap_header(d, v)?;
    let (image_id, width, height, bpp) = (h.id, h.width, h.height, h.bpp);
    if width == 0 || height == 0 {
        return Some(Err(format!(
            "bitmap {image_id}: size {width}x{height} rejected"
        )));
    }
    // A scale under 1 samples the picture down as it is read, so a
    // 1600 mm scan does not allocate its full RGBA first. Large sources
    // are then allowed: the output is the smaller one.
    let (out_w, out_h, full) = bitmap_output_size(width, height, scale);
    if full && (width > 32_768 || height > 32_768) {
        return Some(Err(format!(
            "bitmap {image_id}: size {width}x{height} rejected"
        )));
    }
    let mut r = Reader::new(d, v < 6);
    r.pos = h.body;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    // Model 99 is a grey picture of one byte per pixel with no palette,
    // as transparency bitmaps and masks are stored (#2691); a palette is
    // only read where the chunk has room for it before the pixels.
    let palette_room = d.len().saturating_sub(h.body) >= h.size as usize + 4;
    if bpp < 24 && h.model != 5 && h.model != 6 && h.model != BITMAP_GREY_MASK && palette_room {
        r.skip(2);
        let n = r.u16().unwrap_or(0) as usize;
        let n = n.min(r.remaining() / 3).min(256);
        for _ in 0..n {
            let (Some(b), Some(g), Some(rr)) = (r.u8(), r.u8(), r.u8()) else {
                break;
            };
            palette.push([rr, g, b]);
        }
    }
    let stride = (width as usize * bpp as usize).div_ceil(32) * 4;
    let needed = stride.saturating_mul(height as usize);
    let pixels = d.get(r.pos..r.pos.saturating_add(h.size as usize))?;
    if pixels.len() < needed {
        return Some(Err(format!(
            "bitmap {image_id}: {} pixel bytes, {needed} expected; skipped",
            pixels.len()
        )));
    }
    if !matches!(bpp, 64 | 48 | 32 | 24 | 8 | 1) {
        return Some(Err(format!(
            "bitmap {image_id}: {bpp} bits per pixel not supported"
        )));
    }
    let cmyk = h.model == BITMAP_CMYK && bpp == 32;
    let step_x = width as f64 / out_w as f64;
    let step_y = height as f64 / out_h as f64;
    let (w_out, h_out) = (out_w as usize, out_h as usize);
    let total_px = w_out.checked_mul(h_out)?;
    let mut rgba = match bitmap_buffer(image_id, total_px.checked_mul(4)?, "RGBA") {
        Ok(buffer) => buffer,
        Err(warning) => return Some(Err(warning)),
    };
    // A CMYK image's inks, plane after plane (cyan, magenta, yellow,
    // black), for separations (#1659). Sampled pictures skip the planes.
    let plane = (width as usize).checked_mul(height as usize)?;
    let mut planes = if cmyk && full {
        match bitmap_buffer(image_id, plane.checked_mul(4)?, "CMYK") {
            Ok(buffer) => buffer,
            Err(warning) => return Some(Err(warning)),
        }
    } else {
        Vec::new()
    };
    let xs: Vec<usize> = (0..w_out)
        .map(|ox| if full { ox } else { (ox as f64 * step_x) as usize })
        .collect();
    let palette_ref = &palette[..];
    let xs_ref = &xs[..];
    let fill_band = |y_start: usize,
                     band_rgba: &mut [u8],
                     mut band_planes: Option<[&mut [u8]; 4]>| {
        let row_bytes = w_out * 4;
        let rows = band_rgba.len() / row_bytes;
        let w_src = width as usize;
        for local_y in 0..rows {
            let oy = y_start + local_y;
            let sy = if full { oy } else { (oy as f64 * step_y) as usize };
            // Bottom-up rows.
            let src = &pixels[(height as usize - 1 - sy) * stride..][..stride];
            let dst_row = &mut band_rgba[local_y * row_bytes..(local_y + 1) * row_bytes];
            for (ox, (&x, dst)) in xs_ref
                .iter()
                .zip(dst_row.chunks_exact_mut(4))
                .enumerate()
            {
                let px: [u8; 4] = match bpp {
                    32 if cmyk => {
                        let ink = [src[x * 4], src[x * 4 + 1], src[x * 4 + 2], src[x * 4 + 3]];
                        if let Some(planes) = band_planes.as_mut() {
                            let at = local_y * w_src + ox;
                            for (plane_slice, &v) in planes.iter_mut().zip(ink.iter()) {
                                if let Some(p) = plane_slice.get_mut(at) {
                                    *p = v;
                                }
                            }
                        }
                        cmyk_pixel(ink, lut)
                    }
                    // 16 bits a channel, little-endian B, G, R (and an
                    // unused fourth channel at 64 bits): the high byte
                    // of each (#4440).
                    64 => [src[x * 8 + 5], src[x * 8 + 3], src[x * 8 + 1], 255],
                    48 => [src[x * 6 + 5], src[x * 6 + 3], src[x * 6 + 1], 255],
                    32 => [src[x * 4 + 2], src[x * 4 + 1], src[x * 4], 255],
                    24 => [src[x * 3 + 2], src[x * 3 + 1], src[x * 3], 255],
                    8 => {
                        let i = src[x] as usize;
                        match palette_ref.get(i) {
                            Some(c) => [c[0], c[1], c[2], 255],
                            None => [src[x], src[x], src[x], 255],
                        }
                    }
                    _ => {
                        let bit = (src[x / 8] >> (7 - (x % 8))) & 1;
                        match palette_ref.get(bit as usize) {
                            Some(c) => [c[0], c[1], c[2], 255],
                            None => {
                                let g = if bit == 0 { 0 } else { 255 };
                                [g, g, g, 255]
                            }
                        }
                    }
                };
                dst.copy_from_slice(&px);
            }
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let bands = if total_px >= 4_000_000 && h_out >= 4 {
        row_workers.min(h_out)
    } else {
        1
    };
    #[cfg(target_arch = "wasm32")]
    let _ = row_workers;
    #[cfg(not(target_arch = "wasm32"))]
    if bands > 1 {
        let band_rows = h_out.div_ceil(bands);
        let row_bytes = w_out * 4;
        let filled = if cmyk && full {
            let w_src = width as usize;
            let (cp, rest) = planes.split_at_mut(plane);
            let (mp, rest) = rest.split_at_mut(plane);
            let (yp, kp) = rest.split_at_mut(plane);
            std::thread::scope(|scope| {
                let mut bands = rgba
                    .chunks_mut(band_rows * row_bytes)
                    .zip(cp.chunks_mut(band_rows * w_src))
                    .zip(mp.chunks_mut(band_rows * w_src))
                    .zip(yp.chunks_mut(band_rows * w_src))
                    .zip(kp.chunks_mut(band_rows * w_src))
                    .enumerate();
                let first = bands.next();
                let tasks: Vec<_> = bands
                    .map(|(bi, ((((r_band, c_band), m_band), y_band), k_band))| {
                        let fill = &fill_band;
                        tracedraw_core::workers::spawn_scoped(scope, move || {
                            fill(bi * band_rows, r_band, Some([c_band, m_band, y_band, k_band]));
                        })
                    })
                    .collect();
                if let Some((_, ((((r_band, c_band), m_band), y_band), k_band))) = first {
                    fill_band(0, r_band, Some([c_band, m_band, y_band, k_band]));
                }
                let mut filled = true;
                for task in tasks {
                    filled &= task.join().is_ok();
                }
                filled
            })
        } else {
            std::thread::scope(|scope| {
                let mut bands = rgba.chunks_mut(band_rows * row_bytes).enumerate();
                let first = bands.next();
                let tasks: Vec<_> = bands
                    .map(|(bi, r_band)| {
                        let fill = &fill_band;
                        tracedraw_core::workers::spawn_scoped(scope, move || {
                            fill(bi * band_rows, r_band, None);
                        })
                    })
                    .collect();
                if let Some((_, r_band)) = first {
                    fill_band(0, r_band, None);
                }
                let mut filled = true;
                for task in tasks {
                    filled &= task.join().is_ok();
                }
                filled
            })
        };
        if !filled {
            return Some(Err(format!("bitmap {image_id}: row decode worker failed; skipped")));
        }
    } else if cmyk && full {
        let (cp, rest) = planes.split_at_mut(plane);
        let (mp, rest) = rest.split_at_mut(plane);
        let (yp, kp) = rest.split_at_mut(plane);
        fill_band(0, &mut rgba, Some([cp, mp, yp, kp]));
    } else {
        fill_band(0, &mut rgba, None);
    }
    #[cfg(target_arch = "wasm32")]
    {
        if cmyk && full {
            let (cp, rest) = planes.split_at_mut(plane);
            let (mp, rest) = rest.split_at_mut(plane);
            let (yp, kp) = rest.split_at_mut(plane);
            fill_band(0, &mut rgba, Some([cp, mp, yp, kp]));
        } else {
            fill_band(0, &mut rgba, None);
        }
    }
    if let Some(alpha) = bitmap_mask(d, width, height) {
        let row_bytes = out_w as usize * 4;
        for (oy, out) in rgba.chunks_exact_mut(row_bytes).enumerate() {
            if full {
                for (px, a) in out.chunks_exact_mut(4).zip(alpha.row(oy)) {
                    px[3] = *a;
                }
                continue;
            }
            let src = alpha.row((oy as f64 * step_y) as usize);
            for (ox, px) in out.chunks_exact_mut(4).enumerate() {
                if let Some(a) = src.get((ox as f64 * step_x) as usize) {
                    px[3] = *a;
                }
            }
        }
    }
    // A black and white, grey or indexed picture keeps its colour mode
    // (#6554): it opened as an RGB one.
    let png = if cmyk {
        None
    } else {
        mode_png(out_w, out_h, &rgba, bpp, h.model, palette.is_empty())
    }
    .unwrap_or_else(|| encode_png(out_w, out_h, &rgba));
    let inks = (cmyk && full).then(|| {
        let planes = encode_gray_png(width, height.saturating_mul(4), &planes);
        tracedraw_core::picture_inks::PictureInks::cmyk(&png, planes.into())
    });
    let png: tracedraw_core::SharedBytes = png.into();
    // The first draw takes these pixels instead of inflating the PNG
    // just written from them (#4292).
    tracedraw_core::bytes::offer_pixels(&png, out_w, out_h, rgba);
    Some(Ok((
        image_id,
        BitmapDef {
            width_px: out_w,
            height_px: out_h,
            png,
            cmyk,
            inks,
            mono: (bpp == 1).then(|| {
                let at = |i: usize, dflt: u8| palette.get(i).copied().unwrap_or([dflt; 3]);
                [at(0, 0), at(1, 255)]
            }),
        },
    )))
}

/// A black and white (1-bit) picture takes the colours its object was
/// given, as the other program colours such a picture: the outline
/// colour for its dark pixels, the fill colour for its light ones, each
/// kept from the picture when not set. Neither is drawn as an outline
/// or a fill of its own: a coloured 1-bit picture opened black, framed
/// by an outline of the colour it had (#3410).
///
/// Each picture is coloured once for each pair of colours (`done`), and
/// not at all when its colours stay: a drawing with large 1-bit pictures
/// placed hundreds of times took minutes to open, each placing
/// unpacking and packing its picture again (#5164).
fn colour_mono_bitmap(shape: &mut Shape, palette: [[u8; 3]; 2], done: &mut MonoColoured) {
    let ShapeKind::Bitmap { png, .. } = &mut shape.kind else {
        return;
    };
    let ink = shape.stroke.as_ref().map(|s| s.color.to_rgb8());
    let paper = match &shape.fill {
        Fill::Solid(c) => Some(c.to_rgb8()),
        _ => None,
    };
    shape.stroke = None;
    shape.fill = Fill::None;
    if ink.is_none() && paper.is_none() {
        return;
    }
    let luma = |c: [u8; 3]| 299 * c[0] as u32 + 587 * c[1] as u32 + 114 * c[2] as u32;
    // The darker palette colour is the picture's ink.
    let dark = usize::from(luma(palette[1]) < luma(palette[0]));
    let mut to = palette;
    if let Some(c) = ink {
        to[dark] = c;
    }
    if let Some(c) = paper {
        to[1 - dark] = c;
    }
    if to == palette {
        return;
    }
    let key = (png.as_ptr() as usize, png.len(), to);
    if let Some(made) = done.get(&key) {
        *png = made.clone();
        return;
    }
    let Ok(pm) = tiny_skia::Pixmap::decode_png(png) else {
        return;
    };
    let mut rgba = Vec::with_capacity(pm.data().len());
    for p in pm.pixels() {
        let c = p.demultiply();
        let rgb = [c.red(), c.green(), c.blue()];
        let near = |q: [u8; 3]| -> u32 {
            (0..3).map(|i| (rgb[i] as i32 - q[i] as i32).unsigned_abs()).sum()
        };
        let i = usize::from(near(palette[1]) < near(palette[0]));
        rgba.extend_from_slice(&[to[i][0], to[i][1], to[i][2], c.alpha()]);
    }
    // A black and white picture stays one in the colours it is given
    // (#6554), marked so.
    let made = png_is_black_white(png)
        .then(|| indexed_png(pm.width(), pm.height(), &rgba, &[BLACK_WHITE_MARK]))
        .flatten()
        .unwrap_or_else(|| encode_png(pm.width(), pm.height(), &rgba));
    *png = made.into();
    done.insert(key, png.clone());
}

/// 1-bit pictures coloured, by the picture's bytes (where they lie and
/// how many) and the two colours.
type MonoColoured = HashMap<(usize, usize, [[u8; 3]; 2]), tracedraw_core::SharedBytes>;

#[cfg(not(target_arch = "wasm32"))]
fn bitmap_cpu_slots(logical: usize) -> usize {
    // On more than two logical CPUs, leave one for interactive work.
    if logical > 2 {
        logical - 1
    } else {
        logical.max(1)
    }
}

fn bitmap_worker_count() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        bitmap_cpu_slots(std::thread::available_parallelism().map_or(1, |n| n.get()))
    }
    #[cfg(target_arch = "wasm32")]
    {
        1
    }
}

/// The pre-open snapshot also has to cover the archive and other users of
/// RAM. This is a target for concurrent bitmap work, not a total RSS limit.
fn bitmap_parallel_bytes(available: u64) -> u64 {
    let bytes = if available == 0 {
        256 << 20
    } else {
        available / 3
    };
    bytes.min(4 << 30).min(usize::MAX as u64 / 4)
}

#[cfg(not(target_arch = "wasm32"))]
fn bitmap_batch_len(weights: impl Iterator<Item = u64>, threads: usize, byte_limit: u64) -> usize {
    let mut bytes = 0u64;
    let mut count = 0;
    for weight in weights.take(threads.max(1)) {
        // One image may exceed the concurrency target. Decode it alone
        // rather than changing its sampling or dropping it just for that.
        if count != 0 && weight > byte_limit.saturating_sub(bytes) {
            break;
        }
        count += 1;
        bytes = bytes.saturating_add(weight);
        if bytes > byte_limit {
            break;
        }
    }
    count
}

/// One ordered queue per import. Several images use one CPU slot each,
/// or one image uses the available slots for its rows. Those modes never
/// overlap. The import worker itself uses the first slot.
fn ordered_bitmap_queue<T: Sync, R: Send>(
    items: &[T],
    threads: usize,
    byte_limit: u64,
    weight: impl Fn(&T) -> u64,
    decode: impl Fn(&T, usize) -> R + Sync,
    failed: impl Fn(&T) -> R,
) -> Vec<R> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = threads.max(1);
        let mut result = Vec::with_capacity(items.len());
        let mut remaining = items;
        while !remaining.is_empty() {
            let count = bitmap_batch_len(remaining.iter().map(&weight), threads, byte_limit);
            let (batch, tail) = remaining.split_at(count);
            let Some((first, others)) = batch.split_first() else {
                break;
            };
            if others.is_empty() {
                result.push(decode(first, threads));
            } else {
                std::thread::scope(|scope| {
                    let decode = &decode;
                    let tasks: Vec<_> = others
                        .iter()
                        .map(|item| {
                            let task = tracedraw_core::workers::spawn_scoped(scope, move || decode(item, 1));
                            (item, task)
                        })
                        .collect();
                    result.push(decode(first, 1));
                    for (item, task) in tasks {
                        result.push(task.join().unwrap_or_else(|_| failed(item)));
                    }
                });
            }
            remaining = tail;
        }
        result
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (threads, byte_limit, weight, failed);
        items.iter().map(|item| decode(item, 1)).collect()
    }
}

/// Text whose fonts all carry a leading `@` (the name a system gives the
/// vertical form of an East Asian face) is stored as a horizontal line
/// turned a quarter clockwise by its transform, the face itself standing
/// the ideographs back up (a version 22 file of #1544: two titles in
/// `@` and the face's name, each a column of upright ideographs in the
/// page preview). It becomes vertical text in the face of that name:
/// the fonts lose the `@`, the frame (if any) turns with the text, and
/// the matrix returned, to be applied after the object's transform,
/// takes back the quarter turn the vertical layout now makes itself.
/// `None` (nothing changed) for other text and shapes.
fn vertical_font_text(kind: &mut ShapeKind) -> Option<Affine> {
    let ShapeKind::Text {
        spans,
        origin,
        frame,
        para,
        on_path: None,
        ..
    } = kind
    else {
        return None;
    };
    let marked = |s: &TextSpan| s.font_family.starts_with('@') && s.font_family.len() > 1;
    let mut written = spans
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .peekable();
    if para.vertical || written.peek().is_none() || !written.all(marked) {
        return None;
    }
    for s in spans.iter_mut() {
        if let Some(name) = s.font_family.strip_prefix('@').filter(|n| !n.is_empty()) {
            s.font_family = name.to_string();
        }
    }
    let turn = tracedraw_core::document::vertical_line_frame();
    match frame {
        // The frame's box turned: its top left becomes the top right
        // where the first column starts.
        Some(f) => {
            *origin = Point::new(origin.y, -origin.x - f.width);
            *f = Size::new(f.height, f.width);
        }
        None => *origin = turn * *origin,
    }
    para.vertical = true;
    para.vertical_columns = tracedraw_core::document::VerticalColumns::default();
    Some(turn.inverse())
}

/// A paragraph frame (`origin` its lower left, `size`) under `transform`
/// as the same frame on the page with the transform's scale taken into it:
/// the transform without its scale, the frame's new lower left and size.
/// `None` for a transform that slants or has no size.
fn unscaled_frame(transform: Affine, origin: Point, size: Size) -> Option<(Affine, Point, Size)> {
    let [a, b, c, d, e, f] = transform.as_coeffs();
    let sx = a.hypot(b);
    let sy = c.hypot(d);
    if !(sx > 1e-9 && sy > 1e-9 && sx.is_finite() && sy.is_finite()) {
        return None;
    }
    if (a * c + b * d).abs() > 1e-6 * sx * sy {
        return None;
    }
    if (sx - 1.0).abs() < 1e-9 && (sy - 1.0).abs() < 1e-9 {
        return None;
    }
    let t = Affine::new([a / sx, b / sx, c / sy, d / sy, e, f]);
    Some((
        t,
        Point::new(origin.x * sx, origin.y * sy),
        Size::new(size.width * sx, size.height * sy),
    ))
}

/// The transparency of a `bmp ` chunk `d` of `width` x `height` pixels,
/// top row first (255 opaque, 0 clear), when it has one: a u32 at byte
/// 24 gives the place of a second image block counted from byte 8, which
/// is tagged "RI", has its block length, a header of 78 bytes and one byte
/// per pixel in rows padded to 4 bytes, bottom row first (seen in version
/// 21 and 22 files: cut-out photos whose exports show the page through the
/// zero values).
///
/// The rows are read where they lie in the chunk, not copied into a
/// plane of their own first: a poster's photos sampled down as they were
/// read still copied their full masks, hundreds of megabytes (#5003).
fn bitmap_mask(d: &[u8], width: u32, height: u32) -> Option<MaskRows<'_>> {
    let u32_at = |at: usize| -> Option<u32> {
        d.get(at..at.checked_add(4)?)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let offset = u32_at(24)? as usize;
    if offset == 0 {
        return None;
    }
    let at = offset.checked_add(8)?;
    let header = u32_at(at.checked_add(10)?)? as usize;
    let ok = d.get(at..at + 2) == Some(b"RI".as_slice())
        && u32_at(at + 22)? == width
        && u32_at(at + 26)? == height
        && u32_at(at + 34)? == 8
        && header >= 42;
    if !ok {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    let stride = w.div_ceil(4) * 4;
    let pixels = d.get(at.checked_add(header)?..)?;
    if pixels.len() < stride.checked_mul(h)? {
        return None;
    }
    Some(MaskRows { pixels, stride, w, h })
}

/// The transparency rows of a `bmp ` chunk, where they lie in it
/// ([`bitmap_mask`]).
struct MaskRows<'a> {
    pixels: &'a [u8],
    stride: usize,
    w: usize,
    h: usize,
}

impl MaskRows<'_> {
    /// Row `y` counted from the top (the chunk keeps the bottom row
    /// first); empty past the last.
    fn row(&self, y: usize) -> &[u8] {
        if y >= self.h {
            return &[];
        }
        let at = (self.h - 1 - y) * self.stride;
        self.pixels.get(at..at + self.w).unwrap_or(&[])
    }
}

/// The bitmap colour model of CMYK images.
const BITMAP_CMYK: u32 = 3;

/// The bitmap colour model of grey pictures with no palette: the masks
/// of pictures and the pictures of bitmap transparencies (#2691).
const BITMAP_GREY_MASK: u32 = 99;

/// One CMYK pixel (ink bytes, 255 = full ink) as opaque RGBA: through
/// `lut` when given, else one minus the ink times one minus the black.
fn cmyk_pixel(ink: [u8; 4], lut: Option<&tracedraw_core::icc::CmykLut>) -> [u8; 4] {
    let f = |v: u8| v as f32 / 255.0;
    let rgb = match lut {
        Some(l) => l.eval([f(ink[0]), f(ink[1]), f(ink[2]), f(ink[3])]),
        None => {
            let k = 1.0 - f(ink[3]);
            [
                (1.0 - f(ink[0])) * k,
                (1.0 - f(ink[1])) * k,
                (1.0 - f(ink[2])) * k,
            ]
        }
    };
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [b(rgb[0]), b(rgb[1]), b(rgb[2]), 255]
}

/// A bitmap with a crop outline becomes a clip frame whose frame is that
/// outline.
/// The storage of an embedded object named by its `olel` chunk (version
/// 26: no name argument): byte 4 holds n of "Embedding n". The u32 before
/// it (256) and the bytes after it are not known.
fn ole_link_storage(ctx: &Ctx, oc: &Chunk) -> Option<String> {
    let mut found = None;
    oc.walk(&mut |c, _| {
        if c.is(b"olel") && found.is_none() {
            found = Some(c);
        }
    });
    let mut r = ctx.reader(ctx.data(found?));
    r.skip(4);
    let n = r.u32()?;
    Some(format!("Embedding {n}"))
}

/// New ids for the objects inside a shape, from the document's source.
fn renumber(shape: &mut Shape, ids: &mut tracedraw_core::id::IdSource) {
    let mut each = |c: &mut Shape| {
        c.id = ids.shape();
        renumber(c, ids);
    };
    match &mut shape.kind {
        ShapeKind::Group { children } => children.iter_mut().for_each(&mut each),
        ShapeKind::ClipFrame { frame, contents } => {
            each(frame);
            contents.iter_mut().for_each(each);
        }
        _ => {}
    }
}

fn crop_to_clip_frame(
    mut shape: Shape,
    crop: BezPath,
    ids: &mut tracedraw_core::id::IdSource,
) -> Shape {
    let mut frame = Shape::new(
        ids.shape(),
        ShapeKind::Path {
            path: crop,
            closed: true,
        },
    );
    frame.fill = Fill::None;
    frame.stroke = None;
    let mut inner = Shape::new(ids.shape(), shape.kind.clone());
    inner.fill = shape.fill.clone();
    inner.stroke = shape.stroke.clone();
    shape.kind = ShapeKind::ClipFrame {
        frame: Box::new(frame),
        contents: vec![inner],
    };
    shape.fill = Fill::None;
    shape.stroke = None;
    shape
}

/// The control point distance of a quarter ellipse drawn as one cubic.
const KAPPA: f64 = 0.552_284_749_830_793_4;

/// An ellipse's outline starting at its top and running clockwise.
fn ellipse_from_top(rect: Rect) -> BezPath {
    let c = rect.center();
    let (rx, ry) = (rect.width() / 2.0, rect.height() / 2.0);
    let (kx, ky) = (KAPPA * rx, KAPPA * ry);
    let mut p = BezPath::new();
    p.move_to((c.x, c.y + ry));
    p.curve_to((c.x + kx, c.y + ry), (c.x + rx, c.y + ky), (c.x + rx, c.y));
    p.curve_to((c.x + rx, c.y - ky), (c.x + kx, c.y - ry), (c.x, c.y - ry));
    p.curve_to((c.x - kx, c.y - ry), (c.x - rx, c.y - ky), (c.x - rx, c.y));
    p.curve_to((c.x - rx, c.y + ky), (c.x - kx, c.y + ry), (c.x, c.y + ry));
    p.close_path();
    p
}

/// The curve a fitted text follows, on the page: the curve's outline; an
/// ellipse's starts at its top and runs clockwise. A pie's text follows
/// its whole ellipse the same way (#5502: a version 27 text centred 21.8
/// mm before the start of a three-quarter pie sits outside its arc at
/// the upper left, past the top, where the file's preview shows it).
fn text_path_of(curve: &Shape) -> BezPath {
    match &curve.kind {
        ShapeKind::Ellipse { rect, arc: None } => curve.transform * ellipse_from_top(*rect),
        ShapeKind::Ellipse {
            rect,
            arc: Some(a),
        } if a.pie && a.inner == 0.0 => curve.transform * ellipse_from_top(*rect),
        _ => curve.page_path(),
    }
}

/// A fitted text's settings on `path`, whose units are `per_mm` to the
/// millimetre: the text on the path, its alignment and the position along
/// the baseline that the settings' offset names (the text's middle when
/// centred).
fn text_on(
    path: BezPath,
    fitted: &OnPathText,
    per_mm: f64,
    from_start: bool,
) -> (tracedraw_core::TextOnPath, TextAlign, f64) {
    let Some(s) = fitted.settings else {
        let tp = tracedraw_core::TextOnPath {
            path,
            offset: 0.0,
            distance: 0.0,
            mirror: false,
            ..Default::default()
        };
        return (tp, TextAlign::Left, 0.0);
    };
    // The file measures the distance to the left of the path and the
    // offset from its start, mirrored or not; a mirrored text of ours
    // follows the path backwards.
    let mirror = s.mirror_h && s.mirror_v;
    let distance = f64::from(s.distance) * UNIT_MM * per_mm;
    let mut tp = tracedraw_core::TextOnPath {
        path,
        offset: 0.0,
        distance: if mirror { -distance } else { distance },
        mirror,
        ..Default::default()
    };
    let total = tp.baseline().length();
    let mut at = f64::from(s.offset) * UNIT_MM * per_mm;
    if mirror {
        at = total - at;
    }
    if s.placement == 4 && !from_start {
        tp.offset = at - total / 2.0;
        (tp, TextAlign::Center, at)
    } else {
        tp.offset = at;
        (tp, TextAlign::Left, at)
    }
}

/// Whether the fitted text of placement 4 starts at the point its offset
/// names rather than having its middle there, told by the text's box
/// (the box of the fitted letters): the stretch of the baseline that
/// stays inside the box runs on from that point but hardly back from it.
/// A version 18 text (#2431) starts at its offset, its letters' angles
/// (the 24 bytes per letter) giving the same places; the two texts of
/// the version 21 file of 2026-10-11 have their middles there.
fn text_starts_at_offset(page_path: BezPath, fitted: &OnPathText) -> bool {
    match fitted.settings {
        Some(s) if s.placement == 4 => {}
        _ => return false,
    }
    let Some((back, on, total, closed)) = baseline_in_box(page_path, fitted) else {
        return false;
    };
    if back + on >= 0.99 * total && closed {
        return false;
    }
    back < 0.25 * (back + on)
}

/// How far the baseline the settings of `fitted` put on `page_path`
/// stays inside the fitted text's box (2 % to spare) back from the point
/// its offset names and on from it, the baseline's length and whether
/// it is closed. `None` without settings or a box.
fn baseline_in_box(page_path: BezPath, fitted: &OnPathText) -> Option<(f64, f64, f64, bool)> {
    let (Some(_), Some(pb)) = (fitted.settings, fitted.page_box) else {
        return None;
    };
    let (tp, _, at) = text_on(page_path, fitted, 1.0, false);
    let base = tp.baseline();
    let total = base.length();
    if total <= 0.0 {
        return None;
    }
    let grow = 1.0 + 0.02 * pb.width().max(pb.height());
    let b = pb.inflate(grow, grow);
    let step = total / 1000.0;
    // How far the baseline stays in the box from `at` going `sign`-wards.
    let run = |sign: f64| {
        let mut d = 0.0;
        while d < total {
            let s = at + sign * (d + step);
            if !base.is_closed() && !(0.0..=total).contains(&s) {
                break;
            }
            match base.at(s) {
                Some((p, _)) if b.contains(p) => d += step,
                _ => break,
            }
        }
        d
    };
    Some((run(-1.0), run(1.0), total, base.is_closed()))
}

/// Before version 16 the file's settings of a fitted text are not read
/// (offset 0, no distance). When the text's box on the page holds the
/// path's start with the baseline running well into the box both ways
/// from it, the text has its middle there, as a text centred on the top
/// of a circle (#6573: it was laid from the top on, round the circle's
/// right side); the settings to fit it so. `None` otherwise: the text
/// starts at the path's start, as before.
fn middle_at_path_start(page_path: BezPath, fitted: &OnPathText) -> Option<OnPathText> {
    if fitted.settings.is_some() {
        return None;
    }
    let centred = OnPathText {
        settings: Some(text::PathSettings {
            placement: 4,
            offset: 0,
            distance: 0,
            mirror_h: false,
            mirror_v: false,
        }),
        page_box: fitted.page_box,
    };
    let (back, on, total, _) = baseline_in_box(page_path, &centred)?;
    let both = back + on;
    (both > 0.0 && both < 0.99 * total && back >= 0.25 * both && on >= 0.25 * both)
        .then_some(centred)
}

/// The curve among `curves` that a fitted text (`shapes[text]`) follows:
/// the one whose baseline puts the point the text's offset names inside
/// the fitted text's box on the page (1 mm to spare). When several do
/// (rings of a label one inside the other, #4996: a text set 2 mm inside
/// the second ring also lands in its box from the innermost ring), the
/// one on which the laid-out letters fill the file's box best; without a
/// text engine to measure them, the nearest such point to the box's
/// centre.
fn path_for_text(
    shapes: &[Shape],
    text: usize,
    curves: &[usize],
    fitted: &OnPathText,
) -> Option<usize> {
    // The text's start lies on its path, inside the text's box or just
    // outside it (text set below a path, seen in version 12 files: 0.8 mm
    // out on a 340 mm box), so the box grows by 2 % of its size.
    let pb = fitted.page_box?;
    let grow = 1.0 + 0.02 * pb.width().max(pb.height());
    let b = pb.inflate(grow, grow);
    let mut found: Vec<(usize, f64)> = Vec::new();
    for &ci in curves {
        let Some(curve) = shapes.get(ci) else {
            continue;
        };
        let (tp, _, at) = text_on(text_path_of(curve), fitted, 1.0, false);
        let Some((p, _)) = tp.baseline().at(at) else {
            continue;
        };
        log::debug!(
            "text on path: curve {ci} ({:?}) puts the text at {p:?} (box {b:?})",
            curve.bounds()
        );
        if b.contains(p) {
            found.push((ci, (p - b.center()).hypot()));
        }
    }
    let nearest = found
        .iter()
        .min_by(|a, c| a.1.total_cmp(&c.1))
        .map(|(ci, _)| *ci);
    if found.len() < 2 {
        return nearest;
    }
    let mut best: Option<(usize, f64)> = None;
    for (ci, _) in &found {
        let (Some(t), Some(curve)) = (shapes.get(text), shapes.get(*ci)) else {
            continue;
        };
        let mut t = t.clone();
        if !fit_text(&mut t, curve, fitted) {
            continue;
        }
        let r = t.bounds();
        let edges = [r.x0, r.y0, r.x1, r.y1];
        if !edges.iter().all(|v| v.is_finite()) || r.width() <= 0.0 || r.height() <= 0.0 {
            // No text engine to measure the letters.
            return nearest;
        }
        let miss = (r.x0 - pb.x0).abs()
            + (r.y0 - pb.y0).abs()
            + (r.x1 - pb.x1).abs()
            + (r.y1 - pb.y1).abs();
        log::debug!("text on path: curve {ci} lays the letters out in {r:?}");
        if best.is_none_or(|(_, m)| miss < m) {
            best = Some((*ci, miss));
        }
    }
    best.map(|(ci, _)| ci).or(nearest)
}

/// Where a fitted text lies along its path when the file's settings do
/// not say (before version 16): the point of the text's box farthest out
/// from the path's middle, near which the baseline runs, and the path's
/// middle, which the letters face away from.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    target: Point,
    middle: Point,
}

/// The curve a fitted text follows judged by its box alone: the box sits
/// on one side of a closed curve (a line of text along the bottom of a
/// disc label), so the box's edge facing away from the curve's middle lies
/// on the curve. Returns the curve nearest that edge, within 3 % of the
/// box's size, and where the text goes on it. The letters hang outwards,
/// so the baseline runs a capital's height (`cap`, mm) inside that edge.
/// A box around the whole curve (text all the way round) names no side
/// and is left to [`path_for_text`].
fn anchored_path_for_text(
    shapes: &[Shape],
    curves: &[usize],
    fitted: &OnPathText,
    cap: f64,
) -> Option<(usize, Option<Anchor>)> {
    let pb = fitted.page_box?;
    let centre = pb.center();
    let size = pb.width().max(pb.height());
    let tolerance = 1.0 + 0.03 * size;
    let mut best: Option<(usize, f64, Anchor)> = None;
    for &ci in curves {
        let Some(curve) = shapes.get(ci) else {
            continue;
        };
        let path = text_path_of(curve);
        let cb = {
            use tracedraw_core::geometry::Shape as _;
            path.bounding_box()
        };
        let middle = cb.center();
        let (ax, ay) = (centre.x - middle.x, centre.y - middle.y);
        let len = ax.hypot(ay);
        if !len.is_finite() || len < 0.1 * cb.width().max(cb.height()) {
            continue;
        }
        let dir = tracedraw_core::geometry::Vec2::new(ax / len, ay / len);
        // The box's support point in that direction.
        let target = Point::new(
            if dir.x >= 0.0 { pb.x1 } else { pb.x0 },
            if dir.y >= 0.0 { pb.y1 } else { pb.y0 },
        );
        let target = Point::new(
            if dir.x.abs() < 0.3 {
                centre.x
            } else {
                target.x - dir.x.signum() * cap
            },
            if dir.y.abs() < 0.3 {
                centre.y
            } else {
                target.y - dir.y.signum() * cap
            },
        );
        let Some(d) = distance_to_path(&path, target) else {
            continue;
        };
        if d > tolerance {
            continue;
        }
        let anchor = Anchor { target, middle };
        if best.map(|(_, bd, _)| d < bd).unwrap_or(true) {
            best = Some((ci, d, anchor));
        }
    }
    best.map(|(ci, _, a)| (ci, Some(a)))
}

/// The height of a capital of the text's largest letters on the page,
/// mm (seven tenths of the size).
fn cap_height_mm(t: &Shape) -> f64 {
    let ShapeKind::Text { spans, .. } = &t.kind else {
        return 0.0;
    };
    let pt = spans.iter().map(|s| s.size_pt).fold(0.0, f64::max);
    let scale = t.transform.determinant().abs().sqrt();
    let cap = pt * 25.4 / 72.0 * 0.7 * scale;
    if cap.is_finite() {
        cap.min(50.0)
    } else {
        0.0
    }
}

/// The distance from `p` to the first subpath of `path` (sampled every
/// half millimetre).
fn distance_to_path(path: &BezPath, p: Point) -> Option<f64> {
    let tp = tracedraw_core::TextOnPath {
        path: path.clone(),
        offset: 0.0,
        distance: 0.0,
        mirror: false,
        ..Default::default()
    };
    nearest_on(&tp.baseline(), p).map(|(_, d)| d)
}

/// The arc length along `b` of the point nearest `p`, and its distance.
fn nearest_on(b: &tracedraw_core::document::Baseline, p: Point) -> Option<(f64, f64)> {
    let total = b.length();
    if !total.is_finite() || total <= 0.0 {
        return None;
    }
    let steps = ((total / 0.5).ceil() as usize).clamp(8, 20_000);
    let mut best: Option<(f64, f64)> = None;
    for i in 0..=steps {
        let s = total * i as f64 / steps as f64;
        let Some((q, _)) = b.at(s) else {
            continue;
        };
        let d = (q - p).hypot();
        if best.map(|(_, bd)| d < bd).unwrap_or(true) {
            best = Some((s, d));
        }
    }
    best
}

/// A fitted text's transform without stretch or slant (#4818): the
/// letters follow the curve on the page at the height the transform
/// gives them, upright to the baseline, not stretched sideways with the
/// curve. Rotation, mirroring and the place are kept; the scale is the
/// one the transform gives the letters' height.
fn upright(m: Affine) -> Affine {
    let [a, b, c, d, e, f] = m.as_coeffs();
    let height = c.hypot(d);
    let similar = (a - d).abs() < 1e-6 * height.max(1.0) && (b + c).abs() < 1e-6 * height.max(1.0)
        || (a + d).abs() < 1e-6 * height.max(1.0) && (b - c).abs() < 1e-6 * height.max(1.0);
    if similar || !height.is_finite() || height < 1e-12 || a.hypot(b) < 1e-12 {
        return m;
    }
    let angle = b.atan2(a);
    let flip = if a * d - b * c < 0.0 { -1.0 } else { 1.0 };
    let (sn, cs) = angle.sin_cos();
    Affine::new([
        height * cs,
        height * sn,
        -flip * height * sn,
        flip * height * cs,
        e,
        f,
    ])
}

/// Place text `t` on `curve` centred at the anchor's target, its letters
/// standing away from the curve's middle: a version 12 disc label's line
/// along the bottom of its circle has its box reach a capital's height
/// below the circle, so the letters hang outwards there.
fn fit_text_at(t: &mut Shape, curve: &Shape, anchor: Anchor) -> bool {
    let ShapeKind::Text {
        spans,
        origin,
        para,
        ..
    } = t.kind.clone()
    else {
        return false;
    };
    let det = t.transform.determinant();
    if !det.is_finite() || det.abs() < 1e-12 {
        return false;
    }
    t.transform = upright(t.transform);
    let to_local = Affine::translate(-origin.to_vec2()) * t.transform.inverse();
    let path = to_local * text_path_of(curve);
    let target = to_local * anchor.target;
    let middle = to_local * anchor.middle;
    let mut tp = tracedraw_core::TextOnPath {
        path,
        offset: 0.0,
        distance: 0.0,
        mirror: false,
        ..Default::default()
    };
    let Some((at, _)) = nearest_on(&tp.baseline(), target) else {
        return false;
    };
    // The letters' tops point to the left of the way the baseline runs;
    // follow the path backwards when that is towards the middle.
    let Some((q, dir)) = tp.baseline().at(at) else {
        return false;
    };
    let left = tracedraw_core::geometry::Vec2::new(-dir.y, dir.x);
    let (ox, oy) = (q.x - middle.x, q.y - middle.y);
    if left.x * ox + left.y * oy < 0.0 {
        tp.mirror = true;
    }
    let b = tp.baseline();
    let Some((at, _)) = nearest_on(&b, target) else {
        return false;
    };
    tp.offset = at - b.length() / 2.0;
    t.kind = ShapeKind::Text {
        spans,
        origin,
        frame: None,
        align: TextAlign::Center,
        para,
        on_path: Some(tp),
    };
    true
}

/// Place text `t` on `curve` as `fitted` says. The path is taken into the
/// text's own space (the text keeps its transform, the curve stays a
/// separate, often invisible, object).
fn fit_text(t: &mut Shape, curve: &Shape, fitted: &OnPathText) -> bool {
    let ShapeKind::Text {
        spans,
        origin,
        align,
        para,
        ..
    } = t.kind.clone()
    else {
        return false;
    };
    let det = t.transform.determinant();
    if !det.is_finite() || det.abs() < 1e-12 {
        return false;
    }
    t.transform = upright(t.transform);
    let det = t.transform.determinant();
    let to_local = Affine::translate(-origin.to_vec2()) * t.transform.inverse();
    let on_page = text_path_of(curve);
    let centred = middle_at_path_start(on_page.clone(), fitted);
    let fitted = centred.as_ref().unwrap_or(fitted);
    let from_start = text_starts_at_offset(on_page.clone(), fitted);
    let path = to_local * on_page;
    let (tp, fitted_align, _) = text_on(path, fitted, 1.0 / det.abs().sqrt(), from_start);
    t.kind = ShapeKind::Text {
        spans,
        origin,
        frame: None,
        align: if fitted.settings.is_some() {
            fitted_align
        } else {
            align
        },
        para,
        on_path: Some(tp),
    };
    true
}

/// The live contour of `object` whose steps the file keeps as `steps`
/// (#1031), `offset` mm apart. The side comes from where the steps lie:
/// all within the object's box, inside; all around it, outside; it must
/// agree with `side` (`Some(true)` inside) when the record gives one.
/// The end colours are those of the step farthest from the object (the
/// program that wrote the file draws the last step in them; in the
/// version 9 file of #597 the steps run evenly in RGB from the object's
/// colours to them, as the effect draws them). `None` when the steps
/// are on neither side, or are not plain curves, or the object is a
/// group, or a text whose side the record does not give. A text's box
/// is only as close as its glyphs are known, so with a side from the
/// record it is not checked against the steps (#5329).
fn contour_effect(
    object: &Shape,
    steps: &[Shape],
    offset: f64,
    side: Option<bool>,
) -> Option<tracedraw_core::live::Effect> {
    let text = matches!(object.kind, ShapeKind::Text { .. });
    if steps.is_empty()
        || matches!(object.kind, ShapeKind::Group { .. } | ShapeKind::ClipFrame { .. })
        || (text && side.is_none())
        || !steps
            .iter()
            .all(|s| {
                matches!(
                    s.kind,
                    ShapeKind::Path { closed: true, .. }
                        | ShapeKind::Rect { .. }
                        | ShapeKind::Ellipse { .. }
                )
            })
    {
        return None;
    }
    let own = object.bounds();
    let boxes: Vec<Rect> = steps.iter().map(|s| s.bounds()).collect();
    let all = boxes.iter().copied().reduce(|a, b| a.union(b))?;
    let finite = |r: Rect| [r.x0, r.y0, r.x1, r.y1].iter().all(|v| v.is_finite());
    if !finite(own) || !finite(all) {
        return None;
    }
    let tol = (offset * 0.5).max(0.01);
    let within = |inner: Rect, outer: Rect| {
        inner.x0 >= outer.x0 - tol
            && inner.y0 >= outer.y0 - tol
            && inner.x1 <= outer.x1 + tol
            && inner.y1 <= outer.y1 + tol
    };
    let area = |r: &Rect| r.width() * r.height();
    let smallest = || (0..boxes.len()).min_by(|a, b| area(&boxes[*a]).total_cmp(&area(&boxes[*b])));
    let largest = || (0..boxes.len()).max_by(|a, b| area(&boxes[*a]).total_cmp(&area(&boxes[*b])));
    let (outside, farthest) = match side {
        Some(inside) if text => (!inside, if inside { smallest()? } else { largest()? }),
        _ if within(all, own) && side != Some(false) => (false, smallest()?),
        _ if boxes.iter().all(|b| within(own, *b)) && side != Some(true) => (true, largest()?),
        _ => return None,
    };
    let last = steps.get(farthest)?;
    let fill_to = last
        .fill
        .preview_color()
        .or_else(|| object.fill.preview_color())
        .unwrap_or(Color::BLACK);
    let outline_to = last.stroke.as_ref().map(|s| s.color);
    // The corners: an object of straight sides whose steps have straight
    // sides only has mitred steps (the pentagon of #597); steps with
    // curves around such an object are round. An object with curves
    // tells nothing, and keeps the round corners of older contours.
    let straight = |p: &BezPath| {
        use tracedraw_core::geometry::PathEl;
        p.elements()
            .iter()
            .all(|e| matches!(e, PathEl::MoveTo(_) | PathEl::LineTo(_) | PathEl::ClosePath))
    };
    let corners = if straight(&object.local_path()) {
        if steps.iter().all(|s| straight(&s.local_path())) {
            Some(tracedraw_core::shaping::Join::Miter)
        } else {
            Some(tracedraw_core::shaping::Join::Round)
        }
    } else {
        None
    };
    Some(tracedraw_core::live::Effect::Contour {
        steps: u32::try_from(steps.len()).ok()?,
        offset,
        outside,
        to_center: false,
        both: false,
        fill_to,
        outline_to,
        fill_end_to: None,
        color_blend: 0,
        corners,
        accel_objects: 0.0,
        accel_colors: 0.0,
    })
}

/// The characters' own outlines of a text whose object outline is
/// dashed take its dashes when they are the same pen (width): the style
/// string's outline gives no dash pattern that is read, and a text with
/// a dashed outline opened with a solid one (#5138: a version 27 file
/// whose outline record holds the dashes and whose characters' outline
/// is the same 5.648 pt pen).
fn dash_character_outlines(shape: &mut Shape) {
    let Some(st) = shape.stroke.as_ref().filter(|st| !st.dash.is_empty()) else {
        return;
    };
    let (dash, width) = (st.dash.clone(), st.width);
    let ShapeKind::Text { spans, .. } = &mut shape.kind else {
        return;
    };
    for sp in spans.iter_mut() {
        if let Some(o) = sp.outline.as_mut() {
            if o.dash.is_empty() && o.width > 0.0 && (o.width - width).abs() <= 0.01 * width.max(0.01) {
                o.dash = dash.clone();
            }
        }
    }
}

/// A style string whose members are all empty sections other than a
/// fill, an outline or a transparency, as `{"halo":{}}`: it says nothing
/// of a look, as the blend records of a version 27 file hold it (#5111).
fn only_empty_sections(t: &str) -> bool {
    let Some(inner) = t.strip_prefix('{').and_then(|t| t.strip_suffix('}')) else {
        return false;
    };
    !inner.is_empty()
        && inner.split(',').all(|m| {
            m.split_once(':').is_some_and(|(k, v)| {
                k.len() >= 2
                    && k.starts_with('"')
                    && k.ends_with('"')
                    && !matches!(k, "\"fill\"" | "\"outline\"" | "\"transparency\"")
                    && v == "{}"
            })
        })
}

/// The share of `path`'s length (0 its start, 1 its end) at the point of
/// it nearest `p`, to a two-hundredth: where a blend's object sits on the
/// path it follows (#5111).
fn share_nearest(path: &BezPath, p: Point) -> f64 {
    const SAMPLES: usize = 200;
    let mut best = (f64::INFINITY, 0.0);
    for k in 0..=SAMPLES {
        let share = k as f64 / SAMPLES as f64;
        if let Some((q, _)) = tracedraw_core::live::point_along(path, share) {
            let d = (q - p).hypot();
            if d < best.0 {
                best = (d, share);
            }
        }
    }
    best.1
}

/// Whether `s` is paragraph text: a text in a frame (#6562).
fn paragraph_text(s: &Shape) -> bool {
    matches!(s.kind, ShapeKind::Text { frame: Some(_), .. })
}

/// Where a blend's steps start on an end object, in its own coordinates:
/// its first node and a point after it along the outline. A rectangle
/// runs from its corner at the origin (where the file's transform places
/// it) along its height first: the steps of the two blends attached to
/// issue #597 turn and fold as they do only from there. Other objects
/// run from their own first node, as their outline is built (a polygon
/// from its top vertex, clockwise, as the file stores it). `None` when
/// the outline has fewer than two distinct points.
fn blend_nodes(s: &Shape) -> Option<[Point; 2]> {
    if let ShapeKind::Rect { rect, .. } = &s.kind {
        let near = |a: f64, b: f64| if a.abs() <= b.abs() { a } else { b };
        let far = |a: f64, b: f64| if a.abs() <= b.abs() { b } else { a };
        let first = Point::new(near(rect.x0, rect.x1), near(rect.y0, rect.y1));
        let next = Point::new(first.x, far(rect.y0, rect.y1));
        return ((next - first).hypot() > 1e-9).then_some([first, next]);
    }
    use tracedraw_core::geometry::PathEl;
    // A whole ellipse runs, like a rectangle, from the side of its box
    // nearest the origin: from the middle of its top or bottom (the one
    // at the origin's height) toward its left or right (the one at the
    // origin's side). Run from its right as its outline is built, the
    // steps of the blends of #1192 (version 27, a rectangle into an
    // ellipse) twisted and pinched in the middle where the file's
    // picture shows none.
    if let ShapeKind::Ellipse { rect, arc: None } = &s.kind {
        let near = |a: f64, b: f64| if a.abs() <= b.abs() { a } else { b };
        let c = rect.center();
        let first = Point::new(c.x, near(rect.y0, rect.y1));
        let next = Point::new(near(rect.x0, rect.x1), c.y);
        return ((next - first).hypot() > 1e-9).then_some([first, next]);
    }
    let path = s.local_path();
    let mut nodes = path.elements().iter().filter_map(|el| match el {
        PathEl::MoveTo(p) | PathEl::LineTo(p) | PathEl::QuadTo(_, p) | PathEl::CurveTo(_, _, p) => {
            Some(*p)
        }
        PathEl::ClosePath => None,
    });
    let first = nodes.next()?;
    let next = nodes.find(|p| (*p - first).hypot() > 1e-6)?;
    Some([first, next])
}

/// [`blend_nodes`] the other way round: the same first node, toward the
/// node before it (#6067).
fn blend_nodes_back(s: &Shape) -> Option<[Point; 2]> {
    let [first, _] = blend_nodes(s)?;
    let back = match &s.kind {
        ShapeKind::Rect { rect, .. } => {
            let far = |a: f64, b: f64| if a.abs() <= b.abs() { b } else { a };
            Point::new(far(rect.x0, rect.x1), first.y)
        }
        ShapeKind::Ellipse { rect, arc: None } => {
            let far = |a: f64, b: f64| if a.abs() <= b.abs() { b } else { a };
            Point::new(far(rect.x0, rect.x1), rect.center().y)
        }
        _ => {
            use tracedraw_core::geometry::PathEl;
            let path = s.local_path();
            let nodes: Vec<Point> = path
                .elements()
                .iter()
                .filter_map(|el| match el {
                    PathEl::MoveTo(p)
                    | PathEl::LineTo(p)
                    | PathEl::QuadTo(_, p)
                    | PathEl::CurveTo(_, _, p) => Some(*p),
                    PathEl::ClosePath => None,
                })
                .collect();
            *nodes.iter().rev().find(|p| (**p - first).hypot() > 1e-6)?
        }
    };
    ((back - first).hypot() > 1e-9).then_some([first, back])
}

/// Which way round the run `nodes` ([`blend_nodes`]) goes about the
/// middle of the object's box, on the page: the sign tells clockwise
/// from counter-clockwise (0 when it cannot).
fn blend_turn(s: &Shape, nodes: [Point; 2]) -> f64 {
    use tracedraw_core::geometry::Shape as _;
    let c = s.local_path().bounding_box().center();
    let (a, b) = (nodes[0] - c, nodes[1] - c);
    let [m0, m1, m2, m3, _, _] = s.transform.as_coeffs();
    let turn = (a.x * b.y - a.y * b.x) * (m0 * m3 - m1 * m2);
    if turn.is_finite() {
        turn
    } else {
        0.0
    }
}

fn bounds_of(pts: &[Point]) -> Option<Rect> {
    let first = pts.first()?;
    let mut r = Rect::new(first.x, first.y, first.x, first.y);
    for p in pts {
        r.x0 = r.x0.min(p.x);
        r.y0 = r.y0.min(p.y);
        r.x1 = r.x1.max(p.x);
        r.y1 = r.y1.max(p.y);
    }
    Some(r)
}

/// Sort an arrowhead outline into one of our presets by its shape: a
/// closed curve made only of Bezier segments is a circle; three corners
/// make an arrow (filled) or an open arrow (not closed); four corners make
/// a square (axis-aligned, near 1:1), a bar (thin) or a diamond (rotated).
pub(crate) fn classify_arrowhead(path: &BezPath, pts: &[Point], types: &[u8]) -> Arrowhead {
    use tracedraw_core::geometry::Shape as _;
    if path.elements().is_empty() {
        return Arrowhead::None;
    }
    let closed = types.iter().any(|t| t & 0x08 != 0 && t >> 6 != 0);
    let has_curve = types.iter().any(|t| t >> 6 == 0b10);
    // Corners: end points of lines and moves, ignoring repeats.
    let mut corners: Vec<Point> = Vec::new();
    for (p, t) in pts.iter().zip(types) {
        if t >> 6 == 0b11 {
            continue;
        }
        if corners.iter().all(|c| (*c - *p).hypot() > 1e-6) {
            corners.push(*p);
        }
    }
    let bounds = path.bounding_box();
    if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return Arrowhead::None;
    }
    if has_curve {
        let all_curves = !types.iter().any(|t| *t >> 6 == 0b01);
        if all_curves && closed {
            return Arrowhead::Circle;
        }
        // Curved arrowheads with straight parts keep their own outline.
        return Arrowhead::None;
    }
    match corners.len() {
        3 => {
            if closed {
                Arrowhead::Arrow
            } else {
                Arrowhead::OpenArrow
            }
        }
        4 => {
            // Axis-aligned when every corner shares x or y with two others.
            let aligned = corners.iter().all(|c| {
                corners
                    .iter()
                    .filter(|o| (o.x - c.x).abs() < 1e-6 || (o.y - c.y).abs() < 1e-6)
                    .count()
                    >= 3
            });
            let aspect = bounds.width() / bounds.height();
            if aligned {
                if !(0.35..=1.0 / 0.35).contains(&aspect) {
                    Arrowhead::Bar
                } else {
                    Arrowhead::Square
                }
            } else {
                Arrowhead::Diamond
            }
        }
        _ => Arrowhead::None,
    }
}

/// A name record of a version 27 colour: a u32 count of UTF-16 units
/// (the closing zero among them), then the units.
fn utf16_name(data: Option<&[u8]>) -> Option<String> {
    let data = data?;
    let n = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let units: Vec<u16> = data
        .get(4..4 + 2 * n.min(256))?
        .chunks_exact(2)
        .map(|u| u16::from_le_bytes([u[0], u[1]]))
        .take_while(|&u| u != 0)
        .collect();
    let name = String::from_utf16(&units).ok()?;
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Point type byte: bits 7..6 are the operation (`00` move to, `01` line
/// to, `10` cubic Bezier end point preceded by two control points, `11`
/// control point); bit 3 marks the segment that closes the subpath (it is
/// also set on the move-to of a closed subpath, which we ignore).
/// A colour from its model code and four value bytes (the encoding shared
/// by `.cdr` from version 5 and CMX): `None` for models we do not model.
pub(crate) fn color_from_model(model: u16, b: [u8; 4]) -> Option<Color> {
    Some(match model {
        // CMYK in percent
        0x02 => Color::cmyk_pct(b[0] as f32, b[1] as f32, b[2] as f32, b[3] as f32),
        // CMYK in 0..255 (two encodings)
        0x03 | 0x11 => Color::cmyk8(b[0], b[1], b[2], b[3]),
        // CMY in 0..255
        0x04 => Color::cmyk8(b[0], b[1], b[2], 0),
        // BGR, and BGR with a tint byte (tint already applied)
        0x05 | 0x15 => Color::rgb8(b[2], b[1], b[0]),
        // Grayscale 0..255
        0x09 => Color::Gray {
            v: b[0] as f32 / 255.0,
        },
        // Registration colour prints on every plate; black on screen.
        0x14 => Color::BLACK,
        // Spot, Lab, HSB, HLS, YIQ and others.
        _ => return None,
    })
}

/// The frame of a version 16+ radial fountain (#3805): the same eight
/// doubles as [`linear_frame`], the centre and then a matrix whose two
/// axes are the ellipse's half axes in box units of a full side (1.0
/// across the whole width), so a fill of 1.0 by 1.0 runs from the centre
/// out to the object's edges, not to its corners. Its frame in half
/// sizes: the centre twice over, the axes as they are.
fn radial_frame(d: &[u8]) -> Option<tracedraw_core::style::FountainHandles> {
    let f = |k: usize| {
        let b = d.get(8 * k..8 * k + 8)?;
        let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        v.is_finite().then_some(v)
    };
    let (ox, oy) = (f(0)?, f(1)?);
    let (xa, xb, ya, yb) = (f(2)?, f(5)?, f(3)?, f(6)?);
    f(4)?;
    f(7)?;
    let (lx, ly) = (xa.hypot(xb), ya.hypot(yb));
    let ok = |l: f64| (1e-6..=1e3).contains(&l);
    if !ok(lx) || !ok(ly) || ox.abs() > 1e3 || oy.abs() > 1e3 {
        return None;
    }
    let start = Point::new(2.0 * ox, 2.0 * oy);
    Some(tracedraw_core::style::FountainHandles {
        start,
        end: Point::new(start.x + xa, start.y + xb),
        skew: Point::new(start.x + ya, start.y + yb),
    })
}

/// Gives each stop of `f` the opacity `alphas` (position from the first
/// colour, opacity; in order of position) has there, run straight between
/// its entries. Radial and square fountains list their stops from the
/// edge (`mirror_centred_stops`), the style string from the first colour.
fn apply_stop_opacity(f: &mut Fountain, alphas: &[(f64, f32)]) {
    let flipped = matches!(f.kind, FountainKind::Radial | FountainKind::Square);
    let at = |p: f64| -> f32 {
        let p = if flipped { 1.0 - p } else { p };
        let Some(first) = alphas.first() else { return 1.0 };
        if p <= first.0 {
            return first.1;
        }
        for w in alphas.windows(2) {
            let ((p0, a0), (p1, a1)) = (w[0], w[1]);
            if p <= p1 {
                let t = if p1 > p0 { (p - p0) / (p1 - p0) } else { 1.0 };
                return a0 + (a1 - a0) * t as f32;
            }
        }
        alphas.last().map_or(1.0, |l| l.1)
    };
    for s in &mut f.stops {
        s.opacity = at(s.pos).clamp(0.0, 1.0);
    }
}

/// The run of a version 16+ linear fill from the tail after its stops
/// (`d`): eight f64, the centre of the fill (x, y) and a matrix (a, c, e,
/// b, d, f; the offsets zero) in units of the object box's width and
/// height from its centre, y upwards. The fill runs along the matrix's x
/// axis `(a, b)`, from the centre less half of it (the first colour) to
/// the centre plus half of it (the last); the bands run along its y axis
/// `(c, d)`, which a skewed fill turns away from square (#1238). As
/// [`FountainHandles`](tracedraw_core::style::FountainHandles) in the
/// object's box (half sizes), the skew handle one y axis from the start;
/// None when the tail is shorter or the x axis has no length.
fn linear_frame(d: &[u8]) -> Option<tracedraw_core::style::FountainHandles> {
    let f = |k: usize| {
        let b = d.get(8 * k..8 * k + 8)?;
        let v = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        v.is_finite().then_some(v)
    };
    let (ox, oy, a, b) = (f(0)?, f(1)?, f(2)?, f(5)?);
    // The matrix's y axis: the way the bands run. One that is not a
    // number counts as one of no length.
    let (c, d2) = (f(3).unwrap_or(0.0), f(6).unwrap_or(0.0));
    // The offsets are read only to know the tail is whole.
    f(4)?;
    f(7)?;
    let len = a.hypot(b);
    if !(1e-6..=1e3).contains(&len) || ox.abs() > 1e3 || oy.abs() > 1e3 {
        return None;
    }
    // Half sizes: twice the box units.
    let start = Point::new(2.0 * ox - a, 2.0 * oy - b);
    let end = Point::new(2.0 * ox + a, 2.0 * oy + b);
    // A y axis without length (not seen) leaves the bands square.
    let along = if (1e-6..=1e3).contains(&c.hypot(d2)) {
        (c, d2)
    } else {
        (-b, a)
    };
    Some(tracedraw_core::style::FountainHandles {
        start,
        end,
        skew: Point::new(start.x + along.0, start.y + along.1),
    })
}

/// A `trfd`'s matrices and envelopes in order: the matrices before the
/// first envelope, then each envelope with the matrices after it.
#[derive(Debug, Clone, Default)]
struct TransformChain {
    before: Affine,
    warps: Vec<Warp>,
    /// The distortions (version 16+, #1715) after `before`, each with
    /// the matrices after it, in order: more than one when an object was
    /// distorted again over its distortion (#1824); never with
    /// envelopes.
    distortions: Vec<Distortion>,
    /// The perspectives (version 16+, #2691) with the matrices between
    /// and before them, as one projective map (a 3 by 3 matrix, rows
    /// first) from the object's own space to the space the last
    /// perspective maps into; never with envelopes or distortions.
    projective: Option<[f64; 9]>,
    /// The matrices after the last perspective.
    after_perspective: Affine,
    /// The matrices after the first perspective, one after the other
    /// (the perspectives left out).
    perspective_matrices: Affine,
    /// An extrusion (version 16+, #5999) and the matrices after it.
    extrusion: Option<ExtrudeEntry>,
    after_extrusion: Affine,
}

/// What an extrusion entry of a version 16+ `trfd` (type 4) holds that is
/// read (see docs/cdr-format.md, `trfd` transforms): the vanishing point
/// (file space, millimetres from the page centre, in the space the
/// matrices before it make), how far the far face lies towards it (0 to
/// 1) and the colour of the faces.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ExtrudeEntry {
    vanishing: Point,
    share: f64,
    color: Option<Color>,
    /// The colours the faces are shaded from (at the object) and to.
    shade: Option<(Color, Color)>,
}

/// The distortion entry of a version 16+ `trfd` (type 0x10) and the
/// matrices after it.
#[derive(Debug, Clone, Copy)]
struct Distortion {
    entry: DistortEntry,
    after: Affine,
}

/// What a distortion entry holds (see docs/cdr-format.md, `trfd`
/// transforms): its kind (1 Push and Pull, 2 Zipper, 3 Twister), its
/// centre (file space, millimetres from the page centre, in the space the
/// matrices before it make), the option bits (1 Smooth for a Zipper) and
/// two values: a Push and Pull's amount (-200 to 200, then 0), a
/// Zipper's amplitude (0 to 100) and frequency, a Twister's angle in
/// degrees (counterclockwise when positive).
#[derive(Debug, Clone, Copy, PartialEq)]
struct DistortEntry {
    kind: u16,
    center: Point,
    flags: u32,
    first: i32,
    second: i32,
}

/// An envelope of a version 16+ `trfd`: the box it maps from, the frame
/// it maps onto (both in file space, millimetres from the page centre),
/// and the matrices after it up to the next envelope.
#[derive(Debug, Clone)]
struct Warp {
    rect: Rect,
    frame: tracedraw_core::envelope::Frame,
    after: Affine,
}

impl TransformChain {
    /// `m` after everything so far.
    fn then(&mut self, m: Affine) {
        if self.extrusion.is_some() {
            self.after_extrusion = m * self.after_extrusion;
        }
        if self.projective.is_some() {
            self.after_perspective = m * self.after_perspective;
            self.perspective_matrices = m * self.perspective_matrices;
            return;
        }
        if let Some(d) = self.distortions.last_mut() {
            d.after = m * d.after;
            return;
        }
        match self.warps.last_mut() {
            Some(w) => w.after = m * w.after,
            None => self.before = m * self.before,
        }
    }

    /// All the matrices one after the other, the envelopes and the
    /// distortions left out.
    fn matrices(&self) -> Affine {
        if self.projective.is_some() {
            return self.perspective_matrices * self.before;
        }
        let m = self.warps.iter().fold(self.before, |m, w| w.after * m);
        self.distortions.iter().fold(m, |m, d| d.after * m)
    }

    /// A perspective taking `rect` onto `corners` (bottom-left, top-left,
    /// top-right, bottom-right) after everything so far.
    fn perspective(&mut self, rect: Rect, corners: [Point; 4]) {
        let src = [
            Point::new(rect.x0, rect.y0),
            Point::new(rect.x0, rect.y1),
            Point::new(rect.x1, rect.y1),
            Point::new(rect.x1, rect.y0),
        ];
        let Some(h) = tracedraw_core::live::homography(&src, &corners) else {
            return;
        };
        let h = [h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], 1.0];
        let so_far = match self.projective {
            Some(p) => mul3(&affine3(self.after_perspective), &p),
            None => affine3(self.before),
        };
        self.projective = Some(mul3(&h, &so_far));
        self.after_perspective = Affine::IDENTITY;
    }

    /// The matrices after the first envelope, one after the other.
    fn after_first(&self) -> Affine {
        self.warps.iter().fold(Affine::IDENTITY, |m, w| w.after * m)
    }

    /// The matrices after the last envelope.
    fn last_after(&self) -> Affine {
        self.warps.last().map_or(self.before, |w| w.after)
    }

    /// `path` (in the space the first envelope's box is in) through each
    /// envelope and the matrices between them, up to the last envelope.
    fn bend(&self, path: &BezPath) -> BezPath {
        let mut p = path.clone();
        for (i, w) in self.warps.iter().enumerate() {
            if i > 0 {
                p = self.warps[i - 1].after * p;
            }
            p = tracedraw_core::envelope::apply_in(
                &p,
                w.rect,
                &w.frame,
                false,
                tracedraw_core::envelope::Mapping::Putty,
            );
        }
        p
    }
}

/// The live envelope an artistic text takes for the one envelope of
/// `chain` (#2368): its frame carried back through the matrices before
/// it into the text's own space. `None` for other objects, several
/// envelopes, or matrices before it that turn or slant (the box the
/// file maps would not be the text's own box there).
///
/// The file's box is the box of the letters as they were when the
/// envelope was put on, and is kept when the text is typed over
/// afterwards (#5999: "TRACE" holds the box of the six letters
/// "REGARA" it was copied from, at its own origin, and the program that
/// saved it draws "TRACE" over the left four fifths of the frame). So
/// when `letters` (the box of the text's letters, its own space) is not
/// that box, within a tenth of its size, the envelope maps the file's
/// box (`reference`), the letters where they lie in it; otherwise the
/// letters' own box, as before.
fn text_envelope(
    kind: &ShapeKind,
    chain: &TransformChain,
    letters: Option<Rect>,
) -> Option<tracedraw_core::live::Effect> {
    if !matches!(kind, ShapeKind::Text { frame: None, .. }) || chain.warps.len() != 1 {
        return None;
    }
    let [a, b, c, d, _, _] = chain.before.as_coeffs();
    if b.abs() > 1e-9 || c.abs() > 1e-9 || a.abs() < 1e-12 || d.abs() < 1e-12 {
        return None;
    }
    let back = chain.before.inverse();
    let w = chain.warps.first()?;
    let frame = tracedraw_core::envelope::Frame {
        nodes: w.frame.nodes.iter().map(|p| back * *p).collect(),
        handles: w
            .frame
            .handles
            .iter()
            .map(|[h1, h2]| [back * *h1, back * *h2])
            .collect(),
        corners: w.frame.corners,
    };
    let mut effect = tracedraw_core::live::Effect::from_envelope(
        &frame,
        false,
        tracedraw_core::envelope::Mapping::Putty,
    );
    let filed = back.transform_rect_bbox(w.rect);
    let apart = |a: f64, b: f64, size: f64| (a - b).abs() > 0.1 * size;
    if let (Some(l), tracedraw_core::live::Effect::Envelope { reference, .. }) =
        (letters, &mut effect)
    {
        let (fw, fh) = (filed.width(), filed.height());
        if fw > 1e-9
            && fh > 1e-9
            && (apart(l.width(), fw, fw)
                || apart(l.height(), fh, fh)
                || apart(l.x0, filed.x0, fw)
                || apart(l.y0, filed.y0, fh))
        {
            *reference = Some(filed);
        }
    }
    Some(effect)
}

/// Whether an object can be bent by an envelope, and then whether its
/// outline is closed.
fn bendable(kind: &ShapeKind) -> Option<bool> {
    match kind {
        ShapeKind::Path { closed, .. } => Some(*closed),
        ShapeKind::Rect { .. } | ShapeKind::Ellipse { .. } | ShapeKind::Polygon { .. } => {
            Some(true)
        }
        _ => None,
    }
}

/// The first `trfd` in `lgob` (an object's `trfl` list) and the `envd`
/// chunks after it.
fn transform_chunks(lgob: &Chunk) -> (Option<&Chunk>, Vec<&Chunk>) {
    let mut trfd = None;
    let mut envds = Vec::new();
    lgob.walk(&mut |c, _| {
        if c.is(b"trfd") && trfd.is_none() {
            trfd = Some(c);
        } else if c.is(b"envd") && trfd.is_some() {
            envds.push(c);
        }
    });
    (trfd, envds)
}

/// The distortion entry of a version 16+ `trfd` whose body starts at `at`
/// (after its type): 6 zero bytes, the kind (u16), the centre (two i32),
/// the option bits (u32), two values (i32) and a u32 the Zipper's
/// random teeth seem to start from (#1715). `None` when it is cut short.
fn distortion_entry(d: &[u8], at: usize) -> Option<DistortEntry> {
    let bytes = |k: usize| d.get(at + k..at + k + 4).map(|b| [b[0], b[1], b[2], b[3]]);
    let int = |k: usize| bytes(k).map(i32::from_le_bytes);
    let kind = d
        .get(at + 6..at + 8)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))?;
    Some(DistortEntry {
        kind,
        center: Point::new(f64::from(int(8)?) * UNIT_MM, f64::from(int(12)?) * UNIT_MM),
        flags: bytes(16).map(u32::from_le_bytes)?,
        first: int(20)?,
        second: int(24)?,
    })
}

/// The Zipper's amplitude in millimetres for the amplitude value `a` of
/// a distortion entry (0 to 100) and the box of the outline it bends:
/// `a` percent of an eighth of the box's longer side. The Zipper files
/// of #1715 and #1671 (lines 133.39 and 118.42 mm long) have teeth that
/// reach `a / 800` of the line's length to either side for every value
/// (the longer side for other outlines is assumed).
fn zipper_amplitude(a: i32, b: Rect) -> f64 {
    f64::from(a.clamp(0, 100)) / 100.0 * b.width().max(b.height()) / 8.0
}

/// TraceDraw's live distortion for a distortion entry, applied to an
/// outline whose box is `b`, in the space where the centre is `center`;
/// `None` for a kind not known.
fn live_distortion(
    e: &DistortEntry,
    center: Point,
    b: Rect,
) -> Option<tracedraw_core::effects::Distort> {
    use tracedraw_core::effects::Distort;
    match e.kind {
        // Push and Pull (#1824): the first value is the amount in percent,
        // -200 to 200, negative pulling (petals) and positive pushing
        // (spikes), as TraceDraw's own amount.
        1 => Some(Distort::PushPull {
            amount: f64::from(e.first.clamp(-200, 200)),
            center: Some(center),
        }),
        2 => Some(Distort::Zipper {
            amplitude: zipper_amplitude(e.first, b),
            frequency: u32::try_from(e.second.clamp(0, 100)).unwrap_or(0),
            center: Some(center),
            random: false,
            smooth: e.flags & 1 != 0,
            local: false,
            tilt_deg: 0.0,
            shifted_tips: true,
        }),
        3 => Some(Distort::Twister {
            angle_deg: f64::from(e.first),
            center: Some(center),
        }),
        _ => None,
    }
}

/// `m` turns, moves and scales evenly, without a mirror: a distortion
/// before it may be applied in the space it maps from.
fn even_scale(m: Affine) -> Option<f64> {
    let [a, b, c, d, _, _] = m.as_coeffs();
    let det = a * d - b * c;
    let tol = 1e-9 * (a.abs() + b.abs() + c.abs() + d.abs()).max(1e-12);
    ((a - d).abs() <= tol && (b + c).abs() <= tol && det > 1e-18).then(|| det.sqrt())
}

/// An affine matrix as a 3 by 3 one, rows first.
fn affine3(m: Affine) -> [f64; 9] {
    let [a, b, c, d, e, f] = m.as_coeffs();
    [a, c, e, b, d, f, 0.0, 0.0, 1.0]
}

/// `a` after `b`, both 3 by 3 matrices, rows first.
fn mul3(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    let mut out = [0.0; 9];
    for r in 0..3 {
        for c in 0..3 {
            out[r * 3 + c] = (0..3).map(|k| a[r * 3 + k] * b[k * 3 + c]).sum();
        }
    }
    out
}

/// `p` through the projective map `m` (3 by 3, rows first).
fn map3(m: &[f64; 9], p: Point) -> Point {
    let w = m[6] * p.x + m[7] * p.y + m[8];
    let w = if w.abs() < 1e-12 { 1e-12 } else { w };
    Point::new(
        (m[0] * p.x + m[1] * p.y + m[2]) / w,
        (m[3] * p.x + m[4] * p.y + m[5]) / w,
    )
}

/// The perspective entry of a version 16+ `trfd` whose body starts at
/// `at` (after the entry type): 6 zero bytes, u32 1, the box it maps
/// from (four i32: left, top, right, bottom, from the page centre, y
/// upwards), then the four corners that box goes to (i32 pairs:
/// bottom-left, top-left, top-right, bottom-right; the first again after
/// them), in millimetres. `None` when it is cut short or flat.
fn perspective_entry(d: &[u8], at: usize) -> Option<(Rect, [Point; 4])> {
    let int = |k: usize| {
        d.get(at + k..at + k + 4)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mm = |v: i32| v as f64 * UNIT_MM;
    let (x0, y0, x1, y1) = (mm(int(10)?), mm(int(14)?), mm(int(18)?), mm(int(22)?));
    let rect = Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
    if rect.width() < 1e-6 || rect.height() < 1e-6 {
        return None;
    }
    let mut corners = [Point::ZERO; 4];
    for (k, c) in corners.iter_mut().enumerate() {
        *c = Point::new(mm(int(26 + 8 * k)?), mm(int(30 + 8 * k)?));
    }
    Some((rect, corners))
}

/// The envelope entry of a version 16+ `trfd` whose body starts at `at`
/// (after the entry type): 8 unknown bytes and 6 zero bytes, the box it
/// maps from (four i32: left, top, right, bottom, from the page centre),
/// then the indexes of its four corners among the points of the `envd`
/// outline (four u32: bottom-left, top-left, top-right, bottom-right).
fn envelope_entry(d: &[u8], at: usize) -> Option<(Rect, [usize; 4])> {
    let int = |k: usize| {
        d.get(at + k..at + k + 4)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mm = |v: i32| v as f64 * UNIT_MM;
    let (x0, y0, x1, y1) = (mm(int(14)?), mm(int(18)?), mm(int(22)?), mm(int(26)?));
    let rect = Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
    let mut corners = [0usize; 4];
    for (k, c) in corners.iter_mut().enumerate() {
        *c = usize::try_from(int(30 + 4 * k)?).ok()?;
    }
    (rect.width() > 0.0 && rect.height() > 0.0).then_some((rect, corners))
}

/// The frame of an `envd` record (version 16+): a header like a `loda`'s
/// (length, 2, the offsets table at 60, the types table at 72) with the
/// outline's point count at byte 16; the first argument holds the node
/// types (one byte each, as a curve's), the second the points (i32 pairs,
/// from the page centre). The outline is the first `count` of them: a
/// closed path running clockwise from the bottom-left corner up the left
/// side; more points follow it that are not read. `corners` are point
/// indexes, bottom-left, top-left, top-right, bottom-right.
fn envelope_frame(d: &[u8], corners: &[usize; 4]) -> Option<tracedraw_core::envelope::Frame> {
    let u = |k: usize| {
        d.get(k..k + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let start = u(8)?;
    let (types_at, points_at) = (u(start)?, u(start + 4)?);
    let count = u(16)?;
    if !(4..=3 * tracedraw_core::envelope::MAX_NODES + 1).contains(&count) {
        return None;
    }
    let types = d.get(types_at..types_at.checked_add(count)?)?;
    let pts: Vec<Point> = (0..count)
        .map(|i| {
            let at = points_at.checked_add(8 * i)?;
            let b = d.get(at..at + 8)?;
            let x = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            let y = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            Some(Point::new(x as f64 * UNIT_MM, y as f64 * UNIT_MM))
        })
        .collect::<Option<_>>()?;
    // The nodes and, for each segment to the next node, its handles, in
    // the file's (clockwise) order; the node number of each point.
    let mut nodes: Vec<Point> = Vec::new();
    let mut segs: Vec<[Point; 2]> = Vec::new();
    let mut node_of = vec![0usize; count];
    let mut ctrl: Vec<Point> = Vec::new();
    for (i, (p, t)) in pts.iter().zip(types).enumerate() {
        match t >> 6 {
            0b00 if i == 0 => nodes.push(*p),
            0b00 => return None,
            0b11 => {
                ctrl.push(*p);
                continue;
            }
            op => {
                let a = *nodes.last()?;
                segs.push(match (op, ctrl.as_slice()) {
                    (0b10, [h1, h2]) => [*h1, *h2],
                    _ => [a.lerp(*p, 1.0 / 3.0), a.lerp(*p, 2.0 / 3.0)],
                });
                ctrl.clear();
                nodes.push(*p);
            }
        }
        node_of[i] = nodes.len() - 1;
    }
    // The last node closes the outline on the first.
    let k = nodes.len().checked_sub(1)?;
    if k < 4 || (nodes[k] - nodes[0]).hypot() > 1e-6 || segs.len() != k {
        return None;
    }
    nodes.truncate(k);
    // Turn the clockwise list round, as for version 3 envelopes: node j
    // is file node (k - j) % k, and the segment from it runs back along
    // file segment k - 1 - j.
    let frame_nodes: Vec<Point> = (0..k).map(|j| nodes[(k - j) % k]).collect();
    let handles: Vec<[Point; 2]> = (0..k)
        .map(|j| {
            let [h1, h2] = segs[k - 1 - j];
            [h2, h1]
        })
        .collect();
    let mut frame_corners = Vec::with_capacity(4);
    for c in corners {
        let n = *node_of.get(*c)? % k;
        frame_corners.push((k - n) % k);
    }
    frame_corners.sort_unstable();
    frame_corners.dedup();
    tracedraw_core::envelope::Frame::from_parts(&frame_nodes, &handles, &frame_corners)
}

/// A version 3 object's transformations, split at its envelope.
struct V3Transforms {
    before: Affine,
    envelope: Option<(Rect, tracedraw_core::envelope::Frame)>,
    after: Affine,
}

/// A version 3 envelope (transformation type 0x14) at `at` in `g`: two
/// u16, the box it maps from (i16 left, top, right, bottom in 1/1000 inch),
/// the indexes of the four corner points and the point count (five u16),
/// then the points (i16 pairs). The points run clockwise from the
/// bottom-left corner up the left side, three a cubic segment (node and
/// two handles), the last one closing on the first.
fn v3_envelope(g: &[u8], at: usize) -> Option<(Rect, tracedraw_core::envelope::Frame)> {
    let i = |k: usize| {
        g.get(at + k..at + k + 2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f64)
    };
    let mm = |v: f64| v * UNIT16_MM;
    let (x0, y1, x1, y0) = (i(4)?, i(6)?, i(8)?, i(10)?);
    let rect = Rect::new(
        mm(x0.min(x1)),
        mm(y0.min(y1)),
        mm(x0.max(x1)),
        mm(y0.max(y1)),
    );
    let corners_at: Vec<usize> = (0..4)
        .map(|k| i(12 + 2 * k).map(|v| v as usize))
        .collect::<Option<_>>()?;
    let total = i(20)? as usize;
    if total < 13
        || !(total - 1).is_multiple_of(3)
        || total > 3 * tracedraw_core::envelope::MAX_NODES + 1
    {
        return None;
    }
    let pts: Vec<Point> = (0..total)
        .map(|k| Some(Point::new(mm(i(22 + 4 * k)?), mm(i(24 + 4 * k)?))))
        .collect::<Option<_>>()?;
    let k = (total - 1) / 3;
    // Turn the clockwise list round: node j is file node (k - j) % k, and
    // the segment from it runs back along file segment k - 1 - j.
    let nodes: Vec<Point> = (0..k).map(|j| pts[3 * ((k - j) % k)]).collect();
    let handles: Vec<[Point; 2]> = (0..k)
        .map(|j| {
            let m = k - 1 - j;
            [pts[3 * m + 2], pts[3 * m + 1]]
        })
        .collect();
    let mut corners: Vec<usize> = corners_at
        .iter()
        .filter(|c| **c % 3 == 0)
        .map(|c| (k - (c / 3) % k) % k)
        .collect();
    corners.sort_unstable();
    corners.dedup();
    let frame = tracedraw_core::envelope::Frame::from_parts(&nodes, &handles, &corners)?;
    (rect.width() > 0.0 && rect.height() > 0.0).then_some((rect, frame))
}

/// The font names a version 3 `ftbl` holds: NUL-terminated runs of at
/// least three lowercase letters, first appearance first.
fn v3_font_names(d: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in d.split(|b| *b == 0) {
        let tail: Vec<u8> = part
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            .copied()
            .collect();
        if tail.len() >= 3 {
            let name: String = tail.iter().rev().map(|c| *c as char).collect();
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// A matrix of versions 3 and 4: a, c, e, b, d, f as i32, the factors in
/// 16.16 fixed point and the offsets in 1/1000 inch, so that
/// x' = a x + c y + e and y' = b x + d y + f.
fn fixed_matrix(r: &mut Reader) -> Option<Affine> {
    let k = |v: i32| v as f64 / 65536.0;
    let a = k(r.i32()?);
    let c = k(r.i32()?);
    let e = r.i32()? as f64 * UNIT16_MM;
    let b = k(r.i32()?);
    let d = k(r.i32()?);
    let f = r.i32()? as f64 * UNIT16_MM;
    Some(Affine::new([a, b, c, d, e, f]))
}

/// A path from points and their node bytes: bits 7-6 are the node kind
/// (00 move, 01 line, 10 curve end, 11 control point) and bit 3 closes the
/// subpath after the node.
/// The node types a curve's node bytes give (bits 5..4 of a node's byte:
/// 0 cusp, 1 smooth, 2 symmetrical), for the nodes of `path` (built from
/// `pts` and `types`) whose handles read otherwise.
pub(crate) fn file_node_types(
    path: &BezPath,
    pts: &[Point],
    types: &[u8],
) -> std::collections::BTreeMap<usize, tracedraw_core::nodes::NodeType> {
    use tracedraw_core::nodes::{self, NodeType};
    let ends: Vec<(Point, u8)> = pts
        .iter()
        .zip(types)
        .filter(|(_, t)| *t >> 6 != 0b11)
        .map(|(p, t)| (*p, (t >> 4) & 3))
        .collect();
    let mut used = vec![false; ends.len()];
    // Nodes come in the order the points were written: look from where
    // the last match was first, so a curve of thousands of nodes is read
    // in one pass (whole-list searches made a large file take minutes).
    let mut cursor = 0;
    let mut out = std::collections::BTreeMap::new();
    for n in nodes::nodes(path) {
        let matches = |k: &usize| !used[*k] && (ends[*k].0 - n.pos).hypot() < 1e-9;
        let Some(k) = (cursor..ends.len()).chain(0..cursor).find(|k| matches(k)) else {
            continue;
        };
        used[k] = true;
        cursor = k + 1;
        let ty = match ends[k].1 {
            0 => NodeType::Cusp,
            1 => NodeType::Smooth,
            2 => NodeType::Symmetrical,
            _ => continue,
        };
        if nodes::node_type_of(&n) != ty {
            out.insert(n.index, ty);
        }
    }
    out
}

pub(crate) fn build_path(pts: &[Point], types: &[u8]) -> (BezPath, bool) {
    let mut path = BezPath::new();
    let mut closed = false;
    let mut ctrl: Vec<Point> = Vec::with_capacity(2);
    let mut started = false;
    let mut start = Point::ZERO;
    for (p, t) in pts.iter().zip(types) {
        let closing = t & 0x08 != 0;
        match t >> 6 {
            0b00 => {
                path.move_to(*p);
                start = *p;
                started = true;
                ctrl.clear();
            }
            0b11 => ctrl.push(*p),
            op => {
                if !started {
                    path.move_to(*p);
                    start = *p;
                    started = true;
                } else if op == 0b10 && ctrl.len() >= 2 {
                    path.curve_to(ctrl[0], ctrl[1], *p);
                } else if op == 0b10 && ctrl.len() == 1 {
                    path.quad_to(ctrl[0], *p);
                } else if !(closing && (*p - start).hypot() < 1e-9) {
                    path.line_to(*p);
                }
                ctrl.clear();
                if closing {
                    path.close_path();
                    closed = true;
                }
            }
        }
    }
    (path, closed)
}

/// The pixels of `png` as the encoder's rows were before it filtered
/// them: a zero byte, then the row's RGBA, top row first. For tests. The
/// decoder premultiplies, so colours are exact only where a pixel is
/// opaque (alpha is always exact).
#[cfg(test)]
pub(crate) fn raw_rows(png: &[u8]) -> Vec<u8> {
    let pm = tiny_skia::Pixmap::decode_png(png).expect("a png");
    let mut out = Vec::new();
    for y in 0..pm.height() {
        out.push(0);
        for x in 0..pm.width() {
            let c = pm.pixel(x, y).expect("pixel").demultiply();
            out.extend_from_slice(&[c.red(), c.green(), c.blue(), c.alpha()]);
        }
    }
    out
}

/// Minimal PNG encoder: 8-bit RGB when every pixel is opaque, else RGBA,
/// each row with the Sub filter, one IDAT chunk. The rows go into a fast
/// zlib stream: the PNG only carries the pixels inside the document, and
/// the default level made opening files with large pictures several
/// times slower. Unfiltered RGBA came out nearly as large as the raw
/// pixels for photos (40 MB for a 4000 x 3000 one, 22 MB like this), and
/// every undo step and copy of the drawing used to hold it.
pub(crate) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let row = width as usize * 4;
    let pixels = rgba.get(..row * height as usize).unwrap_or(rgba);
    // Rows the data does not reach are blank (clear).
    let opaque =
        pixels.len() == row * height as usize && pixels.chunks_exact(4).all(|p| p[3] == 255);
    let bpp = if opaque { 3 } else { 4 };
    let mut enc = flate2::write::ZlibEncoder::new(
        Vec::with_capacity(rgba.len() / 4),
        flate2::Compression::fast(),
    );
    let blank = vec![0u8; row];
    let mut line = Vec::with_capacity(1 + width as usize * bpp);
    let mut ok = true;
    for y in 0..height as usize {
        let src = rgba.get(y * row..(y + 1) * row).unwrap_or(&blank[..]);
        line.clear();
        line.push(1);
        if opaque {
            src.chunks_exact(4)
                .for_each(|p| line.extend_from_slice(&p[..3]));
        } else {
            line.extend_from_slice(src);
        }
        // Filter type 1 (Sub): each byte less the same byte of the pixel
        // to its left (from the end, so the left ones are still raw).
        let px = &mut line[1..];
        for i in (bpp..px.len()).rev() {
            px[i] = px[i].wrapping_sub(px[i - bpp]);
        }
        ok &= enc.write_all(&line).is_ok();
    }
    let idat = if ok {
        enc.finish().unwrap_or_default()
    } else {
        Vec::new()
    };
    png_file(width, height, if opaque { 2 } else { 6 }, &idat)
}

/// 8-bit grey levels, row by row, as PNG bytes; rows the data does not
/// reach are zeros.
pub(crate) fn encode_gray_png(width: u32, height: u32, gray: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let row = width as usize;
    let mut enc = flate2::write::ZlibEncoder::new(
        Vec::with_capacity(gray.len() / 4),
        flate2::Compression::fast(),
    );
    let blank = vec![0u8; row];
    let mut line = Vec::with_capacity(1 + row);
    let mut ok = true;
    for y in 0..height as usize {
        let src = gray.get(y * row..(y + 1) * row).unwrap_or(&blank[..]);
        line.clear();
        line.push(1);
        line.extend_from_slice(src);
        // Filter type 1 (Sub), as in `encode_png`.
        let px = &mut line[1..];
        for i in (1..px.len()).rev() {
            px[i] = px[i].wrapping_sub(px[i - 1]);
        }
        ok &= enc.write_all(&line).is_ok();
    }
    let idat = if ok {
        enc.finish().unwrap_or_default()
    } else {
        Vec::new()
    };
    png_file(width, height, 0, &idat)
}

/// The PNG of a picture of 1 or 8 bits a pixel in its own colour mode,
/// as the program reads the mode from the PNG (#6554): 1 bit black and
/// white (a 1-bit grey PNG, or a grey one with alpha marked so when
/// some pixels are see-through), 8 bits grey (model 5, the grey masks
/// of model 99 and pictures with no palette: a grey PNG) or indexed (a
/// palette PNG). `None` for other pictures, and for those whose pixels
/// do not fit the mode (a 1-bit picture of other colours than black
/// and white, more than 256 colours with their opacity), which stay
/// RGB.
fn mode_png(
    width: u32,
    height: u32,
    rgba: &[u8],
    bpp: u32,
    model: u32,
    no_palette: bool,
) -> Option<Vec<u8>> {
    let n = (width as usize).checked_mul(height as usize)?;
    let px = rgba.get(..n.checked_mul(4)?)?;
    let grey = |p: &[u8]| p[0] == p[1] && p[1] == p[2];
    let opaque = px.chunks_exact(4).all(|p| p[3] == 255);
    let rows = |bytes_per_px: usize, f: &mut dyn FnMut(&[u8], &mut Vec<u8>)| -> Vec<u8> {
        use std::io::Write;
        let mut enc = flate2::write::ZlibEncoder::new(
            Vec::with_capacity(n * bytes_per_px / 4 + 64),
            flate2::Compression::fast(),
        );
        let mut line = Vec::new();
        let mut ok = true;
        for row in px.chunks_exact(width as usize * 4) {
            line.clear();
            line.push(0);
            f(row, &mut line);
            ok &= enc.write_all(&line).is_ok();
        }
        if ok {
            enc.finish().unwrap_or_default()
        } else {
            Vec::new()
        }
    };
    match bpp {
        1 => {
            if !px
                .chunks_exact(4)
                .all(|p| grey(p) && (p[0] == 0 || p[0] == 255))
            {
                return None;
            }
            if !opaque {
                let idat = rows(2, &mut |row, line| {
                    row.chunks_exact(4)
                        .for_each(|p| line.extend_from_slice(&[p[0], p[3]]))
                });
                return Some(png_file_with(
                    width,
                    height,
                    8,
                    4,
                    &[BLACK_WHITE_MARK],
                    &idat,
                ));
            }
            let idat = rows(1, &mut |row, line| {
                let start = line.len();
                line.resize(start + row.len().div_ceil(32), 0);
                for (x, p) in row.chunks_exact(4).enumerate() {
                    if p[0] == 255 {
                        line[start + x / 8] |= 0x80 >> (x % 8);
                    }
                }
            });
            Some(png_file_with(width, height, 1, 0, &[], &idat))
        }
        8 if model == 5 || model == BITMAP_GREY_MASK || no_palette => {
            if !px.chunks_exact(4).all(grey) {
                return None;
            }
            let idat = if opaque {
                rows(1, &mut |row, line| {
                    row.chunks_exact(4).for_each(|p| line.push(p[0]))
                })
            } else {
                rows(2, &mut |row, line| {
                    row.chunks_exact(4)
                        .for_each(|p| line.extend_from_slice(&[p[0], p[3]]))
                })
            };
            Some(png_file_with(
                width,
                height,
                8,
                if opaque { 0 } else { 4 },
                &[],
                &idat,
            ))
        }
        8 => indexed_png(width, height, px, &[]),
        _ => None,
    }
}

/// An indexed PNG of the RGBA pixels `px` (a palette, with the opacity
/// of its colours when some are see-through) and the chunks `extra`;
/// `None` for more than 256 colours with their opacity.
fn indexed_png(width: u32, height: u32, px: &[u8], extra: &[(&[u8; 4], &[u8])]) -> Option<Vec<u8>> {
    use std::io::Write;
    let mut colours: Vec<[u8; 4]> = Vec::new();
    let mut index: HashMap<[u8; 4], u8> = HashMap::new();
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut line = Vec::with_capacity(width as usize + 1);
    for row in px
        .chunks_exact((width as usize).max(1) * 4)
        .take(height as usize)
    {
        line.clear();
        line.push(0);
        for p in row.chunks_exact(4) {
            let c = if p[3] == 0 {
                [0, 0, 0, 0]
            } else {
                [p[0], p[1], p[2], p[3]]
            };
            let i = match index.get(&c) {
                Some(i) => *i,
                None => {
                    if colours.len() == 256 {
                        return None;
                    }
                    let i = colours.len() as u8;
                    colours.push(c);
                    index.insert(c, i);
                    i
                }
            };
            line.push(i);
        }
        enc.write_all(&line).ok()?;
    }
    let idat = enc.finish().ok()?;
    if colours.is_empty() {
        colours.push([0, 0, 0, 255]);
    }
    let plte: Vec<u8> = colours.iter().flat_map(|c| [c[0], c[1], c[2]]).collect();
    let trns: Vec<u8> = match colours.iter().rposition(|c| c[3] != 255) {
        Some(last) => colours[..=last].iter().map(|c| c[3]).collect(),
        None => Vec::new(),
    };
    let mut chunks: Vec<(&[u8; 4], &[u8])> = extra.to_vec();
    chunks.push((b"PLTE", &plte));
    if !trns.is_empty() {
        chunks.push((b"tRNS", &trns));
    }
    Some(png_file_with(width, height, 8, 3, &chunks, &idat))
}

/// The `tEXt` chunk that marks a PNG as a Black and White (1-bit)
/// picture, as the program marks one it cannot store in one bit.
const BLACK_WHITE_MARK: (&[u8; 4], &[u8]) = (b"tEXt", b"TraceDraw color mode\0BlackWhite");

/// Whether `png` is a Black and White picture: a 1-bit grey PNG, or one
/// marked so.
fn png_is_black_white(png: &[u8]) -> bool {
    (png.get(24) == Some(&1) && png.get(25) == Some(&0))
        || png
            .windows(BLACK_WHITE_MARK.1.len())
            .take(4096)
            .any(|w| w == BLACK_WHITE_MARK.1)
}

/// A PNG file of `depth`-bit samples of the colour type `color_type`,
/// with the chunks `extra` (a palette, its opacity, a text) before its
/// compressed image data.
fn png_file_with(
    width: u32,
    height: u32,
    depth: u8,
    color_type: u8,
    extra: &[(&[u8; 4], &[u8])],
    idat: &[u8],
) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(tag);
        crc.update(body);
        out.extend_from_slice(tag);
        out.extend_from_slice(body);
        out.extend_from_slice(&crc.sum().to_be_bytes());
    }
    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[depth, color_type, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    for (tag, body) in extra {
        chunk(&mut out, tag, body);
    }
    chunk(&mut out, b"IDAT", idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// A PNG file of 8-bit samples of the colour type `color_type` from its
/// compressed image data.
fn png_file(width: u32, height: u32, color_type: u8, idat: &[u8]) -> Vec<u8> {
    png_file_with(width, height, 8, color_type, &[], idat)
}

/// A rectangle's corners from the radii in file order: one radius for
/// every corner, or four running counter-clockwise from the corner at
/// (width, 0) (assumed, see `docs/cdr-format.md`). `w` and `h` are the
/// signed size from the object's origin, so a negative one mirrors the
/// corners onto the other side.
fn file_corners(radii: &[f64], w: f64, h: f64) -> Corners {
    let r = |i: usize| -> f64 {
        let v = radii.get(i).or(radii.first()).copied().unwrap_or(0.0);
        if v.is_finite() {
            v.max(0.0)
        } else {
            0.0
        }
    };
    // Corner positions in file order, as (right, top) flags for w, h > 0.
    let order = [(true, false), (true, true), (false, true), (false, false)];
    let mut c = Corners::default();
    for (i, (right, top)) in order.into_iter().enumerate() {
        let right = right == (w >= 0.0);
        let top = top == (h >= 0.0);
        let at = match (right, top) {
            (false, true) => Corners::TOP_LEFT,
            (true, true) => Corners::TOP_RIGHT,
            (false, false) => Corners::BOTTOM_LEFT,
            (true, false) => Corners::BOTTOM_RIGHT,
        };
        c.radii[at] = r(i);
    }
    c
}

/// Which side of the spine at `spine` (record space) a guideline is on:
/// `Some(true)` left, `Some(false)` right, `None` for a horizontal one,
/// which every page of a spread shows.
fn guide_side(g: &tracedraw_core::document::Guide, spine: f64) -> Option<bool> {
    use tracedraw_core::document::GuideLine;
    let x = match g.line {
        GuideLine::Horizontal { .. } => return None,
        GuideLine::Vertical { x } => x,
        GuideLine::Angled { x, angle, .. } => {
            if angle.rem_euclid(180.0).abs() < 1e-9 {
                return None;
            }
            x
        }
    };
    x.is_finite().then_some(x < spine - SPINE_SLACK_MM)
}

/// A guideline moved `dx` across.
fn shifted_guide(g: &tracedraw_core::document::Guide, dx: f64) -> tracedraw_core::document::Guide {
    use tracedraw_core::document::GuideLine;
    g.with_line(match g.line {
        GuideLine::Horizontal { y } => GuideLine::Horizontal { y },
        GuideLine::Vertical { x } => GuideLine::Vertical { x: x + dx },
        GuideLine::Angled { x, y, angle } => GuideLine::Angled { x: x + dx, y, angle },
    })
}

/// The outlines of the objects on a guides layer in the guidelines' colour.
fn guide_coloured_outlines(shapes: &mut [Shape], color: Color) {
    for s in shapes {
        if let Some(stroke) = s.stroke.as_mut() {
            stroke.color = color;
        }
        match &mut s.kind {
            ShapeKind::Group { children } => guide_coloured_outlines(children, color),
            ShapeKind::ClipFrame { frame, contents } => {
                guide_coloured_outlines(std::slice::from_mut(&mut **frame), color);
                guide_coloured_outlines(contents, color);
            }
            _ => {}
        }
    }
}

/// The size a master page's objects are placed by: its own when the file
/// gives one, else the first page's, else the document's.
fn master_page_size(own: Option<Size>, first_page: Option<Size>, document: Size) -> Size {
    // The first page's size only when it is the document's turned the
    // other way (a landscape file whose `mcfg` size is portrait), so a
    // cover of another size does not move the master page's objects.
    let turned = |p: Size| {
        (p.width - document.height).abs() < 0.5 && (p.height - document.width).abs() < 0.5
    };
    own.or(first_page.filter(|p| turned(*p))).unwrap_or(document)
}

#[cfg(test)]
mod master_page_size_tests {
    use super::*;

    #[test]
    fn a_master_page_without_a_size_takes_the_first_pages() {
        let portrait = Size::new(210.0, 297.0);
        let landscape = Size::new(297.0, 210.0);
        assert_eq!(master_page_size(None, Some(landscape), portrait), landscape);
        assert_eq!(master_page_size(None, None, portrait), portrait);
        // A first page of another size (a cover) leaves the master alone.
        let cover = Size::new(150.0, 100.0);
        assert_eq!(master_page_size(None, Some(cover), portrait), portrait);
        let own = Size::new(100.0, 100.0);
        assert_eq!(master_page_size(Some(own), Some(landscape), portrait), own);
    }

    #[test]
    fn the_outlines_on_a_guides_layer_take_the_guide_colour() {
        use tracedraw_core::geometry::Rect;
        let mut ids = tracedraw_core::id::IdSource::default();
        let mut line = Shape::new(
            ids.shape(),
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            },
        );
        line.stroke = Some(tracedraw_core::Stroke::new(Color::rgb8(0, 0, 0), 0.1));
        let mut group = Shape::new(
            ids.shape(),
            ShapeKind::Group {
                children: vec![line.clone()],
            },
        );
        group.stroke = None;
        let blue = Color::rgb8(0, 0, 255);
        let mut shapes = vec![line, group];
        guide_coloured_outlines(&mut shapes, blue);
        assert_eq!(shapes[0].stroke.as_ref().map(|s| s.color), Some(blue));
        let ShapeKind::Group { children } = &shapes[1].kind else {
            panic!("a group");
        };
        assert_eq!(children[0].stroke.as_ref().map(|s| s.color), Some(blue));
    }
}

/// The master layers of a book on facing pages, whose objects are
/// measured from the spine like the pages' (a page number at the outer
/// corner of each page of the spread): each layer shown on every page is
/// split into one for the left pages and one for the right pages, each
/// holding the objects of its side moved onto the page. Left as they
/// were, the objects showed half a spread off on the right pages
/// (#4443). `left[i]` is whether page `i` is a left page.
fn split_master_layers(doc: &mut Document, left: &[bool], width: f64) {
    use tracedraw_core::document::MasterScope;
    if left.len() < 2 || !(width.is_finite() && width > 0.0) {
        return;
    }
    // The scope that takes the pages of one side: pages alternate sides,
    // so the first page's side is the odd pages'.
    let scope = |on_left: bool| {
        if on_left == left[0] {
            MasterScope::Odd
        } else {
            MasterScope::Even
        }
    };
    let layers = std::mem::take(&mut doc.master);
    let mut out = Vec::with_capacity(layers.len() * 2);
    for layer in layers {
        if layer.scope != MasterScope::All || layer.page_range.is_some() || layer.shapes.is_empty() {
            out.push(layer);
            continue;
        }
        let on_left = |s: &tracedraw_core::Shape| {
            let b = s.bounds();
            let c = (b.x0 + b.x1) / 2.0;
            c.is_finite() && c < width / 2.0 - SPINE_SLACK_MM
        };
        for side in [true, false] {
            let shapes: Vec<tracedraw_core::Shape> = layer
                .shapes
                .iter()
                .filter(|s| on_left(s) == side)
                .map(|s| {
                    let mut s = s.clone();
                    s.transform = Affine::translate((spine_shift(width, !side), 0.0)) * s.transform;
                    s
                })
                .collect();
            if shapes.is_empty() {
                continue;
            }
            let mut l = layer.clone();
            if side || !layer.shapes.iter().any(on_left) {
                // The first part keeps the layer's id.
            } else {
                l.id = doc.ids_mut().layer();
            }
            l.shapes = shapes;
            l.scope = scope(side);
            out.push(l);
        }
    }
    doc.master = out;
}

/// How far a facing page's objects move from the spine of its spread
/// onto the page (`width` across): half a page left for a page on the
/// `right` of the spine, right for one on its left.
fn spine_shift(width: f64, right: bool) -> f64 {
    if right {
        -width / 2.0
    } else {
        width / 2.0
    }
}

/// The object data key marking a paragraph frame as part of a run of
/// linked frames, "run:place" (the key a PDF import marks its frames
/// with, so the app links both the same way).
pub const FLOW_KEY: &str = "pdf.flow";

/// How far left of the spine (mm) an object's centre must be to belong to
/// the left page of a spread: one sitting on the spine goes right.
const SPINE_SLACK_MM: f64 = 0.01;

/// A paragraph's line spacing, space before and after and indents from
/// its resolved style, the values of `base` where it says nothing.
fn paragraph_spacing(style: &text::RunStyle, base: &ParagraphStyle) -> ParagraphStyle {
    let mut p = base.clone();
    // The first line hangs from the frame top by the face's Windows
    // ascent (#5143: a face whose line ascent is smaller set its text
    // about a third of its size too high).
    p.first_line_win_ascent = true;
    // Percent of the character height counts from the face's ascent and
    // descent, without its line gap (#6689).
    p.leading_without_gap = true;
    // The font's line height, which our leading counts in (taken as 1.15
    // times the size, as common text faces have it).
    let size_mm = style.size_pt.unwrap_or(12.0) * 25.4 / 72.0;
    let line_mm = size_mm * 1.15;
    // Version 16+ style strings give the line spacing and the space
    // before and after a paragraph in the unit `spacingMethod` names:
    // 0 the character height (factors, 1.0 = 100 %), 1 points (distances
    // in tenths of a micron, read as millionths: 35277 is 3.5277 mm, 10
    // points), 2 the point size (factors of the size). Read as factors
    // of the character height, points made every line sit on the one
    // before (#2370).
    let method = style.spacing_method.unwrap_or(0);
    // A factor read from a style string as the distance it stands for, mm.
    let to_mm = |f: f64| match method {
        1 => f * 100.0,
        2 => f * size_mm,
        _ => f * line_mm,
    };
    // Points and the point size stay what they are: turned into a share
    // of a line height taken as 1.15 times the size, they grew with the
    // font's real line height, so a face whose lines are taller than
    // that (1.41 times the size for some Tamil faces) set its lines
    // about 1.23 times as far apart as the file (#2676).
    const MM_PT: f64 = 72.0 / 25.4;
    if let Some(ls) = style.line_spacing {
        match method {
            1 => {
                p.leading_unit = LeadingUnit::Points;
                p.leading_pct = (to_mm(ls) * MM_PT).clamp(0.1, 2000.0);
            }
            2 => {
                p.leading_unit = LeadingUnit::PercentPointSize;
                p.leading_pct = (ls * 100.0).clamp(10.0, 1000.0);
            }
            _ => {
                p.leading_unit = LeadingUnit::PercentCharHeight;
                p.leading_pct = (ls * 100.0).clamp(10.0, 1000.0);
            }
        }
    } else if let Some(mm) = style.line_spacing_mm {
        // A distance between baselines (a version 12 interval entry of
        // unit 1), in points for the same reason.
        p.leading_unit = LeadingUnit::Points;
        p.leading_pct = (mm * MM_PT).clamp(0.1, 2000.0);
    }
    // Space before: the distance from the paragraph before, so only what
    // goes past the line spacing is extra room (100 % of the character
    // height, the default, is none). Space after in points: all extra
    // room. In the character height, the larger of the space after and
    // the space before parts two paragraphs: what the space after goes
    // past the space before is extra room. Paragraphs of 160 % before
    // and after, and verses of 150 % both, lie about half a character
    // height apart in the program that saved them; added up they opened
    // two character heights apart (#4162).
    if method <= 2 {
        let baseline_mm = p.line_step(line_mm, size_mm);
        if let Some(b) = style.para_before {
            let before = match method {
                0 => (b - 1.0) * line_mm,
                _ => to_mm(b) - baseline_mm,
            };
            // In points or the point size the space before is the whole
            // distance from the paragraph before, also when it is less
            // than the line spacing, which then parts only the lines
            // inside the paragraph: a one-line paragraph of 5 mm before
            // and 100 mm line spacing sits 5 mm below the one before; it
            // dropped 100 mm, out of its frame with the text after it
            // (#6663).
            let least = if method == 0 { 0.0 } else { -baseline_mm.max(0.0) };
            p.space_before = before.clamp(least, 1000.0);
            // In the character height, kept so: the room follows the
            // font's own line height and size, as in the reference
            // program, and the Text docker shows the percent (#2613).
            p.space_before_pct =
                (method == 0 && b.is_finite()).then(|| (b * 100.0).clamp(0.0, 10000.0));
        }
        if let Some(a) = style.para_after {
            let a = if method == 0 {
                (a - style.para_before.unwrap_or(1.0).max(1.0)).max(0.0)
            } else {
                a
            };
            p.space_after = to_mm(a).clamp(0.0, 1000.0);
            p.space_after_pct =
                (method == 0 && a.is_finite()).then(|| (a * 100.0).clamp(0.0, 10000.0));
        }
    }
    if let Some((left, first, right)) = style.indent_pt {
        const PT_MM: f64 = 25.4 / 72.0;
        p.left_indent = left * PT_MM;
        // The file gives the first line's indent from the frame's edge, as
        // the left indent is (the left one moves the other lines only),
        // while TraceDraw's first-line indent counts from the left indent:
        // read as given, a first line at 1 mm under a left indent of
        // 1.5 mm sat at 2.5 mm and wrapped a line that fits (#2669).
        p.first_line_indent = (first - left) * PT_MM;
        p.right_indent = right * PT_MM;
    }
    if let Some(tabs) = &style.tabs {
        p.tabs = tracedraw_core::normalized_tabs(tabs);
    }
    if let Some(h) = style.hyphenate {
        p.hyphenate = h;
    }
    // Character and word spacing count in widths of the font's space
    // character, as the paragraph's spacing does (#2586; they were read
    // as a quarter of the em, which made text too wide).
    if let Some(cs) = style.char_spacing {
        p.char_spacing_pct = (cs * 100.0).clamp(-100.0, 2000.0);
    }
    if let Some(ws) = style.word_spacing {
        p.word_spacing_pct = (ws * 100.0).clamp(0.0, 2000.0);
    }
    p
}

/// A transparency mask and the part of the object it applies to.
type Mask = (Fill, u8);

/// A pattern as a transparency mask (#2960): each colour becomes the
/// grey of its opacity, the transparency running from `end` percent for
/// black to `start` percent for white by the colour's lightness.
fn pattern_mask(
    p: &tracedraw_core::style::Pattern,
    start: f64,
    end: f64,
) -> tracedraw_core::style::Pattern {
    use tracedraw_core::style::Pattern;
    let opacity = move |light: f32| {
        let t = end + (start - end) * f64::from(light.clamp(0.0, 1.0));
        (1.0 - t / 100.0).clamp(0.0, 1.0) as f32
    };
    let lightness = |c: Color| {
        let [r, g, b] = c.to_rgb_f32_builtin();
        r * 0.2126 + g * 0.7152 + b * 0.0722
    };
    let grey = move |c: Color| Color::Gray {
        v: opacity(lightness(c)),
    };
    let mut p = p.clone();
    match &mut p {
        Pattern::TwoColor { front, back, .. } => {
            *front = grey(*front);
            *back = grey(*back);
        }
        Pattern::Vector { shapes, .. } => {
            for s in shapes {
                tracedraw_core::color_convert::map_shape_colors(s, &grey);
            }
        }
        Pattern::Bitmap {
            png,
            width_px,
            height_px,
            ..
        } => {
            if let Ok(pm) = tiny_skia::Pixmap::decode_png(png) {
                let mut rgba = pm.data().to_vec();
                for px in rgba.chunks_exact_mut(4) {
                    // Premultiplied: a clear pixel lets the background through.
                    let a = f32::from(px[3]) / 255.0;
                    let un = |v: u8| {
                        if a > 0.0 {
                            f32::from(v) / 255.0 / a
                        } else {
                            0.0
                        }
                    };
                    let l = un(px[0]) * 0.2126 + un(px[1]) * 0.7152 + un(px[2]) * 0.0722;
                    let v = (opacity(l) * a * 255.0).round() as u8;
                    px[0] = v;
                    px[1] = v;
                    px[2] = v;
                    px[3] = 255;
                }
                *png = encode_png(pm.width(), pm.height(), &rgba).into();
                *width_px = pm.width();
                *height_px = pm.height();
            }
        }
    }
    p
}

/// What a version 16+ transparency record says on its own (#2960).
enum RecordTransparency {
    /// A fountain or pattern whose lightness is the opacity.
    Mask(Mask),
    /// A uniform transparency.
    Opacity(f64),
}

/// A vector pattern as a transparency mask over `shape`: one tile over
/// the shape's box on the page.
fn pattern_mask_over(shape: &Shape, mut mask: Fill) -> tracedraw_core::live::Effect {
    let b = shape.bounds();
    if let Fill::Pattern(tracedraw_core::style::Pattern::Vector { placement, .. }) = &mut mask {
        placement.offset_x = b.x0;
        placement.offset_y = b.y0;
        placement.size = Some(Size::new(b.width(), b.height()));
        placement.transform_with_object = true;
    }
    tracedraw_core::live::Effect::Transparency {
        mask,
        merge: tracedraw_core::live::MergeMode::Normal,
        target: 2,
    }
}

/// A fountain of greys whose luminance is the opacity: a graded
/// transparency's fill (versions 11 and 15: 255 opaque, 0 see-through).
fn grey_mask(f: &tracedraw_core::Fountain) -> Fill {
    let mut mask = f.clone();
    for s in &mut mask.stops {
        let [red, g, b] = s.color.to_rgb_f32_builtin();
        let grey = (red * 0.2126 + g * 0.7152 + b * 0.0722).clamp(0.0, 1.0);
        s.color = Color::Gray { v: grey };
    }
    Fill::Fountain(mask)
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// #5138: a character outline of the same pen as the text's dashed
    /// object outline takes its dashes; another pen keeps its own.
    #[test]
    fn character_outlines_take_the_object_s_dashes() {
        let mut pen = Stroke::new(Color::BLACK, 2.0);
        let mut sp = TextSpan::new("A", "Arial", 12.0);
        sp.outline = Some(pen.clone());
        let mut other = TextSpan::new("B", "Arial", 12.0);
        other.outline = Some(Stroke::new(Color::BLACK, 0.5));
        let mut t = Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Text {
                spans: vec![sp, other],
                origin: Point::ZERO,
                frame: None,
                align: tracedraw_core::TextAlign::Left,
                para: Default::default(),
                on_path: None,
            },
        );
        pen.dash = vec![3.0, 1.0];
        t.stroke = Some(pen);
        dash_character_outlines(&mut t);
        let ShapeKind::Text { spans, .. } = &t.kind else {
            panic!("text");
        };
        assert_eq!(spans[0].outline.as_ref().map(|o| o.dash.clone()), Some(vec![3.0, 1.0]));
        assert!(spans[1].outline.as_ref().is_some_and(|o| o.dash.is_empty()));
    }

    /// #5111: a blend record whose style string holds only empty
    /// sections (`{"halo":{}}`) is still a blend; one with a look is not.
    #[test]
    fn empty_style_sections_say_nothing() {
        assert!(only_empty_sections(r#"{"halo":{}}"#));
        assert!(!only_empty_sections(r#"{"halo":{},"fill":{}}"#));
        assert!(!only_empty_sections(r#"{"fill":{"type":"1"}}"#));
        assert!(!only_empty_sections("{}"));
        assert!(!only_empty_sections("halo"));
    }

    /// #5111: the share of a straight path nearest a point.
    #[test]
    fn a_point_sits_at_its_share_of_a_path() {
        let mut p = BezPath::new();
        p.move_to((0.0, 0.0));
        p.line_to((100.0, 0.0));
        assert!((share_nearest(&p, Point::new(25.0, 3.0)) - 0.25).abs() < 0.01);
        assert!((share_nearest(&p, Point::new(120.0, 0.0)) - 1.0).abs() < 1e-9);
    }

    /// #4899: a known low reading of free RAM is used as it is (only 0
    /// means unknown), and less free RAM never gives a larger budget.
    #[test]
    fn bitmap_budget_never_grows_when_free_ram_drops() {
        const MIB: u64 = 1 << 20;
        let b = |m: u64| bitmap_budget(m * MIB);
        assert_eq!(bitmap_budget(0), (2u64 << 30) * 35 / 100);
        assert_eq!(b(512), 512 * MIB * 35 / 100);
        assert!(b(511) <= b(512), "{} > {}", b(511), b(512));
        assert_eq!(b(100), 50 * MIB);
        assert!(b(100) <= 100 * MIB / 2);
        let mut last = 0;
        for m in (1..=8192).step_by(7) {
            assert!(b(m) >= last, "budget fell at {m} MiB");
            last = b(m);
        }
        assert_eq!(b(64 * 1024), 1536 * MIB);
    }

    /// A version 16+ radial fountain of 1.0 by 1.0 runs from the centre
    /// to the object's edges, its half axes on the box's half sides, as
    /// the radial transparency of #3805 is drawn (it faded out at the
    /// ellipse's own edge, not past it).
    #[test]
    fn a_radial_frame_reaches_the_object_s_edges() {
        let tail: Vec<u8> = [0.25, 0.0, 1.0, 0.0, 0.0, 0.0, 0.5, 0.0]
            .iter()
            .flat_map(|v: &f64| v.to_le_bytes())
            .collect();
        let h = radial_frame(&tail).unwrap();
        assert_eq!(h.start, Point::new(0.5, 0.0));
        assert_eq!(h.end, Point::new(1.5, 0.0));
        assert_eq!(h.skew, Point::new(0.5, 0.5));
        assert!(radial_frame(&tail[..56]).is_none());
    }

    /// A black and white picture coloured in the other program (yellow
    /// outline, blue fill) opens with those colours in its pixels and no
    /// outline round it; one with neither keeps its black and white
    /// (#3410).
    #[test]
    fn a_coloured_one_bit_picture_keeps_its_colours() {
        let png = encode_png(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255]);
        let picture = |stroke: Option<Color>, fill: Fill| {
            let mut s = Shape::new(
                tracedraw_core::ShapeId(1),
                ShapeKind::Bitmap {
                    rect: Rect::new(0.0, 0.0, 2.0, 1.0),
                    width_px: 2,
                    height_px: 1,
                    png: png.clone().into(),
                    fx: None,
                },
            );
            s.stroke = stroke.map(|c| tracedraw_core::Stroke {
                color: c,
                ..Default::default()
            });
            s.fill = fill;
            colour_mono_bitmap(&mut s, [[0, 0, 0], [255, 255, 255]], &mut HashMap::new());
            let ShapeKind::Bitmap { png, .. } = &s.kind else {
                panic!("not a picture")
            };
            let pm = tiny_skia::Pixmap::decode_png(png).expect("png");
            let px: Vec<[u8; 3]> = pm
                .pixels()
                .iter()
                .map(|p| [p.red(), p.green(), p.blue()])
                .collect();
            (s, px)
        };
        let yellow = Color::rgb8(255, 230, 0);
        let blue = Color::rgb8(0, 0, 200);
        let (s, px) = picture(Some(yellow), Fill::Solid(blue));
        assert_eq!(px, vec![[255, 230, 0], [0, 0, 200]]);
        assert!(s.stroke.is_none() && matches!(s.fill, Fill::None));
        // The outline colour alone: the paper stays white.
        let (_, px) = picture(Some(yellow), Fill::None);
        assert_eq!(px, vec![[255, 230, 0], [255, 255, 255]]);
        let (s, px) = picture(None, Fill::None);
        assert_eq!(px, vec![[0, 0, 0], [255, 255, 255]]);
        assert!(s.stroke.is_none());
    }

    /// #5164: a 1-bit picture placed many times in the same colours is
    /// coloured once, every placing sharing the result; placings that keep
    /// the picture's own colours share the picture itself.
    #[test]
    fn a_one_bit_picture_placed_again_is_coloured_once() {
        let png: tracedraw_core::SharedBytes =
            encode_png(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255]).into();
        let mut done = HashMap::new();
        let place = |done: &mut MonoColoured, ink: Option<Color>| {
            let mut s = Shape::new(
                tracedraw_core::ShapeId(1),
                ShapeKind::Bitmap {
                    rect: Rect::new(0.0, 0.0, 2.0, 1.0),
                    width_px: 2,
                    height_px: 1,
                    png: png.clone(),
                    fx: None,
                },
            );
            s.stroke = ink.map(|c| tracedraw_core::Stroke {
                color: c,
                ..Default::default()
            });
            colour_mono_bitmap(&mut s, [[0, 0, 0], [255, 255, 255]], done);
            let ShapeKind::Bitmap { png, .. } = s.kind else {
                panic!("not a picture")
            };
            png
        };
        let red = Some(Color::rgb8(200, 0, 0));
        let (a, b) = (place(&mut done, red), place(&mut done, red));
        assert!(tracedraw_core::SharedBytes::ptr_eq(&a, &b), "coloured once");
        assert!(!tracedraw_core::SharedBytes::ptr_eq(&a, &png));
        assert_eq!(done.len(), 1);
        let plain = place(&mut done, None);
        assert!(tracedraw_core::SharedBytes::ptr_eq(&plain, &png), "left as it is");
        let black = place(&mut done, Some(Color::rgb8(0, 0, 0)));
        assert!(tracedraw_core::SharedBytes::ptr_eq(&black, &png));
    }

    /// The indent record of #2669: left 1.5 mm, first line 1 mm from the
    /// frame, right 0. The first line starts at 1 mm (left + first-line
    /// indent in TraceDraw's layout), not 2.5 mm, and a first line at the
    /// left indent (the usual block indent) is no extra indent.
    #[test]
    fn the_first_line_indent_counts_from_the_frame() {
        const MM_PT: f64 = 72.0 / 25.4;
        let mut st = text::RunStyle {
            indent_pt: Some((1.5 * MM_PT, 1.0 * MM_PT, 0.0)),
            ..Default::default()
        };
        let p = paragraph_spacing(&st, &ParagraphStyle::default());
        assert!((p.left_indent - 1.5).abs() < 1e-9, "{p:?}");
        assert!((p.first_line_indent + 0.5).abs() < 1e-9, "{p:?}");
        assert!((p.left_indent + p.first_line_indent - 1.0).abs() < 1e-9);
        assert_eq!(p.right_indent, 0.0);
        st.indent_pt = Some((5.0 * MM_PT, 5.0 * MM_PT, 0.0));
        let p = paragraph_spacing(&st, &ParagraphStyle::default());
        assert!(p.first_line_indent.abs() < 1e-9, "{p:?}");
        assert!((p.left_indent - 5.0).abs() < 1e-9);
        st.indent_pt = Some((0.0, 3.0 * MM_PT, 0.0));
        let p = paragraph_spacing(&st, &ParagraphStyle::default());
        assert!((p.first_line_indent - 3.0).abs() < 1e-9, "{p:?}");
        // The first line hangs by the face's Windows ascent (#5143).
        assert!(p.first_line_win_ascent);
    }

    /// A paragraph's automatic hyphenation (`autoHyphenate` of the style
    /// string's paragraph) was not read, so hyphenated text opened with
    /// hyphenation off (#4685).
    #[test]
    fn hyphenation_comes_from_the_style_string() {
        let on = text::parse_style_string(r#"{"paragraph":{"autoHyphenate":"1","justify":"1"}}"#);
        assert!(paragraph_spacing(&on, &ParagraphStyle::default()).hyphenate);
        let off = text::parse_style_string(r#"{"paragraph":{"autoHyphenate":"0"}}"#);
        let base = ParagraphStyle {
            hyphenate: true,
            ..Default::default()
        };
        assert!(!paragraph_spacing(&off, &base).hyphenate);
        let unset = text::parse_style_string(r#"{"paragraph":{"justify":"1"}}"#);
        assert!(paragraph_spacing(&unset, &base).hyphenate);
        // A paragraph's own string over its object's keeps the object's
        // setting when it gives none.
        assert_eq!(unset.over(&on).hyphenate, Some(true));
    }

    #[test]
    fn paragraph_spacing_before_and_after_come_from_the_style_string() {
        let st = text::parse_style_string(
            r#"{"character":{"latin":{"size":"304800"}},"paragraph":{"beforeParaSpacing":"2000000","afterParaSpacing":"500000","spacingMethod":"0","interLineSpacing":"1200000"}}"#,
        );
        assert_eq!(st.para_before, Some(2.0));
        assert_eq!(st.para_after, Some(0.5));
        let p = paragraph_spacing(&st, &ParagraphStyle::default());
        let line_mm = st.size_pt.unwrap_or(12.0) * 25.4 / 72.0 * 1.15;
        assert!((p.space_before - line_mm).abs() < 1e-9, "{p:?}");
        // The space after is less than the space before: no more room
        // (#4162).
        assert_eq!(p.space_after, 0.0, "{p:?}");
        // Kept in percent of the character height too (#2613).
        assert_eq!(
            (p.space_before_pct, p.space_after_pct),
            (Some(200.0), Some(0.0))
        );
        assert!((p.leading_pct - 120.0).abs() < 1e-9);
        // A space after past the space before adds what goes past it;
        // the same space before and after adds none (#4162).
        let more = text::parse_style_string(
            r#"{"paragraph":{"beforeParaSpacing":"1500000","afterParaSpacing":"2000000"}}"#,
        );
        let p = paragraph_spacing(&more, &ParagraphStyle::default());
        assert!((p.space_after_pct.unwrap() - 50.0).abs() < 1e-9, "{p:?}");
        let same = text::parse_style_string(
            r#"{"paragraph":{"beforeParaSpacing":"1500000","afterParaSpacing":"1500000"}}"#,
        );
        let p = paragraph_spacing(&same, &ParagraphStyle::default());
        assert_eq!(p.space_after_pct, Some(0.0), "{p:?}");
        assert!((p.space_before_pct.unwrap() - 150.0).abs() < 1e-9, "{p:?}");
        // The defaults files hold: no extra room.
        let d = text::parse_style_string(
            r#"{"paragraph":{"beforeParaSpacing":"1000000","afterParaSpacing":"0"}}"#,
        );
        let p = paragraph_spacing(&d, &ParagraphStyle::default());
        assert_eq!((p.space_before, p.space_after), (0.0, 0.0));
        // An unknown unit is not read.
        let other = text::parse_style_string(
            r#"{"paragraph":{"beforeParaSpacing":"2000000","spacingMethod":"7"}}"#,
        );
        assert_eq!(
            paragraph_spacing(&other, &ParagraphStyle::default()).space_before,
            0.0
        );
    }

    /// #6663: a menu's paragraph in points, 5.07 mm before it and 100 mm
    /// between its lines (its one line): it sits 5.07 mm below the
    /// paragraph before, the line spacing parting only its own lines. The
    /// space before was floored at the line spacing, so the paragraph
    /// dropped 100 mm and the rest of the text left its frame.
    #[test]
    fn space_before_less_than_the_line_spacing_in_points_is_the_distance() {
        let st = text::parse_style_string(
            r#"{"character":{"latin":{"size":"42333"}},"paragraph":{"afterParaSpacing":"2578","beforeParaSpacing":"50667","interLineSpacing":"1001984","spacingMethod":"1"}}"#,
        );
        let p = paragraph_spacing(&st, &ParagraphStyle::default());
        let size_mm = st.size_pt.expect("size") * 25.4 / 72.0;
        let step = p.line_step(size_mm * 1.15, size_mm);
        assert!((step - 100.1984).abs() < 1e-6, "{p:?}");
        let first = step + p.space_before_mm(size_mm * 1.15);
        assert!((first - 5.0667).abs() < 1e-6, "{first} {p:?}");
    }

    /// #2370: a drink menu saved by CorelDRAW 27 with its spacing in
    /// points (`spacingMethod` 1): 10.3 point text, lines 35277 apart
    /// (3.5277 mm, 10 points), 62603 before a paragraph and 2118 after.
    /// Read as factors of the character height, the lines were 0.035 of
    /// a line apart (the 10 % floor) and every line of the menu was drawn
    /// on the one before.
    #[test]
    fn spacing_given_in_points_is_a_distance() {
        let st = text::parse_style_string(
            r#"{"character":{"latin":{"size":"36334"}},"paragraph":{"afterParaSpacing":"2118","beforeParaSpacing":"62603","interLineSpacing":"35277","spacingMethod":"1"}}"#,
        );
        let p = paragraph_spacing(&st, &ParagraphStyle::default());
        let size_mm = st.size_pt.expect("size") * 25.4 / 72.0;
        // Points stay points, whatever the face's own line height
        // (#2676: a tall face set the lines further apart than the file).
        assert_eq!(p.leading_unit, LeadingUnit::Points);
        for line_height in [size_mm * 1.15, size_mm * 1.41] {
            let baseline = p.line_step(line_height, size_mm);
            assert!((baseline - 3.5277).abs() < 1e-6, "{p:?}");
        }
        assert!((p.space_before - (6.2603 - 3.5277)).abs() < 1e-6, "{p:?}");
        assert!((p.space_after - 0.2118).abs() < 1e-6, "{p:?}");
        // In the point size: 1.2 times the size between baselines.
        let pt = text::parse_style_string(
            r#"{"character":{"latin":{"size":"304800"}},"paragraph":{"interLineSpacing":"1200000","spacingMethod":"2"}}"#,
        );
        let p = paragraph_spacing(&pt, &ParagraphStyle::default());
        let size_mm = pt.size_pt.expect("size") * 25.4 / 72.0;
        assert_eq!(p.leading_unit, LeadingUnit::PercentPointSize);
        for line_height in [size_mm * 1.15, size_mm * 1.41] {
            let baseline = p.line_step(line_height, size_mm);
            assert!((baseline - 1.2 * size_mm).abs() < 1e-6, "{p:?}");
        }
    }
    use tracedraw_core::geometry::Shape as _;

    #[test]
    fn continuity_bits_give_the_node_types_the_handles_do_not() {
        use tracedraw_core::nodes::NodeType;
        let pts = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(20.0, 10.0),
            Point::new(30.0, 0.0),
            Point::new(40.0, -10.0),
            Point::new(50.0, -10.0),
            Point::new(60.0, 0.0),
            Point::new(70.0, 0.0),
        ];
        // move, control, control, curve end (cusp bits on aligned handles),
        // control, control, curve end (cusp bits before a line, matching the
        // handles), line (bits 3: unknown, ignored).
        let types = [0x00, 0xC0, 0xC0, 0x80, 0xC0, 0xC0, 0x80, 0x70];
        let (path, _) = build_path(&pts, &types);
        let got = file_node_types(&path, &pts, &types);
        assert_eq!(got, [(1, NodeType::Cusp)].into());
        // Truncated or mismatched lists never panic.
        let _ = file_node_types(&path, &pts[..3], &types[..2]);
        let _ = file_node_types(&BezPath::new(), &pts, &types);
    }

    // Byte-building helpers: RIFF chunks and typical payloads.

    pub(crate) fn chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut v = id.to_vec();
        v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        v.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            v.push(0);
        }
        v
    }

    pub(crate) fn list(lt: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut payload = lt.to_vec();
        payload.extend_from_slice(body);
        chunk(b"LIST", &payload)
    }

    pub(crate) fn riff(form: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut payload = form.to_vec();
        payload.extend_from_slice(body);
        chunk(b"RIFF", &payload)
    }

    pub(crate) fn u16s(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    pub(crate) fn u32s(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    pub(crate) fn i32s(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }
    fn f64s(v: &[f64]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// 12-byte colour record (version 5+): BGR model 5.
    pub(crate) fn color_bgr(r: u8, g: u8, b: u8) -> Vec<u8> {
        let mut v = u16s(&[5, 0]);
        v.extend_from_slice(&[0xaa; 4]); // unknown bytes must be skipped
        v.extend_from_slice(&[b, g, r, 0]);
        v
    }

    fn color_cmyk_pct(c: u8, m: u8, y: u8, k: u8) -> Vec<u8> {
        let mut v = u16s(&[2, 0]);
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(&[c, m, y, k]);
        v
    }

    /// A `loda` payload (32-bit header) with the given object type and
    /// arguments (type, body). Types are written reversed, as in files.
    pub(crate) fn loda(kind: u32, args: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let header = 20usize;
        let mut bodies = Vec::new();
        let mut offsets = Vec::new();
        for (_, b) in args {
            offsets.push((header + bodies.len()) as u32);
            bodies.extend_from_slice(b);
            while bodies.len() % 4 != 0 {
                bodies.push(0);
            }
        }
        let start_args = header + bodies.len();
        offsets.push(start_args as u32);
        let start_types = start_args + offsets.len() * 4;
        let len = start_types + args.len() * 4;
        let mut out = u32s(&[
            len as u32,
            args.len() as u32,
            start_args as u32,
            start_types as u32,
            kind,
        ]);
        out.extend_from_slice(&bodies);
        out.extend_from_slice(&u32s(&offsets));
        let types: Vec<u32> = args.iter().rev().map(|(t, _)| *t).collect();
        out.extend_from_slice(&u32s(&types));
        assert_eq!(out.len(), len);
        out
    }

    /// Same, with the 16-bit header of versions before 6.
    fn loda16(kind: u16, args: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let header = 10usize;
        let mut bodies = Vec::new();
        let mut offsets = Vec::new();
        for (_, b) in args {
            offsets.push((header + bodies.len()) as u16);
            bodies.extend_from_slice(b);
            while bodies.len() % 2 != 0 {
                bodies.push(0);
            }
        }
        let start_args = header + bodies.len();
        offsets.push(start_args as u16);
        let start_types = start_args + offsets.len() * 2;
        let len = start_types + args.len() * 2;
        let mut out = u16s(&[
            len as u16,
            args.len() as u16,
            start_args as u16,
            start_types as u16,
            kind,
        ]);
        out.extend_from_slice(&bodies);
        out.extend_from_slice(&u16s(&offsets));
        let types: Vec<u16> = args.iter().rev().map(|(t, _)| *t).collect();
        out.extend_from_slice(&u16s(&types));
        out
    }

    /// A `trfd` payload with one matrix record, for the given version.
    fn trfd(v: u16, m: [f64; 6]) -> Vec<u8> {
        let mut rec = Vec::new();
        if v >= 13 {
            rec.extend_from_slice(&[0; 8]);
        }
        rec.extend_from_slice(&8u16.to_le_bytes());
        if v >= 6 {
            rec.extend_from_slice(&[0; 6]);
        }
        rec.extend_from_slice(&f64s(&m));
        // header (12) + offsets table (4) + record
        let mut out = u32s(&[0, 1, 12, 16]);
        out.extend_from_slice(&rec);
        out
    }

    pub(crate) fn mcfg(v: u16, w: i32, h: i32) -> Vec<u8> {
        let pad = if v >= 13 {
            12
        } else if v >= 9 {
            4
        } else if v == 6 {
            28
        } else {
            0
        };
        let mut out = vec![0u8; pad];
        out.extend_from_slice(&i32s(&[w, h]));
        out
    }

    fn parse(file: &[u8], v: u16) -> (Document, ParseReport) {
        let tree = crate::riff::parse(file).expect("riff");
        parse_document(&tree, file, Version(v))
    }

    fn first_shape(doc: &Document) -> &Shape {
        doc.pages
            .iter()
            .flat_map(|p| &p.layers)
            .flat_map(|l| &l.shapes)
            .next()
            .expect("one shape")
    }

    #[test]
    fn path_builder_handles_moves_lines_and_curves() {
        let pts = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(12.0, 5.0),
            Point::new(8.0, 10.0),
            Point::new(0.0, 10.0),
            Point::new(0.0, 0.0),
        ];
        // move (closed subpath flag), line, control, control, curve end,
        // closing line back to the start.
        let types = [0x08, 0x40, 0xC0, 0xC0, 0x80, 0x48];
        let (p, closed) = build_path(&pts, &types);
        assert!(closed);
        assert_eq!(p.elements().len(), 4); // move, line, curve, close
        let b = p.bounding_box();
        assert!(b.x1 >= 10.0 && b.y1 >= 10.0);
    }

    #[test]
    fn unit_conversion() {
        assert!((254000.0 * UNIT_MM - 25.4).abs() < 1e-9);
        assert!((1000.0 * UNIT16_MM - 25.4).abs() < 1e-9);
    }

    #[test]
    fn color_record_skips_four_unknown_bytes() {
        let tree = crate::riff::parse(&riff(b"CDR9", &[])).unwrap();
        let main = riff(b"CDR9", &[]);
        let mut ctx = Ctx::new(&main, &tree, 9);
        let bytes = color_bgr(255, 128, 0);
        let mut r = Reader::new(&bytes, false);
        assert_eq!(ctx.read_color(&mut r), Some(Color::rgb8(255, 128, 0)));
        assert_eq!(r.pos, 12);
        // Model 0x11 is CMYK in 0..255, model 0x15 is BGR with a tint byte.
        let mut c17 = u16s(&[0x11, 0]);
        c17.extend_from_slice(&[0; 4]);
        c17.extend_from_slice(&[255, 0, 0, 0]);
        assert_eq!(
            ctx.read_color(&mut Reader::new(&c17, false)),
            Some(Color::cmyk8(255, 0, 0, 0))
        );
        let mut c21 = u16s(&[0x15, 0]);
        c21.extend_from_slice(&[0; 4]);
        c21.extend_from_slice(&[0, 0, 200, 50]);
        assert_eq!(
            ctx.read_color(&mut Reader::new(&c21, false)),
            Some(Color::rgb8(200, 0, 0))
        );
        // Model 0x19 is a library colour like models 1 and 0x0e: its
        // number and tint, the ink taking its look from the preview.
        let mut c19 = u16s(&[0x19, 7]);
        c19.extend_from_slice(&[0; 4]);
        c19.extend_from_slice(&[0x1b, 0, 100, 0]);
        assert_eq!(
            ctx.read_color(&mut Reader::new(&c19, false)),
            Some(crate::spot::library_color(7, 27, 100))
        );
        assert!(ctx.library_inks.contains(&(7, 27)));
        assert!(ctx.report.warnings.is_empty(), "{:?}", ctx.report.warnings);
    }

    /// A version 27 fill of a named spot ink (model 0x15, then its Lab
    /// colour and its name) is that ink at its tint, not its stand-in's
    /// RGB (#6737).
    #[test]
    fn a_fill_naming_its_spot_ink_comes_in_as_that_ink() {
        let tree = crate::riff::parse(&riff(b"CDR9", &[])).unwrap();
        let main = riff(b"CDR9", &[]);
        let mut ctx = Ctx::new(&main, &tree, 27);
        let record = |tag: u8, payload: &[u8]| {
            let mut v = vec![tag];
            v.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            v.extend_from_slice(payload);
            v
        };
        let colour = |model: u16, value: [u8; 4]| {
            let mut v = u16s(&[model, 5]);
            v.extend_from_slice(&[0; 4]);
            v.extend_from_slice(&value);
            v
        };
        let name = |n: &str| {
            let units: Vec<u16> = n.encode_utf16().chain([0]).collect();
            let mut v = (units.len() as u32).to_le_bytes().to_vec();
            v.extend(units.iter().flat_map(|u| u.to_le_bytes()));
            v
        };
        let body = |n: &str, tint: u8| {
            let mut b = u32s(&[1300, 0]);
            b.extend(record(0x01, &colour(0x15, [0x15, 0x16, 0xe7, tint])));
            b.extend(record(0x06, &colour(0x12, [0x7f, 0xc5, 0xb7, 0])));
            b.extend(record(0x03, &name(n)));
            b.push(0);
            b
        };
        let (full, half) = (body("PANTONE 485 C", 100), body("PANTONE 485 C", 50));
        let full = ctx.read_solid_fill(&full);
        let half = ctx.read_solid_fill(&half);
        let Some(Fill::Solid(Color::Spot { ink, tint, .. })) = full else {
            panic!("{full:?}");
        };
        assert_eq!((ink, tint), (1, 1.0));
        assert!(matches!(half, Some(Fill::Solid(Color::Spot { ink: 1, tint, .. })) if tint == 0.5));
        assert_eq!(ctx.named_spots.len(), 1);
        assert_eq!(ctx.named_spots[0].0, "PANTONE 485 C");
        // Without a name it stays the colour it shows.
        let mut plain = u32s(&[1300, 0]);
        plain.extend(record(0x01, &colour(0x15, [0x15, 0x16, 0xe7, 100])));
        plain.push(0);
        let plain = ctx.read_solid_fill(&plain);
        assert_eq!(plain, Some(Fill::Solid(Color::rgb8(0xe7, 0x16, 0x15))));
    }

    #[test]
    fn solid_fill_before_version_13_has_two_unknown_bytes_before_the_colour() {
        let mut fild = u32s(&[7]);
        fild.extend_from_slice(&u16s(&[1, 0x1234]));
        fild.extend_from_slice(&color_cmyk_pct(0, 100, 100, 0));
        let obj = list(
            b"obj ",
            &[chunk(
                b"loda",
                &loda(
                    OBJ_RECT,
                    &[
                        (ARG_COORDS, i32s(&[254000, 127000, 0])),
                        (ARG_FILL, u32s(&[7])),
                    ],
                ),
            )]
            .concat(),
        );
        let body = [
            chunk(b"fild", &fild),
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert_eq!(s.fill, Fill::Solid(Color::cmyk_pct(0.0, 100.0, 100.0, 0.0)));
        match &s.kind {
            ShapeKind::Rect { rect, radius, .. } => {
                assert!((rect.width() - 25.4).abs() < 1e-9);
                assert!((rect.height() - 12.7).abs() < 1e-9);
                assert_eq!(*radius, 0.0);
            }
            other => panic!("{other:?}"),
        }
        // Page is 254 mm square; the rectangle sits at the centre.
        let p = s.transform * Point::ZERO;
        assert!((p.x - 127.0).abs() < 1e-9 && (p.y - 127.0).abs() < 1e-9);
    }

    /// The program's own Object Data (#5302): the fields of `LIST udaf`
    /// and each object's values in `LIST udte`, found by the static id its
    /// `udid` shares with the object's `usdn`; money shows as money.
    #[test]
    fn object_data_of_the_file_goes_to_its_object() {
        fn wide(s: &str) -> Vec<u8> {
            s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
        }
        let field = |id: u32, name: &str, format: &str| {
            let mut d = vec![0u8; 30];
            d[..4].copy_from_slice(&id.to_le_bytes());
            d.extend(wide(name));
            d.extend(wide(format));
            d.extend(wide("None"));
            chunk(b"udfe", &d)
        };
        let text = |id: u32, v: &str| {
            let mut d = id.to_le_bytes().to_vec();
            d.extend([2, 0]);
            d.extend(wide(v));
            d.push(0);
            chunk(b"udta", &d)
        };
        let number = |id: u32, v: f64| {
            let mut d = id.to_le_bytes().to_vec();
            d.extend([0; 8]);
            d.extend(v.to_le_bytes());
            chunk(b"udtd", &d)
        };
        let fields = list(
            b"udaf",
            &[
                field(1, "Name", "General"),
                field(2, "Cost", r##"$"$"#,##0.00"##),
                field(3, "Quantity", "0"),
                field(4, "CDRStaticID", "General"),
            ]
            .concat(),
        );
        let entry = list(
            b"udte",
            &[
                text(1, "KEYHOLE SLOTS"),
                number(2, 2.5),
                number(3, 2.0),
                chunk(b"udid", &u32s(&[42])),
            ]
            .concat(),
        );
        let obj = list(
            b"obj ",
            &[
                chunk(b"usdn", &u32s(&[42])),
                chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[254000, 127000, 0]))])),
            ]
            .concat(),
        );
        let body = [
            chunk(b"vrsn", &u16s(&[900])),
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"doc ", &[fields, list(b"udat", &entry)].concat()),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = crate::open_bytes(&riff(b"CDR9", &body), "t").expect("opens");
        let s = &doc.pages[0].layers[0].shapes[0];
        assert_eq!(
            s.data,
            vec![
                ("Name".to_string(), "KEYHOLE SLOTS".to_string()),
                ("Cost".to_string(), "2.5".to_string()),
                ("Quantity".to_string(), "2".to_string()),
            ]
        );
        assert_eq!(s.name.as_deref(), Some("KEYHOLE SLOTS"));
        let cost = doc.metadata.data_formats.iter().find(|f| f.field == "Cost").expect("cost");
        assert_eq!(cost.kind, tracedraw_core::data_format::DataKind::Currency);
        assert_eq!((cost.symbol.as_str(), cost.decimals), ("$", 2));
        assert!(!rep.unknown.lines().iter().any(|l| l.contains("udta")), "{:?}", rep.unknown.lines());
    }

    /// What the reader does not interpret is kept by object and listed in
    /// the report: here an `obbx` chunk and an argument of type 12010 of
    /// the object numbered 42 in its `usdn`, and a `sumi` chunk of the
    /// document; what it reads (the coordinates, the `mcfg`) is not.
    #[test]
    fn unknown_records_are_kept_by_object_and_counted() {
        let obj = list(
            b"obj ",
            &[
                chunk(b"usdn", &u32s(&[42])),
                chunk(
                    b"loda",
                    &loda(
                        OBJ_RECT,
                        &[
                            (ARG_COORDS, i32s(&[254000, 127000, 0])),
                            (12010, vec![8, 9, 10, 11]),
                        ],
                    ),
                ),
                chunk(b"obbx", &i32s(&[0; 8])),
            ]
            .concat(),
        );
        let body = [
            chunk(b"vrsn", &u16s(&[900])),
            chunk(b"sumi", &[3; 10]),
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep, kept) =
            crate::open_bytes_keeping(&riff(b"CDR9", &body), "t").expect("opens");
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert_eq!(doc.pages.len(), 1);
        assert_eq!(
            rep.unknown.lines(),
            [
                "chunk obbx: 1 record(s), 32 bytes",
                "chunk sumi: 1 record(s), 10 bytes",
                "argument 12010: 1 record(s), 4 bytes"
            ]
        );
        use tracedraw_cdr_format::raw::{Key, Owner};
        let of_object = &kept.records[&Owner::Object(42)];
        assert_eq!(of_object.len(), 2);
        assert_eq!(of_object[0].key, Key::Arg(12010));
        assert_eq!(kept.bytes(&of_object[0]), &[8, 9, 10, 11]);
        assert_eq!(of_object[1].key, Key::Chunk(*b"obbx"));
        assert_eq!(kept.path_of(&of_object[1]), "CDR9/page/layr/obj ");
        let of_document = &kept.records[&Owner::Document];
        assert_eq!(of_document.len(), 1);
        assert_eq!(kept.bytes(&of_document[0]), &[3; 10]);
        // Without the table, the same document and report.
        let (_, plain) = crate::open_bytes(&riff(b"CDR9", &body), "t").expect("opens");
        assert_eq!(plain.unknown, rep.unknown);
    }

    /// A mesh fill object (type 0x20, a version 11 file, #896): a curve
    /// whose fill is the grid of argument 19150, its outline the mesh's
    /// edge, not the coordinates' stale curve.
    #[test]
    fn mesh_fill_objects_are_read_with_their_grid() {
        let unit = 100_000; // 10 mm
                            // A line through nodes (row, col) at (col, row) * 10 mm.
        let line = |nodes: &[(i32, i32)], column: bool| -> Vec<u8> {
            let mut v = u32s(&[100, nodes.len() as u32]);
            for (r, c) in nodes {
                v.extend_from_slice(&i32s(&[c * unit, r * unit]));
            }
            v.push(0x04);
            v.extend(std::iter::repeat_n(0x44, nodes.len() - 1));
            for (r, c) in nodes {
                v.extend_from_slice(&i32s(&[*r, *c]));
            }
            let n = (nodes.len() - 1).max(1) as f64;
            v.extend_from_slice(&f64s(
                &(0..nodes.len()).map(|i| i as f64 / n).collect::<Vec<_>>(),
            ));
            v.extend_from_slice(&f64s(&[0.0]));
            v.extend_from_slice(&u32s(&[u32::from(column)]));
            v
        };
        // The second column line runs back from (1, 1) to (0, 1) and
        // bends: two control points between its nodes.
        let curved = |v: &mut Vec<u8>| {
            v.extend_from_slice(&u32s(&[100, 4]));
            v.extend_from_slice(&i32s(&[unit, unit, 2 * unit, 7 * unit / 10]));
            v.extend_from_slice(&i32s(&[2 * unit, 3 * unit / 10, unit, 0]));
            v.extend_from_slice(&[0x04, 0xc0, 0xc0, 0x84]);
            v.extend_from_slice(&i32s(&[1, 1, -1, -1, -1, -1, 0, 1]));
            v.extend_from_slice(&f64s(&[0.0, -1.0, -1.0, 1.0, 1.0]));
            v.extend_from_slice(&u32s(&[1]));
        };
        let mut body = u32s(&[100, 2, 2]);
        body.extend(line(&[(0, 0), (1, 0)], true));
        curved(&mut body);
        body.extend(line(&[(0, 0), (0, 1)], false));
        body.extend(line(&[(1, 0), (1, 1)], false));
        body.extend(f64s(&[1.0, 0.0, 0.0, 0.0, 1.0, 0.0]));
        body.extend(u32s(&[100, 2, 2]));
        // Column by column: (0, 0), (1, 0), (0, 1), (1, 1).
        for (r, g, b) in [(255, 0, 0), (0, 0, 255), (0, 255, 0), (255, 255, 255)] {
            body.extend(color_bgr(r, g, b));
        }
        // #1238: a record marked 150 (a version 27 file) holds each
        // colour in a sized record and 12 bytes after the last.
        let sized = |colours: usize, size: u32| {
            let lines = body.len() - 4 * 12 - 12;
            let mut b = u32s(&[150]);
            b.extend_from_slice(&body[4..lines]);
            b.extend(u32s(&[150, 2, 2]));
            for (r, g, bl) in [(255, 0, 0), (0, 0, 255), (0, 255, 0), (255, 255, 255)]
                .into_iter()
                .take(colours)
            {
                let mut rec = vec![1u8];
                rec.extend(u32s(&[12]));
                rec.extend(color_bgr(r, g, bl));
                rec.push(7);
                rec.extend(u32s(&[16]));
                rec.resize(43, 0);
                b.extend(u32s(&[size]));
                b.extend(rec);
            }
            b.extend(u32s(&[1, 9, 5]));
            let mut mesh = u32s(&[b.len() as u32 + 4]);
            mesh.extend(b);
            mesh
        };
        let (mesh_150, mesh_150_short, mesh_150_wide) =
            (sized(4, 43), sized(3, 43), sized(4, u32::MAX));
        let mut mesh = u32s(&[body.len() as u32 + 4]);
        mesh.extend(body);
        // The coordinates' curve: a triangle far from the mesh.
        let mut coords = u32s(&[3]);
        coords.extend(i32s(&[
            5 * unit,
            5 * unit,
            6 * unit,
            5 * unit,
            5 * unit,
            6 * unit,
        ]));
        coords.extend([0x04, 0x44, 0x4c]);
        let obj = |mesh: Vec<u8>| {
            list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(OBJ_MESH, &[(ARG_MESH, mesh), (ARG_COORDS, coords.clone())]),
                ),
            )
        };
        let doc_of = |obj: Vec<u8>| {
            let body = [
                chunk(b"mcfg", &mcfg(11, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            parse(&riff(b"CDRB", &body), 11)
        };
        let (doc, rep) = doc_of(obj(mesh.clone()));
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert_eq!(rep.skipped_objects, 0);
        let s = first_shape(&doc);
        let Fill::Mesh(m) = &s.fill else {
            panic!("{:?} {:?}", s.fill, rep.warnings)
        };
        assert_eq!((m.rows, m.cols), (1, 1));
        let at = |r, c| m.node(r, c).map(|n| (n.pos, n.color));
        assert_eq!(
            at(0, 0),
            Some((Point::new(0.0, 0.0), Color::rgb8(255, 0, 0)))
        );
        assert_eq!(
            at(0, 1),
            Some((Point::new(10.0, 0.0), Color::rgb8(0, 255, 0)))
        );
        assert_eq!(
            at(1, 0),
            Some((Point::new(0.0, 10.0), Color::rgb8(0, 0, 255)))
        );
        assert_eq!(
            at(1, 1),
            Some((Point::new(10.0, 10.0), Color::rgb8(255, 255, 255)))
        );
        // The curved column line's control points are the handles of
        // its nodes towards each other; the straight lines leave the
        // other handles a third of the way to the neighbours.
        use tracedraw_core::MeshHandle;
        let n01 = m.node(0, 1).unwrap();
        let n11 = m.node(1, 1).unwrap();
        let near = |p: Point, q: Point| (p - q).hypot() < 1e-6;
        assert!(near(
            n11.handle(MeshHandle::Up, n01.pos),
            Point::new(20.0, 7.0)
        ));
        assert!(near(
            n01.handle(MeshHandle::Down, n11.pos),
            Point::new(20.0, 3.0)
        ));
        assert!(near(
            n01.handle(MeshHandle::Left, Point::new(0.0, 0.0)),
            Point::new(10.0 - 10.0 / 3.0, 0.0)
        ));
        assert!(m.node(0, 0).unwrap().handles.is_none());
        assert!(m.is_curved());
        // The outline is the mesh's edge, round the square, bulging with
        // the curved line.
        let ShapeKind::Path { path, closed } = &s.kind else {
            panic!("{:?}", s.kind)
        };
        assert!(closed);
        let b = path.bounding_box();
        assert!(b.x0.abs() < 1e-9 && (b.x1 - 17.5).abs() < 1e-6, "{b:?}");
        assert!(b.y0.abs() < 1e-9 && (b.y1 - 10.0).abs() < 1e-9, "{b:?}");
        // A mesh cut short keeps the curve, with a warning.
        let (doc, rep) = doc_of(obj(mesh[..mesh.len() - 20].to_vec()));
        assert_eq!(rep.shapes, 1);
        assert!(rep.warnings.iter().any(|w| w.contains("mesh")));
        assert!(!matches!(first_shape(&doc).fill, Fill::Mesh(_)));
        // Every shorter cut opens without a panic.
        for cut in 0..mesh.len() {
            let _ = doc_of(obj(mesh[..cut].to_vec()));
        }
        // The record marked 150 gives the same colours.
        let (doc, rep) = doc_of(obj(mesh_150.clone()));
        let Fill::Mesh(m150) = &first_shape(&doc).fill else {
            panic!("{:?}", rep.warnings)
        };
        for (r, c) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            assert_eq!(m150.node(r, c).map(|n| n.color), at(r, c).map(|n| n.1));
        }
        // One colour short, or a colour sized past the record: the curve
        // with a warning, and no cut panics.
        for bad in [mesh_150_short, mesh_150_wide] {
            let (doc, rep) = doc_of(obj(bad));
            assert!(rep.warnings.iter().any(|w| w.contains("mesh")));
            assert!(!matches!(first_shape(&doc).fill, Fill::Mesh(_)));
        }
        for cut in 0..mesh_150.len() {
            let _ = doc_of(obj(mesh_150[..cut].to_vec()));
        }
    }

    #[test]
    fn solid_fill_version_13_uses_a_property_list() {
        // id, since (1300), body length, type 1, since, properties length,
        // property 7 (palette guid, 16 bytes), property 1 (colour), end.
        let mut props = vec![0x07u8];
        props.extend_from_slice(&16u32.to_le_bytes());
        props.extend_from_slice(&[0xee; 16]);
        props.push(0x01);
        props.extend_from_slice(&12u32.to_le_bytes());
        props.extend_from_slice(&color_bgr(10, 20, 30));
        props.push(0x00);
        let mut solid = u32s(&[1300, props.len() as u32]);
        solid.extend_from_slice(&props);
        let mut fild = u32s(&[3, 1300, (solid.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[1]));
        fild.extend_from_slice(&solid);
        fild.extend_from_slice(&[0; 8]); // trailing zeros seen in files
        let tree = crate::riff::parse(&riff(b"CDRD", &chunk(b"fild", &fild))).unwrap();
        let main = riff(b"CDRD", &chunk(b"fild", &fild));
        let (_, rep) = {
            let (d, r) = parse_document(&tree, &main, Version(13));
            (d, r)
        };
        assert!(
            rep.warnings.iter().all(|w| !w.contains("fill")),
            "{:?}",
            rep.warnings
        );
        // Re-run to inspect the fill table directly.
        let mut ctx = Ctx::new(&main, &tree, 13);
        let c = tree.root.find(b"fild").unwrap();
        ctx.read_fill(c);
        assert_eq!(ctx.fills[&3].fill, Fill::Solid(Color::rgb8(10, 20, 30)));
    }

    #[test]
    fn vector_pattern_fills_tile_a_part_of_their_cmx_drawing() {
        use crate::cmx::tests as cmx;
        // A 100 mm square CMX page with a 20 x 10 mm rectangle at its
        // centre; the tile is the 40 mm square around the centre, drawn
        // 20 mm wide and 10 mm high.
        let drawing = cmx::file(&[cmx::page(&[
            cmx::begin_page(1_000_000, 1_000_000),
            cmx::begin_layer("L", None),
            cmx::rect(&cmx::attrs(1, 0), 0, 0, 200_000, 100_000, 0, 0),
            cmx::instr(14, &[]),
            cmx::instr(12, &[]),
            cmx::instr(10, &[]),
        ])]);
        let mut fild = u32s(&[5, 1300, 2 + 8 + 16 + 8 + 36]);
        fild.extend_from_slice(&u16s(&[10]));
        fild.extend_from_slice(&u32s(&[1600, 16]));
        fild.extend_from_slice(&i32s(&[-200_000, 200_000, 200_000, -200_000]));
        fild.extend_from_slice(&u32s(&[1300, 36, 200_000, 100_000, 0, 0]));
        fild.extend_from_slice(&i32s(&[-200_000, 200_000, 200_000, -200_000]));
        fild.extend_from_slice(&u32s(&[12]));
        let main = riff(b"CDRK", &chunk(b"fild", &fild));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 18);
        ctx.vector_patterns.insert(12, &drawing);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        let Fill::Pattern(tracedraw_core::style::Pattern::Vector { shapes, tile, .. }) =
            &ctx.fills[&5].fill
        else {
            panic!("{:?}", ctx.fills[&5].fill)
        };
        assert!((tile.width - 20.0).abs() < 1e-6 && (tile.height - 10.0).abs() < 1e-6);
        // The rectangle, half the tile's width and a quarter of its height
        // after the stretch, sits at the tile's centre.
        let b = shapes[0].bounds();
        assert!(
            (b.width() - 10.0).abs() < 1e-6 && (b.height() - 2.5).abs() < 1e-6,
            "{b:?}"
        );
        assert!(
            (b.center().x - 10.0).abs() < 1e-6 && (b.center().y - 5.0).abs() < 1e-6,
            "{b:?}"
        );
        // No drawing for the id: no fill, with a warning.
        let mut ctx = Ctx::new(&main, &tree, 18);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        assert_eq!(ctx.fills[&5].fill, Fill::None);
        assert!(ctx
            .report
            .warnings
            .iter()
            .any(|w| w.contains("vector pattern")));
    }

    #[test]
    fn fills_skip_the_leading_record_newer_writers_add() {
        // Newer writers put a record of their own (tag 2400, a 16-byte
        // id) before the usual 1300 record, also in files saved for older
        // versions.
        let mut props = vec![0x01u8];
        props.extend_from_slice(&12u32.to_le_bytes());
        props.extend_from_slice(&color_bgr(10, 20, 30));
        props.push(0x00);
        let mut solid = u32s(&[1300, props.len() as u32]);
        solid.extend_from_slice(&props);
        let mut fild = u32s(&[3, 2400, 16]);
        fild.extend_from_slice(&[0xab; 16]);
        fild.extend_from_slice(&u32s(&[1300, (solid.len() + 2) as u32]));
        fild.extend_from_slice(&u16s(&[1]));
        fild.extend_from_slice(&solid);
        let main = riff(b"CDRF", &chunk(b"fild", &fild));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 15);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        assert_eq!(ctx.fills[&3].fill, Fill::Solid(Color::rgb8(10, 20, 30)));
        // Cut anywhere: no panic.
        for cut in 0..fild.len() {
            let main = riff(b"CDRF", &chunk(b"fild", &fild[..cut]));
            if let Ok(tree) = crate::riff::parse(&main) {
                let mut ctx = Ctx::new(&main, &tree, 15);
                if let Some(c) = tree.root.find(b"fild") {
                    ctx.read_fill(c);
                }
            }
        }
    }

    #[test]
    fn fountain_fill_version_12_reads_angle_and_all_stops() {
        // Version 12 (before version 13) layout.
        let mut g = vec![0u8; 2]; // unknown1
        g.push(2); // type: radial
        g.extend_from_slice(&[0; 19]); // unknown2
        g.extend_from_slice(&i32s(&[5])); // edge offset 5 %
        g.extend_from_slice(&i32s(&[45_000_000])); // angle 45 deg
        g.extend_from_slice(&i32s(&[10, -20])); // centre offsets
        g.extend_from_slice(&[0; 2]); // unknown3
        g.extend_from_slice(&u32s(&[0])); // mode
        g.push(50); // mid point
        g.push(0);
        g.extend_from_slice(&u32s(&[3])); // stops
        for (c, pos) in [((255, 0, 0), 0u32), ((0, 255, 0), 50), ((0, 0, 255), 100)] {
            g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
            g.extend_from_slice(&u32s(&[pos]));
        }
        let mut fild = u32s(&[9]);
        fild.extend_from_slice(&u16s(&[2]));
        fild.extend_from_slice(&g);
        let main = riff(b"CDRC", &chunk(b"fild", &fild));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 12);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        match &ctx.fills[&9].fill {
            Fill::Fountain(f) => {
                assert_eq!(f.kind, FountainKind::Radial);
                assert!((f.angle - 45.0).abs() < 1e-9);
                assert_eq!(f.stops.len(), 3);
                assert_eq!(f.stops[1].color, Color::rgb8(0, 255, 0));
                assert!((f.stops[1].pos - 0.5).abs() < 1e-9);
                // The file lists a radial gradient from its edge: red is
                // the outside, blue the centre (ours run from the centre).
                assert_eq!(f.stops[0].color, Color::rgb8(0, 0, 255));
                assert_eq!(f.stops[2].color, Color::rgb8(255, 0, 0));
                assert!(f.stops[0].pos.abs() < 1e-9 && (f.stops[2].pos - 1.0).abs() < 1e-9);
                assert!((f.offset.x - 0.1).abs() < 1e-9 && (f.offset.y + 0.2).abs() < 1e-9);
                assert!((f.edge_pad - 0.05).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn fountain_edge_pad_ignores_stray_bytes_in_its_upper_half() {
        // Version 8 files of #6819 and #6820: the edge pad's 32-bit field
        // holds 0 or 23 in its lower half and stray bytes (98 00, ae 02)
        // in its upper half. Read whole, every radial balloon and cloud
        // got the largest pad, a solid centre and a hard ring.
        let read = |edge: [u8; 4]| {
            let mut g = vec![0u8; 2];
            g.push(2); // radial
            g.extend_from_slice(&[0; 19]);
            g.extend_from_slice(&edge);
            g.extend_from_slice(&i32s(&[90_000_000]));
            g.extend_from_slice(&i32s(&[0, 0]));
            g.extend_from_slice(&[0; 2]);
            g.extend_from_slice(&u32s(&[0]));
            g.push(50);
            g.push(0);
            g.extend_from_slice(&u32s(&[2]));
            for (c, pos) in [((255, 0, 0), 0u32), ((255, 255, 255), 100)] {
                g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
                g.extend_from_slice(&u32s(&[pos]));
            }
            let mut fild = u32s(&[9]);
            fild.extend_from_slice(&u16s(&[2]));
            fild.extend_from_slice(&g);
            let main = riff(b"CDR8", &chunk(b"fild", &fild));
            let tree = crate::riff::parse(&main).unwrap();
            let mut ctx = Ctx::new(&main, &tree, 8);
            ctx.read_fill(tree.root.find(b"fild").unwrap());
            match &ctx.fills[&9].fill {
                Fill::Fountain(f) => f.edge_pad,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(read([0, 0, 0x98, 0]), 0.0);
        assert!((read([0x17, 0, 0xae, 0x02]) - 0.23).abs() < 1e-9);
        // A clean value reads as before, negative ones too.
        assert!((read([0x17, 0, 0, 0]) - 0.23).abs() < 1e-9);
        assert_eq!(read([0xfb, 0xff, 0xff, 0xff]), 0.0);
    }

    #[test]
    fn fountain_fill_version_15_stop_size_is_45_bytes() {
        let v = 15u16;
        let mut g = vec![0u8; 8];
        g.push(1);
        g.extend_from_slice(&[0; 17]);
        g.extend_from_slice(&i16s(&[0])); // edge offset is s2 again from version 13
        g.extend_from_slice(&i32s(&[90_000_000]));
        g.extend_from_slice(&i32s(&[0, 0]));
        g.extend_from_slice(&[0; 2]);
        g.extend_from_slice(&u32s(&[0]));
        g.extend_from_slice(&[50, 0]);
        g.extend_from_slice(&u32s(&[2]));
        g.extend_from_slice(&[0; 3]);
        let stops_start = g.len();
        for (c, pos) in [((0, 0, 0), 0u32), ((255, 255, 255), 100)] {
            g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
            g.extend_from_slice(&[0; 26]);
            g.extend_from_slice(&u32s(&[pos]));
            g.extend_from_slice(&[0; 3]);
        }
        assert_eq!(g.len() - stops_start, 90);
        let mut fild = u32s(&[1, 1300, (g.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[2]));
        fild.extend_from_slice(&g);
        let main = riff(b"CDRF", &chunk(b"fild", &fild));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, v);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        match &ctx.fills[&1].fill {
            Fill::Fountain(f) => {
                assert_eq!(f.kind, FountainKind::Linear);
                assert!((f.angle - 90.0).abs() < 1e-9);
                assert_eq!(f.stops.len(), 2);
                assert_eq!(f.stops[1].color, Color::rgb8(255, 255, 255));
            }
            other => panic!("{other:?}"),
        }
    }

    /// A version 13 fountain fill of type `kind` (24-byte stops): edge
    /// pad in percent, angle in millionths of a degree, mid point in
    /// percent, then `(colour, pos)`.
    fn fountain_fild_v13(
        id: u32,
        kind: u8,
        edge: i16,
        angle: i32,
        mid: u8,
        stops: &[((u8, u8, u8), u32)],
    ) -> Vec<u8> {
        let mut g = vec![0u8; 8];
        g.push(kind);
        g.extend_from_slice(&[0; 17]);
        g.extend_from_slice(&i16s(&[edge]));
        g.extend_from_slice(&i32s(&[angle]));
        g.extend_from_slice(&i32s(&[0, 0]));
        g.extend_from_slice(&[0; 2]);
        g.extend_from_slice(&u32s(&[0x0001_0000]));
        g.extend_from_slice(&[mid, 0]);
        g.extend_from_slice(&u32s(&[stops.len() as u32]));
        g.extend_from_slice(&[0; 3]);
        for (c, pos) in stops {
            g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
            g.extend_from_slice(&[0; 5]);
            g.extend_from_slice(&u32s(&[*pos]));
            g.extend_from_slice(&[0; 3]);
        }
        let mut fild = u32s(&[id, 1300, (g.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[2]));
        fild.extend_from_slice(&g);
        fild
    }

    /// A version 13 file with one square curve (1 inch) filled with
    /// `fild` (id 1) and placed by the file matrix `m` (a, c, e, b, d, f).
    fn fountain_square_v13(fild: Vec<u8>, m: [f64; 6]) -> (Document, ParseReport) {
        fountain_square_v13_with(fild, m, None)
    }

    /// [`fountain_square_v13`], the square holding the fill's two points
    /// `axis` (file units) as its argument 12010.
    fn fountain_square_v13_with(
        fild: Vec<u8>,
        m: [f64; 6],
        axis: Option<[i32; 4]>,
    ) -> (Document, ParseReport) {
        let mut args = Vec::new();
        if let Some(a) = axis {
            let mut body = u32s(&[21]);
            body.extend_from_slice(&u16s(&[1, 0x3939]));
            body.extend_from_slice(&i32s(&a));
            args.push((ARG_FILL_AXIS, body));
        }
        let mut coords = u32s(&[5]);
        coords.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000, 0, 254000, 0, 0]));
        coords.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
        let obj = list(
            b"obj ",
            &[
                chunk(
                    b"loda",
                    &loda(OBJ_CURVE, &{
                        args.push((ARG_COORDS, coords));
                        args.push((ARG_FILL, u32s(&[1])));
                        args
                    }),
                ),
                chunk(b"trfd", &trfd(13, m)),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"fild", &fild),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        parse(&riff(b"CDRD", &body), 13)
    }

    /// #5587: a linear fill runs between the two points its object holds
    /// for it (argument 12010, the object's own space), not round the
    /// middle of the object: the edge pad says only how long the run is.
    /// The reporter's logo showed its colours changing 10.6 mm below the
    /// middle of the letters; read from the angle and the pad alone they
    /// changed in the middle. Points that do not agree with the fill's
    /// angle are left alone.
    #[test]
    fn a_linear_fill_runs_between_the_points_its_object_holds() {
        let fild = || {
            fountain_fild_v13(
                1,
                1,
                40,
                90_000_000,
                50,
                &[((254, 183, 0), 0), ((255, 255, 255), 100)],
            )
        };
        let plain = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        // The square is 25.4 mm; the run goes up from 2.54 to 7.62 mm
        // above its bottom side, on its middle line.
        let (doc, rep) =
            fountain_square_v13_with(fild(), plain, Some([127_000, 25_400, 127_000, 76_200]));
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let Fill::Fountain(f) = &first_shape(&doc).fill else {
            panic!("a fountain");
        };
        let h = f.handles.expect("the run is placed");
        assert!(h.start.x.abs() < 1e-6 && (h.start.y + 0.8).abs() < 1e-6, "{h:?}");
        assert!(h.end.x.abs() < 1e-6 && (h.end.y + 0.4).abs() < 1e-6, "{h:?}");
        assert_eq!(f.edge_pad, 0.0);
        assert!((f.angle - 90.0).abs() < 1e-6, "{}", f.angle);
        // Without the points, and with points that run another way than
        // the fill's angle: the angle and the edge pad place the fill.
        for axis in [None, Some([25_400, 127_000, 76_200, 127_000])] {
            let (doc, _) = fountain_square_v13_with(fild(), plain, axis);
            let Fill::Fountain(f) = &first_shape(&doc).fill else {
                panic!("a fountain");
            };
            assert!(f.handles.is_none(), "{axis:?}");
            assert!((f.edge_pad - 0.4).abs() < 1e-9, "{axis:?}");
        }
        // The points turn with the object, as the angle does: a quarter
        // turn takes the run to the left of the middle.
        let turned = [0.0, -1.0, 0.0, 1.0, 0.0, 0.0];
        let (doc, _) =
            fountain_square_v13_with(fild(), turned, Some([127_000, 25_400, 127_000, 76_200]));
        let Fill::Fountain(f) = &first_shape(&doc).fill else {
            panic!("a fountain");
        };
        let h = f.handles.expect("the run is placed");
        assert!(h.start.y.abs() < 1e-6 && h.end.y.abs() < 1e-6, "{h:?}");
        assert!((h.start.x.abs() - 0.8).abs() < 1e-6, "{h:?}");
        assert!((h.end.x.abs() - 0.4).abs() < 1e-6, "{h:?}");
        // #5723: a mirrored object holds the points as they were before
        // the mirror and the angle with its sign turned (-90 for a run
        // going up). The run is placed all the same; read centred, a
        // bar's thin dark edge covered its lower half.
        let mirrored = [-1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let turned_sign = fountain_fild_v13(
            1,
            1,
            40,
            -90_000_000,
            50,
            &[((254, 183, 0), 0), ((255, 255, 255), 100)],
        );
        let (doc, _) = fountain_square_v13_with(
            turned_sign,
            mirrored,
            Some([127_000, 25_400, 127_000, 76_200]),
        );
        let Fill::Fountain(f) = &first_shape(&doc).fill else {
            panic!("a fountain");
        };
        let h = f.handles.expect("the run of a mirrored object is placed");
        assert!(h.start.x.abs() < 1e-6 && (h.start.y + 0.8).abs() < 1e-6, "{h:?}");
        assert!(h.end.x.abs() < 1e-6 && (h.end.y + 0.4).abs() < 1e-6, "{h:?}");
        // The angle as it is on a mirrored object does not agree with
        // points running up: left to the angle and the edge pad.
        let (doc, _) = fountain_square_v13_with(
            fild(),
            mirrored,
            Some([127_000, 25_400, 127_000, 76_200]),
        );
        let Fill::Fountain(f) = &first_shape(&doc).fill else {
            panic!("a fountain");
        };
        assert!(f.handles.is_none());
        // #5807: a stretched and turned object keeps the angle of its run
        // as it lies on the page less the object's turn. A square twice
        // as tall, turned 30 degrees: the diagonal run (45 degrees in the
        // object's own space) lies at 93.43 on the page, and its fill's
        // angle is 63.43. The run is placed; the rays of the reporter's
        // logo, slanted and stretched, were left to the angle and the
        // edge pad, their colours far off.
        let stretched_turned = [0.866_025_4, -1.0, 0.0, 0.5, 1.732_050_8, 0.0];
        let along = fountain_fild_v13(
            1,
            1,
            40,
            63_434_949,
            50,
            &[((254, 183, 0), 0), ((255, 255, 255), 100)],
        );
        let (doc, _) = fountain_square_v13_with(
            along,
            stretched_turned,
            Some([25_400, 25_400, 76_200, 76_200]),
        );
        let shape = first_shape(&doc);
        let Fill::Fountain(f) = &shape.fill else {
            panic!("a fountain");
        };
        assert!(f.handles.is_some(), "the run of a stretched, turned object is placed");
        // #5942: points that agree with the angle but lie far below the
        // square (its whole height and more) are not its run: the
        // angle and the edge pad place the fill.
        let (doc, _) =
            fountain_square_v13_with(fild(), plain, Some([127_000, -508_000, 127_000, -457_200]));
        let Fill::Fountain(f) = &first_shape(&doc).fill else {
            panic!("a fountain");
        };
        assert!(f.handles.is_none(), "{:?}", f.handles);
        assert!((f.edge_pad - 0.4).abs() < 1e-9);
    }

    /// A fountain fill's angle is measured from its object's own x axis:
    /// it turns with the object (#1257). Page 4 of the reporter's version
    /// 13 file holds a rectangle whose matrix takes its x axis up the
    /// page and its y axis to the right (stretched 1.82 times), filled
    /// with a green to white linear fill at -30.47 degrees and an edge pad
    /// of 17 %; the reference picture shows the green band in the lower
    /// left corner, its edge running at -30.4 degrees on the page, so the
    /// colours run up and to the right at 59.53 degrees (-30.47 + 90),
    /// not stretched with the object. Read as an angle on the page, it ran
    /// down to the right from a green top left corner.
    #[test]
    fn fountain_fill_turns_with_its_object() {
        let fild = fountain_fild_v13(
            1,
            1,
            17,
            -30_465_545,
            50,
            &[((60, 140, 90), 0), ((255, 255, 255), 100)],
        );
        // The rectangle of the reporter's page 4.
        let (doc, rep) = fountain_square_v13(fild.clone(), [0.0, 1.820_513, 0.0, 1.0, 0.0, 0.0]);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let Fill::Fountain(f) = &s.fill else {
            panic!("{:?}", s.fill);
        };
        assert!((f.angle - 59.534455).abs() < 1e-6, "{}", f.angle);
        assert!((f.edge_pad - 0.17).abs() < 1e-9);
        assert_eq!(f.stops[0].color, Color::rgb8(60, 140, 90));
        // Turned a quarter the other way without a mirror, stretched, and
        // not turned: the turn of the object's x axis is added, nothing
        // else.
        for (m, want) in [
            ([0.0, -2.0, 0.0, 1.0, 0.0, 0.0], 59.534455),
            ([0.0, 1.0, 0.0, -1.0, 0.0, 0.0], -120.465545),
            ([-1.0, 0.0, 0.0, 0.0, -1.0, 0.0], 149.534455),
            ([3.0, 0.0, 0.0, 0.0, 0.5, 0.0], -30.465545),
            ([1.0, 0.0, 0.0, 0.0, 1.0, 0.0], -30.465545),
            ([1.0, 0.7, 0.0, 0.0, 1.0, 0.0], -30.465545),
        ] {
            let (doc, _) = fountain_square_v13(fild.clone(), m);
            let Fill::Fountain(f) = &first_shape(&doc).fill else {
                panic!("a fountain fill for {m:?}");
            };
            assert!((f.angle - want).abs() < 1e-6, "{m:?}: {}", f.angle);
        }
    }

    /// #3866: the style string's alphas run along the stops by position;
    /// a radial fountain's stops count from its edge.
    #[test]
    fn fountain_stops_take_the_style_string_transparency() {
        let black = Color::BLACK;
        let mut f = Fountain {
            kind: FountainKind::Linear,
            stops: vec![Stop::new(0.0, black), Stop::new(0.5, black), Stop::new(1.0, black)],
            ..Default::default()
        };
        apply_stop_opacity(&mut f, &[(0.0, 1.0), (1.0, 0.0)]);
        let got: Vec<f32> = f.stops.iter().map(|s| s.opacity).collect();
        assert_eq!(got, vec![1.0, 0.5, 0.0]);
        f.kind = FountainKind::Radial;
        apply_stop_opacity(&mut f, &[(0.0, 1.0), (1.0, 0.0)]);
        let got: Vec<f32> = f.stops.iter().map(|s| s.opacity).collect();
        assert_eq!(got, vec![0.0, 0.5, 1.0]);
    }

    /// The mid point of a two-colour linear fountain fill is where its
    /// colours are mixed half and half, in percent of the way from the
    /// first (#1257): the reporter's page 4 (mid point 9) turns from its
    /// green edge pad to a light green within a few percent of the
    /// object, and page 3 (32) stays yellow over most of it. Fills of
    /// three colours or more, and the other kinds, keep their blends
    /// even (not checked on a file).
    #[test]
    fn fountain_fill_mid_point_of_two_colours() {
        let green_white = [((60, 140, 90), 0), ((255, 255, 255), 100)];
        let read = |kind: u8, mid: u8, stops: &[((u8, u8, u8), u32)]| {
            let fild = fountain_fild_v13(1, kind, 0, 0, mid, stops);
            let (doc, rep) = fountain_square_v13(fild, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            match &first_shape(&doc).fill {
                Fill::Fountain(f) => f.clone(),
                other => panic!("{other:?}"),
            }
        };
        let f = read(1, 9, &green_white);
        assert!((f.stops[0].mid - 0.09).abs() < 1e-9, "{:?}", f.stops);
        // Half way between green and white 9 % of the way along.
        let half = f.color_at(0.09).to_rgb8();
        assert!((half[1] as i32 - 198).abs() <= 1, "{half:?}");
        assert!(f.color_at(0.5).to_rgb8()[0] > 200);
        // 50 and values outside 1 to 99 leave the blend even.
        for mid in [50, 0, 100, 200] {
            assert!(!read(1, mid, &green_white).has_midpoints(), "{mid}");
        }
        // Not used by radial fills or three colours.
        assert!(!read(2, 9, &green_white).has_midpoints());
        let three = [((0, 0, 0), 0), ((255, 0, 0), 50), ((255, 255, 255), 100)];
        assert!(!read(1, 9, &three).has_midpoints());
    }

    /// Version 14 files saved by newer releases keep the palette id
    /// (property 7) after each stop's colour, as version 15 files do;
    /// version 14 files of that release's own writer leave it out. Both
    /// read.
    #[test]
    fn fountain_fill_version_14_stops_with_or_without_the_palette_id() {
        for with_id in [false, true] {
            let v = 14u16;
            let mut g = vec![0u8; 8];
            g.push(1);
            g.extend_from_slice(&[0; 17]);
            g.extend_from_slice(&i16s(&[0]));
            g.extend_from_slice(&i32s(&[90_000_000]));
            g.extend_from_slice(&i32s(&[0, 0]));
            g.extend_from_slice(&[0; 2]);
            g.extend_from_slice(&u32s(&[0]));
            g.extend_from_slice(&[50, 0]);
            g.extend_from_slice(&u16s(&[2]));
            for (c, pos) in [((0, 0, 0), 0u16), ((255, 255, 255), 100)] {
                g.push(1);
                g.extend_from_slice(&u32s(&[12]));
                g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
                if with_id {
                    g.push(7);
                    g.extend_from_slice(&u32s(&[16]));
                    g.extend_from_slice(&[0xcb; 16]);
                }
                g.extend_from_slice(&[0; 5]);
                g.extend_from_slice(&u16s(&[pos]));
            }
            g.extend_from_slice(&[0; 8]); // the record's tail
            let mut fild = u32s(&[1, 1300, (g.len() + 2) as u32]);
            fild.extend_from_slice(&u16s(&[2]));
            fild.extend_from_slice(&g);
            let main = riff(b"CDRE", &chunk(b"fild", &fild));
            let tree = crate::riff::parse(&main).unwrap();
            let mut ctx = Ctx::new(&main, &tree, v);
            ctx.read_fill(tree.root.find(b"fild").unwrap());
            match &ctx.fills[&1].fill {
                Fill::Fountain(f) => {
                    assert_eq!(f.stops.len(), 2, "{with_id}");
                    assert_eq!(f.stops[0].color, Color::rgb8(0, 0, 0), "{with_id}");
                    assert_eq!(f.stops[1].color, Color::rgb8(255, 255, 255), "{with_id}");
                    assert!((f.stops[1].pos - 1.0).abs() < 1e-9, "{with_id}");
                }
                other => panic!("{other:?}"),
            }
        }
    }

    fn i16s(v: &[i16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn outline_version_13_skips_tagged_records_and_reads_dashes() {
        let v = 13u16;
        let mut o = u32s(&[4]); // id
        o.extend_from_slice(&u32s(&[0x0a, 4, 0xdead_beef])); // record 10, skipped
        o.extend_from_slice(&u32s(&[1, 0])); // record 1: the outline
        o.extend_from_slice(&u16s(&[0x20, 1, 2])); // line type (scale), round cap, bevel join
        o.extend_from_slice(&i32s(&[2540])); // width 0.254 mm
        o.extend_from_slice(&u16s(&[50])); // stretch 50 %
        o.extend_from_slice(&i32s(&[30_000_000])); // nib angle 30 deg
        o.extend_from_slice(&[0; 48]); // the matrix
        o.extend_from_slice(&color_bgr(0, 0, 255));
        o.extend_from_slice(&[0; 16]);
        o.extend_from_slice(&u16s(&[4, 3, 1, 1, 1])); // 4 dash entries
        o.extend_from_slice(&[0; 22]);
        o.extend_from_slice(&u32s(&[0, 0]));
        let main = riff(b"CDRD", &chunk(b"outl", &o));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, v);
        ctx.read_outline(tree.root.find(b"outl").unwrap());
        let s = ctx.outlines[&4].stroke.clone().expect("stroke");
        assert_eq!(s.color, Color::rgb8(0, 0, 255));
        assert!((s.width - 0.254).abs() < 1e-9);
        assert_eq!(s.cap, LineCap::Round);
        assert_eq!(s.join, LineJoin::Bevel);
        assert_eq!(s.dash, vec![3.0, 1.0, 1.0, 1.0]);
        assert!((s.stretch - 0.5).abs() < 1e-9);
        // 30 degrees for the narrow side: the full width points at 120,
        // the same as -60 (#5427).
        assert!((s.nib_angle + 60.0).abs() < 1e-9);
        assert!(s.scale_with_object);
    }

    #[test]
    fn outline_version_9_layout() {
        let mut o = u32s(&[2]);
        o.extend_from_slice(&u16s(&[0, 0, 0])); // line type, caps, join
        o.extend_from_slice(&[0; 2]); // unknown1 (6 <= v < 13)
        o.extend_from_slice(&i32s(&[5080])); // 0.508 mm
        o.extend_from_slice(&u16s(&[100]));
        o.extend_from_slice(&[0; 2]);
        o.extend_from_slice(&i32s(&[0]));
        o.extend_from_slice(&[0; 52]);
        o.extend_from_slice(&color_bgr(9, 8, 7));
        o.extend_from_slice(&[0; 16]);
        o.extend_from_slice(&u16s(&[0]));
        o.extend_from_slice(&[0; 22]);
        o.extend_from_slice(&u32s(&[0, 0]));
        let main = riff(b"CDR9", &chunk(b"outl", &o));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 9);
        ctx.read_outline(tree.root.find(b"outl").unwrap());
        let s = ctx.outlines[&2].stroke.clone().expect("stroke");
        assert_eq!(s.color, Color::rgb8(9, 8, 7));
        assert!((s.width - 0.508).abs() < 1e-9);
        assert!(s.dash.is_empty());
    }

    #[test]
    fn transform_layouts_for_versions_9_and_13() {
        for v in [9u16, 13] {
            let form = if v == 9 { *b"CDR9" } else { *b"CDRD" };
            let t = trfd(v, [2.0, 0.0, 254000.0, 0.0, 3.0, 508000.0]);
            let main = riff(&form, &chunk(b"trfd", &t));
            let tree = crate::riff::parse(&main).unwrap();
            let mut ctx = Ctx::new(&main, &tree, v);
            let a = ctx.read_transform(tree.root.find(b"trfd").unwrap());
            let c = a.as_coeffs();
            assert_eq!(c[0], 2.0, "v{v}");
            assert_eq!(c[3], 3.0, "v{v}");
            assert!((c[4] - 25.4).abs() < 1e-9, "v{v}");
            assert!((c[5] - 50.8).abs() < 1e-9, "v{v}");
            assert!(ctx.report.warnings.is_empty(), "{:?}", ctx.report.warnings);
        }
    }

    #[test]
    fn transform_record_of_another_type_is_ignored() {
        let mut t = u32s(&[0, 1, 12, 16]);
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&u16s(&[0x10]));
        t.extend_from_slice(&f64s(&[9.0; 6]));
        let main = riff(b"CDRD", &chunk(b"trfd", &t));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 13);
        let a = ctx.read_transform(tree.root.find(b"trfd").unwrap());
        assert_eq!(a, Affine::IDENTITY);
    }

    #[test]
    fn curve_with_u32_count_and_reversed_arg_types() {
        // Points: move, line, line, closing line.
        let mut coords = u32s(&[4]);
        coords.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000, 0, 0]));
        coords.extend_from_slice(&[0x08, 0x40, 0x40, 0x48]);
        let args = [
            (ARG_COORDS, coords),
            (ARG_FILL, u32s(&[1])),
            (ARG_OUTLINE, u32s(&[2])),
        ];
        let obj = list(
            b"obj ",
            &[
                chunk(b"loda", &loda(OBJ_CURVE, &args)),
                chunk(b"trfd", &trfd(13, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Path { path, closed } => {
                assert!(*closed);
                let b = path.bounding_box();
                assert!((b.width() - 25.4).abs() < 1e-9 && (b.height() - 25.4).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn version_5_uses_16_bit_fields_and_thousandths_of_an_inch() {
        // One rectangle 1 x 0.5 inch, no radius; 16-bit header and tables.
        let args = [(ARG_COORDS as u16, i16s(&[1000, 500, 0]))];
        let obj = list(b"obj ", &chunk(b"loda", &loda16(OBJ_RECT as u16, &args)));
        let mut cfg = Vec::new();
        cfg.extend_from_slice(&i16s(&[8500, 11000]));
        let body = [chunk(b"mcfg", &cfg), list(b"page", &list(b"layr", &obj))].concat();
        let (doc, rep) = parse(&riff(b"CDR5", &body), 5);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert!((doc.pages[0].size.width - 215.9).abs() < 1e-9);
        match &first_shape(&doc).kind {
            ShapeKind::Rect { rect, .. } => {
                assert!((rect.width() - 25.4).abs() < 1e-9);
                assert!((rect.height() - 12.7).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    /// A version 3 transformation list (argument 100) of one matrix:
    /// factors in 16.16, offsets in thousandths of an inch.
    fn v3_transform(m: [i32; 6]) -> Vec<u8> {
        let mut t = u16s(&[3, 1, 0x8c, 0, 0, 34, 0]);
        t.resize(34, 0);
        for v in m {
            t.extend_from_slice(&v.to_le_bytes());
        }
        t
    }

    /// A version 3 inline outline: flags, width, stretch, angle, colour
    /// (model 1, CMYK bytes), caps at 32, join at 33, arrowheads at 34, 38.
    fn v3_outline(on: bool, width: u16, cap: u8, start_arrow: u32) -> Vec<u8> {
        let mut o = vec![u8::from(on)];
        o.extend_from_slice(&u16s(&[width, 100, 0]));
        o.extend_from_slice(&[1, 0, 0, 0, 100]);
        o.resize(32, 0);
        o.extend_from_slice(&[cap, cap]);
        o.extend_from_slice(&start_arrow.to_le_bytes());
        o.extend_from_slice(&0u32.to_le_bytes());
        o
    }

    fn v3_file(objects: &[u8], extra: &[u8]) -> Vec<u8> {
        let mut cfg = u16s(&[0]);
        cfg.extend_from_slice(&i16s(&[-4250, 5500, 4250, -5500]));
        let body = [
            chunk(b"mcfg", &cfg),
            extra.to_vec(),
            list(b"page", &list(b"layr", objects)),
        ]
        .concat();
        riff(b"CDR ", &body)
    }

    #[test]
    fn version_3_objects_carry_their_matrix_fill_and_outline_inline() {
        // A curve (type 2 in version 3) from (0,0) to (1000,0), moved one
        // inch right and scaled twice, filled 100 % cyan, outlined 0.1 inch
        // with round caps; and a rectangle (type 0) in palette black at
        // 60 % (model 0: index 0, tint 60).
        let mut coords = u16s(&[2, 0]);
        coords.extend_from_slice(&i16s(&[0, 0, 1000, 0]));
        coords.extend_from_slice(&[0x00, 0x48]);
        let curve = loda16(
            2,
            &[
                (100, v3_transform([2 << 16, 0, 1000, 0, 2 << 16, 0])),
                (ARG_COORDS as u16, coords),
                (ARG_FILL as u16, vec![1, 1, 100, 0, 0, 0]),
                (ARG_OUTLINE as u16, v3_outline(true, 100, 1, 0)),
            ],
        );
        let rect = loda16(
            0,
            &[
                (100, v3_transform([1 << 16, 0, 0, 0, 1 << 16, 0])),
                (ARG_COORDS as u16, i16s(&[500, 500, 0])),
                (ARG_FILL as u16, vec![1, 0, 0, 0, 60, 0]),
                (ARG_OUTLINE as u16, v3_outline(false, 14, 0, 0)),
            ],
        );
        let objects = [
            list(b"obj ", &chunk(b"lobj", &curve)),
            list(b"obj ", &chunk(b"lobj", &rect)),
        ]
        .concat();
        let (doc, rep) = parse(&v3_file(&objects, &[]), 3);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        assert!((doc.pages[0].size.width - 215.9).abs() < 1e-9);
        assert!((doc.pages[0].size.height - 279.4).abs() < 1e-9);
        let shapes: Vec<&Shape> = doc.pages[0].layers.iter().flat_map(|l| &l.shapes).collect();
        let curve = shapes
            .iter()
            .find(|s| matches!(s.kind, ShapeKind::Path { .. }))
            .expect("curve");
        let b = curve.page_path().bounding_box();
        assert!((b.width() - 50.8).abs() < 1e-6, "{b:?}");
        // Coordinates run from the page's centre.
        assert!((b.x0 - (215.9 / 2.0 + 25.4)).abs() < 1e-6, "{b:?}");
        assert_eq!(
            curve.fill,
            Fill::Solid(Color::cmyk_pct(100.0, 0.0, 0.0, 0.0))
        );
        let st = curve.stroke.as_ref().expect("outline");
        assert!((st.width - 2.54).abs() < 1e-9);
        assert_eq!(st.cap, LineCap::Round);
        let rect = shapes
            .iter()
            .find(|s| matches!(s.kind, ShapeKind::Rect { .. }))
            .expect("rect");
        assert_eq!(rect.fill, Fill::Solid(Color::cmyk_pct(0.0, 0.0, 0.0, 60.0)));
        assert!(rect.stroke.is_none());
    }

    #[test]
    fn version_3_envelopes_bend_shapes_into_their_frame() {
        // A 1000 x 1000 square mapped from its box onto a frame whose top
        // side is raised to 1500: matrix, envelope, matrix.
        let mut env = u16s(&[1, 0]);
        env.extend_from_slice(&i16s(&[0, 1000, 1000, 0]));
        env.extend_from_slice(&u16s(&[0, 6, 12, 18, 25]));
        // Clockwise from the bottom-left: up the left side, along the top,
        // down the right side, back along the bottom; straight sides of two
        // segments each (node, handle, handle).
        let corner = [(0, 0), (0, 1000), (1000, 1500), (1000, 0)];
        let mut pts: Vec<i16> = Vec::new();
        for s in 0..4 {
            let (a, b) = (corner[s], corner[(s + 1) % 4]);
            for k in 0..6 {
                let t = k as f64 / 6.0;
                pts.push((a.0 as f64 + (b.0 - a.0) as f64 * t) as i16);
                pts.push((a.1 as f64 + (b.1 - a.1) as f64 * t) as i16);
            }
        }
        pts.extend_from_slice(&[0, 0]);
        env.extend_from_slice(&i16s(&pts));
        let identity = |t: &mut Vec<u8>| {
            for v in [1i32 << 16, 0, 0, 0, 1 << 16, 0] {
                t.extend_from_slice(&v.to_le_bytes());
            }
        };
        let mut steps = u16s(&[3, 3]);
        steps.extend_from_slice(&u16s(&[0x8c, 0, 0, 34, 0]));
        steps.extend_from_slice(&u16s(&[0x14, 0, 0, 58, 0]));
        steps.extend_from_slice(&u16s(&[0x8c, 0, 0, (58 + env.len()) as u16, 0]));
        steps.resize(34, 0);
        identity(&mut steps);
        steps.extend_from_slice(&env);
        identity(&mut steps);
        let rect = loda16(
            0,
            &[
                (100, steps),
                (ARG_COORDS as u16, i16s(&[1000, 1000, 0])),
                (ARG_FILL as u16, vec![1, 1, 100, 0, 0, 0]),
            ],
        );
        let (doc, rep) = parse(&v3_file(&list(b"obj ", &chunk(b"lobj", &rect)), &[]), 3);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert!(
            matches!(s.kind, ShapeKind::Path { closed: true, .. }),
            "{:?}",
            s.kind
        );
        let b = s.page_path().bounding_box();
        let cx = 215.9 / 2.0;
        assert!((b.width() - 25.4).abs() < 0.2, "{b:?}");
        assert!((b.height() - 38.1).abs() < 0.2, "{b:?}");
        assert!((b.x0 - cx).abs() < 0.2, "{b:?}");
    }

    #[test]
    fn version_3_pattern_and_stand_in_fills() {
        // A 16 x 16 1-bit tile with word-aligned rows (32 bytes), id 7; a
        // rectangle filled with it in red on white, one with a PostScript
        // texture.
        let mut tile = u32s(&[7, 40, 16, 16]);
        tile.extend_from_slice(&u16s(&[1, 1]));
        tile.extend_from_slice(&u32s(&[0, 32, 0, 0, 0, 0]));
        tile.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]);
        tile.extend_from_slice(&[0xF0; 32]);
        let rect = |fill: Vec<u8>| {
            list(
                b"obj ",
                &chunk(
                    b"lobj",
                    &loda16(
                        0,
                        &[
                            (100, v3_transform([1 << 16, 0, 0, 0, 1 << 16, 0])),
                            (ARG_COORDS as u16, i16s(&[500, 500, 0])),
                            (ARG_FILL as u16, fill),
                        ],
                    ),
                ),
            )
        };
        let mut pattern = vec![7];
        pattern.extend_from_slice(&u32s(&[7]));
        pattern.extend_from_slice(&u16s(&[250, 250]));
        pattern.extend_from_slice(&[0; 7]);
        pattern.extend_from_slice(&[1, 0, 100, 100, 0, 1, 0, 0, 0, 0]);
        let mut ps = vec![6];
        ps.extend_from_slice(&[0xbf, 0xec, 4, 0, 10, 0, 100, 0, 100, 0, 10, 0]);
        let objects = [rect(pattern), rect(ps)].concat();
        let extra = list(b"bpft", &chunk(b"bmpf", &tile));
        let (doc, rep) = parse(&v3_file(&objects, &extra), 3);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        let fills: Vec<&Fill> = doc.pages[0]
            .layers
            .iter()
            .flat_map(|l| &l.shapes)
            .map(|s| &s.fill)
            .collect();
        assert!(fills.iter().any(|f| matches!(f, Fill::Pattern(Pattern::Bitmap { width_px: 16, size_mm, .. }) if (size_mm - 6.35).abs() < 1e-9)), "{fills:?}");
        assert!(fills.iter().any(|f| matches!(
            f,
            Fill::Pattern(Pattern::TwoColor {
                tile: PatternTile::DiagonalStripes,
                ..
            })
        )));
        assert!(
            !rep.warnings.iter().any(|w| w.contains("placeholder")),
            "{:?}",
            rep.warnings
        );
    }

    #[test]
    fn version_3_groups_place_their_objects_and_text_is_read() {
        // A group scaling its text twice; the text "Hi" in 0.5 inch (36 pt)
        // centred, in the file's only font.
        let mut t = vec![0u8; 132];
        t[11..13].copy_from_slice(&2u16.to_le_bytes());
        t[19..21].copy_from_slice(&500u16.to_le_bytes());
        t[21..23].copy_from_slice(&100u16.to_le_bytes());
        t[23..25].copy_from_slice(&120u16.to_le_bytes());
        t[25] = 2;
        t.extend_from_slice(&[0, b'H', 0, 0, b'i', 0]);
        let text = loda16(
            3,
            &[
                (100, v3_transform([1 << 16, 0, 0, 0, 1 << 16, 0])),
                (ARG_COORDS as u16, t),
            ],
        );
        let group = loda16(0, &[(100, v3_transform([2 << 16, 0, 0, 0, 2 << 16, 0]))]);
        let objects = list(
            b"grp ",
            &[
                chunk(b"lobj", &group),
                list(b"obj ", &chunk(b"lobj", &text)),
            ]
            .concat(),
        );
        let mut ftbl = u16s(&[1]);
        ftbl.extend_from_slice(&[b' '; 32]);
        ftbl.extend_from_slice(&u16s(&[1, 2]));
        ftbl.extend_from_slice(b"toronto\0");
        let (doc, rep) = parse(&v3_file(&objects, &chunk(b"ftbl", &ftbl)), 3);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let ShapeKind::Text {
            spans, align, para, ..
        } = &s.kind
        else {
            panic!("{:?}", s.kind);
        };
        assert_eq!(spans[0].text, "Hi");
        assert_eq!(spans[0].font_family, "Times New Roman");
        assert!((spans[0].size_pt - 36.0).abs() < 1e-9);
        assert_eq!(*align, TextAlign::Center);
        assert!((para.leading_pct - 120.0).abs() < 1e-9);
        assert!((s.transform.as_coeffs()[0] - 2.0).abs() < 1e-9);
    }

    #[test]
    fn version_3_fountains_and_palette_colours() {
        // A linear fountain at 90 degrees from white to black, and a
        // numbered palette colour that becomes a spot ink.
        let rect = |fill: Vec<u8>| {
            list(
                b"obj ",
                &chunk(
                    b"lobj",
                    &loda16(
                        0,
                        &[
                            (100, v3_transform([1 << 16, 0, 0, 0, 1 << 16, 0])),
                            (ARG_COORDS as u16, i16s(&[500, 500, 0])),
                            (ARG_FILL as u16, fill),
                        ],
                    ),
                ),
            )
        };
        let mut fountain = vec![2];
        fountain.extend_from_slice(&900i16.to_le_bytes());
        fountain.extend_from_slice(&[0, 1, 0, 0, 0]);
        fountain.extend_from_slice(&[0, 0, 0, 100, 0]);
        let objects = [rect(fountain), rect(vec![1, 0, 7, 0, 100, 0])].concat();
        let (doc, rep) = parse(&v3_file(&objects, &[]), 3);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        let fills: Vec<&Fill> = doc.pages[0]
            .layers
            .iter()
            .flat_map(|l| &l.shapes)
            .map(|s| &s.fill)
            .collect();
        assert!(fills.iter().any(|f| matches!(f, Fill::Fountain(g) if (g.angle - 90.0).abs() < 1e-9 && g.stops.len() == 2)));
        assert!(fills
            .iter()
            .any(|f| matches!(f, Fill::Solid(Color::Spot { .. }))));
        assert_eq!(doc.inks.len(), 1);
        assert_eq!(doc.inks[0].name, "Spot 7");
    }

    #[test]
    fn version_4_matrices_colours_and_glyph_curves() {
        // trfd with a 16.16 matrix (scale 2, offset one inch); a fill in
        // model 1 (CMYK as u16 percents); a curve whose count is followed by
        // the u16 1.
        let mut tr = u16s(&[0x2a, 1, 10, 0xffff, 0, 16, 0x2a, 0, 8]);
        for v in [2i32 << 16, 0, 1000, 0, 2 << 16, 0] {
            tr.extend_from_slice(&v.to_le_bytes());
        }
        let mut coords = u16s(&[2, 1]);
        coords.extend_from_slice(&i16s(&[0, 0, 1000, 0]));
        coords.extend_from_slice(&[0x00, 0x48]);
        let mut fill = u32s(&[1]);
        fill.extend_from_slice(&u16s(&[1, 0, 1, 0, 100, 0, 0, 0]));
        let obj = list(
            b"obj ",
            &[
                list(
                    b"lgob",
                    &chunk(
                        b"loda",
                        &loda16(
                            OBJ_CURVE as u16,
                            &[(ARG_COORDS as u16, coords), (ARG_FILL as u16, u32s(&[1]))],
                        ),
                    ),
                ),
                list(b"trfl", &chunk(b"trfd", &tr)),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &i16s(&[8500, 11000])),
            list(b"filt", &chunk(b"fill", &fill)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR4", &body), 4);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let b = s.page_path().bounding_box();
        assert!((b.width() - 50.8).abs() < 1e-6, "{b:?}");
        // Coordinates run from the page's centre.
        assert!((b.x0 - (215.9 / 2.0 + 25.4)).abs() < 1e-6, "{b:?}");
        assert_eq!(s.fill, Fill::Solid(Color::cmyk_pct(0.0, 100.0, 0.0, 0.0)));
    }

    #[test]
    fn several_trfd_matrices_apply_one_after_the_other() {
        // Version 5: a scale by 2, then a move by 1000 (thousandths of an
        // inch) to the right.
        let mut tr = u16s(&[116, 2, 10, 0xffff, 0, 16, 66, 116]);
        for m in [
            [2.0, 0.0, 0.0, 0.0, 2.0, 0.0],
            [1.0, 0.0, 1000.0, 0.0, 1.0, 0.0],
        ] {
            tr.extend_from_slice(&u16s(&[8]));
            for v in m {
                tr.extend_from_slice(&f64::to_le_bytes(v));
            }
        }
        let args = [(ARG_COORDS as u16, i16s(&[1000, 500, 0]))];
        let obj = list(
            b"obj ",
            &[
                chunk(b"loda", &loda16(OBJ_RECT as u16, &args)),
                chunk(b"trfd", &tr),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &i16s(&[8500, 11000])),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR5", &body), 5);
        assert!(
            !rep.warnings.iter().any(|w| w.contains("several")),
            "{:?}",
            rep.warnings
        );
        let b = first_shape(&doc).page_path().bounding_box();
        assert!((b.width() - 50.8).abs() < 1e-6, "{b:?}");
        assert!((b.x0 - (215.9 / 2.0 + 25.4)).abs() < 1e-6, "{b:?}");
    }

    #[test]
    fn version_5_bitmaps_span_from_the_origin_to_their_corner() {
        // A 2 x 1 pixel 24-bit picture, id 2, and an object whose corner
        // is (1000, -500) thousandths of an inch.
        let mut bmp = u16s(&[2]);
        bmp.extend_from_slice(&[0; 14]);
        bmp.extend_from_slice(&u32s(&[5, 1, 2, 1, 1, 24, 8, 8]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        let mut c = i16s(&[1000, -500]);
        c.extend_from_slice(&u16s(&[2]));
        c.extend_from_slice(&[0; 40]);
        let args = [(ARG_COORDS as u16, c)];
        let obj = list(b"obj ", &chunk(b"loda", &loda16(OBJ_BITMAP as u16, &args)));
        let body = [
            chunk(b"mcfg", &i16s(&[8500, 11000])),
            list(b"bmpt", &chunk(b"bmp ", &bmp)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR5", &body), 5);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Bitmap { rect, width_px, .. } => {
                assert_eq!(*width_px, 2);
                assert!((rect.width() - 25.4).abs() < 1e-9 && (rect.height() - 12.7).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn rectangle_version_15_doubles_and_scale() {
        // 1 x 0.5 inch with corners of 0.4 (radii are shares of half the
        // shorter side, here 6.35 mm, as version 17 and 22 files show: so
        // 2.54 mm); the scale is the transform's, so the rectangle keeps
        // its own size.
        let mut c = f64s(&[254000.0, 127000.0]);
        c.extend_from_slice(&f64s(&[2.0, 2.0])); // scale
        c.push(0); // scale_with
        c.extend_from_slice(&[0; 7]);
        for (r, gap) in [(0.4f64, 16usize), (0.4, 16), (0.4, 16), (0.4, 0)] {
            c.extend_from_slice(&f64s(&[r]));
            c.extend_from_slice(&vec![0u8; gap]);
        }
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(15, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRF", &body), 15);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Rect { rect, radius, .. } => {
                assert!((rect.width() - 25.4).abs() < 1e-9);
                assert!((rect.height() - 12.7).abs() < 1e-9);
                assert!((radius - 2.54).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    /// An artistic text under one envelope takes it as a live envelope,
    /// its frame carried back into the text's own space through the
    /// matrices before it (#2368); turned text, paragraph text and
    /// other objects do not.
    #[test]
    fn an_envelope_on_artistic_text_becomes_a_live_one() {
        use tracedraw_core::envelope::Frame;
        let text = |frame: Option<tracedraw_core::geometry::Size>| ShapeKind::Text {
            spans: vec![TextSpan::new("TEST", "Arial", 24.0)],
            origin: Point::ZERO,
            frame,
            align: TextAlign::Left,
            para: Default::default(),
            on_path: None,
        };
        let mut frame = Frame::around(Rect::new(10.0, 20.0, 50.0, 40.0));
        frame.nodes[1].y -= 5.0;
        let chain = |before: Affine| TransformChain {
            before,
            warps: vec![Warp {
                rect: Rect::new(10.0, 20.0, 50.0, 40.0),
                frame: frame.clone(),
                after: Affine::IDENTITY,
            }],
            distortions: Vec::new(),
            ..Default::default()
        };
        let before = Affine::translate((10.0, 20.0)) * Affine::scale_non_uniform(2.0, 0.5);
        let e = text_envelope(&text(None), &chain(before), None).expect("a live envelope");
        let got = e.envelope_frame().expect("a frame");
        for (g, f) in got.nodes.iter().zip(&frame.nodes) {
            assert!((before * *g - *f).hypot() < 1e-9, "{g:?} {f:?}");
        }
        assert_eq!(got.corners, frame.corners);
        // The file's box is (0, 0, 20, 40) in the text's own space. Letters
        // that fill it map their own box; letters typed over afterwards,
        // three quarters as wide (#5999), map the file's box, standing
        // where they lie in it.
        let reference = |letters: Rect| match text_envelope(&text(None), &chain(before), Some(letters)) {
            Some(tracedraw_core::live::Effect::Envelope { reference, .. }) => reference,
            other => panic!("{other:?}"),
        };
        assert_eq!(reference(Rect::new(0.0, 0.0, 20.0, 40.0)), None);
        assert_eq!(reference(Rect::new(0.5, -1.0, 21.0, 39.0)), None);
        let r = reference(Rect::new(0.0, 0.0, 15.0, 40.0)).expect("the file's box");
        for (g, w) in [r.x0, r.y0, r.x1, r.y1].iter().zip([0.0, 0.0, 20.0, 40.0]) {
            assert!((g - w).abs() < 1e-9, "{r:?}");
        }
        // Turned text, paragraph text, a rectangle: not this way.
        assert!(text_envelope(&text(None), &chain(Affine::rotate(0.3)), None).is_none());
        let para = Some(tracedraw_core::geometry::Size::new(30.0, 10.0));
        assert!(text_envelope(&text(para), &chain(before), None).is_none());
        let rect = ShapeKind::Rect {
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            radius: 0.0,
            corners: None,
        };
        assert!(text_envelope(&rect, &chain(before), None).is_none());
    }

    #[test]
    fn rectangle_radii_are_shares_or_lengths_by_their_size() {
        // 1 x 0.5 inch with corners of 0.4: a share of half the shorter
        // side (6.35 mm), as version 17 and 22 files show, so 2.54 mm; a
        // large number is the length itself in coordinate units, as the
        // version 15 form of #2333 holds (20000 on its 2 mm corners).
        let read = |v: u16, raw: f64| {
            let mut c = f64s(&[254000.0, 127000.0]);
            c.extend_from_slice(&f64s(&[1.0, 1.0]));
            c.push(1);
            c.extend_from_slice(&[0; 7]);
            for gap in [16usize, 16, 16, 0] {
                c.extend_from_slice(&f64s(&[raw]));
                c.extend_from_slice(&vec![0u8; gap]);
            }
            let obj = list(
                b"obj ",
                &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let tag = [b'C', b'D', b'R', b'A' + (v - 10) as u8];
            let (doc, rep) = parse(&riff(&tag, &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            match &first_shape(&doc).kind {
                ShapeKind::Rect { radius, .. } => *radius,
                other => panic!("{other:?}"),
            }
        };
        assert!((read(17, 0.4) - 2.54).abs() < 1e-9);
        assert!((read(22, 0.4) - 2.54).abs() < 1e-9);
        assert!((read(15, 0.4) - 2.54).abs() < 1e-9);
        // 20000 units are 2 mm, not 20000 times half the side (a capsule).
        assert!((read(15, 20000.0) - 2.0).abs() < 1e-9);
        assert!((read(22, 20000.0) - 2.0).abs() < 1e-9);
    }

    /// #5101: the share is of half the shorter side as drawn, after the
    /// record's scale. 0.5 x 1 inch stretched four times along its width
    /// is drawn 2 x 1 inch: a corner of 0.4 is 0.4 of half an inch
    /// (5.08 mm), not of a quarter (a capsule opened with small corners).
    #[test]
    fn rectangle_radius_share_follows_the_records_scale() {
        let mut c = f64s(&[127000.0, 254000.0]);
        c.extend_from_slice(&f64s(&[4.0, 1.0]));
        c.push(0);
        c.extend_from_slice(&[0; 7]);
        for gap in [16usize, 16, 16, 0] {
            c.extend_from_slice(&f64s(&[0.4]));
            c.extend_from_slice(&vec![0u8; gap]);
        }
        let obj = list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])));
        let body = [
            chunk(b"mcfg", &mcfg(26, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRQ", &body), 26);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Rect { radius, .. } => assert!((radius - 5.08).abs() < 1e-9, "{radius}"),
            other => panic!("{other:?}"),
        }
    }

    /// #4752: the number after each corner's radius is its kind, 0 round,
    /// 1 scalloped, 2 chamfered (a version 21 file of three rectangles
    /// alike but for it, drawn so in the PDF of it); they opened round.
    #[test]
    fn rectangle_corner_kinds_are_read() {
        use tracedraw_core::CornerKind;
        let read = |kind: u32| {
            let mut c = f64s(&[254000.0, 127000.0]);
            c.extend_from_slice(&f64s(&[1.0, 1.0]));
            c.extend_from_slice(&[0, 0, 0, 0, 0x3b, 0x02, 0, 0]);
            for _ in 0..4 {
                c.extend_from_slice(&f64s(&[0.4]));
                c.extend_from_slice(&u32s(&[kind, 0x23b, 0, 0x23b]));
            }
            let obj = list(
                b"obj ",
                &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
            );
            let body = [
                chunk(b"mcfg", &mcfg(21, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, _) = parse(&riff(b"CDRL", &body), 21);
            let s = first_shape(&doc).clone();
            let c = s.page_corners().expect("a rectangle");
            assert!(c.radii.iter().all(|r| (r - 2.54).abs() < 1e-9), "{c:?}");
            c.kind
        };
        assert_eq!(read(0), CornerKind::Round);
        assert_eq!(read(1), CornerKind::Scallop);
        assert_eq!(read(2), CornerKind::Chamfer);
    }

    /// An object the file has paragraph text wrap round (arguments 13001
    /// and 13000, a version 20 file of #4142) wraps it, with the room the
    /// file keeps free; an object without them does not.
    #[test]
    fn text_wrap_round_an_object_is_read() {
        let read = |wrap: Option<(Option<u32>, u32)>| {
            let mut c = f64s(&[254000.0, 127000.0]);
            c.extend_from_slice(&f64s(&[1.0, 1.0]));
            c.extend_from_slice(&[0; 8]);
            for gap in [16usize, 16, 16, 0] {
                c.extend_from_slice(&f64s(&[0.0]));
                c.extend_from_slice(&vec![0u8; gap]);
            }
            let mut args = vec![(ARG_COORDS, c)];
            if let Some((style, offset)) = wrap {
                if let Some(style) = style {
                    args.push((ARG_WRAP_STYLE, style.to_le_bytes().to_vec()));
                }
                args.push((ARG_WRAP_OFFSET, offset.to_le_bytes().to_vec()));
            }
            let obj = list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_RECT, &args)),
                    chunk(b"trfd", &trfd(20, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(20, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRK", &body), 20);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            let s = first_shape(&doc);
            (s.wrap_text, s.wrap_style)
        };
        let (on, style) = read(Some((Some(1), 20000)));
        assert!(on);
        assert!((style.offset - 2.0).abs() < 1e-9, "{style:?}");
        assert_eq!(style.side, tracedraw_core::text_flow::WrapSide::Straddle);
        assert_eq!(style.mode, tracedraw_core::text_flow::WrapMode::Contour);
        // 2 keeps to the outline on the object's left, 4 to the box
        // (#4162).
        let (_, two) = read(Some((Some(2), 25400)));
        assert_eq!(
            (two.mode, two.side),
            (
                tracedraw_core::text_flow::WrapMode::Contour,
                tracedraw_core::text_flow::WrapSide::Left
            )
        );
        let (_, four) = read(Some((Some(4), 14000)));
        assert_eq!(four.mode, tracedraw_core::text_flow::WrapMode::Square);
        assert!((four.offset - 1.4).abs() < 1e-9);
        // 3 has the text on the object's left too: a picture at the right
        // edge of its frame in a version 27 book (#1238).
        let (_, three) = read(Some((Some(3), 25400)));
        assert_eq!(three.side, tracedraw_core::text_flow::WrapSide::Straddle);
        assert!(!read(None).0);
        assert!(!read(Some((Some(0), 20000))).0);
        // Only the room kept free, as a version 27 book holds it for a
        // picture the text runs round on both sides (#1238).
        let (on, alone) = read(Some((None, 25400)));
        assert!(on);
        assert_eq!(alone.side, tracedraw_core::text_flow::WrapSide::Straddle);
        assert!((alone.offset - 2.54).abs() < 1e-9);
    }

    /// A radius the file gives as a length is the corner's size on the
    /// page: a rectangle enlarged three times by its transform with its
    /// 2 mm corners kept opens with 2 mm corners, not 6 mm ones, while a
    /// radius given as a share grows with the rectangle (#4126).
    #[test]
    fn length_radii_keep_their_size_on_a_scaled_rectangle() {
        let read = |raw: f64| {
            let mut c = f64s(&[254000.0, 127000.0]);
            c.extend_from_slice(&f64s(&[3.0, 3.0]));
            c.push(1);
            c.extend_from_slice(&[0; 7]);
            for gap in [16usize, 16, 16, 0] {
                c.extend_from_slice(&f64s(&[raw]));
                c.extend_from_slice(&vec![0u8; gap]);
            }
            let obj = list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(22, [3.0, 0.0, 0.0, 0.0, 3.0, 0.0])),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(22, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRM", &body), 22);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            let page = first_shape(&doc).page_corners().expect("a rectangle");
            assert!(page.radii.iter().all(|r| (r - page.radii[0]).abs() < 1e-9));
            page.radii[0]
        };
        // 20000 units: 2 mm on the page.
        let got = read(20000.0);
        assert!((got - 2.0).abs() < 1e-9, "{got}");
        // A share of 0.4: 2.54 mm in the rectangle's own space, 7.62 mm
        // on the page.
        let got = read(0.4);
        assert!((got - 7.62).abs() < 1e-9, "{got}");
    }

    #[test]
    fn rectangle_radii_per_corner() {
        // Width, height, then four radii from the corner at (width, 0)
        // counter-clockwise: 1, 2, 3 and 4 mm.
        let read = |w: i32| {
            let c = i32s(&[w, 127000, 10000, 20000, 30000, 40000]);
            let obj = list(
                b"obj ",
                &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
            );
            let body = [
                chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
            first_shape(&doc)
                .kind
                .rect_corners()
                .expect("a rectangle")
                .1
        };
        let near = |a: [f64; 4], b: [f64; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9);
        // Top left, top right, bottom left, bottom right.
        let c = read(254000);
        assert!(near(c.radii, [3.0, 2.0, 4.0, 1.0]), "{c:?}");
        // Drawn leftwards: the first corner is on the left.
        let c = read(-254000);
        assert!(near(c.radii, [2.0, 3.0, 1.0, 4.0]), "{c:?}");
        // One radius for every corner: the same on every corner, keeping
        // its size when the rectangle is resized (#619).
        let c = i32s(&[254000, 127000, 5000, 5000, 5000, 5000]);
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, _) = parse(&riff(b"CDR9", &body), 9);
        assert!(matches!(
            first_shape(&doc).kind,
            ShapeKind::Rect { corners: Some(c), radius, .. }
                if (radius - 0.5).abs() < 1e-9 && c.fixed && c.is_uniform()
        ));
    }

    /// Rounded rectangles open with corners that keep their size when
    /// resized, at the size they measure on the page; a rectangle the
    /// file stretches gets round corners, not oval ones (#619).
    #[test]
    fn rounded_rectangles_keep_their_corner_size() {
        // 25.4 x 12.7 mm with 1 mm corners, scaled 2 x 1 by its transform.
        let c = i32s(&[254000, 127000, 10000, 10000, 10000, 10000]);
        let obj = list(
            b"obj ",
            &[
                chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
                chunk(b"trfd", &trfd(9, [2.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, _) = parse(&riff(b"CDR9", &body), 9);
        let mut s = first_shape(&doc).clone();
        let page = s.page_corners().expect("a rectangle");
        assert!(page.fixed, "{page:?}");
        assert!(
            page.radii.iter().all(|r| (r - 1.0).abs() < 1e-9),
            "{page:?}"
        );
        // Resized, the corners stay 1 mm.
        s.transform = s.transform * Affine::scale_non_uniform(1.0, 3.0);
        let page = s.page_corners().expect("a rectangle");
        assert!(
            page.radii.iter().all(|r| (r - 1.0).abs() < 1e-9),
            "{page:?}"
        );
        // Square corners stay square and plain.
        let c = i32s(&[254000, 127000, 0, 0, 0, 0]);
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, _) = parse(&riff(b"CDR9", &body), 9);
        assert!(matches!(
            first_shape(&doc).kind,
            ShapeKind::Rect { corners: None, radius, .. } if radius == 0.0
        ));
    }

    #[test]
    fn ellipse_with_pie_angles() {
        let mut c = i32s(&[508000, 254000]);
        c.extend_from_slice(&i32s(&[0, 90_000_000])); // 0 to 90 degrees
        c.extend_from_slice(&u32s(&[1])); // pie
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Ellipse { rect, arc } => {
                assert!((rect.width() - 50.8).abs() < 1e-9);
                let arc = arc.expect("arc");
                assert!((arc.end_deg - 90.0).abs() < 1e-9);
                assert!(arc.pie);
            }
            other => panic!("{other:?}"),
        }
    }

    /// A book on facing pages (version 21, `mcfg` byte 26) keeps one
    /// page record per spread, its objects measured from the spine: the
    /// first record is page 1 alone on the right, each record after it a
    /// left and a right page, and the last one the last page alone on the
    /// left when nothing of it is on the right. Each record opens as its
    /// pages, every object on its own page; read as one page per record,
    /// a book of 248 pages opened as 125 with each spread's two pages on
    /// top of each other (#4104).
    #[test]
    fn a_book_on_facing_pages_opens_each_spread_as_two_pages() {
        // A rectangle from the spine `x` mm across (left of it when
        // negative), 10 mm high.
        let square = |x: f64| {
            let mut c = f64s(&[x * 10000.0, 100000.0]);
            c.extend_from_slice(&f64s(&[1.0, 1.0]));
            c.push(0);
            c.extend_from_slice(&[0; 7]);
            for gap in [16usize, 16, 16, 0] {
                c.extend_from_slice(&f64s(&[0.0]));
                c.extend_from_slice(&vec![0u8; gap]);
            }
            list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, c)])))
        };
        let record = |xs: &[f64]| {
            let objs: Vec<u8> = xs.iter().flat_map(|&x| square(x)).collect();
            list(b"page", &list(b"layr", &objs))
        };
        let open = |facing: u8, records: &[Vec<u8>]| {
            // 100 x 150 mm pages.
            let mut m = mcfg(21, 1_000_000, 1_500_000);
            m.resize(32, 0);
            m[26] = facing;
            let mut body = chunk(b"mcfg", &m);
            for r in records {
                body.extend_from_slice(r);
            }
            parse(&riff(b"CDRL", &body), 21).0
        };
        // Page 1 alone; pages 2 and 3; pages 4 and 5 (5 empty but there,
        // as it is not the last); page 6 alone on the left.
        let records = [
            record(&[20.0]),
            record(&[-80.0, 30.0]),
            record(&[-50.0]),
            record(&[-90.0]),
        ];
        let doc = open(1, &records);
        assert!(doc.metadata.facing_pages);
        assert!(doc.metadata.facing_start.is_right());
        assert_eq!(doc.pages.len(), 6);
        let lefts = |i: usize| -> Vec<f64> {
            doc.pages[i]
                .layers
                .iter()
                .flat_map(|l| &l.shapes)
                .map(|s| (s.bounds().x0 * 10.0).round() / 10.0)
                .collect()
        };
        // From each page's left edge: right pages start at the spine,
        // left pages end at it.
        assert_eq!(lefts(0), vec![0.0]);
        assert_eq!(lefts(1), vec![20.0]);
        assert_eq!(lefts(2), vec![0.0]);
        assert_eq!(lefts(3), vec![50.0]);
        assert!(lefts(4).is_empty());
        assert_eq!(lefts(5), vec![10.0]);
        let ids: std::collections::HashSet<_> = doc.pages.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), 6, "every page its own id");
        // A book starting on the left: its first record is a spread.
        let doc = open(1, &[record(&[-80.0, 30.0]), record(&[-50.0, 10.0])]);
        assert!(!doc.metadata.facing_start.is_right());
        assert_eq!(doc.pages.len(), 4);
        // Without facing pages: one page per record, objects from their
        // centres.
        let doc = open(0, &records);
        assert!(!doc.metadata.facing_pages);
        assert_eq!(doc.pages.len(), 4);
        let x0 = doc.pages[0].layers[0].shapes[0].bounds().x0;
        assert!((x0 - 50.0).abs() < 1e-6, "{x0}");
    }

    /// #4443: in a book on facing pages the guidelines and the master
    /// layers' objects are measured from the spine like the pages'
    /// objects: each vertical guideline and each master object goes to
    /// the pages of its side of the spread, moved onto them; left as they
    /// were they showed half a spread off on the right pages.
    #[test]
    fn a_facing_book_keeps_guidelines_and_master_objects_on_their_side() {
        use tracedraw_core::document::{Guide, GuideLine, MasterScope};
        let g = |line| Guide::from(line);
        assert_eq!(guide_side(&g(GuideLine::Vertical { x: 20.0 }), 50.0), Some(true));
        assert_eq!(guide_side(&g(GuideLine::Vertical { x: 70.0 }), 50.0), Some(false));
        assert_eq!(guide_side(&g(GuideLine::Horizontal { y: 5.0 }), 50.0), None);
        assert_eq!(
            shifted_guide(&g(GuideLine::Vertical { x: 70.0 }), -50.0).line,
            GuideLine::Vertical { x: 20.0 }
        );
        // Four pages, the first on the right: right, left, right, left.
        let mut doc = Document::new("book", Size::new(100.0, 150.0));
        let rect = |doc: &mut Document, x0: f64| {
            Shape::new(
                doc.ids_mut().shape(),
                ShapeKind::Rect {
                    rect: Rect::new(x0, 0.0, x0 + 20.0, 10.0),
                    radius: 0.0,
                    corners: None,
                },
            )
        };
        let mut layer = Layer::new(doc.ids_mut().layer(), "Numbers");
        let (l, r) = (rect(&mut doc, 10.0), rect(&mut doc, 60.0));
        layer.shapes = vec![l, r];
        doc.master.push(layer);
        split_master_layers(&mut doc, &[false, true, false, true], 100.0);
        assert_eq!(doc.master.len(), 2);
        let x0 = |l: &Layer| (l.shapes[0].bounds().x0 * 10.0).round() / 10.0;
        let left = doc.master.iter().find(|l| l.scope == MasterScope::Even).expect("left pages");
        let right = doc.master.iter().find(|l| l.scope == MasterScope::Odd).expect("right pages");
        // The left page ends at the spine, the right one starts there.
        assert_eq!(x0(left), 60.0);
        assert_eq!(x0(right), 10.0);
        assert_ne!(left.id, right.id);
    }

    #[test]
    fn arcs_of_ellipses_drawn_downwards_turn_the_other_way() {
        // An open arc from 0 to 180 degrees on a 20 mm circle stored with a
        // negative height, then with a negative width too.
        let read = |w: i32, h: i32| {
            let mut c = i32s(&[w, h]);
            c.extend_from_slice(&i32s(&[0, 180_000_000]));
            c.extend_from_slice(&u32s(&[0]));
            let obj = list(
                b"obj ",
                &chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
            );
            let body = [
                chunk(b"mcfg", &mcfg(20, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRL", &body), 20);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            let s = first_shape(&doc);
            let ShapeKind::Ellipse { rect, .. } = &s.kind else {
                panic!("{:?}", s.kind);
            };
            // Where the arc lies against the ellipse's centre (y up).
            let local = s.kind.clone();
            let centre = rect.center();
            let b = Shape::new(s.id, local).local_path().bounding_box();
            (b.center().y - centre.y, b.height())
        };
        // Upright: the upper half.
        let (dy, h) = read(200_000, 200_000);
        assert!(dy > 4.0 && (h - 10.0).abs() < 0.1, "{dy} {h}");
        // Drawn downwards: the lower half (a smile).
        let (dy, h) = read(200_000, -200_000);
        assert!(dy < -4.0 && (h - 10.0).abs() < 0.1, "{dy} {h}");
        let (dy, _) = read(-200_000, -200_000);
        assert!(dy < -4.0, "{dy}");
    }

    #[test]
    fn polygon_uses_the_polygon_argument() {
        // One segment of a base hexagon of radius 1000 mm: the top vertex,
        // the middle of a side (or a star's inner point), the next vertex.
        let read = |inner_mm: f64| {
            let a = 60f64.to_radians();
            let mut coords = u32s(&[3]);
            coords.extend_from_slice(&i32s(&[
                0,
                10_000_000,
                (inner_mm * 10_000.0 * a.cos()).round() as i32,
                (inner_mm * 10_000.0 * a.sin()).round() as i32,
                8_660_254,
                5_000_000,
            ]));
            coords.extend_from_slice(&[0x00, 0x01, 0x01]);
            // version 13 layout: num angles, next point, unknown, 4 unknown,
            // the scale of the base shape, the centre.
            let mut poly = u32s(&[6, 2, 0, 0]);
            poly.extend_from_slice(&f64s(&[0.0254, 0.0127]));
            poly.extend_from_slice(&i32s(&[100_000, 0]));
            let obj = list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(OBJ_POLYGON, &[(ARG_COORDS, coords), (ARG_POLYGON, poly)]),
                ),
            );
            let body = [
                chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).kind.clone()
        };
        // A plain hexagon: 25.4 by 12.7 mm radii around (10 mm, 0).
        match read(1000.0 * 30f64.to_radians().cos()) {
            ShapeKind::Polygon {
                rect,
                points,
                sharpness,
                ..
            } => {
                assert_eq!(points, 6);
                assert!((rect.width() - 50.8).abs() < 1e-9, "{rect:?}");
                assert!((rect.height() - 25.4).abs() < 1e-9);
                assert!((rect.center().x - 10.0).abs() < 1e-9);
                assert_eq!(sharpness, 0.0);
            }
            other => panic!("{other:?}"),
        }
        // An inner point at half the radius: a star.
        match read(500.0) {
            ShapeKind::Polygon { sharpness, .. } => {
                assert!((sharpness - 0.5).abs() < 1e-6, "{sharpness}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn path_object_type_0x25() {
        let mut c = vec![0u8; 4];
        c.extend_from_slice(&u16s(&[2, 1]));
        c.extend_from_slice(&[0; 16]);
        c.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000]));
        c.extend_from_slice(&[0x00, 0x40, 0x40]);
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_PATH, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(16, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRG", &body), 16);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Path { path, closed } => {
                assert!(!*closed);
                assert_eq!(path.elements().len(), 3);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn mcfg_version_6_offset_and_vrsn_override() {
        let body = [
            chunk(b"vrsn", &u16s(&[600])),
            chunk(b"mcfg", &mcfg(6, 2_159_000, 2_794_000)),
        ]
        .concat();
        // Form type says 7, vrsn says 6: the 28-byte offset must be used.
        let (doc, rep) = parse(&riff(b"CDR7", &body), 7);
        assert!(
            (doc.pages[0].size.width - 215.9).abs() < 1e-9,
            "{:?}",
            rep.warnings
        );
        assert!(rep.warnings.iter().any(|w| w.contains("vrsn")));
    }

    #[test]
    fn layer_names_master_page_and_hidden_guides() {
        let name_arg = {
            let mut s: Vec<u8> = "Ink".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            s.extend_from_slice(&[0, 0]);
            s
        };
        let layer_loda = loda(0, &[(ARG_NAME, name_arg)]);
        let mut flgs_layer = [0u8; 4];
        flgs_layer[3] = 0x98;
        let mut flgs_guides = [0x0au8, 0, 0, 0x98];
        flgs_guides[3] = 0x98;
        let mut flgs_master = [0u8; 4];
        flgs_master[3] = 0x90;
        flgs_master[2] = 1;
        let rect_obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[254000, 254000, 0]))]),
            ),
        );
        let master = list(
            b"page",
            &[
                chunk(b"flgs", &flgs_master),
                list(b"layr", &[chunk(b"flgs", &flgs_guides)].concat()),
            ]
            .concat(),
        );
        let page = list(
            b"page",
            &list(
                b"layr",
                &[
                    chunk(b"flgs", &flgs_layer),
                    chunk(b"loda", &layer_loda),
                    rect_obj,
                ]
                .concat(),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            master,
            page,
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(doc.pages.len(), 1, "{:?}", rep.warnings);
        assert_eq!(doc.pages[0].layers[0].name, "Ink");
        assert_eq!(doc.pages[0].layers[0].shapes.len(), 1);
    }

    /// Artwork on a page's guides layer (#4331): the layer opens visible,
    /// as the file shows it, and does not print; an empty guides layer
    /// is left out as before.
    #[test]
    fn artwork_on_the_guides_layer_shows() {
        let rect_obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[254000, 254000, 0]))]),
            ),
        );
        let layer = |flags: [u8; 4], objs: &[u8]| {
            list(b"layr", &[chunk(b"flgs", &flags), objs.to_vec()].concat())
        };
        let page = list(
            b"page",
            &[
                chunk(b"flgs", &[0, 0, 0, 0x90]),
                list(
                    b"gobj",
                    &[
                        layer([0x0a, 0, 0, 0x98], &rect_obj),
                        layer([0, 0, 0, 0x98], &rect_obj),
                    ]
                    .concat(),
                ),
            ]
            .concat(),
        );
        let body = [chunk(b"mcfg", &mcfg(12, 2_100_000, 2_970_000)), page].concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        let layers = &doc.pages[0].layers;
        assert_eq!(layers.len(), 2, "{:?}", rep.warnings);
        let guides = layers
            .iter()
            .find(|l| !l.printable)
            .expect("the guides layer is kept");
        assert_eq!(guides.shapes.len(), 1);
        assert!(guides.visible, "artwork on the guides layer shows");
    }

    /// Objects on the master page's desktop layer and guidelines on its
    /// guides layer, as the version 7 to 21 files of #1775 hold them
    /// (master layer flags [2, 1, 1, 0x98] guides, [0, 1, 1, 0x98]
    /// desktop): no page of their own; the objects go to a master layer
    /// shown on every page, the guidelines to every page.
    #[test]
    fn master_desktop_objects_and_guides_make_no_page_of_their_own() {
        let far = 228_600_000;
        let guide = |pts: &[i32], angle: i32| {
            let mut a = vec![0u8; 12];
            a.extend_from_slice(&i32s(&[angle]));
            a.extend_from_slice(&i32s(pts));
            list(
                b"obj ",
                &chunk(b"loda", &loda(OBJ_GUIDE, &[(ARG_GUIDE_LINE, a)])),
            )
        };
        let vertical = |x: i32| guide(&[x, -far, x, far, x, far], 90_000_000);
        let rect_obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[254000, 254000, 0]))]),
            ),
        );
        let layer = |flags: [u8; 4], objs: &[u8]| {
            list(b"layr", &[chunk(b"flgs", &flags), objs.to_vec()].concat())
        };
        let master = list(
            b"page",
            &[
                chunk(b"flgs", &[0, 0, 1, 0x90]),
                list(
                    b"gobj",
                    &[
                        layer([2, 1, 1, 0x98], &vertical(-1_050_000)),
                        layer([0, 1, 1, 0x98], &rect_obj),
                        layer([0x12, 0, 1, 0x98], &[]),
                    ]
                    .concat(),
                ),
            ]
            .concat(),
        );
        let page = |own: &[u8]| {
            list(
                b"page",
                &[
                    chunk(b"flgs", &[0, 0, 0, 0x90]),
                    list(
                        b"gobj",
                        &[
                            layer([0x0a, 0, 1, 0x98], &[]),
                            layer([0x08, 0, 1, 0x98], &[]),
                            layer([0x0a, 0, 0, 0x98], own),
                            layer([0, 0, 0, 0x98], &[]),
                            layer([0x1a, 1, 1, 0x98], &[]),
                        ]
                        .concat(),
                    ),
                ]
                .concat(),
            )
        };
        let body = [
            chunk(b"mcfg", &mcfg(12, 2_100_000, 2_970_000)),
            master,
            page(&[]),
            page(&vertical(0)),
            page(&[]),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        assert_eq!(doc.pages.len(), 3, "{:?}", rep.warnings);
        let names: Vec<&str> = doc.pages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Page 1", "Page 2", "Page 3"]);
        assert!(doc
            .pages
            .iter()
            .all(|p| p.layers.iter().all(|l| l.shapes.is_empty())));
        assert_eq!(doc.master.len(), 1);
        assert_eq!(doc.master[0].shapes.len(), 1);
        assert_eq!(
            doc.master[0].scope,
            tracedraw_core::document::MasterScope::All
        );
        use tracedraw_core::document::GuideLine;
        // The master page's guideline is the drawing's master guideline,
        // shown on every page before the page's own (#1928).
        let xs = |guides: Vec<tracedraw_core::document::Guide>| -> Vec<f64> {
            guides
                .iter()
                .filter_map(|g| match g.line {
                    GuideLine::Vertical { x } => Some((x * 1000.0).round() / 1000.0),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(xs(doc.master_guides.clone()), [0.0]);
        let shown = |i: usize| xs(doc.guides_on_page(doc.pages[i].id).unwrap_or_default());
        assert_eq!(shown(0), [0.0]);
        assert_eq!(shown(1), [0.0, 105.0]);
        assert_eq!(shown(2), [0.0]);
        assert_eq!(xs(doc.pages[1].guides.clone()), [105.0]);
        // Every page draws the master's desktop objects.
        let shown = doc.layers_for_page(doc.pages[1].id).unwrap_or_default();
        assert_eq!(shown.iter().map(|l| l.shapes.len()).sum::<usize>(), 1);
    }

    /// A file holding only a master page keeps its objects as a page.
    #[test]
    fn a_lone_master_page_with_objects_stays_a_page() {
        let rect_obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[254000, 254000, 0]))]),
            ),
        );
        let master = list(
            b"page",
            &[
                chunk(b"flgs", &[0, 0, 1, 0x90]),
                list(
                    b"layr",
                    &[chunk(b"flgs", &[0, 1, 1, 0x98]), rect_obj].concat(),
                ),
            ]
            .concat(),
        );
        let body = [chunk(b"mcfg", &mcfg(12, 2_100_000, 2_970_000)), master].concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        assert_eq!(doc.pages.len(), 1, "{:?}", rep.warnings);
        assert_eq!(doc.pages[0].layers[0].shapes.len(), 1);
        assert!(doc.master.is_empty());
    }

    /// A page the user named carries the name in its own `lgob` `loda`
    /// (argument 1000 after a zero 12000), UTF-16LE ending in a line feed
    /// and a NUL, as files of versions 15 and 27 hold it; the page bytes
    /// of #1807 (version 21). Pages without it are "Page N", counted
    /// after the master page is dropped (#1807).
    #[test]
    fn page_names_come_from_the_page_loda() {
        let utf16 =
            |t: &str| -> Vec<u8> { t.encode_utf16().flat_map(|u| u.to_le_bytes()).collect() };
        let named = |text: &[u8]| {
            list(
                b"lgob",
                &chunk(
                    b"loda",
                    &loda(0, &[(12000, vec![0; 4]), (ARG_NAME, text.to_vec())]),
                ),
            )
        };
        let layer = |x: i32| {
            let rect_obj = list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[254000 + x, 254000, 0]))]),
                ),
            );
            list(
                b"layr",
                &[chunk(b"flgs", &[0, 0, 0, 0x98]), rect_obj].concat(),
            )
        };
        let master = list(b"page", &chunk(b"flgs", &[0x40, 0, 1, 0x90]));
        let page = |name: Option<Vec<u8>>, x: i32| {
            let mut body = [
                chunk(b"flgs", &[0x40, 0, 0, 0x90]),
                list(b"gobj", &layer(x)),
            ]
            .concat();
            if let Some(n) = name {
                body.extend_from_slice(&named(&n));
            }
            list(b"page", &body)
        };
        let kitchen = vec![
            0xa8, 0x53, 0x3f, 0x62, 0xd0, 0x62, 0xd2, 0x89, 0x0a, 0x00, 0x00, 0x00,
        ];
        let mut screen = utf16("ScreenLogo\n");
        screen.extend_from_slice(&[0, 0]);
        let body = [
            chunk(b"mcfg", &mcfg(21, 2_540_000, 2_540_000)),
            master,
            page(None, 0),
            page(Some(kitchen), 1000),
            page(Some(screen), 2000),
            // Only a line feed: no name of its own.
            page(Some(vec![0x0a, 0, 0, 0]), 3000),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRL", &body), 21);
        let names: Vec<&str> = doc.pages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["Page 1", "厨房拐角", "ScreenLogo", "Page 4"],
            "{:?}",
            rep.warnings
        );
    }

    #[test]
    fn cropped_bitmap_object_becomes_a_clip_frame_and_layer_order_is_reversed() {
        // Same bitmap as the test below, placed in a 25.4 mm square.
        let mut bmp = u32s(&[42]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[5, 0, 2, 2, 0, 24, 0, 16]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        let mut c = i32s(&[0, 0, 254_000, 254_000]);
        c.extend_from_slice(&[0; 32]);
        c.extend_from_slice(&u32s(&[42]));
        c.extend_from_slice(&[0; 20]);
        // Crop outline: the lower-left quarter (4 points, move + 3 lines, closed).
        c.extend_from_slice(&u32s(&[4]));
        c.extend_from_slice(&i32s(&[0, 0, 127_000, 0, 127_000, 127_000, 0, 127_000]));
        c.extend_from_slice(&[0x00, 0x40, 0x40, 0x48]);
        let cropped = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_BITMAP, &[(ARG_COORDS, c)])),
        );
        // A plain rectangle stored after the bitmap in the file.
        let rc = i32s(&[2_540_000, 2_540_000]);
        let rect = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, rc)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"bmp ", &bmp),
            list(b"page", &list(b"layr", &[cropped, rect].concat())),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        let shapes = &doc.pages[0].layers[0].shapes;
        // File order is front to back: the rectangle (last in the file) is drawn first.
        assert!(
            matches!(shapes[0].kind, ShapeKind::Rect { .. }),
            "{:?}",
            shapes[0].kind
        );
        match &shapes[1].kind {
            ShapeKind::ClipFrame { frame, contents } => {
                let fb = frame.bounds();
                assert!((fb.width() - 12.7).abs() < 1e-6 && (fb.height() - 12.7).abs() < 1e-6);
                assert_eq!(contents.len(), 1);
                assert!(matches!(contents[0].kind, ShapeKind::Bitmap { .. }));
                let cb = contents[0].bounds();
                assert!((cb.width() - 25.4).abs() < 1e-6);
            }
            other => panic!("expected a ClipFrame, got {other:?}"),
        }
    }

    #[test]
    fn a_crop_of_a_few_hundredths_of_a_small_picture_still_crops() {
        // Same bitmap as the test below, placed in a 25.4 mm square.
        let mut bmp = u32s(&[42]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[5, 0, 2, 2, 0, 24, 0, 16]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        let mut c = i32s(&[-113, -214, 3_415, 3_314]);
        c.extend_from_slice(&[0; 32]);
        c.extend_from_slice(&u32s(&[42]));
        c.extend_from_slice(&[0; 20]);
        // Crop outline: the lower-left quarter (4 points, move + 3 lines, closed).
        c.extend_from_slice(&u32s(&[4]));
        c.extend_from_slice(&i32s(&[0, 0, 3_303, 0, 3_303, 3_100, 0, 3_100]));
        c.extend_from_slice(&[0x00, 0x40, 0x40, 0x48]);
        let cropped = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_BITMAP, &[(ARG_COORDS, c)])),
        );
        // A plain rectangle stored after the bitmap in the file.
        let rc = i32s(&[2_540_000, 2_540_000]);
        let rect = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, rc)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"bmp ", &bmp),
            list(b"page", &list(b"layr", &[cropped, rect].concat())),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        // A picture kept in a rectangle a third of a millimetre wide (its
        // object matrix scales it up) is cropped by 0.0113 on a side: far
        // less than a fixed tolerance of 0.05, still a crop.
        let shapes = &doc.pages[0].layers[0].shapes;
        match &shapes[1].kind {
            ShapeKind::ClipFrame { frame, .. } => {
                let fb = frame.bounds();
                assert!((fb.width() - 0.3303).abs() < 1e-6, "{fb:?}");
                assert!((fb.height() - 0.31).abs() < 1e-6, "{fb:?}");
            }
            other => panic!("expected a ClipFrame, got {other:?}"),
        }
    }

    #[test]
    fn bitmap_chunk_becomes_a_png_shape() {
        // 2 x 2, 24 bpp: rows are 8 bytes (6 + 2 padding), bottom-up.
        let mut bmp = u32s(&[42]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[5, 0, 2, 2, 0, 24, 0, 16]));
        bmp.extend_from_slice(&[0; 32]);
        // bottom row: red, green; top row: blue, white
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        let mut c = i32s(&[0, 0, 254000, 254000]);
        c.extend_from_slice(&[0; 32]);
        c.extend_from_slice(&u32s(&[42]));
        c.extend_from_slice(&[0; 20]);
        c.extend_from_slice(&u32s(&[0]));
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_BITMAP, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"bmp ", &bmp),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Bitmap {
                width_px,
                height_px,
                png,
                rect,
                fx: _,
            } => {
                assert_eq!((*width_px, *height_px), (2, 2));
                assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
                assert_eq!(&png[12..16], b"IHDR");
                assert!((rect.width() - 25.4).abs() < 1e-9);
                // Decode the IDAT and check the top-left pixel is blue.
                let raw = raw_rows(png);
                assert_eq!(&raw[1..5], &[0, 0, 255, 255]);
                assert_eq!(&raw[10..14], &[255, 0, 0, 255]);
            }
            other => panic!("{other:?}"),
        }
    }

    /// A picture printed in a spot ink keeps the ink's description before
    /// its image block, whose start the u32 at byte 20 gives; it was read
    /// at the usual place, found a size of 0 x 0 and the objects showing
    /// it were left out (#3996).
    #[test]
    fn a_bitmap_whose_image_block_starts_later_is_read_where_it_starts() {
        let mut bmp = u32s(&[34]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[5, 0, 2, 2, 0, 24, 0, 16]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        // The ink's description, 100 bytes, between byte 40 and the block.
        let ink: Vec<u8> = (0..100u8).map(|i| i | 1).collect();
        bmp.splice(40..40, ink);
        bmp[20..24].copy_from_slice(&(32u32 + 100).to_le_bytes());
        match decode_bitmap(&bmp, 20, None, 1.0, 1) {
            Some(Ok((id, def))) => {
                assert_eq!(id, 34);
                assert_eq!((def.width_px, def.height_px), (2, 2));
                let raw = raw_rows(&def.png);
                assert_eq!(&raw[1..5], &[0, 0, 255, 255]);
            }
            Some(Err(note)) => panic!("{note}"),
            None => panic!("not read"),
        }
    }

    /// A picture of 16 bits a channel (48 bits a pixel, little-endian
    /// B, G, R) was left out with "48 bits per pixel not supported", so a
    /// large photo of the drawing was missing (#4440).
    #[test]
    fn a_bitmap_of_sixteen_bits_a_channel_is_read() {
        let mut bmp = u32s(&[69]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[12, 0, 2, 1, 0, 48, 0, 12]));
        bmp.extend_from_slice(&[0; 32]);
        // Red (189, 14, 21) then blue, each channel as value * 257.
        bmp.extend_from_slice(&[0x15, 0x15, 0x0e, 0x0e, 0xbd, 0xbd]);
        bmp.extend_from_slice(&[0xff, 0xff, 0, 0, 0, 0]);
        match decode_bitmap(&bmp, 27, None, 1.0, 1) {
            Some(Ok((id, def))) => {
                assert_eq!(id, 69);
                assert_eq!((def.width_px, def.height_px), (2, 1));
                let raw = raw_rows(&def.png);
                assert_eq!(&raw[1..5], &[189, 14, 21, 255]);
                assert_eq!(&raw[5..9], &[0, 0, 255, 255]);
            }
            Some(Err(note)) => panic!("{note}"),
            None => panic!("not read"),
        }
    }

    /// Objects naming one bitmap record share one copy of its picture.
    #[test]
    fn objects_naming_one_bitmap_share_its_picture() {
        let mut bmp = u32s(&[42]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[5, 0, 2, 2, 0, 24, 0, 16]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        let mut c = i32s(&[0, 0, 254000, 254000]);
        c.extend_from_slice(&[0; 32]);
        c.extend_from_slice(&u32s(&[42]));
        c.extend_from_slice(&[0; 20]);
        c.extend_from_slice(&u32s(&[0]));
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_BITMAP, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"bmp ", &bmp),
            list(
                b"page",
                &list(b"layr", &[obj.clone(), obj.clone(), obj].concat()),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 3, "{:?}", rep.warnings);
        let pictures: Vec<&tracedraw_core::SharedBytes> = doc.pages[0]
            .layers
            .iter()
            .flat_map(|l| &l.shapes)
            .filter_map(|s| match &s.kind {
                ShapeKind::Bitmap { png, .. } => Some(png),
                _ => None,
            })
            .collect();
        assert_eq!(pictures.len(), 3);
        assert!(pictures
            .iter()
            .all(|p| tracedraw_core::SharedBytes::ptr_eq(p, pictures[0])));
    }

    /// A picture of colour model 99 (one grey byte per pixel, no palette),
    /// as a bitmap transparency stores its picture, is read as greys; it
    /// was dropped, so a picture fill naming it had no image and its
    /// object came in opaque (#2691, a version 22 file).
    #[test]
    fn grey_model_99_bitmaps_have_no_palette() {
        // 2 x 2, model 99, 8 bpp, stride 4: bottom row 10, 200; top 0, 255.
        let mut bmp = u32s(&[5]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[BITMAP_GREY_MASK, 1, 2, 2, 1, 8, 4, 8]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[10, 200, 0, 0, 0, 255, 0, 0]);
        let mut c = i32s(&[0, 0, 254000, 254000]);
        c.extend_from_slice(&[0; 32]);
        c.extend_from_slice(&u32s(&[5]));
        c.extend_from_slice(&[0; 20]);
        c.extend_from_slice(&u32s(&[0]));
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_BITMAP, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"bmp ", &bmp),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let ShapeKind::Bitmap { png, .. } = &first_shape(&doc).kind else {
            panic!("a bitmap");
        };
        let raw = raw_rows(png);
        // Top row first: 0 and 255, then 10 and 200, as opaque greys.
        assert_eq!(&raw[1..9], &[0, 0, 0, 255, 255, 255, 255, 255]);
        assert_eq!(&raw[10..18], &[10, 10, 10, 255, 200, 200, 200, 255]);
    }

    /// Black and white, grey and indexed pictures keep their colour
    /// mode, which the program reads from the PNG: a 1-bit grey PNG, an
    /// 8-bit grey one and one with a palette (#6554). They opened as RGB
    /// pictures.
    #[test]
    fn black_and_white_grey_and_indexed_pictures_keep_their_mode() {
        let ihdr = |png: &[u8]| (png[24], png[25]);
        let read = |bmp: &[u8]| match decode_bitmap(bmp, 27, None, 1.0, 1) {
            Some(Ok((_, def))) => def,
            Some(Err(note)) => panic!("{note}"),
            None => panic!("not read"),
        };
        // Model 6, 1 bit, no palette, 2 x 1: white, black.
        let mut bw = u32s(&[1]);
        bw.extend_from_slice(&[0; 50]);
        bw.extend_from_slice(&u32s(&[6, 0, 2, 1, 0, 1, 0, 4]));
        bw.extend_from_slice(&[0; 32]);
        bw.extend_from_slice(&[0b1000_0000, 0, 0, 0]);
        let def = read(&bw);
        assert_eq!(ihdr(&def.png), (1, 0), "a 1-bit grey PNG");
        assert_eq!(
            &raw_rows(&def.png)[1..9],
            &[255, 255, 255, 255, 0, 0, 0, 255]
        );
        // Coloured by its outline, it stays black and white, marked so.
        let mut s = Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Bitmap {
                rect: Rect::new(0.0, 0.0, 2.0, 1.0),
                width_px: 2,
                height_px: 1,
                png: def.png.clone(),
                fx: None,
            },
        );
        s.stroke = Some(tracedraw_core::Stroke {
            color: Color::rgb8(33, 30, 31),
            ..Default::default()
        });
        colour_mono_bitmap(&mut s, [[0, 0, 0], [255, 255, 255]], &mut HashMap::new());
        let ShapeKind::Bitmap { png, .. } = &s.kind else {
            panic!("a picture")
        };
        assert!(png_is_black_white(png) && ihdr(png) == (8, 3));
        assert_eq!(&raw_rows(png)[1..9], &[255, 255, 255, 255, 33, 30, 31, 255]);
        // Model 5, 8 bits grey, 2 x 1: 10, 200.
        let mut grey = u32s(&[2]);
        grey.extend_from_slice(&[0; 50]);
        grey.extend_from_slice(&u32s(&[5, 0, 2, 1, 0, 8, 0, 4]));
        grey.extend_from_slice(&[0; 32]);
        grey.extend_from_slice(&[10, 200, 0, 0]);
        let def = read(&grey);
        assert_eq!(ihdr(&def.png), (8, 0), "an 8-bit grey PNG");
        assert_eq!(
            &raw_rows(&def.png)[1..9],
            &[10, 10, 10, 255, 200, 200, 200, 255]
        );
        // Model 10, 8 bits indexed, 2 x 1, palette red, blue.
        let mut indexed = u32s(&[3]);
        indexed.extend_from_slice(&[0; 50]);
        indexed.extend_from_slice(&u32s(&[10, 0, 2, 1, 0, 8, 0, 4]));
        indexed.extend_from_slice(&[0; 32]);
        indexed.extend_from_slice(&[0, 0, 2, 0, 0, 0, 255, 255, 0, 0]);
        indexed.extend_from_slice(&[0, 1, 0, 0]);
        let def = read(&indexed);
        assert_eq!(ihdr(&def.png), (8, 3), "a palette PNG");
        assert_eq!(&raw_rows(&def.png)[1..9], &[255, 0, 0, 255, 0, 0, 255, 255]);
        // 24 bits stays RGB.
        let mut rgb = u32s(&[4]);
        rgb.extend_from_slice(&[0; 50]);
        rgb.extend_from_slice(&u32s(&[1, 0, 1, 1, 0, 24, 0, 4]));
        rgb.extend_from_slice(&[0; 32]);
        rgb.extend_from_slice(&[0, 0, 255, 0]);
        assert_eq!(ihdr(&read(&rgb).png), (8, 2));
    }

    #[test]
    fn bitmap_masks_make_pixels_clear() {
        // 2 x 2, 24 bpp, then a mask block: "RI", its length, 4 zero bytes,
        // a 78-byte header (model 99, 1, width, height, 1 plane, 8 bits,
        // stride, size) and one byte per pixel, bottom row first.
        let mut bmp = u32s(&[42]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[1, 0, 2, 2, 0, 24, 0, 16]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        let mask_at = bmp.len();
        bmp[24..28].copy_from_slice(&((mask_at - 8) as u32).to_le_bytes());
        let mut mask = b"RI".to_vec();
        mask.extend_from_slice(&u32s(&[78 + 8, 0, 78, 99, 1, 2, 2, 1, 8, 4, 8]));
        mask.resize(78, 0);
        mask.extend_from_slice(&[255, 0, 0, 0]); // bottom row: opaque, clear
        mask.extend_from_slice(&[0, 128, 0, 0]); // top row: clear, half
        bmp.extend_from_slice(&mask);
        let alpha = |bmp: &[u8]| {
            let mut c = i32s(&[0, 0, 254000, 254000]);
            c.extend_from_slice(&[0; 32]);
            c.extend_from_slice(&u32s(&[42]));
            c.extend_from_slice(&[0; 20]);
            c.extend_from_slice(&u32s(&[0]));
            let obj = list(
                b"obj ",
                &chunk(b"loda", &loda(OBJ_BITMAP, &[(ARG_COORDS, c)])),
            );
            let body = [
                chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
                chunk(b"bmp ", bmp),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            let ShapeKind::Bitmap { png, .. } = &first_shape(&doc).kind else {
                panic!("a bitmap");
            };
            let raw = raw_rows(png);
            // Rows of a filter byte and two RGBA pixels, top row first.
            [raw[4], raw[8], raw[13], raw[17]]
        };
        assert_eq!(alpha(&bmp), [0, 128, 255, 0]);
        // Sampled down as it is read, the mask is read from its rows in
        // the chunk (#5003): every other pixel of every other row.
        let Some(Ok((_, small))) = decode_bitmap(&bmp, 13, None, 0.5, 1) else {
            panic!("a smaller bitmap");
        };
        assert_eq!((small.width_px, small.height_px), (1, 1));
        assert_eq!(raw_rows(&small.png)[4], 0, "the top left pixel's alpha");
        // A mask that does not match the image is ignored.
        let mut odd = bmp.clone();
        odd[mask_at + 22] = 3; // width 3
        assert_eq!(alpha(&odd), [255; 4]);
        let mut odd = bmp.clone();
        odd[mask_at] = b'X';
        assert_eq!(alpha(&odd), [255; 4]);
        let mut short = bmp.clone();
        short.truncate(short.len() - 3);
        assert_eq!(alpha(&short), [255; 4]);
    }

    #[test]
    fn cmyk_bitmaps_are_read_as_ink() {
        // 2 x 1, colour model 3, 32 bpp: C, M, Y, K bytes, 0 for no ink.
        let mut bmp = u32s(&[42]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[BITMAP_CMYK, 0, 2, 1, 0, 32, 0, 8]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[255, 0, 0, 0, 0, 0, 0, 128]); // cyan, half black
        let mut c = i32s(&[0, 0, 254000, 254000]);
        c.extend_from_slice(&[0; 32]);
        c.extend_from_slice(&u32s(&[42]));
        c.extend_from_slice(&[0; 20]);
        c.extend_from_slice(&u32s(&[0]));
        let obj = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_BITMAP, &[(ARG_COORDS, c)])),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"bmp ", &bmp),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        // The object keeps the CMYK colour mode (#1254).
        assert!(first_shape(&doc).cmyk_bitmap);
        let ShapeKind::Bitmap { png, .. } = &first_shape(&doc).kind else {
            panic!("a bitmap");
        };
        let raw = raw_rows(png);
        // Without a profile: as the drawing's CMYK colours show, through
        // the built-in press model; one minus the ink times one minus the
        // black made a full cyan (0, 255, 255) and pictures far brighter
        // than the objects round them (#5450).
        let press = |c: f32, k: f32| {
            tracedraw_core::Color::Cmyk { c, m: 0.0, y: 0.0, k }
                .to_rgb_f32_builtin()
                .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as i32)
        };
        let near = |got: &[u8], want: [i32; 3]| {
            got[..3]
                .iter()
                .zip(want)
                .all(|(g, w)| (*g as i32 - w).abs() <= 2)
                && got[3] == 255
        };
        assert!(near(&raw[1..5], press(1.0, 0.0)), "{:?} {:?}", &raw[1..5], press(1.0, 0.0));
        assert!(near(&raw[5..9], press(0.0, 128.0 / 255.0)), "{:?}", &raw[5..9]);
        assert_ne!(&raw[1..5], &[0, 255, 255, 255]);
        // The ink bytes are kept for separations (#1659): one grey plane
        // per ink, cyan, magenta, yellow, black, fitting the pixels.
        let inks = first_shape(&doc).picture_inks.clone().expect("inks kept");
        assert!(inks.fits(png));
        let planes: Vec<u8> = raw_rows(&inks.png)
            .chunks(9)
            .flat_map(|row| [row[1], row[5]])
            .collect();
        assert_eq!(planes, [255, 0, 0, 0, 0, 0, 0, 128]);
        // The rendering intent reaches the pictures: on a paper darker than
        // white, absolute colorimetric shows its shade.
        use tracedraw_core::icc::{test_profiles as tp, Intent};
        let icc = tp::Builder::new(b"prtr", b"CMYK", b"Lab ", 2)
            .tag(b"wtpt", tp::xyz_tag([0.77, 0.8, 0.66]))
            .tag(b"A2B0", tp::lut16_cmyk_lab_tag())
            .build();
        // Read through the file's own profile, as a file opens; the
        // setting goes back to its default even when an assert fails.
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                set_cmyk_picture_intent(Intent::default(), false);
            }
        }
        let _reset = Reset;
        let tree = crate::riff::parse(&riff(b"CDRD", &body)).unwrap();
        let pixels = |icc: &[u8], intent, black_point| {
            set_cmyk_picture_intent(intent, black_point);
            let (doc, _) =
                parse_document_with(&tree, &riff(b"CDRD", &body), Version(13), Some(icc));
            let ShapeKind::Bitmap { png, .. } = &first_shape(&doc).kind else {
                panic!("a bitmap");
            };
            raw_rows(png)
        };
        let relative = pixels(&icc, Intent::RelativeColorimetric, false);
        let absolute = pixels(&icc, Intent::AbsoluteColorimetric, false);
        assert_ne!(relative, absolute);
        // Black point compensation reaches them too, on a profile whose
        // black is a mid grey.
        let grey_black = tp::mba_cmyk_profile();
        let plain = pixels(&grey_black, Intent::RelativeColorimetric, false);
        let compensated = pixels(&grey_black, Intent::RelativeColorimetric, true);
        assert_ne!(plain, compensated);
        // Through a table, the table decides.
        let lut =
            tracedraw_core::icc::CmykLut::with_points(3, |[c, _, _, k]| Some([1.0 - c, 0.5, k]))
                .unwrap();
        assert_eq!(cmyk_pixel([255, 0, 0, 255], Some(&lut)), [0, 128, 255, 255]);
        // A profile that is not CMYK is not used.
        let tree = crate::riff::parse(&riff(b"CDRD", &body)).unwrap();
        let (doc, _) =
            parse_document_with(&tree, &riff(b"CDRD", &body), Version(13), Some(b"junk"));
        assert!(matches!(first_shape(&doc).kind, ShapeKind::Bitmap { .. }));
    }

    #[test]
    fn large_cmyk_bitmap_decodes_in_bands_with_inks_intact() {
        let (w, h): (u32, u32) = (2000, 2001);
        let byte_len = w as usize * h as usize * 4;
        let mut bmp = u32s(&[99]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[BITMAP_CMYK, 0, w, h, 0, 32, 0, byte_len as u32]));
        bmp.extend_from_slice(&[0; 32]);
        let mut pixels = vec![0u8; byte_len];
        pixels[0..4].copy_from_slice(&[255, 0, 0, 0]);
        let top_last = ((h as usize - 1) * w as usize + (w as usize - 1)) * 4;
        pixels[top_last..top_last + 4].copy_from_slice(&[0, 255, 0, 0]);
        bmp.extend_from_slice(&pixels);
        let lut = tracedraw_core::icc::CmykLut::with_points(3, |[c, m, _, k]| {
            Some([(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), 1.0 - k])
        })
        .unwrap();
        let (_, def) = decode_bitmap(&bmp, 13, Some(&lut), 1.0, 4)
            .expect("header")
            .expect("decoded");
        let (_, serial) = decode_bitmap(&bmp, 13, Some(&lut), 1.0, 1)
            .expect("header")
            .expect("decoded serially");
        assert_eq!(serial.png, def.png);
        assert_eq!(
            serial.inks.as_ref().map(|ink| &ink.png),
            def.inks.as_ref().map(|ink| &ink.png)
        );
        assert!(bitmap_work_bytes(&bmp, 13, 1.0) > (byte_len * 2) as u64);
        assert!(bitmap_work_bytes(&bmp, 13, 0.5) < bitmap_work_bytes(&bmp, 13, 1.0));
        assert_eq!((def.width_px, def.height_px), (w, h));
        let inks = def.inks.as_ref().expect("inks kept");
        assert!(inks.fits(&def.png));
        let pm = tiny_skia::Pixmap::decode_png(&def.png).expect("png");
        let top = pm.pixel(w - 1, 0).expect("top").demultiply();
        assert_eq!([top.red(), top.green(), top.blue()], [255, 0, 255]);
        let bot = pm.pixel(0, h - 1).expect("bot").demultiply();
        assert_eq!([bot.red(), bot.green(), bot.blue()], [0, 255, 255]);
    }

    #[test]
    fn pattern_fill_version_13_reads_both_colours() {
        let mut p = vec![0u8; 8];
        p.extend_from_slice(&u32s(&[77])); // pattern id
        p.extend_from_slice(&i32s(&[254000, 254000]));
        p.extend_from_slice(&[0; 4]);
        p.extend_from_slice(&u16s(&[0]));
        p.push(0); // flags
        p.extend_from_slice(&[0; 6]);
        p.extend_from_slice(&color_bgr(1, 2, 3));
        p.extend_from_slice(&[0; 10]);
        p.extend_from_slice(&color_bgr(4, 5, 6));
        let mut fild = u32s(&[5, 1300, (p.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[7]));
        fild.extend_from_slice(&p);
        let main = riff(b"CDRD", &chunk(b"fild", &fild));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 13);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        match &ctx.fills[&5].fill {
            Fill::Pattern(Pattern::TwoColor {
                front,
                back,
                size_mm,
                ..
            }) => {
                assert_eq!(*front, Color::rgb8(1, 2, 3));
                assert_eq!(*back, Color::rgb8(4, 5, 6));
                assert!((size_mm - 25.4).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn malformed_payloads_do_not_panic() {
        let junk: Vec<Vec<u8>> = vec![
            vec![],
            vec![1],
            u32s(&[0xffff_ffff; 5]),
            u32s(&[20, 3, 0xffff_fff0, 0xffff_fff0, 3]),
            u32s(&[1, 0xffff_ffff, 0xffff_ffff, 0x4000_0000, 0x4000_0000, 1]),
            vec![0x47; 97],
        ];
        for j in &junk {
            let text_obj = list(
                b"obj ",
                &[
                    chunk(
                        b"loda",
                        &loda(
                            OBJ_ARTISTIC_TEXT,
                            &[(ARG_COORDS, j.clone()), (ARG_STYLE, j.clone())],
                        ),
                    ),
                    chunk(b"txsm", j),
                ]
                .concat(),
            );
            let body = [
                chunk(b"fild", j),
                chunk(b"outl", j),
                chunk(b"bmp ", j),
                chunk(b"bmpf", j),
                chunk(b"arrw", j),
                chunk(b"font", j),
                list(b"stlt", j),
                chunk(b"mcfg", j),
                list(
                    b"page",
                    &list(
                        b"layr",
                        &[
                            list(b"obj ", &[chunk(b"loda", j), chunk(b"trfd", j)].concat()),
                            text_obj,
                        ]
                        .concat(),
                    ),
                ),
            ]
            .concat();
            for v in [3u16, 5, 6, 7, 9, 12, 13, 15, 16, 17] {
                let (doc, _) = parse(&riff(b"CDR9", &body), v);
                assert_eq!(doc.pages.len(), 1);
            }
        }
    }

    // Text: font table, txsm layouts, style table.

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    /// `font` chunk payload (version 12+: UTF-16LE name).
    fn font_chunk(id: u16, name: &str) -> Vec<u8> {
        let mut f = u16s(&[id, 0]);
        f.extend_from_slice(&u32s(&[0]));
        f.extend_from_slice(&[0; 10]);
        f.extend_from_slice(&utf16(name));
        f.extend_from_slice(&[0, 0]);
        f
    }

    /// Before version 13: solid fill (`fild`: id, type 1, 2 unknown, colour).
    fn solid_fild(id: u32, rgb: (u8, u8, u8)) -> Vec<u8> {
        let mut fild = u32s(&[id]);
        fild.extend_from_slice(&u16s(&[1, 0]));
        fild.extend_from_slice(&color_bgr(rgb.0, rgb.1, rgb.2));
        fild
    }

    /// version 13+ solid fill with a property list holding one colour.
    pub(crate) fn solid_fild_v13(id: u32, rgb: (u8, u8, u8)) -> Vec<u8> {
        let mut props = vec![0x01u8];
        props.extend_from_slice(&12u32.to_le_bytes());
        props.extend_from_slice(&color_bgr(rgb.0, rgb.1, rgb.2));
        props.push(0x00);
        let mut solid = u32s(&[1300, props.len() as u32]);
        solid.extend_from_slice(&props);
        let mut fild = u32s(&[id, 1300, (solid.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[1]));
        fild.extend_from_slice(&solid);
        fild
    }

    /// One style record of the 7 to version 15 `txsm` layout.
    pub(crate) struct Style7 {
        pub(crate) chars: u16,
        pub(crate) font: Option<u16>,
        pub(crate) flags: Option<u32>,
        pub(crate) size_units: Option<i32>,
        pub(crate) fill: Option<u32>,
    }

    pub(crate) fn txsm7(v: u16, frame: bool, styles: &[Style7], text: &str) -> Vec<u8> {
        txsm7_opt(v, frame, styles, text, false)
    }

    fn txsm7_opt(v: u16, frame: bool, styles: &[Style7], text: &str, on_path: bool) -> Vec<u8> {
        let mut t = u32s(&[frame as u32]);
        t.extend_from_slice(&[0; 32]);
        if v >= 15 {
            t.push(0);
        }
        t.extend_from_slice(&u32s(&[1])); // frames
        t.extend_from_slice(&u32s(&[1])); // frame id
        t.extend_from_slice(&[0; 48]);
        if on_path {
            t.extend_from_slice(&u32s(&[1]));
            let mut n = 4 + 28;
            if v >= 13 {
                n += 8;
            }
            if v >= 15 {
                n += 8;
            }
            t.extend_from_slice(&vec![0u8; n]);
        } else {
            t.extend_from_slice(&u32s(&[0])); // not on a path
            if v >= 15 {
                t.extend_from_slice(&[0; 8]);
            }
        }
        if !frame {
            t.extend_from_slice(&vec![
                0u8;
                if v >= 15 {
                    40
                } else if v >= 14 {
                    36
                } else {
                    34
                }
            ]);
        } else if v >= 15 {
            t.extend_from_slice(&[0; 4]);
        }
        t.extend_from_slice(&u32s(&[1])); // paragraphs
        t.extend_from_slice(&u32s(&[0])); // style id
        t.push(0);
        if v >= 13 && frame {
            t.push(0);
        }
        t.extend_from_slice(&u32s(&[styles.len() as u32]));
        for s in styles {
            t.extend_from_slice(&u16s(&[s.chars]));
            let mut flags = 0u8;
            if s.font.is_some() {
                flags |= 0x01;
            }
            if s.flags.is_some() {
                flags |= 0x02;
            }
            if s.size_units.is_some() {
                flags |= 0x04;
            }
            if s.fill.is_some() {
                flags |= 0x40;
            }
            t.push(flags);
            t.push(0); // fl3
            if let Some(f) = s.font {
                t.extend_from_slice(&u16s(&[f, 0]));
            }
            if let Some(f) = s.flags {
                t.extend_from_slice(&u32s(&[f]));
            }
            if let Some(sz) = s.size_units {
                t.extend_from_slice(&i32s(&[sz]));
            }
            if let Some(f) = s.fill {
                t.extend_from_slice(&u32s(&[f]));
                if v >= 13 {
                    t.extend_from_slice(&[0; 48]);
                }
            }
        }
        let n = text.chars().count() as u32;
        t.extend_from_slice(&u32s(&[n]));
        t.extend_from_slice(&vec![0u8; n as usize * if v >= 12 { 8 } else { 4 }]);
        if v >= 12 {
            let bytes = utf16(text);
            t.extend_from_slice(&u32s(&[bytes.len() as u32]));
            t.extend_from_slice(&bytes);
        } else {
            t.extend_from_slice(text.as_bytes());
        }
        t.push(0); // no path
        t
    }

    /// A paragraph text frame of two columns (#1852: the fourth and
    /// fifth frames of the combination files, versions 7 to 15): the
    /// frame's block holds the column count (at byte 4, at byte 8 from
    /// version 15) and a width and gutter for each column, so it is 8
    /// bytes longer a column. Read as one column, the paragraph count came
    /// from the wrong place and the frames were dropped as empty.
    #[test]
    fn a_two_column_frame_of_versions_9_to_15_keeps_its_text() {
        let style = || Style7 {
            chars: 3,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        };
        for v in 9u16..=15 {
            let mut t = txsm7(v, false, &[style()], "abc");
            let start = if v >= 15 { 105 } else { 96 };
            let base = if v >= 15 {
                40
            } else if v >= 14 {
                36
            } else {
                34
            };
            let at = start + if v >= 15 { 8 } else { 4 };
            t[at..at + 4].copy_from_slice(&2u32.to_le_bytes());
            // The second column's width and gutter.
            let cols = start + base;
            t.splice(cols..cols, i32s(&[780_380, 288_736]));
            let txsm = text::read_txsm(&t, v, 0, &mut |w| panic!("{v}: {w}")).expect("txsm");
            let text: String = txsm
                .paragraphs
                .iter()
                .flat_map(|p| p.runs.iter().map(|r| r.text.clone()))
                .collect();
            assert_eq!(text, "abc", "{v}");
            // Two columns, the gutter after the first (zero here).
            assert_eq!(txsm.columns.map(|c| c.0), Some(2), "{v}");
        }
    }

    /// An empty text object in a version 10 file (#4330): a text with no
    /// text record and one whose record holds no letters are not counted
    /// as objects that could not be read.
    #[test]
    fn an_empty_text_is_not_an_unread_object() {
        let obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 0]))]),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(10, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (_, rep) = parse(&riff(b"CDRA", &body), 10);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        let (_, rep) = text_doc(
            12,
            b"CDRC",
            Vec::new(),
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, i32s(&[0, 0]))],
            txsm7(12, false, &[], ""),
        );
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
    }

    fn text_doc(
        v: u16,
        form: &[u8; 4],
        tables: Vec<u8>,
        kind: u32,
        args: &[(u32, Vec<u8>)],
        txsm: Vec<u8>,
    ) -> (Document, ParseReport) {
        let obj = list(
            b"obj ",
            &[chunk(b"loda", &loda(kind, args)), chunk(b"txsm", &txsm)].concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            tables,
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        parse(&riff(form, &body), v)
    }

    /// Text set in a face named with a leading `@` (#1544: the vertical
    /// form of an East Asian face, the line turned a quarter clockwise by
    /// its transform) reads as vertical text in the face of that name,
    /// in the same place: the layout's own quarter turn replaces the
    /// transform's. Text in a face without the `@`, a face named `@`
    /// alone, or with only some runs in an `@` face stays horizontal.
    #[test]
    fn text_in_an_at_face_is_vertical_text() {
        let style = |chars: u16, font: u16| Style7 {
            chars,
            font: Some(font),
            flags: None,
            size_units: Some(127_000),
            fill: None,
        };
        let read = |names: &[(u16, &str)], styles: &[Style7], text: &str| {
            let tables = names
                .iter()
                .map(|(id, n)| chunk(b"font", &font_chunk(*id, n)))
                .collect::<Vec<_>>()
                .concat();
            let (doc, rep) = text_doc(
                12,
                b"CDRC",
                tables,
                OBJ_ARTISTIC_TEXT,
                &[(ARG_COORDS, i32s(&[0, 0]))],
                txsm7(12, false, styles, text),
            );
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).clone()
        };
        let s = read(&[(3, "@SimHei")], &[style(4, 3)], "小儿先天");
        let ShapeKind::Text {
            spans,
            para,
            origin,
            ..
        } = &s.kind
        else {
            panic!("{:?}", s.kind);
        };
        assert!(para.vertical && para.columns_from_right());
        assert_eq!(spans[0].font_family, "SimHei");
        // The column starts where the line started (the page centre) and
        // runs where the line ran: to the right, as this object's
        // transform does not turn it (a file's turns it down the page).
        let turn = tracedraw_core::document::vertical_line_frame();
        let start = s.transform * *origin;
        let down = s.transform * (*origin + (turn * Point::new(10.0, 0.0)).to_vec2());
        assert!(
            (start - Point::new(127.0, 127.0)).hypot() < 1e-6,
            "{start:?}"
        );
        assert!((down - Point::new(137.0, 127.0)).hypot() < 1e-6, "{down:?}");
        for (names, styles, text) in [
            (vec![(3, "SimHei")], vec![style(4, 3)], "小儿先天"),
            (vec![(3, "@")], vec![style(4, 3)], "小儿先天"),
            (
                vec![(3, "@SimHei"), (4, "Arial")],
                vec![style(2, 3), style(2, 4)],
                "小儿ab",
            ),
        ] {
            let s = read(&names, &styles, text);
            let ShapeKind::Text { spans, para, .. } = &s.kind else {
                panic!("{:?}", s.kind);
            };
            assert!(!para.vertical, "{names:?}");
            assert_eq!(spans[0].font_family, names[0].1);
            let [a, b, c, d, e, f] = s.transform.as_coeffs();
            assert!(
                (a - 1.0).abs() + b.abs() + c.abs() + (d - 1.0).abs() < 1e-9
                    && (e - 127.0).abs() + (f - 127.0).abs() < 1e-9,
                "{:?}",
                s.transform
            );
        }
    }

    /// A paragraph frame in an `@` face turns with its text: its box is
    /// the same box on the page, its width and height swapped.
    #[test]
    fn a_frame_in_an_at_face_turns_with_its_text() {
        let mut kind = ShapeKind::Text {
            spans: vec![TextSpan::new("縦", "@SimHei", 12.0)],
            origin: Point::new(1.0, 2.0),
            frame: Some(Size::new(30.0, 10.0)),
            align: TextAlign::Left,
            para: tracedraw_core::document::ParagraphStyle::default(),
            on_path: None,
        };
        let turn = vertical_font_text(&mut kind).expect("turned");
        let ShapeKind::Text { origin, frame, .. } = &kind else {
            panic!("{kind:?}");
        };
        let f = frame.expect("frame");
        assert_eq!((f.width, f.height), (10.0, 30.0));
        let new_box = Rect::new(origin.x, origin.y, origin.x + f.width, origin.y + f.height);
        let back = (turn * new_box.to_path(0.01)).bounding_box();
        assert!(
            (back.x0 - 1.0).abs() < 1e-9 && (back.y0 - 2.0).abs() < 1e-9,
            "{back:?}"
        );
        assert!(
            (back.x1 - 31.0).abs() < 1e-9 && (back.y1 - 12.0).abs() < 1e-9,
            "{back:?}"
        );
        // Once vertical, nothing more changes.
        assert!(vertical_font_text(&mut kind).is_none());
    }

    #[test]
    fn artistic_text_version_12_runs_family_size_bold_and_fill() {
        let styles = [
            Style7 {
                chars: 5,
                font: Some(3),
                flags: Some(0x1000),
                size_units: Some(127_000),
                fill: Some(9),
            },
            Style7 {
                chars: 6,
                font: None,
                flags: None,
                size_units: Some(63_500),
                fill: None,
            },
        ];
        let tables = [
            chunk(b"font", &font_chunk(3, "Verdana")),
            chunk(b"fild", &solid_fild(7, (255, 0, 0))),
            chunk(b"fild", &solid_fild(9, (0, 0, 255))),
        ]
        .concat();
        let (doc, rep) = text_doc(
            12,
            b"CDRC",
            tables,
            OBJ_ARTISTIC_TEXT,
            &[
                (ARG_COORDS, i32s(&[254_000, 127_000])),
                (ARG_FILL, u32s(&[7])),
            ],
            txsm7(12, false, &styles, "Hello World"),
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert_eq!(s.fill, Fill::Solid(Color::rgb8(255, 0, 0)));
        match &s.kind {
            ShapeKind::Text {
                spans,
                origin,
                frame,
                align,
                ..
            } => {
                // Before version 13 the coordinates argument holds record
                // ids; the text starts at the origin.
                assert!(origin.x.abs() < 1e-9 && origin.y.abs() < 1e-9, "{origin:?}");
                assert!(frame.is_none());
                assert_eq!(*align, TextAlign::Left);
                assert_eq!(spans.len(), 2, "{spans:?}");
                assert_eq!(spans[0].text, "Hello");
                assert_eq!(spans[0].font_family, "Verdana");
                assert!((spans[0].size_pt - 36.0).abs() < 1e-9);
                assert!(spans[0].bold && !spans[0].italic);
                assert_eq!(spans[0].fill, Some(Fill::Solid(Color::rgb8(0, 0, 255))));
                assert_eq!(spans[1].text, " World");
                assert_eq!(spans[1].font_family, DEFAULT_FAMILY);
                assert!((spans[1].size_pt - 18.0).abs() < 1e-9);
                assert!(!spans[1].bold);
                assert_eq!(spans[1].fill, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn group_lists_become_groups_and_text_on_path_follows_the_curve() {
        let styles = [Style7 {
            chars: 5,
            font: None,
            flags: None,
            size_units: Some(127_000),
            fill: None,
        }];
        // A curve from (0,0) to (50.8,0) mm and a text flagged "on path",
        // together in a group; a plain rectangle outside the group.
        let mut coords = u32s(&[2]);
        coords.extend_from_slice(&i32s(&[0, 0, 508_000, 0]));
        coords.extend_from_slice(&[0x08, 0x40]);
        let curve = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_CURVE, &[(ARG_COORDS, coords)])),
        );
        let text = list(
            b"obj ",
            &[
                chunk(
                    b"loda",
                    &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 0]))]),
                ),
                chunk(b"txsm", &txsm7_opt(12, false, &styles, "Hello", true)),
            ]
            .concat(),
        );
        // Front to back in the file: text, curve.
        let grp = list(b"grp ", &[text, curve].concat());
        let rect = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[254_000, 254_000, 0]))]),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(12, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &[grp, rect].concat())),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        let layer = &doc.pages[0].layers[0];
        // File order front to back, ours bottom to top: rect, then group.
        assert_eq!(layer.shapes.len(), 2, "{:?}", rep.warnings);
        assert!(matches!(layer.shapes[0].kind, ShapeKind::Rect { .. }));
        let ShapeKind::Group { children } = &layer.shapes[1].kind else {
            panic!("{:?}", layer.shapes[1].kind);
        };
        assert_eq!(children.len(), 2);
        assert!(matches!(children[0].kind, ShapeKind::Path { .. }));
        match &children[1].kind {
            ShapeKind::Text { on_path, spans, .. } => {
                assert_eq!(spans[0].text, "Hello");
                let p = on_path.as_ref().expect("text on path");
                let b = p.path.bounding_box();
                assert!((b.width() - 50.8).abs() < 1e-6, "{b:?}");
                assert!(children[1].data.is_empty());
                // Tied to its curve, so it follows edits of it (#6812).
                let src = p.source.expect("the text is tied to its path");
                assert_eq!(src.shape, children[0].id);
                assert_eq!(Some(src.uid), children[0].uid);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(rep.shapes, 2);
        // Bending the curve once the file is open bends the text too.
        let curve = children[0].id;
        let text = children[1].id;
        let before = match &children[1].kind {
            ShapeKind::Text { on_path: Some(p), .. } => p.path.clone(),
            _ => unreachable!(),
        };
        let mut engine = tracedraw_core::Engine::new(doc.clone());
        let mut bent = tracedraw_core::geometry::BezPath::new();
        bent.move_to((0.0, 0.0));
        bent.quad_to((25.4, 20.0), (50.8, 0.0));
        engine
            .run(&tracedraw_core::Command::SetShapeKind {
                shape: curve,
                kind: ShapeKind::Path {
                    path: bent,
                    closed: false,
                },
            })
            .expect("bend the curve");
        let after = match &engine.document().find_shape(text).expect("text").kind {
            ShapeKind::Text { on_path: Some(p), .. } => p.path.clone(),
            other => panic!("{other:?}"),
        };
        assert_ne!(after, before, "the text follows its curve");
    }

    /// A version 21 artistic text record fitted to a path: the frame's
    /// path settings (placement 4, `offset` and `distance` in file units,
    /// both mirror flags or none) and 24 bytes of path data per letter.
    fn txsm21_on_path(text: &str, offset: i32, distance: i32, mirror: bool) -> Vec<u8> {
        let mut t = u32s(&[0]); // no frame flag (artistic text)
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u16s(&[2100]));
        t.extend_from_slice(&[0; 3]);
        t.extend_from_slice(&u32s(&[1, 1])); // one frame, id 1
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[1])); // on a path
        let m = i32::from(mirror);
        t.extend_from_slice(&i32s(&[0, 4, 0, 16082, offset, 0, distance, 1, m, m]));
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&[0; 16]);
        t.extend_from_slice(&u32s(&[0]));
        t.extend_from_slice(&u32s(&[1])); // one paragraph
        t.extend_from_slice(&u32s(&[0]));
        t.push(0);
        t.extend_from_slice(&style_string(21, r#"{"character":{"font":5,"size":24}}"#));
        t.extend_from_slice(&u32s(&[0])); // no style records
        let n = text.len() as u32;
        t.extend_from_slice(&u32s(&[n]));
        for _ in 0..n {
            t.extend_from_slice(&u16s(&[0]));
            t.push(0xfe);
            t.extend_from_slice(&[0; 5]);
        }
        t.extend_from_slice(&u32s(&[n]));
        t.extend_from_slice(text.as_bytes());
        t.push(1); // path data per letter
        t.extend_from_slice(&vec![0; 24 * text.len()]);
        t
    }

    /// Blends between ellipses in a version `v` file, one linked group of
    /// object type 7 with the given first u32 of its 3000 argument each:
    /// the step count of each live blend read, and the report.
    fn read_blends(v: u16, counts: &[u32]) -> (Vec<u32>, ParseReport) {
        read_blends_with(v, counts, &[])
    }

    /// [`read_blends`] with `extra` arguments added to every blend
    /// record's `loda`.
    fn read_blends_with(
        v: u16,
        counts: &[u32],
        extra: &[(u32, Vec<u8>)],
    ) -> (Vec<u32>, ParseReport) {
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let ellipse = |x: i32| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let group = |steps: u32| {
            let mut a = u32s(&[steps, 254_000]);
            a.extend_from_slice(&[0; 80]);
            let mut args = vec![(12020, u32s(&[2, 0, 0])), (3000, a)];
            args.extend_from_slice(extra);
            list(b"lnkg", &list(b"lgob", &chunk(b"loda", &loda(7, &args))))
        };
        let mut objects = Vec::new();
        for &n in counts {
            objects.extend(ellipse(0));
            objects.extend(group(n));
            objects.extend(ellipse(600_000));
        }
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &objects)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), v);
        // The layer lists its objects from the top, the file from the
        // bottom: in file order.
        let steps = doc.pages[0].layers[0]
            .shapes
            .iter()
            .rev()
            .flat_map(|s| &s.effects)
            .filter_map(|e| match e {
                tracedraw_core::live::Effect::Blend { steps, .. } => Some(*steps),
                _ => None,
            })
            .collect();
        (steps, rep)
    }

    /// A version 15 drop shadow is an empty linked group after its object,
    /// its `loda` of object type 23 holding a record of 119 bytes: the
    /// offset, the opacity out of 255, the feathering, the colour and the
    /// merge code (#3222). The ellipse before it gets the shadow; the one
    /// after it keeps none, and nothing is drawn for the group.
    #[test]
    fn version_15_drop_shadow_goes_to_the_object_before_it() {
        let v = 15u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let scaled = |x: i32, m: [f64; 6]| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, m)),
                ]
                .concat(),
            )
        };
        let ellipse = |x: i32| scaled(x, identity);
        let record = |merge: u32| {
            let mut r = u32s(&[0x514, 111]);
            r.extend_from_slice(&i32s(&[69_478, -31_429]));
            r.extend_from_slice(&u32s(&[200, 15, 3]));
            r.extend_from_slice(&[0; 12]);
            r.extend_from_slice(&1.0f64.to_le_bytes());
            r.extend_from_slice(&u32s(&[0]));
            r.extend_from_slice(&[1, 12, 0, 0, 0]);
            // CMYK black: model 2, palette 5, C M Y K 0 0 0 100.
            r.extend_from_slice(&[2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 100]);
            r.extend_from_slice(&[0; 30]);
            r.extend_from_slice(&u32s(&[1, merge]));
            r.extend_from_slice(&[0; 12]);
            assert_eq!(r.len(), 119);
            r
        };
        let group = |merge: u32| {
            let args = vec![(3000, record(merge)), (100, u32s(&[0x23c5e88]))];
            list(b"lnkg", &list(b"lgob", &chunk(b"loda", &loda(23, &args))))
        };
        for (merge, mode) in [
            (9, tracedraw_core::live::MergeMode::Multiply),
            (0, tracedraw_core::live::MergeMode::Normal),
        ] {
            let objects = [ellipse(0), group(merge), ellipse(600_000)].concat();
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &objects)),
            ]
            .concat();
            let (doc, _) = parse(&riff(b"CDRD", &body), v);
            // The layer lists its objects from the top.
            let shapes = &doc.pages[0].layers[0].shapes;
            assert_eq!(shapes.len(), 2);
            assert!(shapes[0].shadow.is_none());
            let s = shapes[1].shadow.expect("the shadow of the first ellipse");
            assert!((s.offset.x - 6.9478).abs() < 1e-9, "{:?}", s.offset);
            assert!((s.offset.y + 3.1429).abs() < 1e-9, "{:?}", s.offset);
            assert!((s.opacity - 200.0 / 255.0).abs() < 1e-9);
            assert!((s.blur - 1.5).abs() < 1e-9);
            assert_eq!(
                s.color,
                tracedraw_core::color::Color::cmyk_pct(0.0, 0.0, 0.0, 100.0)
            );
            assert_eq!(s.merge, mode);
            assert!(s.perspective.is_none());
        }
        // The offset is in the object's own coordinates: an object scaled
        // to a tenth casts its shadow a tenth as far (#5482).
        let objects = [scaled(0, [0.1, 0.0, 0.0, 0.0, 0.1, 0.0]), group(9)].concat();
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &objects)),
        ]
        .concat();
        let (doc, _) = parse(&riff(b"CDRD", &body), v);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1);
        let s = shapes[0].shadow.expect("the shadow of the scaled ellipse");
        assert!((s.offset.x - 0.69478).abs() < 1e-9, "{:?}", s.offset);
        assert!((s.offset.y + 0.31429).abs() < 1e-9, "{:?}", s.offset);
    }

    /// A painterly brush stroke (#6562, the reporter's version 27 file):
    /// an empty linked group of object type 39 before its object, its
    /// style string holding the brush and argument 10 the number of the
    /// object. It was left out, so the painted border of a photo (here a
    /// group, and an ellipse that takes the brush as its outline) did not
    /// show.
    #[test]
    fn a_painterly_brush_stroke_is_drawn_round_its_object() {
        let v = 27u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let ellipse = |x: i32, number: u32| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"spnd", &u32s(&[number])),
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let painter = |object: u32| {
            let style = r#"{"outline":{"color":"RGB255,USER,0,102,51,100,8273965b-a0fd-4e34-a5c2-a29720146cc3"},"painter":{"bearing":"0","category":"Fluid","density":"0","seed":"13313250","size":"76200","smoothing":"50","transparency":"0","variant":"Wispy"}}"#;
            let style = [u32s(&[1]), style_string(v, style)].concat();
            list(
                b"lnkg",
                &[
                    chunk(b"spnd", &u32s(&[1])),
                    list(
                        b"lgob",
                        &chunk(
                            b"loda",
                            &loda(OBJ_PAINTER, &[(ARG_STYLE_STRING, style), (ARG_PAINTER_OBJECT, u32s(&[object]))]),
                        ),
                    ),
                ]
                .concat(),
            )
        };
        let group = list(
            b"grp ",
            &[chunk(b"spnd", &u32s(&[2])), ellipse(0, 3), ellipse(300_000, 4)].concat(),
        );
        let painted = |s: &Shape| {
            let st = s.stroke.as_ref().expect("an outline");
            let p = st.painterly.expect("a painterly outline");
            assert!((st.width - 7.62).abs() < 1e-9, "{}", st.width);
            assert_eq!(p.seed, 13_313_250);
            assert_eq!(st.color, tracedraw_core::Color::rgb8(0, 102, 51));
        };
        // Round a group: a curve of its edge just above it.
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &[painter(2), group].concat())),
        ]
        .concat();
        let (doc, report) = parse(&riff(b"CDRD", &body), v);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        // The layer lists its objects from the bottom.
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 2);
        assert!(matches!(shapes[0].kind, ShapeKind::Group { .. }));
        painted(&shapes[1]);
        assert_eq!(shapes[1].fill, tracedraw_core::Fill::None);
        use tracedraw_core::geometry::Shape as _;
        let edge = shapes[1].page_path().bounding_box();
        let group = shapes[0].page_path().bounding_box();
        assert!((edge.width() - group.width()).abs() < 1e-6, "{edge:?} {group:?}");
        // Round an ellipse: its own outline painted.
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &[painter(5), ellipse(0, 5)].concat())),
        ]
        .concat();
        let (doc, _) = parse(&riff(b"CDRD", &body), v);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1);
        painted(&shapes[0]);
    }

    /// Painterly brush strokes listed together before their objects
    /// (#6946, the reporter's version 27 page of six photos): the link
    /// table links each stroke's group to its object, while argument 10
    /// holds other numbers. Each stroke went round the wrong photo, two
    /// round the first one, and with a photo left out round the drawing
    /// after it.
    #[test]
    fn painterly_brush_strokes_go_round_the_objects_the_link_table_names() {
        let v = 27u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let ellipse = |x: i32, number: u32| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"spnd", &u32s(&[number])),
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let painter = |number: u32, rgb: &str, arg: u32| {
            let style = format!(
                r#"{{"outline":{{"color":"RGB255,USER,{rgb},100,8273965b-a0fd-4e34-a5c2-a29720146cc3"}},"painter":{{"category":"Sponges","seed":"1","size":"32242","transparency":"0","variant":"Grainy"}}}}"#
            );
            let style = [u32s(&[1]), style_string(v, &style)].concat();
            list(
                b"lnkg",
                &[
                    chunk(b"spnd", &u32s(&[number])),
                    list(
                        b"lgob",
                        &chunk(
                            b"loda",
                            &loda(OBJ_PAINTER, &[(ARG_STYLE_STRING, style), (ARG_PAINTER_OBJECT, u32s(&[arg]))]),
                        ),
                    ),
                ]
                .concat(),
            )
        };
        // Two entries: group 1 linked to object 2, group 3 to object 4.
        let mut lnkt = u32s(&[52, 2, 12, 20, 32, 0x100, 1, 2, 0x100, 3, 4]);
        lnkt.resize(52, 0);
        let red = tracedraw_core::Color::rgb8(194, 33, 62);
        let blue = tracedraw_core::Color::rgb8(0, 51, 153);
        let page = |objects: Vec<u8>| {
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"lnkt", &lnkt),
                list(b"page", &list(b"layr", &objects)),
            ]
            .concat();
            parse(&riff(b"CDRD", &body), v).0
        };
        let strokes = [painter(1, "194,33,62", 4), painter(3, "0,51,153", 2)].concat();
        let doc = page([strokes.clone(), ellipse(0, 2), ellipse(300_000, 4)].concat());
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 2);
        let color = |s: &Shape| s.stroke.as_ref().filter(|st| st.painterly.is_some()).map(|st| st.color);
        // The layer lists its objects from the bottom: object 4, then 2.
        assert_eq!(color(&shapes[1]), Some(red));
        assert_eq!(color(&shapes[0]), Some(blue));
        // Object 2 left out (here: not in the file): its stroke is left
        // out too, and object 4 keeps only its own.
        let doc = page([strokes, ellipse(300_000, 4)].concat());
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1, "{shapes:?}");
        assert_eq!(color(&shapes[0]), Some(blue));
    }

    /// A drop shadow of a group (#5698, the reporter's version 15 file):
    /// the link table names the group as the shadow's object. Groups were
    /// not looked up there, so the shadow found no object and was left
    /// out with a warning.
    #[test]
    fn a_drop_shadow_linked_to_a_group_goes_to_the_group() {
        let v = 15u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let ellipse = |x: i32, number: u32| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"spnd", &u32s(&[number])),
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let mut record = u32s(&[0x514, 111]);
        record.extend_from_slice(&i32s(&[69_478, -31_429]));
        record.extend_from_slice(&u32s(&[200, 15, 3]));
        record.extend_from_slice(&[0; 12]);
        record.extend_from_slice(&1.0f64.to_le_bytes());
        record.extend_from_slice(&u32s(&[0]));
        record.extend_from_slice(&[1, 12, 0, 0, 0]);
        record.extend_from_slice(&[2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 100]);
        record.extend_from_slice(&[0; 30]);
        record.extend_from_slice(&u32s(&[1, 9]));
        record.extend_from_slice(&[0; 12]);
        let shadow = list(
            b"lnkg",
            &[
                chunk(b"spnd", &u32s(&[9])),
                list(
                    b"lgob",
                    &chunk(b"loda", &loda(23, &[(3000, record), (100, u32s(&[0x23c5e88]))])),
                ),
            ]
            .concat(),
        );
        let group = list(
            b"grp ",
            &[
                chunk(b"spnd", &u32s(&[7])),
                ellipse(0, 3),
                ellipse(300_000, 4),
            ]
            .concat(),
        );
        // The link table: one entry, group 9 linked to object 7.
        let mut lnkt = u32s(&[52, 1, 12, 20, 52, 0x100, 9, 7]);
        lnkt.resize(52, 0);
        // An object of its own stands between the two, so the shadow is
        // not simply the one of the object before it.
        let objects = [group, ellipse(900_000, 5), shadow].concat();
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            chunk(b"lnkt", &lnkt),
            list(b"page", &list(b"layr", &objects)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), v);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 2, "{shapes:?}");
        let g = shapes
            .iter()
            .find(|s| matches!(s.kind, ShapeKind::Group { .. }))
            .expect("the group");
        let s = g.shadow.expect("the group's shadow");
        assert!((s.offset.x - 6.9478).abs() < 1e-9, "{:?}", s.offset);
        assert!(shapes
            .iter()
            .filter(|s| !matches!(s.kind, ShapeKind::Group { .. }))
            .all(|s| s.shadow.is_none()));
    }

    /// Versions 23 and 24 keep a drop shadow as an empty linked group too,
    /// its record starting with 0x898 and 111 (#4301, from the reporter's
    /// one-setting saves): the offset at 8 and 12, the opacity out of 250
    /// at 16, the feathering at 20, the kind at 24 (4 an inner shadow),
    /// the colour at 61 and the merge code at 107. The link table names
    /// the object; an inner shadow's group stands before it. Other kinds
    /// are left out with a warning.
    #[test]
    fn newer_drop_shadow_record_gives_the_linked_object_an_inner_shadow() {
        use tracedraw_core::live::{Effect, MergeMode};
        let v = 24u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let ellipse = |x: i32, number: u32| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"spnd", &u32s(&[number])),
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let record = |kind: u32| {
            let mut r = u32s(&[0x898, 111]);
            r.extend_from_slice(&i32s(&[32_500, -32_500]));
            r.extend_from_slice(&u32s(&[125, 15, kind, 0, 40]));
            r.resize(61, 0);
            // CMYK black: model 2, palette 5, C M Y K 0 0 0 100.
            r.extend_from_slice(&[2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 100]);
            r.resize(107, 0);
            r.extend_from_slice(&u32s(&[9]));
            r.resize(119, 0);
            r
        };
        let group = |kind: u32| {
            let args = vec![(3000, record(kind)), (100, u32s(&[0x23c5e88]))];
            list(
                b"lnkg",
                &[
                    chunk(b"spnd", &u32s(&[9])),
                    list(b"lgob", &chunk(b"loda", &loda(23, &args))),
                ]
                .concat(),
            )
        };
        // The link table: one entry, group 9 linked to object 7.
        let mut lnkt = u32s(&[52, 1, 12, 20, 52, 0x100, 9, 7]);
        lnkt.resize(52, 0);
        let read = |kind: u32| {
            let objects = [ellipse(-600_000, 3), group(kind), ellipse(0, 7)].concat();
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"lnkt", &lnkt),
                list(b"page", &list(b"layr", &objects)),
            ]
            .concat();
            parse(&riff(b"CDRU", &body), v)
        };
        let (doc, rep) = read(4);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        // The layer lists its objects from the top: object 7 first.
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 2);
        assert!(shapes[1].effects.is_empty() && shapes[1].shadow.is_none());
        assert!(shapes[0].shadow.is_none());
        let [Effect::InnerShadow { offset, color, opacity, blur, merge, .. }] =
            shapes[0].effects.as_slice()
        else {
            panic!("{:?}", shapes[0].effects);
        };
        assert!((offset.x - 3.25).abs() < 1e-9 && (offset.y + 3.25).abs() < 1e-9, "{offset:?}");
        assert!((opacity - 0.5).abs() < 1e-9);
        assert!((blur - 1.5).abs() < 1e-9);
        assert_eq!(*color, tracedraw_core::color::Color::cmyk_pct(0.0, 0.0, 0.0, 100.0));
        assert_eq!(*merge, MergeMode::Multiply);
        // Another kind: no shadow, and a warning says so.
        let (doc, rep) = read(2);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 2);
        assert!(shapes.iter().all(|s| s.effects.is_empty() && s.shadow.is_none()));
        assert!(
            rep.warnings.iter().any(|w| w.contains("drop shadow of kind 2")),
            "{:?}",
            rep.warnings
        );
    }

    /// A drop shadow record of kind 4 whose group FOLLOWS its object is
    /// a perspective shadow (#5506, a version 27 save): the turn in
    /// millionths of a degree at 40 and the reach (a share of the
    /// object's height) as a double at 44. 228 degrees and 0.614 lay it
    /// from the bottom edge, down and to the right, about 0.9 of the
    /// object's height long; no flat offset is kept.
    #[test]
    fn a_kind_4_shadow_after_its_object_is_a_perspective_shadow() {
        use tracedraw_core::shadow::ShadowEdge;
        let v = 24u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let ellipse = |x: i32, number: u32| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"spnd", &u32s(&[number])),
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let mut record = u32s(&[0x898, 111]);
        record.extend_from_slice(&i32s(&[0, 0]));
        record.extend_from_slice(&u32s(&[125, 15, 4, 0, 15, 1]));
        record.extend_from_slice(&i32s(&[227_990_839]));
        record.extend_from_slice(&0.6138f64.to_le_bytes());
        record.resize(61, 0);
        record.extend_from_slice(&[2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 100]);
        record.resize(107, 0);
        record.extend_from_slice(&u32s(&[9]));
        record.resize(119, 0);
        let args = vec![(3000, record), (100, u32s(&[0x23c5e88]))];
        let group = list(
            b"lnkg",
            &[chunk(b"spnd", &u32s(&[9])), list(b"lgob", &chunk(b"loda", &loda(23, &args)))]
                .concat(),
        );
        let mut lnkt = u32s(&[52, 1, 12, 20, 52, 0x100, 9, 7]);
        lnkt.resize(52, 0);
        let objects = [ellipse(-600_000, 3), ellipse(0, 7), group].concat();
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            chunk(b"lnkt", &lnkt),
            list(b"page", &list(b"layr", &objects)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRU", &body), v);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 2);
        assert!(shapes[1].shadow.is_none());
        let s = shapes[0].shadow.as_ref().expect("a perspective shadow");
        assert!(shapes[0].effects.is_empty(), "{:?}", shapes[0].effects);
        assert!(s.offset.x.abs() < 1e-9 && s.offset.y.abs() < 1e-9, "{:?}", s.offset);
        assert!((s.opacity - 0.5).abs() < 1e-9);
        let p = s.perspective.as_ref().expect("perspective");
        assert_eq!(p.edge, ShadowEdge::Bottom);
        assert!((p.angle - 317.99).abs() < 0.01, "{}", p.angle);
        assert!((p.stretch - 0.9173).abs() < 0.001, "{}", p.stretch);
    }

    /// A kind 4 record after its object whose edge (the u32 at 36) is 0
    /// is a flat drop shadow cast by its offset (#6067: down and to the
    /// left in the file, read as a perspective shadow standing straight
    /// up over the ellipse).
    #[test]
    fn a_kind_4_shadow_with_edge_0_is_a_flat_drop_shadow() {
        let v = 27u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut c = i32s(&[0, -100_000, 200_000, 100_000]);
        c.extend_from_slice(&u32s(&[0]));
        let ellipse = list(
            b"obj ",
            &[
                chunk(b"spnd", &u32s(&[7])),
                chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                chunk(b"trfd", &trfd(v, identity)),
            ]
            .concat(),
        );
        // The record of the file: offset -176940, -117622, half opaque,
        // feathering 15, kind 4, edge 0, turn 0, reach 1.0.
        let mut record = u32s(&[0x898, 111]);
        record.extend_from_slice(&i32s(&[-176_940, -117_622]));
        record.extend_from_slice(&u32s(&[125, 15, 4, 0, 15, 0]));
        record.extend_from_slice(&i32s(&[0]));
        record.extend_from_slice(&1.0f64.to_le_bytes());
        record.resize(61, 0);
        record.extend_from_slice(&[2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 100]);
        record.resize(107, 0);
        record.extend_from_slice(&u32s(&[9]));
        record.resize(119, 0);
        let args = vec![(3000, record), (100, u32s(&[15]))];
        let group = list(
            b"lnkg",
            &[chunk(b"spnd", &u32s(&[9])), list(b"lgob", &chunk(b"loda", &loda(23, &args)))]
                .concat(),
        );
        let mut lnkt = u32s(&[52, 1, 12, 20, 52, 0x100, 9, 7]);
        lnkt.resize(52, 0);
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            chunk(b"lnkt", &lnkt),
            list(b"page", &list(b"layr", &[ellipse, group].concat())),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRU", &body), v);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1);
        let s = shapes[0].shadow.as_ref().expect("a drop shadow");
        assert!(shapes[0].effects.is_empty(), "{:?}", shapes[0].effects);
        assert!(s.perspective.is_none(), "{:?}", s.perspective);
        assert!((s.offset.x + 17.694).abs() < 1e-3, "{:?}", s.offset);
        assert!((s.offset.y + 11.7622).abs() < 1e-3, "{:?}", s.offset);
        assert!((s.opacity - 0.5).abs() < 1e-9);
    }

    /// A text fitted to a pie follows the pie's whole ellipse from its
    /// top, clockwise, as a whole ellipse's text does (#5502).
    #[test]
    fn a_pies_text_follows_its_whole_ellipse_from_the_top() {
        use tracedraw_core::document::EllipseArc;
        let rect = Rect::new(0.0, -40.0, 40.0, 0.0);
        let mut pie = Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Ellipse {
                rect,
                arc: Some(EllipseArc {
                    start_deg: 0.0,
                    end_deg: 270.0,
                    pie: true,
                    inner: 0.0,
                }),
            },
        );
        pie.transform = Affine::translate((100.0, 200.0));
        let p = text_path_of(&pie);
        let mut els = p.elements().iter();
        let Some(tracedraw_core::geometry::PathEl::MoveTo(start)) = els.next() else {
            panic!("{p:?}");
        };
        assert!((start.x - 120.0).abs() < 1e-9 && (start.y - 200.0).abs() < 1e-9, "{start:?}");
        let Some(tracedraw_core::geometry::PathEl::CurveTo(_, _, next)) = els.next() else {
            panic!("{p:?}");
        };
        // Clockwise: from the top to the right side.
        assert!((next.x - 140.0).abs() < 1e-9 && (next.y - 180.0).abs() < 1e-9, "{next:?}");
    }

    /// The turn's side picks the edge: under 90 degrees from straight up
    /// (or past 270) the far side rises and the shadow is laid from the
    /// top edge; the stretch is the reach over how steeply it falls.
    #[test]
    fn perspective_shadow_turn_picks_the_edge() {
        use tracedraw_core::shadow::ShadowEdge;
        let p = perspective_shadow(30.0, 0.5, 1).unwrap();
        assert_eq!(p.edge, ShadowEdge::Top);
        assert!((p.angle - 120.0).abs() < 1e-9);
        assert!((p.stretch - 0.5 / 120f64.to_radians().sin()).abs() < 1e-9);
        assert_eq!(perspective_shadow(180.0, 1.0, 1).unwrap().edge, ShadowEdge::Bottom);
        assert!(perspective_shadow(f64::NAN, 1.0, 1).is_none());
        assert!(perspective_shadow(10.0, f64::INFINITY, 3).is_none());
    }

    /// Records whose u32 at 36 is 3 or 4 hang the shadow from the left
    /// or right edge (#5999, a version 27 file): read so, the shadow
    /// lands where the matrix of the shadow's linked group, which the
    /// file also keeps, puts it. The digits' record (4, 183.899643
    /// degrees, -0.98655) is an upright copy slanting down to the left
    /// from the right edge, not the mirrored copy under the text it was
    /// read as; the record of "TRACE" (3, 356.789844, 0.95982) slants
    /// down to the right from its left edge.
    #[test]
    fn left_and_right_perspective_shadows_match_their_groups_matrix() {
        use tracedraw_core::shadow::ShadowEdge;
        let cases = [
            (
                4,
                183.899643,
                -0.9865522257696951,
                [3693579, -452139, 5558965, -246531],
                [0.9865522, 0.0672502, 0.0, 1.0, 7.4755706, -37.3841552],
                ShadowEdge::Right,
            ),
            (
                3,
                356.789844,
                0.9598213630512396,
                [2963335, -75214, 6227825, 822719],
                [0.9598214, -0.0538330, 0.0, 1.0, 11.9062761, 15.9525250],
                ShadowEdge::Left,
            ),
        ];
        for (edge, turn, reach, b, m, side) in cases {
            let p = perspective_shadow(turn, reach, edge).expect("a perspective");
            assert_eq!(p.edge, side);
            let shadow = tracedraw_core::document::Shadow {
                perspective: Some(p),
                ..Default::default()
            };
            let b = b.map(|v| f64::from(v) * UNIT_MM);
            let got = shadow
                .silhouette_transform(Rect::new(b[0], b[1], b[2], b[3]))
                .as_coeffs();
            for (k, (g, w)) in got.iter().zip(m).enumerate() {
                let tolerance = if k < 4 { 1e-4 } else { 0.02 };
                assert!((g - w).abs() < tolerance, "{edge}: {got:?} against {m:?}");
            }
        }
    }

    /// A step count field holding no count a blend can have (0, or a
    /// value past 999, as another layout would put there) gives the
    /// default 20 steps and a warning naming the value; it was kept to
    /// 999, so such files drew every blend with 999 steps (#980). Counts
    /// of 1 to 999 are kept as read.
    #[test]
    fn a_blend_step_count_out_of_range_gives_the_default() {
        for v in [9u16, 13, 15] {
            let (steps, rep) = read_blends(v, &[60_000, 0, 65_535, 1, 999, 35]);
            assert_eq!(steps, [20, 20, 20, 1, 999, 35], "version {v}");
            assert!(
                rep.warnings.iter().any(|w| w.contains("60000")),
                "{:?}",
                rep.warnings
            );
            let (_, rep) = read_blends(v, &[20, 400]);
            assert!(
                !rep.warnings.iter().any(|w| w.contains("blend")),
                "{:?}",
                rep.warnings
            );
        }
    }

    /// A version 27 blend record holds the settings after the two
    /// centres (#1192): flags, the rotation in millionths of a degree and
    /// the colour and object acceleration factors, counted from the lower
    /// object, which gets the blend. Here: object acceleration 53 (the
    /// steps packed toward the upper object), colour -15, a loop of -90
    /// degrees and the hue falling from the lower object, as the
    /// reporter's files hold them. Version 22 records keep other bytes
    /// there and read as even.
    #[test]
    fn a_version_27_blend_reads_its_settings_from_the_lower_object() {
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let read = |v: u16| {
            let ellipse = |x: i32| {
                let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
                c.extend_from_slice(&u32s(&[0]));
                list(
                    b"obj ",
                    &[
                        chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                        chunk(b"trfd", &trfd(v, identity)),
                    ]
                    .concat(),
                )
            };
            let mut a = Vec::new();
            a.extend_from_slice(&50u16.to_le_bytes());
            a.extend_from_slice(&0u16.to_le_bytes());
            a.extend_from_slice(&100_000u32.to_le_bytes());
            a.extend_from_slice(&[0; 20]);
            a.extend_from_slice(&i32s(&[700_000, 0, 100_000, 0]));
            a.extend_from_slice(&u32s(&[0x12]));
            a.extend_from_slice(&i32s(&[-90_000_000, 0]));
            a.extend_from_slice(&1.3f64.powf(-15.0 / 4.0).to_le_bytes());
            a.extend_from_slice(&1.3f64.powf(53.0 / 4.0).to_le_bytes());
            a.extend_from_slice(&[0; 16]);
            assert_eq!(a.len(), 88);
            let group = list(
                b"lnkg",
                &list(
                    b"lgob",
                    &chunk(b"loda", &loda(7, &[(12040, vec![0; 16]), (3000, a)])),
                ),
            );
            let objects = [ellipse(0), group, ellipse(600_000)].concat();
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &objects)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRD", &body), v);
            assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
            doc.pages[0].layers[0].shapes.clone()
        };
        let shapes = read(27);
        assert_eq!(shapes.len(), 2);
        assert!(shapes[1].effects.is_empty(), "the upper object");
        let [tracedraw_core::live::Effect::Blend {
            steps,
            accel_objects,
            accel_colors,
            rotation,
            end_id,
            options,
            ..
        }] = shapes[0].effects.as_slice()
        else {
            panic!("{:?}", shapes[0].effects);
        };
        assert_eq!((*steps, *end_id), (50, Some(shapes[1].id)));
        assert!((accel_objects + 0.53).abs() < 1e-9, "{accel_objects}");
        assert!((accel_colors - 0.15).abs() < 1e-9, "{accel_colors}");
        assert_eq!(*rotation, -90.0);
        assert!(options.loop_rotation && !options.accel_sizing && !options.steps_below);
        assert_eq!(
            options.color_blend,
            tracedraw_core::live::ColorBlend::CounterClockwise
        );
        // The steps lie above the start, the loop takes the middle one
        // off the straight way between the two.
        let ev = tracedraw_core::live::evaluate(&shapes[0]);
        assert_eq!(ev.above.len(), 50);
        let way = shapes[0].bounds().center().y;
        let middle = ev.above[24].bounds().center();
        assert!((middle.y - way).abs() > 5.0, "{middle:?} {way}");
        let read22 = read(22);
        let [tracedraw_core::live::Effect::Blend {
            accel_objects,
            rotation,
            options,
            ..
        }] = read22[0].effects.as_slice()
        else {
            panic!("{:?}", read22[0].effects);
        };
        assert_eq!((*accel_objects, *rotation), (0.0, 0.0));
        assert_eq!(
            options.color_blend,
            tracedraw_core::live::ColorBlend::Direct
        );
    }

    /// Version 25 keeps the step count in the first u16 of the 3000
    /// argument and another value in the u16 after it (the file of #980:
    /// 0x3a05_0004 for 4 steps, 0x28ae_0096 for 150). Read as one u32 the
    /// count fell out of range and every blend got 20 steps.
    #[test]
    fn a_version_25_blend_keeps_its_count_in_the_low_half() {
        let (steps, rep) = read_blends(25, &[0x3a05_0004, 0x28ae_0096, 0x40fa_000f, 20]);
        assert_eq!(steps, [4, 150, 15, 20]);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
    }

    /// A type 7 record with a style string of its own, as the drawing's
    /// objects carry (the version 25 file of #980 counts it among its
    /// objects), is no blend between its neighbours: drawn as one with its
    /// 150 steps, it flooded the picture the file's program shows as a
    /// grid. Its neighbours stay plain objects.
    #[test]
    fn a_counted_linked_group_record_makes_no_blend() {
        let style = (ARG_STYLE_STRING, [u32s(&[1, 2]), b"{}".to_vec()].concat());
        let number = (ARG_LEGACY_TRANSFORM, u32s(&[8]));
        let (steps, rep) = read_blends_with(25, &[150], &[style.clone(), number]);
        assert!(steps.is_empty(), "{steps:?}");
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let filled = (
            ARG_STYLE_STRING,
            [u32s(&[1, 11]), br#"{"fill":{}}"#.to_vec()].concat(),
        );
        let (steps, _) = read_blends_with(25, &[150], &[filled]);
        assert!(steps.is_empty(), "{steps:?}");
        let (steps, _) = read_blends_with(25, &[150], &[]);
        assert_eq!(steps, [150]);
        // An empty style string and no object number, as the blend record
        // of a version 19 file holds them, is a blend (#4316).
        let (steps, rep) = read_blends_with(19, &[37], &[style]);
        assert_eq!(steps, [37]);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
    }

    /// The blends of one file take at most `FILE_BLEND_STEPS` steps
    /// together; the blend that crosses it gets what is left, later ones
    /// one step, with a warning (#980).
    #[test]
    fn the_blends_of_a_file_share_a_bound_on_steps() {
        let per = 999u32;
        let full = (FILE_BLEND_STEPS / per) as usize;
        let mut counts = vec![per; full + 2];
        counts.push(5);
        let (steps, rep) = read_blends(13, &counts);
        assert_eq!(steps.len(), counts.len());
        assert!(steps[..full].iter().all(|n| *n == per));
        assert_eq!(steps[full], FILE_BLEND_STEPS - full as u32 * per);
        assert_eq!(&steps[full + 1..], [1, 1]);
        assert!(
            rep.warnings.iter().any(|w| w.contains("fewer")),
            "{:?}",
            rep.warnings
        );
        let (steps, rep) = read_blends(13, &[20; 50]);
        assert_eq!(steps, [20; 50]);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
    }

    /// A blend as versions 9 and 13 store it: the two end objects with an
    /// empty linked group between them, whose `loda` of object type 7
    /// holds the step count in its argument of type 3000. The first end
    /// gets a live blend to the second, which stays an object of its own;
    /// a linked group of another type (a contour's, 15) makes none (#597).
    #[test]
    fn an_empty_blend_group_links_its_two_end_objects() {
        let v = 13u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let ellipse = |x: i32| {
            let mut c = i32s(&[x, -100_000, x + 200_000, 100_000]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let group = |kind: u32, steps: u32| {
            let mut a = u32s(&[steps, 254_000]);
            a.extend_from_slice(&[0; 80]);
            list(
                b"lnkg",
                &list(
                    b"lgob",
                    &chunk(
                        b"loda",
                        &loda(kind, &[(12020, u32s(&[2, 0, 0])), (3000, a)]),
                    ),
                ),
            )
        };
        let read = |kind: u32| {
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(
                    b"page",
                    &list(
                        b"layr",
                        &[ellipse(0), group(kind, 12), ellipse(600_000)].concat(),
                    ),
                ),
            ]
            .concat();
            parse(&riff(b"CDRD", &body), v)
        };
        let (doc, rep) = read(7);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        let shapes = &doc.pages[0].layers[0].shapes;
        let blends: Vec<(u32, Option<tracedraw_core::ShapeId>)> = shapes
            .iter()
            .flat_map(|s| &s.effects)
            .filter_map(|e| match e {
                tracedraw_core::live::Effect::Blend { steps, end_id, .. } => {
                    Some((*steps, *end_id))
                }
                _ => None,
            })
            .collect();
        assert_eq!(blends.len(), 1, "{shapes:?}");
        assert_eq!(blends[0].0, 12);
        let other = shapes
            .iter()
            .find(|s| s.effects.is_empty())
            .expect("the other end");
        assert_eq!(blends[0].1, Some(other.id));
        // The lower object is the start, as the record counts its steps
        // from it (#1192); the steps lie above it and pair the two
        // outlines from their first nodes (#597).
        assert!(!shapes[0].effects.is_empty() && shapes[1].effects.is_empty());
        let options = shapes
            .iter()
            .flat_map(|s| &s.effects)
            .find_map(|e| match e {
                tracedraw_core::live::Effect::Blend { options, .. } => Some(*options),
                _ => None,
            })
            .expect("blend");
        assert!(!options.steps_below);
        let nodes = options.map_nodes.expect("nodes");
        assert!((nodes.start[0] - nodes.start[1]).hypot() > 1e-6);
        assert!((nodes.end[0] - nodes.end[1]).hypot() > 1e-6);
        // A blend group with no object before it: a warning, no blend.
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(
                b"page",
                &list(b"layr", &[group(7, 12), ellipse(600_000)].concat()),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), v);
        assert!(doc.pages[0].layers[0].shapes[0].effects.is_empty());
        assert!(
            rep.warnings.iter().any(|w| w.contains("blend")),
            "{:?}",
            rep.warnings
        );
        // A contour's linked group (type 15): no blend.
        let (doc, _) = read(15);
        assert!(doc.pages[0].layers[0]
            .shapes
            .iter()
            .all(|s| s.effects.is_empty()));
    }

    /// A contour as the version 9 file of #597 stores it: a linked group
    /// whose `loda` of object type 15 holds the offset (u32, 2.54 mm),
    /// the step count, flags and three colours in a 44-byte argument of
    /// type 3000, with the steps as curves, followed by the object. The
    /// object gets a live inside contour of that many steps at that
    /// offset, to the colour of its innermost step, with mitred corners
    /// (its steps have straight sides), and the steps go; steps around
    /// the object make an outside one. Another layout keeps the steps as
    /// drawn (#1031).
    #[test]
    fn a_contour_group_becomes_a_live_contour_of_the_object_after_it() {
        let v = 9u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let fild = |id: u32, rgb: (u8, u8, u8)| {
            let mut f = u32s(&[id]);
            f.extend_from_slice(&u16s(&[1, 0]));
            f.extend_from_slice(&[0, 0]);
            f.extend_from_slice(&color_bgr(rgb.0, rgb.1, rgb.2));
            chunk(b"fild", &f)
        };
        // A square from `a` to `b` (file units) on both axes, filled with
        // fill `fill`.
        let square = |a: i32, b: i32, fill: u32| {
            let mut c = u32s(&[5]);
            c.extend_from_slice(&i32s(&[a, a, b, a, b, b, a, b, a, a]));
            c.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
            list(
                b"obj ",
                &[
                    chunk(
                        b"loda",
                        &loda(OBJ_CURVE, &[(ARG_COORDS, c), (ARG_FILL, u32s(&[fill]))]),
                    ),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let step = 25_400; // 2.54 mm
        let record = |len: usize| {
            let mut a = u32s(&[step as u32]);
            a.extend_from_slice(&u16s(&[3, 0x2f]));
            for _ in 0..3 {
                a.extend_from_slice(&color_bgr(0, 0, 0));
            }
            a.resize(len, 0);
            a
        };
        let read = |steps: Vec<Vec<u8>>, len: usize| {
            let group = list(
                b"lnkg",
                &[
                    list(
                        b"lgob",
                        &chunk(
                            b"loda",
                            &loda(
                                15,
                                &[(19120, i32s(&[0, 0, 0, 0])), (ARG_BLEND_STEPS, record(len))],
                            ),
                        ),
                    ),
                    steps.concat(),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                fild(1, (255, 255, 0)),
                fild(2, (170, 170, 0)),
                fild(3, (85, 85, 0)),
                fild(4, (0, 0, 0)),
                list(
                    b"page",
                    &list(b"layr", &[group, square(0, 400_000, 1)].concat()),
                ),
            ]
            .concat();
            parse(&riff(b"CDRD", &body), v)
        };
        // Inside: the steps front to back, innermost (black) first.
        let inside: Vec<Vec<u8>> = (1..=3)
            .rev()
            .map(|k| square(k * step, 400_000 - k * step, k as u32 + 1))
            .collect();
        let (doc, rep) = read(inside.clone(), 44);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1, "steps replaced: {:?}", rep.warnings);
        match shapes[0].effects.as_slice() {
            [tracedraw_core::live::Effect::Contour {
                steps,
                offset,
                outside,
                to_center,
                fill_to,
                color_blend,
                corners,
                ..
            }] => {
                assert_eq!(*steps, 3);
                // Straight steps of a straight object: mitred corners.
                assert_eq!(*corners, Some(tracedraw_core::shaping::Join::Miter));
                assert!((offset - 2.54).abs() < 1e-9, "{offset}");
                assert!(!outside && !to_center);
                assert_eq!(*fill_to, Color::rgb8(0, 0, 0));
                assert_eq!(*color_blend, 0);
            }
            other => panic!("{other:?}"),
        }
        // The effect draws the steps where the file had them.
        let ev = tracedraw_core::live::evaluate(&shapes[0]);
        assert_eq!(ev.above.len(), 3);
        let inner = ev.above.last().expect("step").bounds();
        let own = shapes[0].bounds();
        assert!(
            (inner.x0 - own.x0 - 7.62).abs() < 0.01 && (own.x1 - inner.x1 - 7.62).abs() < 0.01,
            "{inner:?} in {own:?}"
        );
        // Outside: the steps around the object.
        let outside: Vec<Vec<u8>> = (1..=3)
            .map(|k| square(-k * step, 400_000 + k * step, k as u32 + 1))
            .collect();
        let (doc, _) = read(outside, 44);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1);
        assert!(matches!(
            shapes[0].effects.as_slice(),
            [tracedraw_core::live::Effect::Contour {
                outside: true,
                steps: 3,
                ..
            }]
        ));
        // A record of another length: the steps stay as drawn.
        let (doc, _) = read(inside, 48);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 4);
        assert!(shapes.iter().all(|s| s.effects.is_empty()));
    }

    /// A contour as versions 19 and 24 store it (#5329): a 185-byte
    /// record (a u32, its length less 8, then the offset, the step count
    /// and flags whose bit 0x04 marks an inside contour), and an outside
    /// contour's linked group standing just after its object. The object
    /// before the group gets the live contour and the step goes; flags
    /// saying inside for steps that lie around the object keep them.
    #[test]
    fn a_newer_contour_group_after_its_object_becomes_its_contour() {
        let v = 9u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let square = |a: i32, b: i32| {
            let mut c = u32s(&[5]);
            c.extend_from_slice(&i32s(&[a, a, b, a, b, b, a, b, a, a]));
            c.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
            list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_CURVE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let step = 12_000; // 1.2 mm
        let read = |flags: u16| {
            let mut record = u32s(&[0x514, 177, step as u32]);
            record.extend_from_slice(&u16s(&[1, flags]));
            record.resize(CONTOUR_RECORD_LEN_NEWER, 0);
            let group = list(
                b"lnkg",
                &[
                    list(
                        b"lgob",
                        &chunk(
                            b"loda",
                            &loda(15, &[(19120, i32s(&[0, 0, 0, 0])), (ARG_BLEND_STEPS, record)]),
                        ),
                    ),
                    square(-step, 400_000 + step),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(
                    b"page",
                    &list(b"layr", &[square(0, 400_000), group].concat()),
                ),
            ]
            .concat();
            parse(&riff(b"CDRD", &body), v).0
        };
        let doc = read(0xc3);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1);
        match shapes[0].effects.as_slice() {
            [tracedraw_core::live::Effect::Contour {
                steps: 1,
                offset,
                outside: true,
                ..
            }] => assert!((offset - 1.2).abs() < 1e-9, "{offset}"),
            other => panic!("{other:?}"),
        }
        let doc = read(0xc7);
        assert_eq!(doc.pages[0].layers[0].shapes.len(), 2);
    }

    /// A brush stroke as the version 27 file of #3680 keeps it:
    /// the guide curve (numbered 2), then a linked group (numbered 1)
    /// whose `loda` is of object type 28 holding the objects the brush
    /// repeats, the document's link table pairing the group with the
    /// guide. The objects stay as drawn; the guide is marked with them by
    /// the file's identities (`spid`), which they take (#3680).
    #[test]
    fn a_brush_stroke_group_marks_its_guide_with_its_objects() {
        let v = 9u16;
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let spid = |n: u8| {
            let mut b = [0u8; 16];
            b[0] = n;
            b[15] = 0xa0;
            chunk(b"spid", &b)
        };
        let obj = |number: u32, id: u8, coords: Vec<u8>| {
            list(
                b"obj ",
                &[
                    chunk(b"spnd", &u32s(&[number])),
                    spid(id),
                    chunk(b"loda", &loda(OBJ_CURVE, &[(ARG_COORDS, coords)])),
                    chunk(b"trfd", &trfd(v, identity)),
                ]
                .concat(),
            )
        };
        let square = |a: i32| {
            let b = a + 20_000;
            let mut c = u32s(&[5]);
            c.extend_from_slice(&i32s(&[a, 0, b, 0, b, 20_000, a, 20_000, a, 0]));
            c.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
            c
        };
        let mut guide = u32s(&[2]);
        guide.extend_from_slice(&i32s(&[0, 10_000, 500_000, 10_000]));
        guide.extend_from_slice(&[0x08, 0x40]);
        let read = |kind: u32, linked: bool| {
            let group = list(
                b"lnkg",
                &[
                    chunk(b"spnd", &u32s(&[1])),
                    list(b"lgob", &chunk(b"loda", &loda(kind, &[(ARG_BLEND_STEPS, vec![0; 692])]))),
                    obj(3, 3, square(0)),
                    obj(4, 4, square(100_000)),
                    obj(5, 5, square(200_000)),
                ]
                .concat(),
            );
            let mut lnkt = u32s(&[52, 1, 12, 20, 52, 0x100, 1, 2]);
            lnkt.resize(52, 0);
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                if linked { chunk(b"lnkt", &lnkt) } else { Vec::new() },
                list(
                    b"page",
                    &list(b"layr", &[obj(2, 2, guide.clone()), group].concat()),
                ),
            ]
            .concat();
            parse(&riff(b"CDRD", &body), v).0
        };
        let key = crate::artistic::DATA_KEY;
        let doc = read(crate::artistic::OBJ_ARTISTIC_GROUP, true);
        let shapes = &doc.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 4, "the objects stay");
        let guide = shapes
            .iter()
            .find(|s| s.data.iter().any(|(k, _)| k == key))
            .expect("guide marked");
        assert!(matches!(guide.kind, ShapeKind::Path { .. }));
        let uid = |n: u8| {
            let mut b = [0u8; 16];
            b[0] = n;
            b[15] = 0xa0;
            format!("{:032x}", u128::from_le_bytes(b))
        };
        assert_eq!(guide.uid.map(|u| format!("{:032x}", u.0)), Some(uid(2)));
        let mark = &guide.data.iter().find(|(k, _)| k == key).expect("mark").1;
        let v: serde_json::Value = serde_json::from_str(mark).expect("json");
        assert_eq!(v["objects"], serde_json::json!([uid(3), uid(4), uid(5)]));
        // Another linked group, or no link table: nothing marked.
        for doc in [read(15, true), read(crate::artistic::OBJ_ARTISTIC_GROUP, false)] {
            assert!(doc.pages[0].layers[0]
                .shapes
                .iter()
                .all(|s| s.data.iter().all(|(k, _)| k != key)));
        }
    }

    /// A blend starts a rectangle at its corner at the origin, along its
    /// height first, whichever way the file drew it; other objects at
    /// their first node, toward the next (#597).
    #[test]
    fn blend_nodes_start_at_the_file_s_first_node() {
        let rect = |x0, y0, x1, y1| {
            Shape::new(
                tracedraw_core::ShapeId(1),
                ShapeKind::Rect {
                    rect: Rect::new(x0, y0, x1, y1),
                    radius: 0.0,
                    corners: None,
                },
            )
        };
        // Width and height negative: the origin is the upper right corner.
        let n = blend_nodes(&rect(-73.0, -67.0, 0.0, 0.0)).expect("nodes");
        assert_eq!(n, [Point::new(0.0, 0.0), Point::new(0.0, -67.0)]);
        // Height positive.
        let n = blend_nodes(&rect(-81.0, 0.0, 0.0, 75.0)).expect("nodes");
        assert_eq!(n, [Point::new(0.0, 0.0), Point::new(0.0, 75.0)]);
        // A polygon: its top vertex, then the next one clockwise.
        let poly = Shape::new(
            tracedraw_core::ShapeId(2),
            ShapeKind::Polygon {
                rect: Rect::new(-10.0, -10.0, 10.0, 10.0),
                points: 4,
                sharpness: 0.0,
                complex: None,
                twist: 0.0,
                bend: 0.0,
            },
        );
        let [a, b] = blend_nodes(&poly).expect("nodes");
        assert!((a - Point::new(0.0, 10.0)).hypot() < 1e-9, "{a:?}");
        assert!((b - Point::new(10.0, 0.0)).hypot() < 1e-9, "{b:?}");
        // A flat rectangle has no way to run.
        assert!(blend_nodes(&rect(-5.0, 0.0, 0.0, 0.0)).is_none());
    }

    /// #6562: paragraph text takes no blend; a blend record beside a text
    /// frame is left out, while artistic text and curves keep theirs.
    #[test]
    fn a_blend_with_a_paragraph_text_end_is_left_out() {
        let text = |frame: Option<tracedraw_core::geometry::Size>| {
            let mut s = Shape::new(
                tracedraw_core::ShapeId(1),
                ShapeKind::Text {
                    spans: Vec::new(),
                    origin: Point::ZERO,
                    frame,
                    align: Default::default(),
                    para: Default::default(),
                    on_path: None,
                },
            );
            s.fill = Fill::None;
            s
        };
        let frame = tracedraw_core::geometry::Size::new(60.0, 20.0);
        assert!(paragraph_text(&text(Some(frame))));
        assert!(!paragraph_text(&text(None)));
    }

    /// The ends of #6067 (version 27): a triangle run from its top point
    /// toward the right and a circle from its top toward the left go
    /// opposite ways round; the circle the other way round runs from its
    /// top toward its right, as the triangle does.
    #[test]
    fn a_blend_end_running_the_other_way_is_paired_back() {
        let triangle = Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Polygon {
                rect: Rect::new(-56.3, 30.7, -15.7, 76.6),
                points: 3,
                sharpness: 0.0,
                complex: None,
                twist: 0.0,
                bend: 0.0,
            },
        );
        let circle = Shape::new(
            tracedraw_core::ShapeId(2),
            ShapeKind::Ellipse {
                rect: Rect::new(0.0, -25.8, 24.6, 0.0),
                arc: None,
            },
        );
        let start = blend_nodes(&triangle).expect("nodes");
        let end = blend_nodes(&circle).expect("nodes");
        assert!(blend_turn(&triangle, start) * blend_turn(&circle, end) < 0.0);
        let back = blend_nodes_back(&circle).expect("nodes");
        assert_eq!(back[0], end[0]);
        assert!((back[1] - Point::new(24.6, -12.9)).hypot() < 1e-9, "{back:?}");
        assert!(blend_turn(&triangle, start) * blend_turn(&circle, back) > 0.0);
        // Mirrored, the circle runs the triangle's way.
        let mut flipped = circle.clone();
        flipped.transform = Affine::new([-1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        assert!(blend_turn(&triangle, start) * blend_turn(&flipped, end) > 0.0);
    }

    /// Version 21 texts fitted to a circle they are not grouped with (as
    /// in a version 21 file: two texts on one circle, the upper one
    /// inside it, the lower one mirrored). The circle is found from the
    /// texts' boxes; a larger circle around it is not taken.
    #[test]
    fn a_linked_group_draws_its_objects_through_its_own_transform() {
        // As a version 10 file stores an artistic brush's strokes: a
        // `LIST lnkg` whose `lgob` holds the transform and whose object's
        // own is the identity. Placed at the top level with the group's
        // transform, the same object lands in the same place.
        let v = 13u16;
        let ellipse = |m: [f64; 6]| {
            let mut c = i32s(&[200_000, -100_000, 0, 0]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(b"trfd", &trfd(v, m)),
                ]
                .concat(),
            )
        };
        let group_m = [0.5, 0.0, 150_000.0, 0.0, 0.5, -20_000.0];
        let identity = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let linked = list(
            b"lnkg",
            &[
                list(
                    b"lgob",
                    &[
                        chunk(b"loda", &loda(OBJ_ELLIPSE, &[])),
                        list(b"trfl", &chunk(b"trfd", &trfd(v, group_m))),
                    ]
                    .concat(),
                ),
                ellipse(identity),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(
                b"page",
                &list(b"layr", &[linked, ellipse(group_m)].concat()),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), v);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        let shapes = &doc.pages[0].layers[0].shapes;
        let (a, b) = (
            shapes[0].transform.as_coeffs(),
            shapes[1].transform.as_coeffs(),
        );
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-9, "{a:?} {b:?}");
        }
        assert!(
            (a[0] - 0.5).abs() < 1e-12,
            "the group's scale applies: {a:?}"
        );
    }

    #[test]
    fn texts_fitted_to_a_circle_sit_where_the_file_sets_them() {
        let v = 21u16;
        let text_obj = |t: Vec<u8>, bbox: [i32; 4]| {
            list(
                b"obj ",
                &[
                    chunk(b"bbox", &i32s(&bbox)),
                    chunk(
                        b"loda",
                        &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 0]))]),
                    ),
                    // Unfitted, the text would sit off the page.
                    chunk(b"trfd", &trfd(v, [1.0, 0.0, -3_000_000.0, 0.0, 1.0, 0.0])),
                    chunk(b"txsm", &t),
                ]
                .concat(),
            )
        };
        // A circle of radius `r` units about the page centre (the file's
        // origin), drawn from (0, 0) downwards as files store them.
        let circle = |r: i32| {
            let mut c = i32s(&[2 * r, -2 * r, 0, 0]);
            c.extend_from_slice(&u32s(&[0]));
            list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_ELLIPSE, &[(ARG_COORDS, c)])),
                    chunk(
                        b"trfd",
                        &trfd(v, [1.0, 0.0, -f64::from(r), 0.0, 1.0, f64::from(r)]),
                    ),
                ]
                .concat(),
            )
        };
        // Radius 50 mm, baselines 10 mm inside: 40 mm, 251.3 mm round.
        let quarter = (std::f64::consts::PI * 40.0 / 2.0 * 10_000.0).round() as i32;
        // Its middle a quarter turn clockwise from the top: the right side.
        let right = text_obj(
            txsm21_on_path("Right", quarter, -100_000, false),
            [330_000, -170_000, 480_000, 180_000],
        );
        // Mirrored, half a turn from the top: the bottom, reading upright.
        let bottom = text_obj(
            txsm21_on_path("Bottom", 2 * quarter, -100_000, true),
            [-170_000, -470_000, 180_000, -270_000],
        );
        // Its box is nowhere near either circle's baseline.
        let lost = text_obj(
            txsm21_on_path("Lost", 0, 0, false),
            [-1_200_000, -1_200_000, -1_100_000, -1_100_000],
        );
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            chunk(b"font", &font_chunk(5, "Georgia")),
            list(
                b"page",
                &list(
                    b"layr",
                    &[right, bottom, lost, circle(500_000), circle(800_000)].concat(),
                ),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRL", &body), v);
        assert_eq!(rep.shapes, 5, "{:?}", rep.warnings);
        let text = |s: &str| {
            doc.pages[0].layers[0]
                .shapes
                .iter()
                .find(|sh| match &sh.kind {
                    ShapeKind::Text { spans, .. } => spans[0].text == s,
                    _ => false,
                })
                .cloned()
                .expect("text")
        };
        // The point the file's offset names, on the page.
        let anchor = |sh: &Shape| {
            let ShapeKind::Text {
                on_path: Some(tp),
                origin,
                align,
                ..
            } = &sh.kind
            else {
                panic!("not on a path: {:?}", sh.kind);
            };
            assert_eq!(*align, TextAlign::Center);
            let base = tp.baseline();
            assert!((base.length() - 2.0 * std::f64::consts::PI * 40.0).abs() < 0.5);
            let (p, dir) = base.at(tp.offset + base.length() / 2.0).expect("point");
            let page = sh.transform * Affine::translate(origin.to_vec2());
            (page * p, page * (p + dir) - page * p, tp.clone())
        };
        // Page centre (127, 127).
        let (p, dir, tp) = anchor(&text("Right"));
        assert!((p - Point::new(167.0, 127.0)).hypot() < 0.5, "{p:?}");
        assert!(
            dir.y < -0.99,
            "runs clockwise, down the right side: {dir:?}"
        );
        assert!(!tp.mirror);
        assert!((tp.distance + 10.0).abs() < 1e-9);
        let (p, dir, tp) = anchor(&text("Bottom"));
        assert!((p - Point::new(127.0, 87.0)).hypot() < 0.5, "{p:?}");
        assert!(dir.x > 0.99, "reads left to right: {dir:?}");
        assert!(tp.mirror);
        // Mirrored, the letters' tops point into the circle: the
        // baseline is 10 mm to the left of the path followed backwards.
        assert!((tp.distance - 10.0).abs() < 1e-9);
        let lost = text("Lost");
        assert!(matches!(lost.kind, ShapeKind::Text { on_path: None, .. }));
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.contains("path was not found")),
            "{:?}",
            rep.warnings
        );
    }

    /// #2431: a text whose box runs on from the point its offset names
    /// starts there (the version 18 file of the issue: "this is test"
    /// starting 12.84 mm along a 130 mm curve, its letters' angles and
    /// the preview agree); a text whose box lies about that point has
    /// its middle there, as before.
    #[test]
    fn a_fitted_text_starts_at_its_offset_when_its_box_runs_on_from_there() {
        let v = 21u16;
        let text_obj = |t: Vec<u8>, bbox: [i32; 4]| {
            list(
                b"obj ",
                &[
                    chunk(b"bbox", &i32s(&bbox)),
                    chunk(
                        b"loda",
                        &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 0]))]),
                    ),
                    chunk(b"trfd", &trfd(v, [1.0, 0.0, -3_000_000.0, 0.0, 1.0, 0.0])),
                    chunk(b"txsm", &t),
                ]
                .concat(),
            )
        };
        // A straight curve 130 mm long, across the page centre.
        let mut coords = u32s(&[2]);
        coords.extend_from_slice(&i32s(&[-650_000, 0, 650_000, 0]));
        coords.extend_from_slice(&[0x08, 0x40]);
        let curve = list(
            b"obj ",
            &chunk(b"loda", &loda(OBJ_CURVE, &[(ARG_COORDS, coords)])),
        );
        // Its box from 11.5 to 125 mm along the curve.
        let starts = text_obj(
            txsm21_on_path("Starts", 128_400, 0, false),
            [-535_000, 120_000, 600_000, 0],
        );
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            chunk(b"font", &font_chunk(5, "Georgia")),
            list(b"page", &list(b"layr", &[starts, curve].concat())),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRL", &body), v);
        let sh = doc.pages[0].layers[0]
            .shapes
            .iter()
            .find(|sh| matches!(sh.kind, ShapeKind::Text { .. }))
            .expect("text");
        let ShapeKind::Text {
            on_path: Some(tp),
            origin,
            align,
            ..
        } = &sh.kind
        else {
            panic!("not on a path: {:?} {:?}", sh.kind, rep.warnings);
        };
        assert_eq!(*align, TextAlign::Left);
        let (p, _) = tp.baseline().at(tp.offset).expect("point");
        let page = sh.transform * Affine::translate(origin.to_vec2());
        // Page centre (127, 127): the curve starts at x 62.
        let p = page * p;
        assert!((p - Point::new(62.0 + 12.84, 127.0)).hypot() < 0.1, "{p:?}");
    }

    /// Lists nested in a layer keep the file's front-to-back order.
    #[test]
    fn objects_of_nested_lists_keep_their_stacking_order() {
        let rect = |w: i32| {
            list(
                b"obj ",
                &chunk(b"loda", &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[w, w]))])),
            )
        };
        // Front to back: 10 mm, then (nested) 20 and 30 mm, then 40 mm.
        let nested = list(b"spnd", &[rect(200_000), rect(300_000)].concat());
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            list(
                b"page",
                &list(b"layr", &[rect(100_000), nested, rect(400_000)].concat()),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        let widths: Vec<i64> = doc.pages[0].layers[0]
            .shapes
            .iter()
            .map(|s| s.bounds().width().round() as i64)
            .collect();
        assert_eq!(widths, [40, 30, 20, 10], "{:?}", rep.warnings);
    }

    #[test]
    fn text_version_9_uses_single_byte_code_page() {
        let styles = [Style7 {
            chars: 4,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        let mut t = txsm7(9, false, &styles, "");
        // Replace the empty text: count 4, descriptions, bytes "caf" + 0xe9.
        let cut = t.len() - 1 - 4; // has_path byte and the u32 count of 0
        t.truncate(cut);
        t.extend_from_slice(&u32s(&[4]));
        t.extend_from_slice(&[0; 16]);
        t.extend_from_slice(&[b'c', b'a', b'f', 0xe9]);
        t.push(0);
        let (doc, rep) = text_doc(
            9,
            b"CDR9",
            Vec::new(),
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, i32s(&[0, 0]))],
            t,
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text { spans, .. } => {
                assert_eq!(spans[0].text, "caf\u{e9}");
                assert!((spans[0].size_pt - DEFAULT_SIZE_PT).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    /// `font` chunk payload before version 12: the character set in the
    /// encoding field, the name as single bytes.
    fn font_chunk_8bit(id: u16, charset: u16, name: &[u8]) -> Vec<u8> {
        let mut f = u16s(&[id, charset]);
        f.extend_from_slice(&u32s(&[0]));
        f.extend_from_slice(&[0; 10]);
        f.extend_from_slice(name);
        f.push(0);
        f
    }

    #[test]
    fn old_text_and_names_take_the_code_page_of_their_fonts() {
        // Six Cyrillic letters in font 3 (Cyrillic set), then " caf" and
        // e acute in font 4 (Latin set).
        let styles = [
            Style7 {
                chars: 6,
                font: Some(3),
                flags: None,
                size_units: None,
                fill: None,
            },
            Style7 {
                chars: 5,
                font: Some(4),
                flags: None,
                size_units: None,
                fill: None,
            },
        ];
        let mut t = txsm7(9, false, &styles, "");
        let cut = t.len() - 1 - 4;
        t.truncate(cut);
        let bytes = [
            0xcf, 0xf0, 0xe8, 0xe2, 0xe5, 0xf2, b' ', b'c', b'a', b'f', 0xe9,
        ];
        t.extend_from_slice(&u32s(&[bytes.len() as u32]));
        t.extend_from_slice(&vec![0; bytes.len() * 4]);
        t.extend_from_slice(&bytes);
        t.push(0);
        let tables = [
            // A font name in the Cyrillic code page too.
            chunk(
                b"font",
                &font_chunk_8bit(3, 204, &[0xc0, 0xf0, 0xe8, 0xe0, 0xeb]),
            ),
            chunk(b"font", &font_chunk_8bit(4, 0, b"Times")),
        ]
        .concat();
        let obj = list(
            b"obj ",
            &[
                chunk(
                    b"loda",
                    &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 0]))]),
                ),
                chunk(b"txsm", &t),
            ]
            .concat(),
        );
        // The layer's name, single-byte: "Layer" in Russian.
        let mut name = vec![0xd1, 0xeb, 0xee, 0xe9];
        name.push(0);
        let layer = list(
            b"layr",
            &[chunk(b"loda", &loda(0, &[(ARG_NAME, name)])), obj].concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            tables,
            list(b"page", &layer),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert_eq!(doc.pages[0].layers[0].name, "\u{421}\u{43b}\u{43e}\u{439}");
        match &first_shape(&doc).kind {
            ShapeKind::Text { spans, .. } => {
                assert_eq!(spans.len(), 2, "{spans:?}");
                assert_eq!(spans[0].text, "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}");
                assert_eq!(spans[0].font_family, "\u{410}\u{440}\u{438}\u{430}\u{43b}");
                assert_eq!(spans[1].text, " caf\u{e9}");
                assert_eq!(spans[1].font_family, "Times");
            }
            other => panic!("{other:?}"),
        }
    }

    /// Spanish text set in a font whose record names the Arabic character
    /// set (#2047): "Economia" with its i acute opened with an Arabic
    /// letter in its middle. Arabic text in such a font stays Arabic.
    #[test]
    fn latin_text_in_a_font_of_another_script_keeps_its_accents() {
        let spanish = [
            b'E', b'c', b'o', b'n', b'o', b'm', 0xed, b'a', b' ', b'm', b'a', 0xf1, b'a', b'n',
            b'a',
        ];
        // "marhaba" in Windows-1256.
        let arabic = [0xe3, 0xd1, 0xcd, 0xc8, 0xc7];
        let styles = [
            Style7 {
                chars: spanish.len() as u16,
                font: Some(3),
                flags: None,
                size_units: None,
                fill: None,
            },
            Style7 {
                chars: arabic.len() as u16,
                font: Some(4),
                flags: None,
                size_units: None,
                fill: None,
            },
        ];
        let mut t = txsm7(9, false, &styles, "");
        let cut = t.len() - 1 - 4;
        t.truncate(cut);
        let bytes = [&spanish[..], &arabic[..]].concat();
        t.extend_from_slice(&u32s(&[bytes.len() as u32]));
        t.extend_from_slice(&vec![0; bytes.len() * 4]);
        t.extend_from_slice(&bytes);
        t.push(0);
        let tables = [
            chunk(b"font", &font_chunk_8bit(3, 178, b"Arial")),
            chunk(b"font", &font_chunk_8bit(4, 178, b"Tahoma")),
        ]
        .concat();
        let obj = list(
            b"obj ",
            &[
                chunk(
                    b"loda",
                    &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 0]))]),
                ),
                chunk(b"txsm", &t),
            ]
            .concat(),
        );
        let layer = list(b"layr", &obj);
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            tables,
            list(b"page", &layer),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text { spans, .. } => {
                assert_eq!(spans.len(), 2, "{spans:?}");
                assert_eq!(spans[0].text, "Econom\u{ed}a ma\u{f1}ana");
                assert_eq!(spans[1].text, "\u{645}\u{631}\u{62d}\u{628}\u{627}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// version 16+ style string: u32 length in UTF-16 units, then the text.
    fn style_string(v: u16, s: &str) -> Vec<u8> {
        if v < 17 {
            let mut out = u32s(&[s.encode_utf16().count() as u32]);
            out.extend_from_slice(&utf16(s));
            out
        } else {
            let mut out = u32s(&[s.len() as u32]);
            out.extend_from_slice(s.as_bytes());
            out
        }
    }

    #[test]
    fn paragraph_text_version_16_layout_with_style_strings() {
        let v = 16u16;
        let mut t = u32s(&[1]); // frame
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u16s(&[1600]));
        t.extend_from_slice(&[0; 3]);
        t.extend_from_slice(&u32s(&[1, 1])); // one frame, id 1
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[0])); // not on a path
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&u32s(&[1])); // one paragraph
        t.extend_from_slice(&u32s(&[0]));
        t.push(0);
        t.push(0); // frame flag byte: not 1
        t.extend_from_slice(&style_string(
            v,
            r#"{"character":{"font":5,"size":10},"paragraph":{"justify":"2"}}"#,
        ));
        t.extend_from_slice(&u32s(&[1])); // one style record
        t.extend_from_slice(&u16s(&[0, 1, 0]));
        t.extend_from_slice(&style_string(v, r#"{"character":{"fill":9}}"#));
        t.extend_from_slice(&u32s(&[4]));
        for idx in [0u8, 0, 0xfe, 0xfe] {
            t.extend_from_slice(&u16s(&[0]));
            t.push(idx);
            t.extend_from_slice(&[0; 5]);
        }
        let bytes = utf16("Abcd");
        t.extend_from_slice(&u32s(&[bytes.len() as u32]));
        t.extend_from_slice(&bytes);
        t.push(0);
        let tables = [
            chunk(b"font", &font_chunk(5, "Georgia")),
            chunk(b"fild", &solid_fild_v13(9, (0, 128, 0))),
        ]
        .concat();
        let mut coords = vec![0u8; 4];
        coords.extend_from_slice(&i32s(&[508_000, 254_000]));
        let (doc, rep) = text_doc(
            v,
            b"CDRG",
            tables,
            OBJ_PARAGRAPH_TEXT,
            &[(ARG_COORDS, coords)],
            t,
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text {
                spans,
                frame,
                align,
                ..
            } => {
                let f = frame.expect("frame");
                assert!((f.width - 50.8).abs() < 1e-9 && (f.height - 25.4).abs() < 1e-9);
                assert_eq!(*align, TextAlign::Center);
                assert_eq!(spans.len(), 2, "{spans:?}");
                assert_eq!(spans[0].text, "Ab");
                assert_eq!(spans[0].font_family, "Georgia");
                assert!((spans[0].size_pt - 10.0).abs() < 1e-9);
                assert_eq!(spans[0].fill, Some(Fill::Solid(Color::rgb8(0, 128, 0))));
                assert_eq!(spans[1].text, "cd");
                assert_eq!(spans[1].fill, None);
            }
            other => panic!("{other:?}"),
        }
    }

    /// #2886: a Persian word whose last letter's style gives the Latin
    /// slot 24 pt and the right-to-left (`RTL`) slot 154 pt, as the cover
    /// of the report does: the letter is drawn at 154 pt like the rest of
    /// the word, one run that joins, and Latin letters keep the Latin
    /// size. The reader took the Latin size for all letters and cut the
    /// word apart at 24 pt.
    #[test]
    fn right_to_left_letters_take_the_rtl_font_of_their_style() {
        let v = 16u16;
        let mut t = u32s(&[1]); // frame
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u16s(&[1600]));
        t.extend_from_slice(&[0; 3]);
        t.extend_from_slice(&u32s(&[1, 1])); // one frame, id 1
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[0])); // not on a path
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&u32s(&[1])); // one paragraph
        t.extend_from_slice(&u32s(&[0]));
        t.push(0);
        t.push(0); // frame flag byte: not 1
        t.extend_from_slice(&style_string(
            v,
            r#"{"character":{"RTL":{"font":"Calibri","size":"543325"},"latin":{"font":"Calibri","size":"543325"}}}"#,
        ));
        t.extend_from_slice(&u32s(&[1])); // one style record
        t.extend_from_slice(&u16s(&[0, 1, 0]));
        t.extend_from_slice(&style_string(
            v,
            r#"{"character":{"RTL":{"font":"Calibri","size":"543325"},"latin":{"font":"Calibri","size":"84667"}}}"#,
        ));
        let text = "بوی ab";
        let n = text.chars().count();
        t.extend_from_slice(&u32s(&[n as u32]));
        for i in 0..n {
            t.extend_from_slice(&u16s(&[0]));
            t.push(if i >= 2 { 0 } else { 0xfe });
            t.extend_from_slice(&[0; 5]);
        }
        let bytes = utf16(text);
        t.extend_from_slice(&u32s(&[bytes.len() as u32]));
        t.extend_from_slice(&bytes);
        t.push(0);
        let mut coords = vec![0u8; 4];
        coords.extend_from_slice(&i32s(&[508_000, 254_000]));
        let (doc, rep) = text_doc(
            v,
            b"CDRG",
            Vec::new(),
            OBJ_PARAGRAPH_TEXT,
            &[(ARG_COORDS, coords)],
            t,
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let ShapeKind::Text { spans, .. } = &first_shape(&doc).kind else {
            panic!("{:?}", first_shape(&doc).kind);
        };
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert_eq!(spans[0].text, "بوی ");
        assert!((spans[0].size_pt - 154.0).abs() < 0.1, "{spans:?}");
        assert_eq!(spans[0].font_family, "Calibri");
        assert_eq!(spans[1].text, "ab");
        assert!((spans[1].size_pt - 24.0).abs() < 0.1, "{spans:?}");
    }

    /// Paragraph text of layout 1500 in a version 21 file (#1833, saved by
    /// the program that wrote the samples): each paragraph holds one style
    /// string, its default, as in layout 1700. The reader took a second
    /// one for the paragraph's base, read the record count as a string
    /// and dropped all 84 paragraph texts of the file. The form with a
    /// base string before the default still reads.
    #[test]
    fn paragraph_text_of_layout_1500_with_one_style_string() {
        let v = 21u16;
        let read = |base: Option<&str>| {
            let mut t = u32s(&[0, 0xffff_ffff, 0, 0xffff_ffff, 8, 13, 0, 3, 0]);
            t.extend_from_slice(&u16s(&[1500]));
            t.extend_from_slice(&[0; 3]);
            t.extend_from_slice(&u32s(&[1, 1])); // one frame, id 1
            for x in [1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
                t.extend_from_slice(&f64s(&[x]));
            }
            t.extend_from_slice(&u32s(&[0])); // not on a path
            t.extend_from_slice(&[0; 8]);
            t.extend_from_slice(&i32s(&[0, -100_000, 0, 500_000]));
            t.extend_from_slice(&style_string(v, r#"{"frame":{}}"#));
            t.extend_from_slice(&u32s(&[1])); // one paragraph
            t.extend_from_slice(&u32s(&[1]));
            t.push(0);
            if let Some(b) = base {
                t.extend_from_slice(&style_string(v, b));
            }
            t.extend_from_slice(&style_string(
                v,
                r#"{"character":{"latin":{"font":"Arial","size":"35278"}},"paragraph":{"justify":"2"}}"#,
            ));
            t.extend_from_slice(&u32s(&[1])); // one record: the plain one
            t.extend_from_slice(&u16s(&[6, 0, 4]));
            t.extend_from_slice(&u32s(&[3]));
            t.extend_from_slice(&utf16("PTG"));
            t.extend_from_slice(&style_string(v, "{\n  \"character\": {\n  }\n}"));
            t.extend_from_slice(&u32s(&[5]));
            for _ in 0..5 {
                t.extend_from_slice(&[0; 8]);
            }
            t.extend_from_slice(&u32s(&[5]));
            t.extend_from_slice(b"Pump.");
            t.push(0);
            let mut coords = vec![0u8; 4];
            coords.extend_from_slice(&i32s(&[500_000, 100_000]));
            text_doc(
                v,
                b"CDRL",
                Vec::new(),
                OBJ_PARAGRAPH_TEXT,
                &[(ARG_COORDS, coords)],
                t,
            )
        };
        for base in [None, Some(r#"{"paragraph":{"justify":"2"}}"#)] {
            let (doc, rep) = read(base);
            assert_eq!(rep.shapes, 1, "{base:?}: {:?}", rep.warnings);
            assert!(rep.warnings.is_empty(), "{base:?}: {:?}", rep.warnings);
            match &first_shape(&doc).kind {
                ShapeKind::Text {
                    spans,
                    frame,
                    align,
                    ..
                } => {
                    assert!(frame.is_some(), "{base:?}");
                    assert_eq!(*align, TextAlign::Center, "{base:?}");
                    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
                    assert_eq!(text, "Pump.", "{base:?}");
                    assert_eq!(spans[0].font_family, "Arial", "{base:?}");
                }
                other => panic!("{base:?}: {other:?}"),
            }
        }
    }

    /// From version 16 the coordinates of artistic text hold a point a
    /// few hundredths of a millimetre from (0, 0) that does not move the
    /// text: it starts where its transform puts it (#2359: read as a
    /// place, 108 texts of a version 18 file rose by up to 0.046 mm and
    /// were saved there).
    #[test]
    fn artistic_text_coordinates_do_not_move_the_text() {
        let v = 18u16;
        let mut t = u32s(&[0xffff_ffff]);
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u16s(&[1700]));
        t.extend_from_slice(&[0; 3]);
        t.extend_from_slice(&u32s(&[1, 1]));
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[0]));
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&u32s(&[1]));
        t.extend_from_slice(&u32s(&[0]));
        t.push(0);
        t.push(0);
        t.extend_from_slice(&style_string(
            v,
            r#"{"character":{"latin":{"font":"Arial","size":"128819","weight":"400","italic":"0"}}}"#,
        ));
        t.extend_from_slice(&u32s(&[0]));
        t.extend_from_slice(&u32s(&[2]));
        for _ in 0..2 {
            t.extend_from_slice(&u16s(&[0]));
            t.push(0xfe);
            t.extend_from_slice(&[0; 5]);
        }
        t.extend_from_slice(&u32s(&[2]));
        t.extend_from_slice(b"Hi");
        t.push(0);
        // As the version 18 file of #2359 holds it: (0, 0.046 mm).
        let obj = list(
            b"obj ",
            &[
                chunk(b"bbox", &i32s(&[0, 100_000, 100_000, 0])),
                chunk(
                    b"loda",
                    &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 460]))]),
                ),
                chunk(b"trfd", &trfd(v, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
                chunk(b"txsm", &t),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRI", &body), v);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text { origin, .. } => {
                assert!(origin.x.abs() < 1e-9 && origin.y.abs() < 1e-9, "{origin:?}")
            }
            other => panic!("{other:?}"),
        }
    }

    /// Artistic text starting with a paragraph break shows its letters
    /// on its origin, not a line below it (#3215).
    #[test]
    fn artistic_text_starting_with_a_break_keeps_its_letters_on_the_origin() {
        let v = 18u16;
        let mut t = u32s(&[0xffff_ffff]);
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u16s(&[1700]));
        t.extend_from_slice(&[0; 3]);
        t.extend_from_slice(&u32s(&[1, 1]));
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[0]));
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&u32s(&[1]));
        t.extend_from_slice(&u32s(&[0]));
        t.push(0);
        t.push(0);
        t.extend_from_slice(&style_string(
            v,
            r#"{"character":{"latin":{"font":"Arial","size":"128819","weight":"400","italic":"0"}}}"#,
        ));
        t.extend_from_slice(&u32s(&[0]));
        t.extend_from_slice(&u32s(&[3]));
        for _ in 0..3 {
            t.extend_from_slice(&u16s(&[0]));
            t.push(0xfe);
            t.extend_from_slice(&[0; 5]);
        }
        t.extend_from_slice(&u32s(&[3]));
        t.extend_from_slice(b"\rHi");
        t.push(0);
        let obj = list(
            b"obj ",
            &[
                chunk(b"bbox", &i32s(&[0, 100_000, 100_000, 0])),
                chunk(b"loda", &loda(OBJ_ARTISTIC_TEXT, &[])),
                chunk(b"trfd", &trfd(v, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
                chunk(b"txsm", &t),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRI", &body), v);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text { spans, .. } => {
                let text: String = spans.iter().map(|s| s.text.as_str()).collect();
                assert_eq!(text, "Hi");
            }
            other => panic!("{other:?}"),
        }
    }

    /// A run set in a semibold face (style code 1024, weight 600) reads
    /// as that face, named by the family and its weight, not as bold;
    /// regular (64) and bold (4096) runs keep the family's name (#624).
    #[test]
    fn semibold_runs_keep_their_face() {
        let v = 21u16;
        let read = |family: &str, weight: &str| {
            let mut t = u32s(&[0xffff_ffff]);
            t.extend_from_slice(&[0; 32]);
            t.extend_from_slice(&u16s(&[1700]));
            t.extend_from_slice(&[0; 3]);
            t.extend_from_slice(&u32s(&[1, 1]));
            t.extend_from_slice(&[0; 48]);
            t.extend_from_slice(&u32s(&[0]));
            t.extend_from_slice(&[0; 8]);
            t.extend_from_slice(&u32s(&[1]));
            t.extend_from_slice(&u32s(&[0]));
            t.push(0);
            t.push(0);
            t.extend_from_slice(&style_string(
                v,
                &format!(
                    r#"{{"character":{{"latin":{{"font":"{family}","size":"128819","weight":"{weight}","italic":"0"}}}}}}"#
                ),
            ));
            t.extend_from_slice(&u32s(&[0]));
            t.extend_from_slice(&u32s(&[2]));
            for _ in 0..2 {
                t.extend_from_slice(&u16s(&[0]));
                t.push(0xfe);
                t.extend_from_slice(&[0; 5]);
            }
            t.extend_from_slice(&u32s(&[2]));
            t.extend_from_slice(b"Hi");
            t.push(0);
            let obj = list(
                b"obj ",
                &[
                    chunk(b"bbox", &i32s(&[0, 100_000, 100_000, 0])),
                    chunk(
                        b"loda",
                        &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 8]))]),
                    ),
                    chunk(b"trfd", &trfd(v, [1.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
                    chunk(b"txsm", &t),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, _) = parse(&riff(b"CDRL", &body), v);
            match &first_shape(&doc).kind {
                ShapeKind::Text { spans, .. } => (spans[0].font_family.clone(), spans[0].bold),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            read("Titillium Web", "1024"),
            ("Titillium Web SemiBold".to_string(), false)
        );
        assert_eq!(
            read("Titillium Web", "4096"),
            ("Titillium Web".to_string(), true)
        );
        assert_eq!(
            read("Titillium Web", "64"),
            ("Titillium Web".to_string(), false)
        );
        // Light (16) and black (65536) faces too.
        assert_eq!(read("Lato", "16").0, "Lato Light");
        assert_eq!(read("Lato", "65536"), ("Lato Black".to_string(), false));
        // A family already named with its weight keeps its name.
        assert_eq!(
            read("Segoe UI Semibold", "1024"),
            ("Segoe UI Semibold".to_string(), false),
            "the name gives the weight: that face, not bold"
        );
        assert_eq!(
            read("Arial Black", "64"),
            ("Arial Black".to_string(), false)
        );
        assert_eq!(read("Lato Hairline", "1").0, "Lato Hairline");
    }

    /// Version 21 paragraph text: the loda has no frame size; the frame
    /// comes from the object's box taken back through its transform (a
    /// horizontal scale of 0.75 here) and the width of the columns in the
    /// object's style string; the run's colour from its inline fill.
    #[test]
    fn version_21_text_keeps_its_baseline_unless_it_is_paragraph_text() {
        let v = 21u16;
        let mut t = u32s(&[0xffff_ffff]); // frame layout
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u16s(&[1700]));
        t.extend_from_slice(&[0; 3]);
        t.extend_from_slice(&u32s(&[1, 1])); // one frame, id 1
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[0])); // not on a path
        t.extend_from_slice(&[0; 8]);
        t.extend_from_slice(&u32s(&[1])); // one paragraph
        t.extend_from_slice(&u32s(&[0]));
        t.push(0);
        t.push(0);
        t.extend_from_slice(&style_string(
            v,
            r#"{"character":{"fill":{"type":"1","primaryColor":"CMYK255,USER,0,255,255,0,100,u"},"outline":{"behindFill":"0"},"latin":{"font":"Georgia","size":"128819","weight":"64"}},"frame":{},"paragraph":{"thinOverlineThickness":"45455"}}"#,
        ));
        t.extend_from_slice(&u32s(&[0])); // no style records
        t.extend_from_slice(&u32s(&[2]));
        for _ in 0..2 {
            t.extend_from_slice(&u16s(&[0]));
            t.push(0xfe);
            t.extend_from_slice(&[0; 5]);
        }
        t.extend_from_slice(&u32s(&[2]));
        t.extend_from_slice(b"Hi");
        t.push(0);
        // The object's style string: frame columns 60 mm wide.
        let json = r#"{"fill":{"type":"1"},"frame":{"columns":"600000,0"}}"#;
        let mut style = u32s(&[1, json.len() as u32]);
        style.extend_from_slice(json.as_bytes());
        // On the page: the box at x 10..55 (60 mm times 0.75) and y
        // 20..32, the transform's origin at (11, 22).
        let bbox = i32s(&[100_000, 320_000, 550_000, 200_000]);
        let read = |kind: u32, coords: Vec<u8>| {
            let obj = list(
                b"obj ",
                &[
                    chunk(b"bbox", &bbox),
                    chunk(
                        b"loda",
                        &loda(
                            kind,
                            &[(ARG_STYLE_STRING, style.clone()), (ARG_COORDS, coords)],
                        ),
                    ),
                    chunk(
                        b"trfd",
                        &trfd(v, [0.75, 0.0, 110_000.0, 0.0, 1.0, 220_000.0]),
                    ),
                    chunk(b"txsm", &t),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRL", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            assert!(
                !rep.warnings
                    .iter()
                    .any(|w| w.contains("frame") || w.contains("fill")),
                "{:?}",
                rep.warnings
            );
            first_shape(&doc).clone()
        };
        // Artistic text (type 0x04): the first baseline starts at the
        // origin of the coordinates (as in the file: 0 and 8 units); the
        // box only bounds the letters.
        match read(OBJ_ARTISTIC_TEXT, i32s(&[0, 8])).kind {
            ShapeKind::Text {
                spans,
                frame,
                origin,
                ..
            } => {
                assert_eq!(frame, None);
                assert!(origin.x.abs() < 1e-6 && origin.y.abs() < 1e-3, "{origin:?}");
                assert_eq!(spans[0].text, "Hi");
                assert_eq!(spans[0].font_family, "Georgia");
                assert_eq!(
                    spans[0].fill,
                    Some(Fill::Solid(Color::cmyk_pct(0.0, 100.0, 100.0, 0.0)))
                );
            }
            other => panic!("{other:?}"),
        }
        // Paragraph text (type 0x06) without a size in its coordinates:
        // the frame is the box, as wide as the style's columns (60 mm)
        // times the transform's scale (0.75), and the text is not scaled.
        match read(OBJ_PARAGRAPH_TEXT, vec![0u8; 12]).kind {
            ShapeKind::Text { frame, origin, .. } => {
                let f = frame.expect("frame");
                assert!((f.width - 45.0).abs() < 1e-6, "{f:?}");
                assert!((f.height - 12.0).abs() < 1e-6, "{f:?}");
                // 10 - 11 and 20 - 22 from the transform's origin.
                assert!((origin.x - (-1.0)).abs() < 1e-6, "{origin:?}");
                assert!((origin.y - (-2.0)).abs() < 1e-6, "{origin:?}");
            }
            other => panic!("{other:?}"),
        }
        // A frame size in the coordinates (60 x 10 mm): the frame hangs
        // from (0, 0), the transform's scale goes into the frame and the
        // object keeps only its place.
        let s = read(OBJ_PARAGRAPH_TEXT, i32s(&[0, 600_000, 100_000]));
        match &s.kind {
            ShapeKind::Text { frame, origin, .. } => {
                let f = frame.expect("frame");
                assert!(
                    (f.width - 45.0).abs() < 1e-6 && (f.height - 10.0).abs() < 1e-6,
                    "{f:?}"
                );
                assert!(
                    origin.x.abs() < 1e-6 && (origin.y + 10.0).abs() < 1e-6,
                    "{origin:?}"
                );
            }
            other => panic!("{other:?}"),
        }
        let [a, b, c, d, ..] = s.transform.as_coeffs();
        assert!(
            (a - 1.0).abs() < 1e-9 && b.abs() < 1e-9 && c.abs() < 1e-9 && (d - 1.0).abs() < 1e-9
        );
    }

    #[test]
    fn frames_keep_their_scale_only_when_they_slant() {
        let size = Size::new(10.0, 4.0);
        let o = Point::new(0.0, -4.0);
        let (t, o2, s2) =
            unscaled_frame(Affine::new([2.0, 0.0, 0.0, 0.5, 3.0, 4.0]), o, size).expect("scaled");
        assert_eq!(t, Affine::translate((3.0, 4.0)));
        assert_eq!((o2, s2), (Point::new(0.0, -2.0), Size::new(20.0, 2.0)));
        // A turned and scaled frame keeps its turn.
        let turn = Affine::rotate(0.5) * Affine::scale(2.0);
        let (t, _, s2) = unscaled_frame(turn, o, size).expect("turned");
        assert!((t.determinant() - 1.0).abs() < 1e-9);
        assert!((s2.width - 20.0).abs() < 1e-9);
        // Slanted, unscaled or degenerate: left alone.
        assert!(unscaled_frame(Affine::skew(0.3, 0.0), o, size).is_none());
        assert!(unscaled_frame(Affine::translate((5.0, 5.0)), o, size).is_none());
        assert!(unscaled_frame(Affine::scale(0.0), o, size).is_none());
        assert!(
            unscaled_frame(Affine::new([f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0]), o, size).is_none()
        );
    }

    /// The text of a version 17+ artistic text whose characters are
    /// `chars`: (flags of the character's record, its bytes).
    fn text_of_v17_chars(v: u16, chars: &[(u16, &[u8])]) -> (String, Vec<String>) {
        let mut t = u32s(&[0]); // no frame flag (artistic text)
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u16s(&[1800]));
        t.extend_from_slice(&[0; 3]);
        t.extend_from_slice(&u32s(&[1, 1])); // one frame, id 1
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[0])); // not on a path
        t.extend_from_slice(&[0; 8]);
        // skip record (frame flag is 0): 16 bytes + length + bytes
        t.extend_from_slice(&[0; 16]);
        t.extend_from_slice(&u32s(&[0]));
        t.extend_from_slice(&u32s(&[1])); // one paragraph
        t.extend_from_slice(&u32s(&[0]));
        t.push(0);
        t.extend_from_slice(&style_string(v, r#"{"character":{"font":5,"size":12}}"#));
        t.extend_from_slice(&u32s(&[0])); // no style records
        t.extend_from_slice(&u32s(&[chars.len() as u32]));
        for (flags, _) in chars {
            t.extend_from_slice(&u16s(&[*flags]));
            t.push(0xfe);
            t.extend_from_slice(&[0; 5]);
        }
        let bytes: Vec<u8> = chars.iter().flat_map(|(_, b)| b.iter().copied()).collect();
        t.extend_from_slice(&u32s(&[bytes.len() as u32]));
        t.extend_from_slice(&bytes);
        t.push(0);
        let tables = chunk(b"font", &font_chunk(5, "Georgia"));
        let coords = i32s(&[0, 0]);
        let (doc, rep) = text_doc(
            v,
            b"CDRM",
            tables,
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, coords)],
            t,
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text { spans, .. } => (
                spans.iter().map(|s| s.text.as_str()).collect(),
                rep.warnings.clone(),
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn text_from_version_17_on_is_stored_one_byte_per_character() {
        // Confirmed with a version 21 file: six letters as 6 bytes for 6 characters.
        let chars: Vec<(u16, &[u8])> = b"PANELS"
            .iter()
            .map(|b| (0, std::slice::from_ref(b)))
            .collect();
        assert_eq!(text_of_v17_chars(21, &chars).0, "PANELS");
    }

    #[test]
    fn letters_beyond_latin_1_take_two_bytes() {
        // As in a version 22 file: "Průmyslová" with "ů" stored as the
        // UTF-16 unit 6F 01 (its record's flag bit 0 set), "á" as one
        // byte E1; "č" (0D 01) is a letter, not a line break.
        let mut chars: Vec<(u16, &[u8])> =
            b"Pr".iter().map(|b| (0, std::slice::from_ref(b))).collect();
        chars.push((1, &[0x6f, 0x01]));
        chars.extend(b"myslov".iter().map(|b| (0u16, std::slice::from_ref(b))));
        chars.push((0, &[0xe1]));
        chars.push((0x41, &[0x0d, 0x01])); // other flag bits set as well
        let (text, warnings) = text_of_v17_chars(22, &chars);
        assert_eq!(text, "Průmyslováč");
        assert!(warnings.is_empty(), "{warnings:?}");
        // Widths that do not add up: one byte per character, with a note.
        let (text, warnings) = text_of_v17_chars(22, &[(1, b"A"), (0, b"B")]);
        assert_eq!(text, "AB");
        assert!(warnings
            .iter()
            .any(|w| w.contains("one byte per character")));
    }

    #[test]
    fn style_table_alignment_2_centres_and_spacing_can_be_a_distance() {
        // A version 12 style: alignment code 2 (centred), character
        // spacing -10 % (a negative i32) and line spacing given as a
        // distance (unit 1): 36 pt text with baselines 1.5 line heights
        // apart.
        let v = 12u16;
        let mut st = u32s(&[1]);
        st.extend_from_slice(&u32s(&[0]));
        st.extend_from_slice(&u32s(&[0]));
        st.extend_from_slice(&u32s(&[1, 100]));
        st.extend_from_slice(&[0; 20]);
        st.extend_from_slice(&u16s(&[3, 0]));
        st.extend_from_slice(&[0; 8]);
        st.extend_from_slice(&i32s(&[127_000])); // 36 pt
        st.extend_from_slice(&[0; 8]);
        st.extend_from_slice(&u32s(&[0]));
        st.extend_from_slice(&[0; 8]);
        st.extend_from_slice(&u32s(&[1, 200, 0, 2])); // centred
        let line = (127_000.0 * 1.15 * 1.5_f64).round() as i32;
        st.extend_from_slice(&u32s(&[1, 300, 0, 0]));
        st.extend_from_slice(&i32s(&[-100_000, 0, 0, line]));
        st.extend_from_slice(&[0; 20]);
        st.extend_from_slice(&u32s(&[1])); // unit: a distance
        for _ in 0..2 {
            st.extend_from_slice(&u32s(&[0]));
        }
        st.extend_from_slice(&u32s(&[0]));
        st.extend_from_slice(&u32s(&[0]));
        for _ in 0..3 {
            st.extend_from_slice(&u32s(&[0]));
        }
        st.extend_from_slice(&u32s(&[3, 77, 0, 0, 0, 3]));
        st.extend_from_slice(&utf16("Std"));
        st.extend_from_slice(&u32s(&[0, 0]));
        st.extend_from_slice(&u32s(&[100, 200, 300, 0, 0]));
        st.extend_from_slice(&u32s(&[0, 0, 0, 0, 0]));
        let styles = [Style7 {
            chars: 2,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        let tables = [
            chunk(b"font", &font_chunk(3, "Verdana")),
            list(b"stlt", &st),
        ]
        .concat();
        let (doc, rep) = text_doc(
            v,
            b"CDRC",
            tables,
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, i32s(&[0, 0])), (ARG_STYLE, u32s(&[77]))],
            txsm7(v, false, &styles, "Hi"),
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text {
                spans, align, para, ..
            } => {
                assert_eq!(*align, TextAlign::Center);
                assert!((para.char_spacing_pct + 10.0).abs() < 1e-9, "{para:?}");
                assert_eq!(spans[0].tracking_pct, 0.0);
                // The distance in points: 1.5 times 1.15 times 36 pt.
                assert_eq!(para.leading_unit, LeadingUnit::Points);
                assert!(
                    (para.leading_pct - 36.0 * 1.15 * 1.5).abs() < 1e-3,
                    "{para:?}"
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn style_table_supplies_font_size_face_and_alignment() {
        let v = 13u16;
        let mut st = u32s(&[1]); // one record
        st.extend_from_slice(&u32s(&[0])); // fills
        st.extend_from_slice(&u32s(&[0])); // outlines
        st.extend_from_slice(&u32s(&[1, 100])); // one font entry, id 100
        st.extend_from_slice(&[0; 20]);
        st.extend_from_slice(&u16s(&[3, 0])); // font id 3, encoding
        st.extend_from_slice(&[0; 8]);
        st.extend_from_slice(&i32s(&[127_000])); // 36 pt
        st.extend_from_slice(&[0; 8]);
        st.extend_from_slice(&u32s(&[0x80])); // italic
        st.extend_from_slice(&[0; 8]);
        st.extend_from_slice(&u32s(&[1, 200, 0, 3])); // one align entry: right
                                                      // One interval entry, id 300: char spacing 5 %, line spacing 150 %.
        st.extend_from_slice(&u32s(&[1, 300, 0, 0, 50_000, 0, 0, 1_500_000]));
        st.extend_from_slice(&[0; 24]);
        for _ in 0..2 {
            st.extend_from_slice(&u32s(&[0])); // set5, tabs
        }
        st.extend_from_slice(&u32s(&[0])); // bullets
                                           // One indent entry, id 400: right 36 pt, first 18 pt, left 72 pt.
        st.extend_from_slice(&u32s(&[1, 400, 0, 0, 0]));
        st.extend_from_slice(&i32s(&[127_000, 63_500, 254_000]));
        for _ in 0..3 {
            st.extend_from_slice(&u32s(&[0])); // hyphens, drop caps, set11
        }
        // Record: num 3, style 77, parent 0, 8 unknown, name "Std".
        st.extend_from_slice(&u32s(&[3, 77, 0, 0, 0, 3]));
        st.extend_from_slice(&utf16("Std"));
        st.extend_from_slice(&u32s(&[0, 0])); // fill, outline refs
        st.extend_from_slice(&u32s(&[100, 200, 300, 0, 0])); // font, align, interval, set5, set11
        st.extend_from_slice(&u32s(&[0, 0, 400, 0, 0])); // tab, bullet, indent, hyphen, drop cap
        let styles = [Style7 {
            chars: 2,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        let tables = [
            chunk(b"font", &font_chunk(3, "Verdana")),
            list(b"stlt", &st),
        ]
        .concat();
        let (doc, rep) = text_doc(
            v,
            b"CDRD",
            tables,
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, i32s(&[0, 0])), (ARG_STYLE, u32s(&[77]))],
            txsm7(v, false, &styles, "Hi"),
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text {
                spans, align, para, ..
            } => {
                assert_eq!(*align, TextAlign::Right);
                assert_eq!(spans[0].font_family, "Verdana");
                assert!((spans[0].size_pt - 36.0).abs() < 1e-9);
                assert!(spans[0].italic && !spans[0].bold);
                assert!((para.char_spacing_pct - 5.0).abs() < 1e-9, "{para:?}");
                assert!((para.leading_pct - 150.0).abs() < 1e-9);
                assert!((para.left_indent - 25.4).abs() < 1e-9, "{para:?}");
                // First line at 18 pt from the frame: 54 pt left of the
                // other lines (#2669).
                assert!((para.first_line_indent + 19.05).abs() < 1e-9, "{para:?}");
                assert!((para.right_indent - 12.7).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
    }

    /// A version 14 style table whose font entry sets Arial at 12 pt in
    /// the Latin slot and another font at 54 pt in the East Asian slot,
    /// as the file of #955 does for its Chinese titles: the Chinese
    /// letters take the East Asian font and size, the Latin ones Arial.
    #[test]
    fn style_table_east_asian_slot_sets_the_cjk_letters() {
        let v = 14u16;
        let mut st = u32s(&[1]); // one record
        st.extend_from_slice(&u32s(&[0])); // fills
        st.extend_from_slice(&u32s(&[0])); // outlines
        st.extend_from_slice(&u32s(&[1, 100])); // one font entry, id 100
        st.extend_from_slice(&[0; 20]);
        st.extend_from_slice(&u16s(&[3, 0])); // Latin: font 3
        st.extend_from_slice(&u16s(&[4, 0x86])); // East Asian: font 4
        st.extend_from_slice(&u16s(&[3, 0xb2])); // other: font 3
        st.extend_from_slice(&i32s(&[42_333, 190_500, 42_333])); // 12, 54, 12 pt
        st.extend_from_slice(&u32s(&[0x40, 0x1000, 0x40])); // regular, bold, regular
        st.extend_from_slice(&u32s(&[1, 200, 0, 2])); // one align entry: centre
        st.extend_from_slice(&u32s(&[0])); // intervals
        for _ in 0..6 {
            st.extend_from_slice(&u32s(&[0])); // set5 .. drop caps
        }
        st.extend_from_slice(&u32s(&[0])); // set11
        st.extend_from_slice(&u32s(&[2, 77, 0, 0, 0, 0])); // num 2, style 77, no name
        st.extend_from_slice(&u32s(&[0, 0])); // fill, outline refs
        st.extend_from_slice(&u32s(&[100, 200, 0, 0, 0])); // font, align, interval, set5, set11
        let styles = [Style7 {
            chars: 8,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        let tables = [
            chunk(b"font", &font_chunk(3, "Arial")),
            chunk(b"font", &font_chunk(4, "Script Han")),
            list(b"stlt", &st),
        ]
        .concat();
        let (doc, rep) = text_doc(
            v,
            b"CDRE",
            tables,
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, i32s(&[0, 0])), (ARG_STYLE, u32s(&[77]))],
            txsm7(v, false, &styles, "Ab 荣誉证书"),
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text { spans, align, .. } => {
                assert_eq!(*align, TextAlign::Center);
                assert_eq!(spans.len(), 2, "{spans:?}");
                assert_eq!(spans[0].text, "Ab ");
                assert_eq!(spans[0].font_family, "Arial");
                assert!((spans[0].size_pt - 12.0).abs() < 1e-3);
                assert!(!spans[0].bold);
                assert_eq!(spans[1].text, "荣誉证书");
                assert_eq!(spans[1].font_family, "Script Han");
                assert!(
                    (spans[1].size_pt - 54.0).abs() < 1e-3,
                    "{}",
                    spans[1].size_pt
                );
                assert!(spans[1].bold);
            }
            other => panic!("{other:?}"),
        }
    }

    /// The same entry with the three slots alike (as most files have
    /// them) keeps the text in one run.
    #[test]
    fn style_table_alike_slots_keep_one_run() {
        let v = 14u16;
        let mut st = u32s(&[1]);
        st.extend_from_slice(&u32s(&[0, 0]));
        st.extend_from_slice(&u32s(&[1, 100]));
        st.extend_from_slice(&[0; 20]);
        for _ in 0..3 {
            st.extend_from_slice(&u16s(&[3, 0]));
        }
        st.extend_from_slice(&i32s(&[42_333; 3]));
        st.extend_from_slice(&u32s(&[0x40; 3]));
        st.extend_from_slice(&u32s(&[0, 0]));
        for _ in 0..8 {
            st.extend_from_slice(&u32s(&[0]));
        }
        st.extend_from_slice(&u32s(&[2, 77, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0, 0]));
        let styles = [Style7 {
            chars: 8,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        let tables = [chunk(b"font", &font_chunk(3, "Arial")), list(b"stlt", &st)].concat();
        let (doc, rep) = text_doc(
            v,
            b"CDRE",
            tables,
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, i32s(&[0, 0])), (ARG_STYLE, u32s(&[77]))],
            txsm7(v, false, &styles, "Ab 荣誉证书"),
        );
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Text { spans, .. } => {
                assert_eq!(spans.len(), 1, "{spans:?}");
                assert_eq!(spans[0].text, "Ab 荣誉证书");
                assert_eq!(spans[0].font_family, "Arial");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shapes_without_an_outline_take_their_styles() {
        // A style table whose one graphic style (55) has outline 1.
        let v = 13u16;
        let mut st = u32s(&[1]); // one record
        st.extend_from_slice(&u32s(&[0])); // fills
        st.extend_from_slice(&u32s(&[1, 900, 0, 1])); // outline ref 900 -> outline 1
        for _ in 0..3 {
            st.extend_from_slice(&u32s(&[0])); // fonts, aligns, intervals
        }
        for _ in 0..3 {
            st.extend_from_slice(&u32s(&[0])); // set5, tabs, bullets
        }
        for _ in 0..4 {
            st.extend_from_slice(&u32s(&[0])); // indents, hyphens, drop caps, set11
        }
        st.extend_from_slice(&u32s(&[1, 55, 0, 0, 0, 0])); // num 1, style 55, no name
        st.extend_from_slice(&u32s(&[0, 900])); // fill and outline refs
        let rect = |args: &[(u32, Vec<u8>)]| {
            let mut a = vec![(ARG_COORDS, i32s(&[254000, 127000, 0, 0, 0, 0]))];
            a.extend_from_slice(args);
            list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &a)))
        };
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            chunk(b"outl", &outl_v13(1, 0, 0)),
            list(b"stlt", &st),
            list(
                b"page",
                &list(
                    b"layr",
                    &[
                        // Front to back: an explicit unknown outline, then
                        // the style's.
                        rect(&[(ARG_STYLE, u32s(&[55])), (ARG_OUTLINE, u32s(&[404]))]),
                        rect(&[(ARG_STYLE, u32s(&[55]))]),
                    ]
                    .concat(),
                ),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), v);
        assert_eq!(rep.shapes, 2, "{:?}", rep.warnings);
        let shapes = &doc.pages[0].layers[0].shapes;
        let s = shapes[0].stroke.as_ref().expect("the style's outline");
        assert!((s.width - 0.254).abs() < 1e-9, "{s:?}");
        assert!(shapes[1].stroke.is_none());
    }

    /// A version 14 framed `txsm` as a seal's ring of letters is stored
    /// (#955): the paragraph's extra byte set to 1 and 64 bytes after it,
    /// then one style per letter turning and shifting it.
    fn txsm14_ring(letters: &[(char, i32, i32, i32)]) -> Vec<u8> {
        let mut t = u32s(&[1]); // frame flag
        t.extend_from_slice(&[0; 32]);
        t.extend_from_slice(&u32s(&[1, 4])); // one frame, id 4
        t.extend_from_slice(&[0; 48]);
        t.extend_from_slice(&u32s(&[0])); // not on a path
        t.extend_from_slice(&u32s(&[1, 0x1a])); // one paragraph, style id
        t.push(0);
        t.push(1); // 64 bytes follow
        let mut block = u32s(&[4, u32::MAX]);
        for m in [0.77f64, 0.0, 1000.0, 0.0, 1.0, 2000.0] {
            block.extend_from_slice(&m.to_le_bytes());
        }
        block.extend_from_slice(&[0; 8]);
        assert_eq!(block.len(), 64);
        t.extend_from_slice(&block);
        t.extend_from_slice(&u32s(&[letters.len() as u32]));
        for &(_, angle, dx, dy) in letters {
            t.extend_from_slice(&u16s(&[1]));
            t.push(0x3c); // size, angle, shifts
            t.push(0);
            t.extend_from_slice(&i32s(&[63_500, angle, dx, dy]));
        }
        t.extend_from_slice(&u32s(&[letters.len() as u32]));
        for i in 0..letters.len() {
            // Two bytes a letter; its style numbered in the third byte.
            t.extend_from_slice(&[1, 0, (i as u8) << 1, 0, 0, 0, 0, 0]);
        }
        let text: String = letters.iter().map(|l| l.0).collect();
        let bytes = utf16(&text);
        t.extend_from_slice(&u32s(&[bytes.len() as u32]));
        t.extend_from_slice(&bytes);
        t.push(0); // no path
        t
    }

    #[test]
    fn version_14_ring_of_turned_and_shifted_letters_opens() {
        // As a version 14 seal stores its ring of letters (#955).
        let letters = [
            ('\u{6d2a}', 129_432_549, 842, 428),
            ('\u{5c71}', 98_894_641, 655, 505),
            ('\u{533a}', 347_035_491, 424, -760),
        ];
        let (doc, rep) = text_doc(
            14,
            b"CDRE",
            Vec::new(),
            OBJ_ARTISTIC_TEXT,
            &[(ARG_COORDS, i32s(&[0, 0]))],
            txsm14_ring(&letters),
        );
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let ShapeKind::Text { spans, .. } = &first_shape(&doc).kind else {
            panic!("{:?}", first_shape(&doc).kind);
        };
        let text: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "\u{6d2a}\u{5c71}\u{533a}");
        // One span a letter, each with its own placement.
        assert_eq!(spans.len(), 3, "{spans:?}");
        assert!((spans[0].angle_deg - 129.432549).abs() < 1e-9);
        assert!((spans[0].offset_x_pct - 842.0).abs() < 1e-9);
        assert!((spans[0].size_pt - 18.0).abs() < 1e-9);
        assert!((spans[0].baseline_shift_pt - 4.28 * 18.0).abs() < 1e-9);
        assert!((spans[1].angle_deg - 98.894641).abs() < 1e-9);
        // 347 degrees is 13 clockwise; a negative shift goes down.
        assert!((spans[2].angle_deg + 12.964509).abs() < 1e-9);
        assert!((spans[2].baseline_shift_pt + 7.6 * 18.0).abs() < 1e-9);
    }

    #[test]
    fn version_14_ring_text_cut_short_never_panics() {
        let t = txsm14_ring(&[('a', 0, 10, 10), ('b', 90_000_000, 20, 20)]);
        for cut in 0..t.len() {
            let _ = text::read_txsm(&t[..cut], 14, 0, &mut |_| {});
        }
    }

    /// A text object with no text record holds no letters: nothing is
    /// drawn and nothing counts as unread (#4330).
    #[test]
    fn text_object_without_txsm_draws_nothing() {
        let obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, i32s(&[0, 0]))]),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (_, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 0);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
    }

    // Fills: bitmaps, textures, pattern tiles, version 16 fountain transform.

    /// 2 x 2 24-bit `bmp ` payload with the given image id.
    fn bmp_2x2(image_id: u32) -> Vec<u8> {
        let mut bmp = u32s(&[image_id]);
        bmp.extend_from_slice(&[0; 50]);
        bmp.extend_from_slice(&u32s(&[5, 0, 2, 2, 0, 24, 0, 16]));
        bmp.extend_from_slice(&[0; 32]);
        bmp.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        bmp.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]);
        bmp
    }

    #[test]
    fn byte_identical_bitmap_ids_share_the_memory_budget_at_original_resolution() {
        let first = bmp_2x2(10);
        let duplicate = bmp_2x2(20);
        let mut different = bmp_2x2(30);
        let color_byte = different.len() - 8;
        different[color_byte] ^= 1;
        let records = [first.as_slice(), duplicate.as_slice(), different.as_slice()];
        let (_, pixels, side) = bitmap_footprint(&records, 27);
        assert!(plan_bitmap_scale(pixels, side, 32) < 1.0);
        let (unique, order) = unique_bitmap_records(&records);
        assert_eq!(order, [0, 0, 1]);
        assert_eq!(unique, [first.as_slice(), different.as_slice()]);
        let (_, pixels, side) = bitmap_footprint(&unique, 27);
        assert_eq!(plan_bitmap_scale(pixels, side, 32), 1.0);

        let body: Vec<_> = records
            .iter()
            .flat_map(|record| chunk(b"bmp ", record))
            .collect();
        let drawing = riff(b"CDRU", &body);
        let tree = crate::riff::parse_with_externals(&drawing, Vec::new(), 27).unwrap();
        let chunks: Vec<_> = tree.root.find_all(b"bmp ").collect();
        let mut reader = Ctx::new(&drawing, &tree, 27);
        reader.read_bitmaps_with_available(&chunks, 64);
        assert_eq!(reader.bitmaps.len(), 3);
        assert_eq!(reader.bitmaps[&10].width_px, 2);
        assert_eq!(
            reader.bitmaps[&20].png.as_ptr(),
            reader.bitmaps[&10].png.as_ptr()
        );
        assert_ne!(reader.bitmaps[&30].png, reader.bitmaps[&10].png);
        assert_eq!(reader.report.bitmap_scale, None);
    }

    /// version 13+ image fill body (types 9 and 11): one 0x514 record, then the
    /// pattern data.
    fn image_fill_v13(ftype: u16, id: u32, pattern: u32, w: u32) -> Vec<u8> {
        image_fill_v13_wh(ftype, id, pattern, w, w)
    }

    /// [`image_fill_v13`] with a tile height of its own.
    fn image_fill_v13_wh(ftype: u16, id: u32, pattern: u32, w: u32, h: u32) -> Vec<u8> {
        let mut p = u32s(&[0x514]);
        p.extend_from_slice(&u32s(&[pattern, w, h]));
        p.extend_from_slice(&[0; 4]);
        p.extend_from_slice(&u16s(&[0]));
        p.push(0);
        p.extend_from_slice(&[0; 17]);
        p.extend_from_slice(&u32s(&[pattern]));
        let mut fild = u32s(&[id, 1300, (p.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[ftype]));
        fild.extend_from_slice(&p);
        fild
    }

    #[test]
    fn colour_bitmap_fill_uses_the_bmp_table() {
        let main = riff(
            b"CDRD",
            &[
                chunk(b"bmp ", &bmp_2x2(42)),
                chunk(b"fild", &image_fill_v13(9, 4, 42, 254_000)),
            ]
            .concat(),
        );
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 13);
        ctx.read_bitmap(tree.root.find(b"bmp ").unwrap());
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        match &ctx.fills[&4].fill {
            Fill::Pattern(Pattern::Bitmap {
                width_px,
                height_px,
                size_mm,
                png,
                ..
            }) => {
                assert_eq!((*width_px, *height_px), (2, 2));
                assert!((size_mm - 25.4).abs() < 1e-9);
                assert_eq!(&png[1..4], b"PNG");
            }
            other => panic!("{other:?}"),
        }
        assert!(ctx.report.warnings.is_empty(), "{:?}", ctx.report.warnings);
    }

    /// #5481: a bitmap fill's tile keeps the file's height when it is not
    /// the picture's own proportion; a square picture in a square tile
    /// keeps the natural size.
    #[test]
    fn colour_bitmap_fill_keeps_its_tile_height() {
        let read = |h: u32| {
            let main = riff(
                b"CDRD",
                &[
                    chunk(b"bmp ", &bmp_2x2(42)),
                    chunk(b"fild", &image_fill_v13_wh(9, 4, 42, 254_000, h)),
                ]
                .concat(),
            );
            let tree = crate::riff::parse(&main).unwrap();
            let mut ctx = Ctx::new(&main, &tree, 15);
            ctx.read_bitmap(tree.root.find(b"bmp ").unwrap());
            ctx.read_fill(tree.root.find(b"fild").unwrap());
            match &ctx.fills[&4].fill {
                Fill::Pattern(Pattern::Bitmap { placement, .. }) => placement.size,
                other => panic!("{other:?}"),
            }
        };
        let s = read(127_000).expect("a tile size");
        assert!((s.width - 25.4).abs() < 1e-9 && (s.height - 12.7).abs() < 1e-9);
        assert_eq!(read(254_000), None);
    }

    /// An object of a kind that is not read, with no outline of its own
    /// and the empty box (#2022: the 22 objects of type 0x1f a drawing
    /// kept from an imported picture, each a name and a style), draws
    /// nothing, so it is not counted as left out; one with a real box is.
    #[test]
    fn objects_that_draw_nothing_are_not_counted_as_skipped() {
        // Argument 40004 of such an object: a name in UTF-16.
        let mut note = u32s(&[0x40, 0x541, 0, 0x28]);
        note.extend_from_slice(&utf16("data-name=\"Layer 2\""));
        note.extend_from_slice(&u32s(&[0x541, 7, 0]));
        let object = |bbox: [i32; 4]| {
            list(
                b"obj ",
                &[
                    chunk(b"bbox", &i32s(&bbox)),
                    list(
                        b"lgob",
                        &chunk(
                            b"loda",
                            &loda(0x1f, &[(40004, note.clone()), (12000, u32s(&[0]))]),
                        ),
                    ),
                ]
                .concat(),
            )
        };
        let file = |bbox: [i32; 4]| {
            let body = [
                chunk(b"mcfg", &mcfg(14, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &object(bbox))),
            ]
            .concat();
            riff(b"CDRE", &body)
        };
        let (doc, rep) = parse(&file([-2, 2, 2, -2]), 14);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        assert_eq!(
            doc.pages[0]
                .layers
                .iter()
                .map(|l| l.shapes.len())
                .sum::<usize>(),
            0
        );
        // The same record over a part of the page is an object left out.
        let (_, rep) = parse(&file([0, 100_000, 100_000, 0]), 14);
        assert_eq!(rep.skipped_objects, 1);
        assert!(
            rep.warnings.iter().any(|w| w.contains("0x1f")),
            "{:?}",
            rep.warnings
        );
    }

    /// The groups of a table as files of versions 14 to 21 hold them
    /// (#2170): the table's group with its layout record, and a group a
    /// cell with the cell's outline, place, fill, outline and text.
    /// `cells`: left, top (down from the table's top left corner, in
    /// coordinate units), width, height, fill id, text.
    fn table_group(v: u16, at: (f64, f64), cells: &[(i32, i32, i32, i32, u32, &str)]) -> Vec<u8> {
        table_group_text_fill(v, at, cells, None)
    }

    /// [`table_group`] whose cells' texts have the fill `text_fill`.
    fn table_group_text_fill(
        v: u16,
        at: (f64, f64),
        cells: &[(i32, i32, i32, i32, u32, &str)],
        text_fill: Option<u32>,
    ) -> Vec<u8> {
        let table_id = [
            0xf8, 0xc3, 0x15, 0x2b, 0x26, 0x21, 0xa5, 0x40, 0x85, 0x15, 0x71, 0xea, 0x17, 0x43,
            0xcd, 0x20,
        ];
        let own = |loda: Vec<u8>, m: [f64; 6]| {
            list(
                b"lgob",
                &[
                    chunk(b"loda", &loda),
                    list(b"trfl", &chunk(b"trfd", &trfd(v, m))),
                ]
                .concat(),
            )
        };
        let mut body = [
            own(
                loda(0x26, &[(ARG_FILL, u32s(&[0])), (ARG_OUTLINE, u32s(&[7]))]),
                [1.0, 0.0, at.0, 0.0, 1.0, at.1],
            ),
            list(
                b"npps",
                &[chunk(b"ppid", &table_id), chunk(b"ppdt", &u32s(&[1, 2, 2]))].concat(),
            ),
        ]
        .concat();
        for (n, &(x, y, w, h, fill, text)) in cells.iter().enumerate() {
            // The outline: a rectangle from the cell's top left corner.
            let mut outline = u32s(&[5]);
            outline.extend_from_slice(&i32s(&[0, 0, w, 0, w, -h, 0, -h, 0, 0]));
            outline.extend_from_slice(&[0x0c, 0x44, 0x44, 0x44, 0x48]);
            let (cx, cy) = (at.0 + x as f64, at.1 - y as f64);
            let style = Style7 {
                chars: text.chars().count() as u16,
                font: None,
                flags: None,
                size_units: None,
                fill: None,
            };
            let styles: &[Style7] = if text.is_empty() { &[] } else { &[style] };
            let mut frame = vec![0u8; 4];
            frame.extend_from_slice(&i32s(&[w, h]));
            // The text's frame starts 2 mm inside the cell.
            let text_object = list(
                b"obj ",
                &[
                    own(
                        match text_fill {
                            Some(f) => loda(
                                OBJ_PARAGRAPH_TEXT,
                                &[(ARG_COORDS, frame), (ARG_FILL, u32s(&[f]))],
                            ),
                            None => loda(OBJ_PARAGRAPH_TEXT, &[(ARG_COORDS, frame)]),
                        },
                        [1.0, 0.0, cx + 20_000.0, 0.0, 1.0, cy - 20_000.0],
                    ),
                    chunk(b"txsm", &txsm7(v, true, styles, text)),
                ]
                .concat(),
            );
            let cell = [
                chunk(b"usdn", &u32s(&[100 + n as u32])),
                own(
                    loda(
                        0x26,
                        &[
                            (ARG_COORDS, outline),
                            (ARG_FILL, u32s(&[fill])),
                            (ARG_OUTLINE, u32s(&[7])),
                        ],
                    ),
                    [1.0, 0.0, cx, 0.0, 1.0, cy],
                ),
                text_object,
            ]
            .concat();
            body.extend_from_slice(&list(b"grp ", &cell));
        }
        list(b"grp ", &body)
    }

    /// A table of a version 14 file opens as a table (#2170): it opened
    /// as nothing, its twelve empty cells counted as texts left out.
    #[test]
    fn tables_of_version_14_open_as_tables() {
        let v = 14;
        // Two columns (30 and 20 mm) and two rows (10 and 15 mm); the
        // second row is one cell over both columns.
        let cells = [
            (0, 0, 300_000, 100_000, 0, "Hi"),
            (300_000, 0, 200_000, 100_000, 9, ""),
            (0, 100_000, 500_000, 150_000, 0, ""),
        ];
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_100_000, 2_970_000)),
            chunk(b"fild", &solid_fild_v13(9, (255, 0, 0))),
            chunk(b"outl", &outl_v13(7, 0, 0)),
            chunk(b"font", &font_chunk(0, "Arial")),
            list(
                b"page",
                &list(b"layr", &table_group(v, (-500_000.0, 400_000.0), &cells)),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRE", &body), v);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        assert_eq!(rep.shapes, 1);
        let shape = first_shape(&doc);
        let ShapeKind::Table(t) = &shape.kind else {
            panic!("{:?}", shape.kind);
        };
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(near(t.col_widths[0], 30.0) && near(t.col_widths[1], 20.0));
        assert!(near(t.row_heights[0], 10.0) && near(t.row_heights[1], 15.0));
        assert_eq!((t.rows(), t.cols()), (2, 2));
        // The table's top left corner on the page: 50 mm left of and
        // 40 mm above the centre of an A4 page.
        let corner = shape.transform * Point::new(t.rect.x0, t.rect.y1);
        assert!(near(corner.x, 55.0) && near(corner.y, 188.5), "{corner:?}");
        assert_eq!(t.cells.len(), 4);
        let cell = |r, c| &t.cells[t.cell_index(r, c).expect("a cell")];
        let text: String = cell(0, 0).text.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "Hi");
        assert!(cell(0, 1).text.is_empty());
        assert!(matches!(cell(0, 1).fill, Some(Fill::Solid(_))));
        assert!(cell(0, 0).fill.is_none());
        assert_eq!((cell(1, 0).row_span, cell(1, 0).col_span), (1, 2));
        assert!(t.covered(1, 1));
        // The cells' outline is the table's border; their text stands
        // 2 mm inside them.
        assert!(t.border.is_some());
        assert!(cell(0, 0).borders.is_default());
        assert!(near(t.padding, 2.0), "{}", t.padding);

        // A table of empty cells: the same grid, margin included.
        let cells = [
            (0, 0, 300_000, 100_000, 0, ""),
            (300_000, 0, 200_000, 100_000, 0, ""),
        ];
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_100_000, 2_970_000)),
            list(b"page", &list(b"layr", &table_group(v, (0.0, 0.0), &cells))),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRE", &body), v);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let ShapeKind::Table(t) = &first_shape(&doc).kind else {
            panic!("not a table");
        };
        assert_eq!((t.rows(), t.cols()), (1, 2));
        assert!(t.cells.iter().all(|c| c.text.is_empty()));
        assert!(near(t.padding, 2.0), "{}", t.padding);
    }

    /// A table whose cells' far edges miss the next cell's corner by a
    /// hundredth of a millimetre or two keeps one row per row, each cell
    /// with its text and fill, and the texts keep their colour (#6223):
    /// the stray lines split the rows and left every second cell out, and
    /// the figures came out black.
    #[test]
    fn table_cells_a_little_off_the_grid_keep_their_text_fill_and_colour() {
        let v = 14;
        // One column, four rows of 10 mm; the second and fourth start
        // 0.015 mm below where the row above them ends.
        let cells = [
            (0, 0, 300_000, 100_000, 9, "A"),
            (0, 100_150, 300_000, 99_850, 0, "11"),
            (0, 200_000, 300_100, 100_000, 9, "B"),
            (0, 300_150, 300_000, 99_850, 0, "22"),
        ];
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_100_000, 2_970_000)),
            chunk(b"fild", &solid_fild_v13(9, (0, 0, 255))),
            chunk(b"fild", &solid_fild_v13(5, (255, 0, 0))),
            chunk(b"outl", &outl_v13(7, 0, 0)),
            chunk(b"font", &font_chunk(0, "Arial")),
            list(
                b"page",
                &list(
                    b"layr",
                    &table_group_text_fill(v, (0.0, 0.0), &cells, Some(5)),
                ),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRE", &body), v);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        let ShapeKind::Table(t) = &first_shape(&doc).kind else {
            panic!("not a table");
        };
        assert_eq!((t.rows(), t.cols()), (4, 1), "{:?}", t.row_heights);
        let cell = |r| &t.cells[t.cell_index(r, 0).expect("a cell")];
        for (r, want, filled) in [
            (0, "A", true),
            (1, "11", false),
            (2, "B", true),
            (3, "22", false),
        ] {
            let c = cell(r);
            let text: String = c.text.iter().map(|s| s.text.as_str()).collect();
            assert_eq!(text, want, "row {r}");
            assert_eq!(c.fill.is_some(), filled, "row {r}");
            assert!(
                c.text.iter().all(|s| matches!(
                    &s.fill,
                    Some(Fill::Solid(k)) if *k == Color::Rgb { r: 1.0, g: 0.0, b: 0.0 }
                )),
                "row {r}: {:?}",
                c.text.iter().map(|s| &s.fill).collect::<Vec<_>>()
            );
        }
    }

    /// A group that is not a table (no layout record) stays a group, and
    /// a table whose cells cannot be read is not made up.
    #[test]
    fn groups_without_a_table_record_stay_groups() {
        let v = 14;
        let cells = [
            (0, 0, 300_000, 100_000, 0, "One"),
            (300_000, 0, 200_000, 100_000, 0, "Two"),
        ];
        let table = table_group(v, (0.0, 0.0), &cells);
        // The same bytes with another record id.
        let mut other = table.clone();
        let at = other
            .windows(4)
            .position(|w| w == b"ppid")
            .expect("the record id");
        other[at + 8] ^= 0xff;
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_100_000, 2_970_000)),
            chunk(b"font", &font_chunk(0, "Arial")),
            list(b"page", &list(b"layr", &other)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRE", &body), v);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        assert!(matches!(first_shape(&doc).kind, ShapeKind::Group { .. }));
    }

    #[test]
    fn work_shared_between_threads_comes_back_in_order() {
        let items: Vec<u64> = (0..257).collect();
        let squares = ordered_bitmap_queue(&items, 4, 32, |_| 8, |x, _| x * x, |_| 0);
        assert_eq!(squares, items.iter().map(|x| x * x).collect::<Vec<_>>());
        assert!(ordered_bitmap_queue(&[] as &[u8], 4, 32, |_| 8, |x, _| *x, |_| 0).is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bitmap_queue_uses_the_detected_cpu_count_and_one_memory_budget() {
        assert_eq!([0, 1, 2, 4, 16, 32].map(bitmap_cpu_slots), [1, 1, 2, 3, 15, 31]);
        assert_eq!(bitmap_batch_len([60, 50, 10].into_iter(), 4, 100), 1);
        assert_eq!(bitmap_batch_len([50, 50, 10].into_iter(), 4, 100), 2);
        assert_eq!(bitmap_batch_len([10, 10, 10].into_iter(), 2, 100), 2);
        assert_eq!(bitmap_batch_len([u64::MAX, 1].into_iter(), 4, u64::MAX), 1);
        assert_eq!(bitmap_batch_len([101, 0].into_iter(), 4, 100), 1);
        assert!(bitmap_parallel_bytes(64 << 20) < bitmap_parallel_bytes(0));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bitmap_queue_uses_row_workers_only_for_an_exclusive_job() {
        let weights = [10, 80, 95, 110, 0, 0];
        let slots = ordered_bitmap_queue(&weights, 4, 100, |w| *w, |_, slots| slots, |_| 0);
        assert_eq!(slots, [1, 1, 4, 4, 1, 1]);
    }

    #[test]
    fn the_empty_colour_reads_quietly() {
        let main = riff(b"CDRV", &[]);
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 22);
        let empty = [0u8; 12];
        let mut r = ctx.reader(&empty);
        assert_eq!(ctx.read_color(&mut r), Some(Color::BLACK));
        assert!(ctx.report.warnings.is_empty());
        // An unknown model with a value still warns.
        let mut odd = [0u8; 12];
        odd[0] = 0x7f;
        odd[8] = 9;
        let mut r = ctx.reader(&odd);
        assert_eq!(ctx.read_color(&mut r), Some(Color::BLACK));
        assert_eq!(ctx.report.warnings.len(), 1);
    }

    #[test]
    fn bitmap_fills_in_tagged_records() {
        // As in a version 22 file: a 1600 record of 16 bytes, then a 1300
        // record of 36 bytes whose last u32 names the image (41).
        let mut p = u32s(&[0x640, 16, 0, 500_000, 500_000, 0]);
        p.extend_from_slice(&u32s(&[
            0x514, 36, 682_203, 500_000, 0, 0, 0, 500_000, 500_000, 0, 41,
        ]));
        p.extend_from_slice(&[0; 12]);
        let mut fild = u32s(&[1, 1300, (p.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[9]));
        fild.extend_from_slice(&p);
        // A small first id (5) that a bare-word reading would misread.
        let mut q = u32s(&[0x514, 5, 254_000, 254_000]);
        q.extend_from_slice(&[0; 4]);
        q.extend_from_slice(&u16s(&[0]));
        q.push(0);
        q.extend_from_slice(&[0; 17]);
        q.extend_from_slice(&u32s(&[5]));
        let mut fild2 = u32s(&[2, 1300, (q.len() + 2) as u32]);
        fild2.extend_from_slice(&u16s(&[9]));
        fild2.extend_from_slice(&q);
        let main = riff(
            b"CDRV",
            &[
                chunk(b"bmp ", &bmp_2x2(41)),
                chunk(b"bmp ", &bmp_2x2(5)),
                chunk(b"fild", &fild),
                chunk(b"fild", &fild2),
            ]
            .concat(),
        );
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 22);
        for c in tree.root.find_all(b"bmp ") {
            ctx.read_bitmap(c);
        }
        for c in tree.root.find_all(b"fild") {
            ctx.read_fill(c);
        }
        assert!(ctx.report.warnings.is_empty(), "{:?}", ctx.report.warnings);
        for (fill, size) in [(1, 50.0), (2, 25.4)] {
            match &ctx.fills[&fill].fill {
                Fill::Pattern(Pattern::Bitmap { size_mm, .. }) => {
                    assert!((size_mm - size).abs() < 1e-9, "{fill}: {size_mm}");
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn texture_fill_falls_back_to_a_built_in_texture() {
        let main = riff(
            b"CDRD",
            &chunk(b"fild", &image_fill_v13(11, 6, 99, 508_000)),
        );
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 13);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        match &ctx.fills[&6].fill {
            Fill::Texture(t) => {
                assert_eq!(t.kind, TextureKind::Clouds);
                assert!((t.scale - 50.8).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
        assert!(ctx.report.warnings.iter().any(|w| w.contains("texture")));
    }

    #[test]
    fn pattern_tile_bitmap_colours_the_two_colour_pattern() {
        // 8 x 2 one-bit tile: top row 11110000, bottom row 10101010.
        let mut bmpf = u32s(&[77]);
        bmpf.extend_from_slice(&u32s(&[40]));
        bmpf.extend_from_slice(&i32s(&[8, 2]));
        bmpf.extend_from_slice(&u16s(&[1, 1]));
        bmpf.extend_from_slice(&u32s(&[0, 8]));
        bmpf.extend_from_slice(&[0; 16]);
        bmpf.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]); // palette: black, white
        bmpf.extend_from_slice(&[0b1010_1010, 0, 0, 0]); // bottom row
        bmpf.extend_from_slice(&[0b1111_0000, 0, 0, 0]); // top row
        let mut p = vec![0u8; 8];
        p.extend_from_slice(&u32s(&[77]));
        p.extend_from_slice(&i32s(&[254000, 254000]));
        p.extend_from_slice(&[0; 4]);
        p.extend_from_slice(&u16s(&[0]));
        p.push(0);
        p.extend_from_slice(&[0; 6]);
        p.extend_from_slice(&color_bgr(1, 2, 3));
        p.extend_from_slice(&[0; 10]);
        p.extend_from_slice(&color_bgr(4, 5, 6));
        let mut fild = u32s(&[5, 1300, (p.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[7]));
        fild.extend_from_slice(&p);
        let main = riff(
            b"CDRD",
            &[chunk(b"bmpf", &bmpf), chunk(b"fild", &fild)].concat(),
        );
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 13);
        ctx.read_pattern_tile(tree.root.find(b"bmpf").unwrap());
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        match &ctx.fills[&5].fill {
            Fill::Pattern(Pattern::Bitmap {
                width_px,
                height_px,
                png,
                ..
            }) => {
                assert_eq!((*width_px, *height_px), (8, 2));
                let raw = raw_rows(png);
                // Top row: bit 1 (white) is the back colour, bit 0 the front.
                assert_eq!(&raw[1..4], &[4, 5, 6]);
                assert_eq!(&raw[1 + 4 * 4..1 + 4 * 4 + 3], &[1, 2, 3]);
                // Bottom row starts with a set bit: back colour.
                assert_eq!(&raw[33 + 1..33 + 4], &[4, 5, 6]);
                assert_eq!(&raw[33 + 1 + 4..33 + 4 + 4], &[1, 2, 3]);
            }
            other => panic!("{other:?}"),
        }
        assert!(ctx.report.warnings.is_empty(), "{:?}", ctx.report.warnings);
    }

    #[test]
    fn fountain_version_16_transformation_sets_offset_and_edge_pad() {
        let v = 16u16;
        let mut g = vec![0u8; 8];
        g.push(1);
        g.extend_from_slice(&[0; 17]);
        g.extend_from_slice(&i16s(&[0]));
        g.extend_from_slice(&i32s(&[0]));
        g.extend_from_slice(&i32s(&[0, 0]));
        g.extend_from_slice(&[0; 2]);
        g.extend_from_slice(&u32s(&[0]));
        g.extend_from_slice(&[50, 0]);
        g.extend_from_slice(&u32s(&[2]));
        g.extend_from_slice(&[0; 3]);
        for (c, pos) in [((0, 0, 0), 0u32), ((255, 255, 255), 100)] {
            g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
            g.extend_from_slice(&[0; 26]);
            g.extend_from_slice(&u32s(&[pos]));
            g.extend_from_slice(&[0; 3]);
        }
        g.extend_from_slice(&[0; 3]);
        g.extend_from_slice(&f64s(&[0.25, -0.1, 0.5, 0.8]));
        let mut fild = u32s(&[1, 1300, (g.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[2]));
        fild.extend_from_slice(&g);
        let main = riff(b"CDRG", &chunk(b"fild", &fild));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, v);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        match &ctx.fills[&1].fill {
            Fill::Fountain(f) => {
                assert!((f.offset.x - 0.25).abs() < 1e-9 && (f.offset.y + 0.1).abs() < 1e-9);
                assert!((f.edge_pad - 0.25).abs() < 1e-9);
                assert_eq!(f.stops.len(), 2);
            }
            other => panic!("{other:?}"),
        }
    }

    /// The 120-byte transparency record of a version 11 file (#896):
    /// uniform when its flag at byte 32 is 0, with the percent as an f64
    /// at byte 64; graded when 1, the fill id at byte 112 naming a
    /// fountain fill of greys that is the mask (255 opaque).
    #[test]
    fn version_11_transparency_records_uniform_and_graded() {
        use tracedraw_core::live::Effect;
        // A linear fountain of greys: 255 at the start, 0 at the end.
        let mut g = vec![0u8; 2];
        g.push(1);
        g.extend_from_slice(&[0; 19]);
        g.extend_from_slice(&i32s(&[0, 90_000_000, 0, 0]));
        g.extend_from_slice(&[0; 2]);
        g.extend_from_slice(&u32s(&[0]));
        g.extend_from_slice(&[50, 0]);
        g.extend_from_slice(&u32s(&[2]));
        for (grey, pos) in [(255u8, 0u32), (0, 100)] {
            g.extend_from_slice(&u16s(&[9, 5]));
            g.extend_from_slice(&[0; 4]);
            g.extend_from_slice(&[grey, 0, 0, 0]);
            g.extend_from_slice(&u32s(&[pos]));
        }
        let mut ramp = u32s(&[7]);
        ramp.extend_from_slice(&u16s(&[2]));
        ramp.extend_from_slice(&g);
        let record = |graded: u32, percent: f64, fill: u32| {
            let mut t = u32s(&[5, 1, 0, 0, 0, 0, 0, 0, graded, 0, 0, 0, 0, 0, 0, 0]);
            t.extend_from_slice(&f64s(&[percent, 100.0]));
            t.extend_from_slice(&u32s(&[0, 2, 0, 0, 0, 0, 0, 0, fill, 0]));
            assert_eq!(t.len(), 120);
            t
        };
        let doc_of = |t: Vec<u8>| {
            let obj = list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(
                        OBJ_RECT,
                        &[
                            (ARG_COORDS, i32s(&[254000, 254000, 0])),
                            (ARG_FILL, u32s(&[3])),
                            (ARG_OPACITY, t),
                        ],
                    ),
                ),
            );
            let body = [
                chunk(b"fild", &solid_fild(3, (255, 255, 255))),
                chunk(b"fild", &ramp),
                chunk(b"mcfg", &mcfg(11, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            parse(&riff(b"CDRB", &body), 11)
        };
        // Uniform: 60 % transparent.
        let (doc, rep) = doc_of(record(0, 60.0, 3));
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert!((s.opacity - 0.4).abs() < 1e-9);
        assert!(s.effects.is_empty());
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        // Graded: the fountain's greys as the mask, opaque where white.
        let (doc, rep) = doc_of(record(1, 0.0, 7));
        let s = first_shape(&doc);
        assert_eq!(s.opacity, 1.0);
        match s.effects.as_slice() {
            [Effect::Transparency {
                mask: Fill::Fountain(f),
                target: 2,
                ..
            }] => {
                assert_eq!(f.kind, FountainKind::Linear);
                assert!((f.angle - 90.0).abs() < 1e-9);
                assert_eq!(f.stops.len(), 2);
                assert_eq!(f.stops[0].color, Color::Gray { v: 1.0 });
                assert_eq!(f.stops[1].color, Color::Gray { v: 0.0 });
            }
            other => panic!("{other:?}"),
        }
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        // Graded with a fill that is not a fountain: opaque, with a warning.
        let (doc, rep) = doc_of(record(1, 0.0, 3));
        assert!(first_shape(&doc).effects.is_empty());
        assert_eq!(first_shape(&doc).opacity, 1.0);
        assert!(rep
            .warnings
            .iter()
            .any(|w| w.contains("graded transparency")));
        // A value out of range: opaque, with a warning.
        let (doc, rep) = doc_of(record(0, 140.0, 3));
        assert_eq!(first_shape(&doc).opacity, 1.0);
        assert!(rep.warnings.iter().any(|w| w.contains("out of range")));
        // A record of another length reads as before (the u16 at byte 10).
        let mut op = vec![0u8; 10];
        op.extend_from_slice(&u16s(&[250]));
        let (doc, _) = doc_of(op);
        assert!((first_shape(&doc).opacity - 0.75).abs() < 1e-9);
    }

    #[test]
    fn opacity_argument_is_a_transparency() {
        let mut op = vec![0u8; 14];
        op.extend_from_slice(&u16s(&[400]));
        let obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(
                    OBJ_RECT,
                    &[(ARG_COORDS, i32s(&[254000, 254000, 0])), (ARG_OPACITY, op)],
                ),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert!((first_shape(&doc).opacity - 0.6).abs() < 1e-9);
    }

    /// A one-rectangle version 14 page whose transparency argument is a
    /// record tagged 1300 with `body`.
    fn rect_with_transparency_record(body: &[u8]) -> (tracedraw_core::Document, ParseReport) {
        let mut op = u32s(&[0x514, body.len() as u32]);
        op.extend_from_slice(body);
        let obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(
                    OBJ_RECT,
                    &[(ARG_COORDS, i32s(&[254000, 254000, 0])), (ARG_OPACITY, op)],
                ),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(14, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        parse(&riff(b"CDRE", &body), 14)
    }

    /// The background of the reporter's version 15 files (#1257): a sky
    /// blue rectangle whose argument 8000 holds a graded transparency
    /// record naming a fountain of greys, white (opaque) to black
    /// (see-through). It opened as a flat blue.
    #[test]
    fn version_15_graded_transparency_record() {
        use tracedraw_core::live::Effect;
        let record = |graded: u32, fill: u32| {
            let mut b = vec![5u8];
            b.extend_from_slice(&u32s(&[1, 0, 1]));
            b.extend_from_slice(&i32s(&[-2_286_000, 1_524_000, 4_852_444, -2_584_380]));
            b.extend_from_slice(&u32s(&[graded, 3008, 1]));
            b.extend_from_slice(&i32s(&[3_881_258, -2_978_060, 3_256_163, -1_130_321]));
            b.extend_from_slice(&u32s(&[125]));
            b.extend_from_slice(&f64s(&[0.0, 100.0]));
            b.extend_from_slice(&u32s(&[0, 2, 0, 0, 0, 0, 0, fill, 0, 0]));
            assert_eq!(b.len(), 117);
            let mut op = u32s(&[0x514, 117]);
            op.extend_from_slice(&b);
            op
        };
        // A version 15 linear fountain of greys (45-byte stops): white at
        // the start, black at the end.
        let mut g = vec![0u8; 8];
        g.push(1);
        g.extend_from_slice(&[0; 17]);
        g.extend_from_slice(&i16s(&[0]));
        g.extend_from_slice(&i32s(&[90_000_000]));
        g.extend_from_slice(&i32s(&[0, 0]));
        g.extend_from_slice(&[0; 2]);
        g.extend_from_slice(&u32s(&[0]));
        g.extend_from_slice(&[50, 0]);
        g.extend_from_slice(&u32s(&[2]));
        g.extend_from_slice(&[0; 3]);
        for (c, pos) in [(255u8, 0u32), (0, 100)] {
            g.extend_from_slice(&color_bgr(c, c, c));
            g.extend_from_slice(&[0; 26]);
            g.extend_from_slice(&u32s(&[pos]));
            g.extend_from_slice(&[0; 3]);
        }
        let mut ramp = u32s(&[7, 1300, (g.len() + 2) as u32]);
        ramp.extend_from_slice(&u16s(&[2]));
        ramp.extend_from_slice(&g);
        let doc_of = |v: u16, op: Vec<u8>| {
            let mut coords = u32s(&[5]);
            coords.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000, 0, 254000, 0, 0]));
            coords.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
            let obj = list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(
                        OBJ_CURVE,
                        &[
                            (ARG_COORDS, coords),
                            (ARG_FILL, u32s(&[3])),
                            (ARG_OPACITY, op),
                        ],
                    ),
                ),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"fild", &solid_fild_v13(3, (214, 238, 252))),
                chunk(b"fild", &ramp),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            parse(&riff(b"CDRF", &body), v)
        };
        let (doc, rep) = doc_of(15, record(1, 7));
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert_eq!(s.opacity, 1.0);
        assert!(matches!(s.fill, Fill::Solid(_)), "{:?}", s.fill);
        match s.effects.as_slice() {
            [Effect::Transparency {
                mask: Fill::Fountain(f),
                target: 2,
                ..
            }] => {
                assert_eq!(f.kind, FountainKind::Linear);
                assert_eq!(f.stops.len(), 2);
                assert_eq!(f.stops[0].color, Color::Gray { v: 1.0 });
                assert_eq!(f.stops[1].color, Color::Gray { v: 0.0 });
                // Placed by the record's points, not the fill's angle (90)
                // and edge pad: from (388.1, -297.8) to (325.6, -113.0) mm
                // in the object's space, the opaque end first.
                assert!((f.angle - 108.69).abs() < 0.01, "{}", f.angle);
                assert_eq!(f.edge_pad, 0.0);
                let h = f.handles.expect("placed by its points");
                use tracedraw_core::geometry::Shape as _;
                let b = (s.transform * s.local_path()).bounding_box();
                let near = |rel: Point, x: f64, y: f64| {
                    let p = Fountain::rel_to_page(b, rel);
                    let o = s.transform * Point::new(x, y);
                    (p - o).hypot() < 1e-3
                };
                assert!(near(h.start, 388.1258, -297.806), "{h:?}");
                assert!(near(h.end, 325.6163, -113.0321), "{h:?}");
            }
            other => panic!("{other:?}"),
        }
        // A record naming a solid fill, or not marked 1, reads as before.
        for op in [record(1, 3), record(0, 7)] {
            let (doc, _) = doc_of(15, op);
            assert!(first_shape(&doc).effects.is_empty());
            assert_eq!(first_shape(&doc).opacity, 1.0);
        }
    }

    /// #3222: the uniform transparencies of a version 15 file (0 at byte
    /// 29 of the record, the amount at 61) opened solid, so its panels
    /// hid the names behind them; and its merge code at byte 77, 9 on
    /// two grey panels its reference pictures show darkening the teal
    /// beneath, merged as Normal (a pale grey).
    #[test]
    fn version_15_uniform_transparency_and_its_merge_mode() {
        use tracedraw_core::live::{Effect, MergeMode};
        let record = |percent: f64, merge: u32| {
            let mut b = vec![5u8];
            b.extend_from_slice(&u32s(&[1]));
            b.resize(37, 0);
            // Byte 37 holds 1 in such records too; byte 29 says uniform.
            b.extend_from_slice(&u16s(&[1]));
            b.resize(61, 0);
            b.extend_from_slice(&f64s(&[percent, 100.0]));
            b.resize(77, 0);
            b.extend_from_slice(&u32s(&[merge, 2]));
            b.resize(105, 0);
            b.extend_from_slice(&u32s(&[3]));
            b.resize(117, 0);
            [u32s(&[0x514, 117]), b].concat()
        };
        let doc_of = |op: Vec<u8>| {
            let mut coords = u32s(&[5]);
            coords.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000, 0, 254000, 0, 0]));
            coords.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
            let obj = list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(
                        OBJ_CURVE,
                        &[
                            (ARG_COORDS, coords),
                            (ARG_FILL, u32s(&[3])),
                            (ARG_OPACITY, op),
                        ],
                    ),
                ),
            );
            let body = [
                chunk(b"mcfg", &mcfg(15, 2_540_000, 2_540_000)),
                chunk(b"fild", &solid_fild_v13(3, (190, 190, 190))),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRF", &body), 15);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            (first_shape(&doc).clone(), rep)
        };
        // 44 % see-through, merged as Normal: an opacity.
        let (s, _) = doc_of(record(44.0, 0));
        assert!((s.opacity - 0.56).abs() < 1e-9, "{}", s.opacity);
        assert!(s.effects.is_empty(), "{:?}", s.effects);
        // 50 %, merge code 9: a grey mask of the opacity, multiplied.
        let (s, _) = doc_of(record(50.0, 9));
        assert_eq!(s.opacity, 1.0);
        match s.effects.as_slice() {
            [Effect::Transparency {
                mask: Fill::Solid(Color::Gray { v }),
                merge: MergeMode::Multiply,
                target: 2,
            }] => assert!((v - 0.5).abs() < 1e-6, "{v}"),
            other => panic!("{other:?}"),
        }
        // Code 6, as in the style string: Invert (#5778).
        let (s, _) = doc_of(record(50.0, 6));
        assert!(
            matches!(
                s.effects.as_slice(),
                [Effect::Transparency { merge: MergeMode::Invert, .. }]
            ),
            "{:?}",
            s.effects
        );
        // A code not known: Normal, named in a warning.
        let (s, rep) = doc_of(record(50.0, 5));
        assert!((s.opacity - 0.5).abs() < 1e-9, "{}", s.opacity);
        assert!(
            rep.warnings.iter().any(|w| w.contains("merge mode 5")),
            "{:?}",
            rep.warnings
        );
        // None at all: solid.
        let (s, _) = doc_of(record(0.0, 0));
        assert_eq!(s.opacity, 1.0);
        assert!(s.effects.is_empty());
    }

    /// The shapes of pages 1 and 2 of the reporter's version 13 file
    /// (#1257): argument 8000 holds the same 117-byte record as version
    /// 15, here naming a fountain of greys (colour model 9, 255 to 0). The
    /// objects opened flat, without the fade to see-through.
    #[test]
    fn version_13_graded_transparency_record() {
        use tracedraw_core::live::Effect;
        let mut b = vec![5u8];
        b.extend_from_slice(&u32s(&[1, 0, 1]));
        b.extend_from_slice(&i32s(&[-2_458_949, 2_369_502, 961_709, -876_740]));
        b.extend_from_slice(&u32s(&[1, 264, 1]));
        b.extend_from_slice(&i32s(&[-294_272, -155_932, -693_859, 109_615]));
        b.extend_from_slice(&u32s(&[0]));
        b.extend_from_slice(&f64s(&[0.0, 100.0]));
        b.extend_from_slice(&u32s(&[0, 2, 0, 0, 0, 0, 0, 7, 0, 0]));
        assert_eq!(b.len(), 117);
        let mut op = u32s(&[0x514, 117]);
        op.extend_from_slice(&b);
        // The fountain of greys as the file holds it (id changed to 7).
        let ramp_hex = concat!(
            "0700000014050000740000000200140500006200000001000000000000000000",
            "40a5ae023c00000027007aa893080000000000000000ff00000001003b000200",
            "010c0000000900050000000000ff00006400000000000000010c000000090005",
            "0000000000000000000000000000640000000000000000000000000000000000",
        );
        let ramp_hex: String = ramp_hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
        let ramp: Vec<u8> = (0..ramp_hex.len() / 2)
            .map(|i| u8::from_str_radix(&ramp_hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        assert_eq!(ramp.len(), 128);
        let mut coords = u32s(&[5]);
        coords.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000, 0, 254000, 0, 0]));
        coords.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
        let obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(
                    OBJ_CURVE,
                    &[
                        (ARG_COORDS, coords),
                        (ARG_FILL, u32s(&[3])),
                        (ARG_OPACITY, op),
                    ],
                ),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(13, 2_540_000, 2_540_000)),
            chunk(b"fild", &solid_fild_v13(3, (176, 216, 176))),
            chunk(b"fild", &ramp),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRD", &body), 13);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert_eq!(s.opacity, 1.0);
        match s.effects.as_slice() {
            [Effect::Transparency {
                mask: Fill::Fountain(f),
                target: 2,
                ..
            }] => {
                assert_eq!(f.kind, FountainKind::Linear);
                assert_eq!(f.stops.len(), 2);
                assert_eq!(f.stops[0].color, Color::Gray { v: 1.0 });
                assert_eq!(f.stops[1].color, Color::Gray { v: 0.0 });
                assert_eq!(f.edge_pad, 0.0);
                assert!(f.handles.is_some());
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn lens_records_in_the_transparency_argument() {
        use tracedraw_core::live::{Effect, Lens};
        // As in a version 15 file: kind 1, an id, type 3 (invert), then
        // two colour slots (CMYK white, the empty colour) and padding.
        let mut lens = vec![1u8, 0x48, 0x8b, 0x06, 0x0b, 3, 0, 0];
        lens.extend_from_slice(&[1, 12, 0, 0, 0, 2, 0, 5, 0]);
        lens.resize(126, 0);
        let (doc, rep) = rect_with_transparency_record(&lens);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert_eq!(s.effects, vec![Effect::Lens(Lens::Invert)]);
        assert_eq!(s.opacity, 1.0);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);

        // Type 5, a tinted grayscale lens (#4252), its colour in the first
        // slot: CMYK 255 (model 3) 100 % cyan and yellow, a green.
        let mut tint = vec![1u8, 1, 0, 0, 0, 5, 0, 0];
        tint.extend_from_slice(&[1, 12, 0, 0, 0, 3, 0, 5, 0, 0, 0, 0, 0, 255, 0, 255, 0]);
        tint.resize(126, 0);
        let (doc, rep) = rect_with_transparency_record(&tint);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let [Effect::Lens(Lens::TintedGrayscale { color })] = s.effects.as_slice() else {
            panic!("{:?}", s.effects);
        };
        let [r, g, b] = color.to_rgb8();
        assert!(r < 80 && g > 120 && b < 120, "{color:?}");
        assert_eq!(s.opacity, 1.0);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);

        // Another lens type: reported, the object read as before.
        lens[5] = 7;
        let (doc, rep) = rect_with_transparency_record(&lens);
        assert!(first_shape(&doc).effects.is_empty());
        assert!(rep.warnings.iter().any(|w| w.contains("lens type 7")));
        assert_eq!(first_shape(&doc).opacity, 1.0);

        // Type 0 as a version 27 logo holds it (#4693): a 1000 after the
        // type that, read as a transparency, made the logo vanish; the
        // object is drawn opaque.
        let mut logo = vec![1u8, 1, 0, 0, 0, 0, 0, 0xe8, 3, 1, 12, 0, 0, 0, 3, 0, 5];
        logo.resize(126, 0);
        let (doc, rep) = rect_with_transparency_record(&logo);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert!(first_shape(&doc).effects.is_empty());
        assert_eq!(first_shape(&doc).opacity, 1.0);

        // A record of another kind keeps its transparency in thousandths.
        let mut t = vec![0u8; 6];
        t.extend_from_slice(&u16s(&[400]));
        t.resize(40, 0);
        let (doc, rep) = rect_with_transparency_record(&t);
        assert!(first_shape(&doc).effects.is_empty());
        assert!((first_shape(&doc).opacity - 0.6).abs() < 1e-9);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);

        // Truncated records read as no lens.
        let (doc, _) = rect_with_transparency_record(&[1, 0, 0]);
        assert!(first_shape(&doc).effects.is_empty());
    }

    /// The 117-byte body of a version 24 uniform transparency record
    /// (tagged 1300), laid out as the file of #1706 holds it: u8 5, the
    /// record's number, zeros, u32 1 at 29, a number at 33, -1 at 57, the
    /// transparency in percent (f64) at 61, 2 at 81 and 4 at 105.
    fn uniform_transparency_record_v24(number: u32, percent: f64) -> Vec<u8> {
        let mut b = vec![5u8];
        b.extend_from_slice(&u32s(&[number]));
        b.resize(29, 0);
        b.extend_from_slice(&u32s(&[1, 0xa5]));
        b.resize(57, 0);
        b.extend_from_slice(&i32s(&[-1]));
        b.extend_from_slice(&f64s(&[percent, 0.0]));
        b.resize(81, 0);
        b.extend_from_slice(&u32s(&[2]));
        b.resize(105, 0);
        b.extend_from_slice(&u32s(&[4]));
        b.resize(117, 0);
        b
    }

    /// The fill rule of a version 16+ curve (#1919): its style string's
    /// `fill.winding`, "1" in the reporter's version 27 file for traced
    /// letters made of overlapping parts (filled where they overlap),
    /// "0" or left out for the even-odd rule.
    #[test]
    fn version_16_plus_fill_winding_is_the_curve_fill_rule() {
        use tracedraw_core::shaping::FillRule;
        let v = 24u16;
        let read = |json: &str| {
            let style = [u32s(&[1, json.len() as u32]), json.as_bytes().to_vec()].concat();
            let mut coords = u32s(&[5]);
            coords.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000, 0, 254000, 0, 0]));
            coords.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
            let obj = list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(
                        OBJ_CURVE,
                        &[(ARG_STYLE_STRING, style), (ARG_COORDS, coords)],
                    ),
                ),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRO", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).fill_rule
        };
        let colour =
            r#""primaryColor":"CMYK,USER,0,0,0,100,100,00000000-0000-0000-0000-000000000000""#;
        assert_eq!(
            read(&format!(
                r#"{{"fill":{{"overprint":"0",{colour},"type":"1","winding":"1"}}}}"#
            )),
            FillRule::NonZero
        );
        assert_eq!(
            read(&format!(
                r#"{{"fill":{{{colour},"type":"1","winding":"0"}}}}"#
            )),
            FillRule::EvenOdd
        );
        assert_eq!(
            read(&format!(r#"{{"fill":{{{colour},"type":"1"}}}}"#)),
            FillRule::EvenOdd
        );
    }

    /// Argument 14001 of a curve is its fill rule, also before version
    /// 16 where no style string holds it (#6382): lettering turned into
    /// curves and saved as version 15 holds 1 there and opened with
    /// white gaps where its letters overlap. Left out, or 0, the curve
    /// fills even-odd as before.
    #[test]
    fn argument_14001_is_the_curve_fill_rule_before_version_16() {
        use tracedraw_core::shaping::FillRule;
        let read = |v: u16, winding: Option<u32>| {
            let mut coords = u32s(&[5]);
            coords.extend_from_slice(&i32s(&[0, 0, 254000, 0, 254000, 254000, 0, 254000, 0, 0]));
            coords.extend_from_slice(&[0x08, 0x40, 0x40, 0x40, 0x48]);
            let mut args = vec![(ARG_COORDS, coords)];
            if let Some(w) = winding {
                args.insert(0, (ARG_WINDING, u32s(&[w])));
            }
            let obj = list(b"obj ", &chunk(b"loda", &loda(OBJ_CURVE, &args)));
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRF", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).fill_rule
        };
        for v in [13u16, 15, 27] {
            assert_eq!(read(v, Some(1)), FillRule::NonZero, "version {v}");
            assert_eq!(read(v, Some(0)), FillRule::EvenOdd, "version {v}");
            assert_eq!(read(v, None), FillRule::EvenOdd, "version {v}");
        }
    }

    /// A version 22 picture whose graded transparency fades out over the
    /// top third (#1544): the style string holds the greys, the angle and
    /// a centred run 0.22 of the box long; argument 8000 holds where the
    /// run lies, as versions 13 and 15 have it. The mask runs between the
    /// record's points (it faded over the middle fifth before); a record
    /// that is not graded, not linear or cut short leaves the style
    /// string's run as it was.
    #[test]
    fn version_22_graded_transparency_runs_between_its_record_points() {
        use tracedraw_core::live::Effect;
        let v = 22u16;
        let json = r#"{"transparency":{"appliesTo":"2","fill":{"angle":"90","fountainType":"1","primaryColor":"GRAY255,USER,255,100,00000000-0000-0000-0000-000000000000","secondaryColor":"GRAY255,USER,0,100,00000000-0000-0000-0000-000000000000","type":"2","xCenterOffset":"0","xScale":"0.22","yCenterOffset":"0","yScale":"0.22"}}}"#;
        let style = [u32s(&[1, json.len() as u32]), json.as_bytes().to_vec()].concat();
        let record = |graded: u32, kind: u16, len: usize| {
            let mut b = vec![5u8];
            b.extend_from_slice(&u32s(&[2, 0, 0]));
            b.extend_from_slice(&i32s(&[-3_702_634, -3_391_392, 2_736_892, -9_213_092]));
            b.extend_from_slice(&u32s(&[graded, 5]));
            b.extend_from_slice(&u16s(&[kind, 0x079f]));
            b.extend_from_slice(&i32s(&[127_000, 160_000, 127_000, 254_000]));
            b.extend_from_slice(&u32s(&[0]));
            b.extend_from_slice(&f64s(&[0.0, 100.0]));
            b.resize(81, 0);
            b.extend_from_slice(&u32s(&[2]));
            b.resize(105, 0);
            b.extend_from_slice(&u32s(&[4]));
            b.resize(117, 0);
            let mut op = u32s(&[0x514, 117]);
            op.extend_from_slice(&b);
            op.truncate(len);
            op
        };
        let read = |op: Option<Vec<u8>>| {
            let mut args = vec![(ARG_STYLE_STRING, style.clone())];
            if let Some(op) = op {
                args.insert(0, (ARG_OPACITY, op));
            }
            args.push((ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])));
            let obj = list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &args)));
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRN", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).clone()
        };
        let mask_of = |s: &Shape| match s.effects.as_slice() {
            [Effect::Transparency {
                mask: Fill::Fountain(f),
                target: 2,
                ..
            }] => f.clone(),
            other => panic!("{other:?}"),
        };
        let s = read(Some(record(1, 1, 125)));
        let f = mask_of(&s);
        assert_eq!(f.kind, FountainKind::Linear);
        assert_eq!(f.stops[0].color, Color::Gray { v: 1.0 });
        assert_eq!(f.edge_pad, 0.0);
        let h = f.handles.expect("placed by the record's points");
        use tracedraw_core::geometry::Shape as _;
        let b = (s.transform * s.local_path()).bounding_box();
        let near = |rel: Point, x: f64, y: f64| {
            let p = Fountain::rel_to_page(b, rel);
            (p - s.transform * Point::new(x, y)).hypot() < 1e-3
        };
        assert!(near(h.start, 12.7, 16.0), "{h:?}");
        assert!(near(h.end, 12.7, 25.4), "{h:?}");
        // Without the record, or with one not graded, not linear or cut
        // short: the style string's centred run.
        let plain = mask_of(&read(None));
        assert!(plain.handles.is_none());
        assert!((plain.edge_pad - 0.39).abs() < 1e-9, "{}", plain.edge_pad);
        for op in [record(0, 1, 125), record(1, 2, 125), record(1, 1, 60)] {
            let f = mask_of(&read(Some(op)));
            assert!(f.handles.is_none());
            assert_eq!(f.edge_pad, plain.edge_pad);
        }
    }

    #[test]
    fn version_24_group_with_uniform_transparency_on_its_objects() {
        // #1706: a group given a uniform transparency of 50 in a version 24
        // file. The group's own `loda` holds none; each object holds a
        // style string whose transparency is a fill of type 1 without an
        // amount, and the amount in a tagged record in argument 8000.
        let v = 24u16;
        let json = r#"{"transparency":{"fill":{"type":"1"}},"fill":{"type":"1","primaryColor":"RGB255,USER,102,97,143,100,00000000-0000-0000-0000-000000000000"}}"#;
        let style_of =
            |json: &str| [u32s(&[1, json.len() as u32]), json.as_bytes().to_vec()].concat();
        let style = style_of(json);
        let square_styled = |style: &[u8], number: u32, record: Option<f64>| {
            let mut args = vec![(ARG_STYLE_STRING, style.to_vec())];
            if let Some(p) = record {
                let body = uniform_transparency_record_v24(number, p);
                let op = [u32s(&[0x514, body.len() as u32]), body].concat();
                args.insert(0, (ARG_OPACITY, op));
            }
            args.push((ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])));
            list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &args)))
        };
        let square = |number: u32, record: Option<f64>| square_styled(&style, number, record);
        let group_loda = loda(
            0,
            &[
                (12000, u32s(&[0])),
                (ARG_STYLE_STRING, [u32s(&[1, 2]), b"{}".to_vec()].concat()),
                (100, u32s(&[8])),
            ],
        );
        let read = |objects: Vec<u8>| {
            let grp = list(b"grp ", &[chunk(b"loda", &group_loda), objects].concat());
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &grp)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRO", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            let ShapeKind::Group { children } = &first_shape(&doc).kind else {
                panic!("not a group: {:?}", first_shape(&doc).kind);
            };
            assert_eq!(first_shape(&doc).opacity, 1.0);
            // In the order of the file (front to back).
            children.iter().rev().map(|c| c.opacity).collect::<Vec<_>>()
        };
        let got = read([square(1, Some(50.0)), square(2, Some(50.0))].concat());
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|o| (o - 0.5).abs() < 1e-9), "{got:?}");
        // 75 % lets a quarter through; without the record, opaque.
        let got = read([square(1, Some(75.0)), square(2, None)].concat());
        assert!((got[0] - 0.25).abs() < 1e-9 && got[1] == 1.0, "{got:?}");
        // An amount out of range is opaque.
        let got = read([square(1, Some(250.0)), square(2, Some(50.0))].concat());
        assert!(got[0] == 1.0 && (got[1] - 0.5).abs() < 1e-9, "{got:?}");
        // The record counts only when the style string names a uniform
        // transparency without its amount; its own amount wins.
        let empty = style_of(r#"{"transparency":{}}"#);
        let own = style_of(r#"{"transparency":{"fill":{"type":"1"},"uniformTransparency":"0.2"}}"#);
        let got = read(
            [
                square_styled(&empty, 1, Some(50.0)),
                square_styled(&own, 2, Some(50.0)),
            ]
            .concat(),
        );
        assert!(got[0] == 1.0 && (got[1] - 0.8).abs() < 1e-9, "{got:?}");
        // A merge mode the reader does not know is named in a warning
        // (#1666); the object is still read, merged as Normal.
        let merged = style_of(r#"{"transparency":{"fill":{"type":"1"},"mode":"4"}}"#);
        let grp = list(
            b"grp ",
            &[
                chunk(b"loda", &group_loda),
                square_styled(&merged, 1, Some(0.0)),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &grp)),
        ]
        .concat();
        let (_, rep) = parse(&riff(b"CDRO", &body), v);
        assert_eq!(rep.shapes, 1);
        assert!(
            rep.warnings.iter().any(|w| w.contains("merge mode 4")),
            "{:?}",
            rep.warnings
        );
    }

    /// A vector pattern fill laid out as a version 27 file holds it: the
    /// 1600 record all zeros, and in the 1300 record the tile's size, 8
    /// zero bytes, a u16 (4), the box and the `vpat` id (two bytes past
    /// the record's stated 36), then 6 zero bytes.
    fn vector_pattern_fild_v27(id: u32, tile: (u32, u32), part: [i32; 4], vpat: u32) -> Vec<u8> {
        let mut fild = u32s(&[id, 1300, 2 + 8 + 16 + 8 + 44]);
        fild.extend_from_slice(&u16s(&[10]));
        fild.extend_from_slice(&u32s(&[1600, 16, 0, 0, 0, 0]));
        fild.extend_from_slice(&u32s(&[1300, 36, tile.0, tile.1, 0, 0]));
        fild.extend_from_slice(&u16s(&[4]));
        fild.extend_from_slice(&i32s(&part));
        fild.extend_from_slice(&u32s(&[vpat]));
        fild.extend_from_slice(&[0; 6]);
        fild
    }

    /// A 100 mm square pattern drawing with a 20 x 10 mm rectangle at its
    /// centre, as a `vpat` chunk's data.
    fn vpat_with_a_rectangle(id: u32) -> Vec<u8> {
        use crate::cmx::tests as cmx;
        let drawing = cmx::file(&[cmx::page(&[
            cmx::begin_page(1_000_000, 1_000_000),
            cmx::begin_layer("L", None),
            cmx::rect(&cmx::attrs(1, 0), 0, 0, 200_000, 100_000, 0, 0),
            cmx::instr(14, &[]),
            cmx::instr(12, &[]),
            cmx::instr(10, &[]),
        ])]);
        [u32s(&[id]), drawing].concat()
    }

    /// #6437: an object's fill transform (`ftil`) lays a vector pattern's
    /// tiles: each point of the tile's drawing lands where the matrix
    /// takes it, turned, skewed, scaled or flipped; the identity leaves
    /// the pattern as it was.
    #[test]
    fn a_fill_transform_lays_a_vector_patterns_tiles() {
        use tracedraw_core::style::Pattern;
        let rect = Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Rect {
                rect: Rect::new(2.0, 1.0, 12.0, 4.0),
                radius: 0.0,
                corners: None,
            },
        );
        let pattern = Pattern::Vector {
            shapes: vec![rect],
            tile: Size::new(20.0, 10.0),
            placement: Default::default(),
        };
        let lands = |p: &Pattern, q: Point| -> Point {
            let Pattern::Vector { shapes, tile, placement } = p else {
                unreachable!()
            };
            let size = placement.size.unwrap_or(*tile);
            let stretch = Affine::scale_non_uniform(size.width / tile.width, size.height / tile.height);
            placement.place() * stretch * shapes[0].transform * q
        };
        let corners = [Point::new(2.0, 1.0), Point::new(12.0, 1.0), Point::new(2.0, 4.0)];
        for m in [
            Affine::new([0.34, 0.0, 0.0, 0.39, -1160.0, 1725.0]),
            Affine::new([-0.2246, -0.1302, 0.1885, -0.1551, -4217.0, 2770.0]),
            Affine::rotate(0.5) * Affine::skew(0.3, 0.0) * Affine::scale(0.5),
            Affine::new([0.5, 0.0, 0.0, -0.5, 3.0, 4.0]),
        ] {
            let mut p = pattern.clone();
            lay_vector_pattern(&mut p, m);
            for q in corners {
                let (got, want) = (lands(&p, q), m * q);
                assert!((got - want).hypot() < 1e-6, "{m:?} {q:?}: {got:?} {want:?}");
            }
            let size = p.placement().size.expect("a size");
            assert!(size.width > 0.0 && size.height > 0.0);
        }
        // The identity (as almost every object's `ftil`) is no transform.
        let d: Vec<u8> = [1.0f64, 0.0, 0.0, 0.0, 1.0, 0.0]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let main = riff(b"CDRD", &chunk(b"ftil", &d));
        let tree = crate::riff::parse(&main).unwrap();
        let ctx = Ctx::new(&main, &tree, 13);
        assert_eq!(ctx.fill_transform(&d), None);
        let d: Vec<u8> = [0.5f64, 0.0, 10_000.0, 0.0, 0.25, -20_000.0]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        let m = ctx.fill_transform(&d).expect("a scale");
        assert!((m * Point::ZERO - Point::new(1.0, -2.0)).hypot() < 1e-9, "offsets in units");
    }

    #[test]
    fn version_27_vector_pattern_fill_layout() {
        let vpat = vpat_with_a_rectangle(19);
        let fild = vector_pattern_fild_v27(
            5,
            (200_000, 100_000),
            [-200_000, 200_000, 200_000, -200_000],
            19,
        );
        let main = riff(b"CDRU", &chunk(b"fild", &fild));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 27);
        ctx.vector_patterns.insert(19, &vpat[4..]);
        ctx.read_fill(tree.root.find(b"fild").unwrap());
        assert!(ctx.report.warnings.is_empty(), "{:?}", ctx.report.warnings);
        let Fill::Pattern(tracedraw_core::style::Pattern::Vector { shapes, tile, .. }) =
            &ctx.fills[&5].fill
        else {
            panic!("{:?}", ctx.fills[&5].fill)
        };
        assert!((tile.width - 20.0).abs() < 1e-6 && (tile.height - 10.0).abs() < 1e-6);
        // The 40 mm square around the centre, stretched to the tile: the
        // rectangle half the tile wide and a quarter of it high.
        let b = shapes[0].bounds();
        assert!(
            (b.width() - 10.0).abs() < 1e-6 && (b.height() - 2.5).abs() < 1e-6,
            "{b:?}"
        );
        // A record cut short, or a box of no size: no fill, with a warning.
        for bad in [
            fild[..fild.len() - 12].to_vec(),
            vector_pattern_fild_v27(5, (200_000, 100_000), [0; 4], 19),
        ] {
            let main = riff(b"CDRU", &chunk(b"fild", &bad));
            let tree = crate::riff::parse(&main).unwrap();
            let mut ctx = Ctx::new(&main, &tree, 27);
            ctx.vector_patterns.insert(19, &vpat[4..]);
            ctx.read_fill(tree.root.find(b"fild").unwrap());
            assert_eq!(ctx.fills[&5].fill, Fill::None);
            assert!(ctx
                .report
                .warnings
                .iter()
                .any(|w| w.contains("vector pattern")));
        }
    }

    /// A version 26 file's group whose pattern transparency is empty is
    /// drawn as it is (from version 27 on it hides the group, #4306).
    #[test]
    fn version_26_group_with_an_empty_pattern_transparency_stays_opaque() {
        let v = 26u16;
        let record = |kind: u16, fill: u32, len: usize| {
            let mut b = vec![5u8];
            b.extend_from_slice(&u32s(&[2]));
            b.resize(13, 0);
            b.extend_from_slice(&i32s(&[-127_000, 127_000, 127_000, -127_000]));
            b.resize(37, 0);
            b.extend_from_slice(&u16s(&[kind]));
            b.resize(69, 0);
            b.extend_from_slice(&f64s(&[100.0]));
            b.resize(81, 0);
            b.extend_from_slice(&u32s(&[2]));
            b.resize(105, 0);
            b.extend_from_slice(&u32s(&[fill]));
            b.resize(len, 0);
            [u32s(&[0x514, 117]), b].concat()
        };
        let json = r#"{"transparency":{},"fill":{"type":"1","primaryColor":"RGB255,USER,102,97,143,100,00000000-0000-0000-0000-000000000000"}}"#;
        let style = [u32s(&[1, json.len() as u32]), json.as_bytes().to_vec()].concat();
        let square = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(
                    OBJ_RECT,
                    &[
                        (ARG_STYLE_STRING, style),
                        (ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])),
                    ],
                ),
            ),
        );
        let solid = {
            let mut props = vec![0x01u8];
            props.extend_from_slice(&12u32.to_le_bytes());
            props.extend_from_slice(&color_bgr(10, 20, 30));
            props.push(0x00);
            let mut body = u32s(&[1300, props.len() as u32]);
            body.extend_from_slice(&props);
            let mut fild = u32s(&[6, 1300, (body.len() + 2) as u32]);
            fild.extend_from_slice(&u16s(&[1]));
            fild.extend_from_slice(&body);
            fild
        };
        let read = |op: Option<Vec<u8>>| {
            let mut args = vec![
                (12000, u32s(&[0])),
                (ARG_STYLE_STRING, [u32s(&[1, 2]), b"{}".to_vec()].concat()),
                (100, u32s(&[8])),
            ];
            if let Some(op) = op {
                args.insert(1, (ARG_OPACITY, op));
            }
            let grp = list(
                b"grp ",
                &[
                    list(b"lgob", &chunk(b"loda", &loda(0, &args))),
                    square.clone(),
                ]
                .concat(),
            );
            let pattern = vector_pattern_fild_v27(
                5,
                (254_000, 254_000),
                [-200_000, 200_000, 200_000, -200_000],
                19,
            );
            // A pattern whose drawing holds nothing, as in #4306.
            let empty_vpat = {
                use crate::cmx::tests as cmx;
                let drawing = cmx::file(&[cmx::page(&[
                    cmx::begin_page(1_000_000, 1_000_000),
                    cmx::begin_layer("L", None),
                    cmx::instr(12, &[]),
                    cmx::instr(10, &[]),
                ])]);
                [u32s(&[20]), drawing].concat()
            };
            let empty_pattern = vector_pattern_fild_v27(
                7,
                (254_000, 254_000),
                [-200_000, 200_000, 200_000, -200_000],
                20,
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"vpat", &vpat_with_a_rectangle(19)),
                chunk(b"vpat", &empty_vpat),
                chunk(b"fild", &pattern),
                chunk(b"fild", &empty_pattern),
                chunk(b"fild", &solid),
                list(b"page", &list(b"layr", &grp)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRU", &body), v);
            (first_shape(&doc).clone(), rep)
        };
        let (s, rep) = read(Some(record(10, 7, 117)));
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        assert!(!matches!(s.kind, ShapeKind::Group { .. }), "{:?}", s.kind);
        assert!(s.effects.is_empty() && s.opacity == 1.0, "{:?}", s.effects);
    }

    /// A group's vector pattern transparency (a version 27 file): the
    /// group's own `loda` holds argument 8000, a 117-byte record whose
    /// type at byte 37 is 10 and whose fill id at byte 105 names a vector
    /// pattern fill; the pattern is a mask over all the group holds.
    #[test]
    fn version_27_group_with_a_vector_pattern_transparency() {
        use tracedraw_core::live::Effect;
        let v = 27u16;
        let record = |kind: u16, fill: u32, len: usize| {
            let mut b = vec![5u8];
            b.extend_from_slice(&u32s(&[2]));
            b.resize(13, 0);
            b.extend_from_slice(&i32s(&[-127_000, 127_000, 127_000, -127_000]));
            b.resize(37, 0);
            b.extend_from_slice(&u16s(&[kind]));
            b.resize(69, 0);
            b.extend_from_slice(&f64s(&[100.0]));
            b.resize(81, 0);
            b.extend_from_slice(&u32s(&[2]));
            b.resize(105, 0);
            b.extend_from_slice(&u32s(&[fill]));
            b.resize(len, 0);
            [u32s(&[0x514, 117]), b].concat()
        };
        let json = r#"{"transparency":{},"fill":{"type":"1","primaryColor":"RGB255,USER,102,97,143,100,00000000-0000-0000-0000-000000000000"}}"#;
        let style = [u32s(&[1, json.len() as u32]), json.as_bytes().to_vec()].concat();
        let square = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(
                    OBJ_RECT,
                    &[
                        (ARG_STYLE_STRING, style),
                        (ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])),
                    ],
                ),
            ),
        );
        let solid = {
            let mut props = vec![0x01u8];
            props.extend_from_slice(&12u32.to_le_bytes());
            props.extend_from_slice(&color_bgr(10, 20, 30));
            props.push(0x00);
            let mut body = u32s(&[1300, props.len() as u32]);
            body.extend_from_slice(&props);
            let mut fild = u32s(&[6, 1300, (body.len() + 2) as u32]);
            fild.extend_from_slice(&u16s(&[1]));
            fild.extend_from_slice(&body);
            fild
        };
        let read = |op: Option<Vec<u8>>| {
            let mut args = vec![
                (12000, u32s(&[0])),
                (ARG_STYLE_STRING, [u32s(&[1, 2]), b"{}".to_vec()].concat()),
                (100, u32s(&[8])),
            ];
            if let Some(op) = op {
                args.insert(1, (ARG_OPACITY, op));
            }
            let grp = list(
                b"grp ",
                &[
                    list(b"lgob", &chunk(b"loda", &loda(0, &args))),
                    square.clone(),
                ]
                .concat(),
            );
            let pattern = vector_pattern_fild_v27(
                5,
                (254_000, 254_000),
                [-200_000, 200_000, 200_000, -200_000],
                19,
            );
            // A pattern whose drawing holds nothing, as in #4306.
            let empty_vpat = {
                use crate::cmx::tests as cmx;
                let drawing = cmx::file(&[cmx::page(&[
                    cmx::begin_page(1_000_000, 1_000_000),
                    cmx::begin_layer("L", None),
                    cmx::instr(12, &[]),
                    cmx::instr(10, &[]),
                ])]);
                [u32s(&[20]), drawing].concat()
            };
            let empty_pattern = vector_pattern_fild_v27(
                7,
                (254_000, 254_000),
                [-200_000, 200_000, 200_000, -200_000],
                20,
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"vpat", &vpat_with_a_rectangle(19)),
                chunk(b"vpat", &empty_vpat),
                chunk(b"fild", &pattern),
                chunk(b"fild", &empty_pattern),
                chunk(b"fild", &solid),
                list(b"page", &list(b"layr", &grp)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRU", &body), v);
            (first_shape(&doc).clone(), rep)
        };
        // The group stays a group, though it holds one object, and carries
        // the mask: one tile over its box, moving with it.
        let (g, rep) = read(Some(record(10, 5, 117)));
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let ShapeKind::Group { children } = &g.kind else {
            panic!("not a group: {:?}", g.kind);
        };
        assert_eq!(children.len(), 1);
        assert!(children[0].effects.is_empty());
        let [Effect::Transparency {
            mask: Fill::Pattern(tracedraw_core::style::Pattern::Vector { placement, .. }),
            merge: tracedraw_core::live::MergeMode::Normal,
            target: 2,
        }] = g.effects.as_slice()
        else {
            panic!("{:?}", g.effects);
        };
        let b = g.bounds();
        assert!(b.width() > 1.0 && b.height() > 1.0, "{b:?}");
        assert!(
            (placement.offset_x - b.x0).abs() < 1e-9 && (placement.offset_y - b.y0).abs() < 1e-9
        );
        assert_eq!(placement.size, Some(Size::new(b.width(), b.height())));
        assert!(placement.transform_with_object);
        // Without the record, with one of another type or one cut short:
        // the object alone, opaque, as before.
        for op in [None, Some(record(1, 5, 117)), Some(record(10, 5, 60))] {
            let (s, rep) = read(op);
            assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
            assert!(!matches!(s.kind, ShapeKind::Group { .. }), "{:?}", s.kind);
            assert!(s.effects.is_empty() && s.opacity == 1.0);
        }
        // A pattern of an empty drawing: no light anywhere, so the group
        // stays, wholly see-through (a black mask), without a warning.
        let (g, rep) = read(Some(record(10, 7, 117)));
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        assert!(matches!(g.kind, ShapeKind::Group { .. }), "{:?}", g.kind);
        assert!(
            matches!(
                g.effects.as_slice(),
                [Effect::Transparency { mask: Fill::Solid(Color::Gray { v }), .. }] if *v == 0.0
            ),
            "{:?}",
            g.effects
        );
        // A fill that is no vector pattern, or none at all: opaque, with a
        // warning.
        for fill in [6, 77] {
            let (s, rep) = read(Some(record(10, fill, 117)));
            assert!(!matches!(s.kind, ShapeKind::Group { .. }), "{:?}", s.kind);
            assert!(s.effects.is_empty());
            assert!(
                rep.warnings
                    .iter()
                    .any(|w| w.contains("not a vector pattern")),
                "{:?}",
                rep.warnings
            );
        }
    }

    // Arrowheads.

    /// `arrw` laid out like the version 11 and 12 samples: id, 4 bytes,
    /// the count, 4 bytes, the node types, a byte, the points, a byte.
    fn arrw(id: u32, pts: &[(i32, i32)], types: &[u8]) -> Vec<u8> {
        let mut a = u32s(&[id, 0]);
        a.extend_from_slice(&u16s(&[pts.len() as u16, 11, 0]));
        a.extend_from_slice(types);
        a.push(0);
        for (x, y) in pts {
            a.extend_from_slice(&i32s(&[*x, *y]));
        }
        a.push(0);
        a
    }

    /// version 13 outline with the given marker ids.
    fn outl_v13(id: u32, start: u32, end: u32) -> Vec<u8> {
        let mut o = u32s(&[id]);
        o.extend_from_slice(&u32s(&[1, 0]));
        o.extend_from_slice(&u16s(&[0, 0, 0]));
        o.extend_from_slice(&i32s(&[2540]));
        o.extend_from_slice(&u16s(&[100]));
        o.extend_from_slice(&i32s(&[0]));
        o.extend_from_slice(&[0; 48]);
        o.extend_from_slice(&color_bgr(0, 0, 0));
        o.extend_from_slice(&[0; 16]);
        o.extend_from_slice(&u16s(&[0]));
        o.extend_from_slice(&[0; 20]);
        o.extend_from_slice(&u32s(&[start, end]));
        o.extend_from_slice(&[0; 2]);
        o
    }

    #[test]
    fn arrowheads_keep_their_own_outline_size_and_place() {
        let triangle = arrw(
            5,
            &[(0, 0), (100, 50), (0, 100), (0, 0)],
            &[0x08, 0x40, 0x40, 0x48],
        );
        let diamond = arrw(
            6,
            &[(50, 0), (100, 50), (50, 100), (0, 50), (50, 0)],
            &[0x08, 0x40, 0x40, 0x40, 0x48],
        );
        let square = arrw(
            7,
            &[(0, 0), (100, 0), (100, 100), (0, 100), (0, 0)],
            &[0x08, 0x40, 0x40, 0x40, 0x48],
        );
        let bar = arrw(
            8,
            &[(0, 0), (10, 0), (10, 100), (0, 100), (0, 0)],
            &[0x08, 0x40, 0x40, 0x40, 0x48],
        );
        // Circle: four Bezier segments.
        let circle = arrw(
            9,
            &[
                (100, 50),
                (100, 78),
                (78, 100),
                (50, 100),
                (22, 100),
                (0, 78),
                (0, 50),
                (0, 22),
                (22, 0),
                (50, 0),
                (78, 0),
                (100, 22),
                (100, 50),
            ],
            &[
                0x08, 0xC0, 0xC0, 0x80, 0xC0, 0xC0, 0x80, 0xC0, 0xC0, 0x80, 0xC0, 0xC0, 0x88,
            ],
        );
        let open = arrw(10, &[(0, 0), (100, 50), (0, 100)], &[0x00, 0x40, 0x40]);
        // A five-cornered head is no preset: it is kept as a custom outline.
        let pentagon = arrw(
            11,
            &[(0, 0), (60, 0), (100, 50), (60, 100), (0, 100), (0, 0)],
            &[0x08, 0x40, 0x40, 0x40, 0x40, 0x48],
        );
        let main = riff(
            b"CDRD",
            &[
                chunk(b"arrw", &triangle),
                chunk(b"arrw", &diamond),
                chunk(b"arrw", &square),
                chunk(b"arrw", &bar),
                chunk(b"arrw", &circle),
                chunk(b"arrw", &open),
                chunk(b"arrw", &pentagon),
                chunk(b"outl", &outl_v13(1, 5, 6)),
                chunk(b"outl", &outl_v13(2, 7, 8)),
                chunk(b"outl", &outl_v13(3, 9, 10)),
                chunk(b"outl", &outl_v13(4, 99, 0)),
                chunk(b"outl", &outl_v13(5, 11, 0)),
            ]
            .concat(),
        );
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 13);
        for c in tree.root.find_all(b"arrw") {
            ctx.read_arrowhead(c);
        }
        for c in tree.root.find_all(b"outl") {
            ctx.read_outline(c);
        }
        let arrows = |id: u32| {
            let s = ctx.outlines[&id].stroke.clone().expect("stroke");
            (s.start_arrow, s.end_arrow)
        };
        // Each head is the file's own outline, at the file's size and
        // place (#3436): head units over 127 000 per outline width, in
        // head space of 4 outline widths a unit. They were sorted into
        // presets drawn at our size.
        use tracedraw_core::geometry::Shape as _;
        let unit = 127_000.0 * tracedraw_core::style::HEAD_SIZE_PER_WIDTH;
        let custom = |a: Arrowhead| match a {
            Arrowhead::Custom { path, name } => (path.bounding_box(), name),
            other => panic!("{other:?}"),
        };
        let (b, name) = custom(arrows(1).0);
        assert_eq!(name, "Arrowhead 5");
        assert!(
            b.x0.abs() < 1e-12 && (b.x1 - 100.0 / unit).abs() < 1e-12,
            "{b:?}"
        );
        // A start head is mirrored across the line (#5502).
        assert!(
            (b.y0 + 100.0 / unit).abs() < 1e-12 && b.y1.abs() < 1e-12,
            "{b:?}"
        );
        assert_eq!(custom(arrows(1).1).1, "Arrowhead 6");
        assert_eq!(custom(arrows(2).0).1, "Arrowhead 7");
        assert_eq!(custom(arrows(2).1).1, "Arrowhead 8");
        assert_eq!(custom(arrows(3).0).1, "Arrowhead 9");
        // An open head is stroked one outline width wide.
        let (b, _) = custom(arrows(3).1);
        assert!((b.x1 - (100.0 + 63_500.0) / unit).abs() < 1e-3, "{b:?}");
        assert_eq!(arrows(4), (Arrowhead::None, Arrowhead::None));
        assert_eq!(custom(arrows(5).0).1, "Arrowhead 11");
        assert!(ctx
            .report
            .warnings
            .iter()
            .any(|w| w.contains("arrowhead 99")));
    }

    /// `arrx` record laid out like the sample: id, zeros up to the count
    /// at byte 268, 4 bytes, node types, then i32 points, one spare byte.
    fn arrx(id: u32, pts: &[(i32, i32)], types: &[u8]) -> Vec<u8> {
        let mut a = u32s(&[id]);
        a.resize(ARRX_COUNT_AT, 0);
        a.extend_from_slice(&u16s(&[pts.len() as u16, 10]));
        a.extend_from_slice(&[0; 2]);
        a.extend_from_slice(types);
        for (x, y) in pts {
            a.extend_from_slice(&i32s(&[*x, *y]));
        }
        a.push(0);
        a
    }

    #[test]
    fn arrx_arrowheads_are_read_and_bad_ones_skipped() {
        // The sample's head: tip at the origin, body towards -x.
        let head = arrx(
            1,
            &[
                (-1_333_253, -357_244),
                (0, 0),
                (-1_333_253, 357_244),
                (-1_333_253, -357_244),
            ],
            &[0x0c, 0x44, 0x44, 0x48],
        );
        let mut short = arrx(2, &[(0, 0), (1, 1)], &[0x0c, 0x44]);
        short.truncate(ARRX_COUNT_AT + 8);
        let main = riff(
            b"CDRD",
            &[
                chunk(b"arrx", &head),
                chunk(b"arrx", &short),
                chunk(b"arrx", &[1, 0]),
            ]
            .concat(),
        );
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 21);
        for c in tree.root.find_all(b"arrx") {
            ctx.read_arrowhead_x(c);
        }
        assert!(ctx.arrows.get(&1).is_some_and(Arrowhead::is_custom));
        assert!(!ctx.arrows.contains_key(&2));
        assert!(ctx
            .report
            .warnings
            .iter()
            .any(|w| w.contains("arrowhead 2")));
    }

    #[test]
    fn version_12_text_with_a_byte_a_character_is_8_bit() {
        let styles = [Style7 {
            chars: 4,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        // The UTF-16 form: as two bytes a character.
        let wide = txsm7(12, false, &styles, "Next");
        let mut warn = |_: String| {};
        let read = |d: &[u8], warn: &mut dyn FnMut(String)| {
            text::read_txsm(d, 12, 0, warn).map(|t| {
                t.paragraphs[0]
                    .runs
                    .iter()
                    .map(|r| r.text.clone())
                    .collect::<String>()
            })
        };
        assert_eq!(read(&wide, &mut warn).as_deref(), Some("Next"));
        // The same record with the text as one byte a character (as a
        // version 12 sample stores it): its byte count equals its length.
        let tail = 4 + 8 + 1; // count, UTF-16 text, no path
        let mut narrow = wide[..wide.len() - tail].to_vec();
        narrow.extend_from_slice(&u32s(&[4]));
        narrow.extend_from_slice(b"Next");
        narrow.push(0);
        assert_eq!(read(&narrow, &mut warn).as_deref(), Some("Next"));
    }

    #[test]
    fn node_types_of_a_long_curve_are_read_in_one_pass() {
        use tracedraw_core::nodes::NodeType;
        // A zigzag of 20 000 line nodes, every third marked smooth in the
        // file (its straight segments read as cusps): each marked node is
        // kept with its type. Searching the whole curve for every node
        // made a file with such curves take minutes to open.
        let n = 20_000;
        let pts: Vec<Point> = (0..n)
            .map(|i| Point::new(i as f64, if i % 2 == 0 { 0.0 } else { 1.0 }))
            .collect();
        let types: Vec<u8> = (0..n)
            .map(|i| {
                let op = if i == 0 { 0x00 } else { 0x40 };
                op | if i % 3 == 0 { 0x10 } else { 0x00 }
            })
            .collect();
        let (path, _) = build_path(&pts, &types);
        let start = std::time::Instant::now();
        let kept = file_node_types(&path, &pts, &types);
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
        assert_eq!(kept.len(), (0..n).filter(|i| i % 3 == 0).count());
        assert!(kept.values().all(|t| *t == NodeType::Smooth));
    }

    #[test]
    fn a_fitted_text_without_settings_follows_the_curve_its_box_rests_on() {
        use tracedraw_core::document::{ParagraphStyle, TextSpan};
        use tracedraw_core::ShapeId;
        let circle = |id: u64, r: f64| {
            Shape::new(
                ShapeId(id),
                ShapeKind::Ellipse {
                    rect: Rect::new(100.0 - r, 200.0 - r, 100.0 + r, 200.0 + r),
                    arc: None,
                },
            )
        };
        let mut text = Shape::new(
            ShapeId(3),
            ShapeKind::Text {
                spans: vec![TextSpan::new("along the bottom", "Arial", 6.0)],
                origin: Point::ZERO,
                frame: None,
                align: TextAlign::Left,
                para: ParagraphStyle::default(),
                on_path: None,
            },
        );
        text.transform = Affine::translate((60.0, 150.0));
        let shapes = vec![circle(1, 50.0), circle(2, 53.0), text];
        let curves = [0, 1];
        let cap = cap_height_mm(&shapes[2]);
        assert!((cap - 6.0 * 25.4 / 72.0 * 0.7).abs() < 1e-9);
        // A line along the bottom of the outer circle, its letters hanging
        // outwards: the box reaches a capital's height below the circle
        // and stops below the centre.
        let fitted = OnPathText {
            settings: None,
            page_box: Some(Rect::new(52.0, 147.0 - cap, 148.0, 190.0)),
        };
        let (ci, anchor) = anchored_path_for_text(&shapes, &curves, &fitted, cap).expect("a curve");
        assert_eq!(ci, 1, "the outer circle");
        let anchor = anchor.expect("an anchor");
        let mut t = shapes[2].clone();
        assert!(fit_text_at(&mut t, &shapes[1], anchor));
        let ShapeKind::Text {
            on_path: Some(tp),
            align,
            ..
        } = &t.kind
        else {
            panic!("{:?}", t.kind);
        };
        assert_eq!(*align, TextAlign::Center);
        let b = tp.baseline();
        let (mid, dir) = b.at(tp.offset + b.length() / 2.0).expect("middle");
        // In the text's space (moved by its transform): the bottom of the
        // circle, letters pointing down and out.
        assert!(
            (mid.x - 40.0).abs() < 0.6 && (mid.y + 3.0).abs() < 0.6,
            "{mid:?}"
        );
        assert!(dir.x < 0.0, "read right to left along the bottom: {dir:?}");
        // A box around the whole circle names no side.
        let ring = OnPathText {
            settings: None,
            page_box: Some(Rect::new(45.0, 145.0, 155.0, 255.0)),
        };
        assert!(anchored_path_for_text(&shapes, &curves, &ring, cap).is_none());
        // A box nowhere near a curve.
        let far = OnPathText {
            settings: None,
            page_box: Some(Rect::new(400.0, 400.0, 420.0, 410.0)),
        };
        assert!(anchored_path_for_text(&shapes, &curves, &far, cap).is_none());
    }

    /// #6573: before version 16 the fitted text's settings are not read.
    /// A text whose box holds the circle's start with the baseline running
    /// well into it both ways has its middle there (the text centred on
    /// the top of a circle); one whose box runs on from the start begins
    /// there, as before.
    #[test]
    fn an_old_fitted_text_centred_on_the_path_start_keeps_its_middle_there() {
        use tracedraw_core::document::{ParagraphStyle, TextSpan};
        use tracedraw_core::ShapeId;
        let circle = Shape::new(
            ShapeId(1),
            ShapeKind::Ellipse {
                rect: Rect::new(200.0, 200.0, 400.0, 400.0),
                arc: None,
            },
        );
        let text = || {
            Shape::new(
                ShapeId(2),
                ShapeKind::Text {
                    spans: vec![TextSpan::new("Einladung", "Arial", 40.0)],
                    origin: Point::ZERO,
                    frame: None,
                    align: TextAlign::Left,
                    para: ParagraphStyle::default(),
                    on_path: None,
                },
            )
        };
        let start = text_path_of(&circle)
            .elements()
            .first()
            .and_then(|el| el.end_point())
            .expect("a start");
        let aligned = |page_box: Rect| {
            let mut t = text();
            let fitted = OnPathText {
                settings: None,
                page_box: Some(page_box),
            };
            assert!(fit_text(&mut t, &circle, &fitted));
            match t.kind {
                ShapeKind::Text { align, .. } => align,
                _ => unreachable!(),
            }
        };
        // A box over the start, as wide each way.
        let both = Rect::new(
            start.x - 60.0,
            start.y - 15.0,
            start.x + 60.0,
            start.y + 20.0,
        );
        assert_eq!(aligned(both), TextAlign::Center);
        // A box from the start on along the path only.
        let on = Rect::new(
            start.x - 2.0,
            start.y - 15.0,
            start.x + 80.0,
            start.y + 40.0,
        );
        assert_eq!(aligned(on), TextAlign::Left);
    }

    /// #4818: a text stretched sideways and fitted to a circle keeps its
    /// letters upright at their height; the circle stays the circle on
    /// the page, not one squeezed through the stretch.
    #[test]
    fn a_stretched_fitted_text_follows_the_curve_unstretched() {
        use tracedraw_core::document::{ParagraphStyle, TextSpan};
        use tracedraw_core::geometry::Shape as _;
        use tracedraw_core::ShapeId;
        let circle = Shape::new(
            ShapeId(1),
            ShapeKind::Ellipse {
                rect: Rect::new(200.0, 200.0, 400.0, 400.0),
                arc: None,
            },
        );
        let mut t = Shape::new(
            ShapeId(2),
            ShapeKind::Text {
                spans: vec![TextSpan::new("ALONG THE TOP", "Arial", 40.0)],
                origin: Point::ZERO,
                frame: None,
                align: TextAlign::Left,
                para: ParagraphStyle::default(),
                on_path: None,
            },
        );
        t.transform = Affine::new([1.5, 0.0, 0.0, 1.0, -100.0, 380.0]);
        let fitted = OnPathText {
            settings: Some(text::PathSettings {
                placement: 4,
                offset: 0,
                distance: 0,
                mirror_h: false,
                mirror_v: false,
            }),
            page_box: None,
        };
        assert!(fit_text(&mut t, &circle, &fitted));
        let [a, b, c, d, e, f] = t.transform.as_coeffs();
        assert!((a - 1.0).abs() < 1e-9 && (d - 1.0).abs() < 1e-9, "{:?}", t.transform);
        assert!(b.abs() < 1e-9 && c.abs() < 1e-9, "{:?}", t.transform);
        assert!((e + 100.0).abs() < 1e-9 && (f - 380.0).abs() < 1e-9);
        let ShapeKind::Text {
            on_path: Some(tp), ..
        } = &t.kind
        else {
            panic!("{:?}", t.kind);
        };
        let on_page = (t.transform * tp.path.clone()).bounding_box();
        for (got, want) in [
            (on_page.x0, 200.0),
            (on_page.y0, 200.0),
            (on_page.x1, 400.0),
            (on_page.y1, 400.0),
        ] {
            assert!((got - want).abs() < 1e-6, "{on_page:?}");
        }
        // An unstretched text keeps its transform as it was.
        let turned = Affine::rotate(0.3).then_scale(2.0).then_translate((5.0, 7.0).into());
        assert_eq!(upright(turned), turned);
        let mirrored = Affine::new([-2.0, 0.0, 0.0, 2.0, 1.0, 1.0]);
        assert_eq!(upright(mirrored), mirrored);
        // A slanted one loses the slant and keeps its height and turn.
        let slanted = upright(Affine::new([1.0, 0.0, 0.5, 2.0, 0.0, 0.0]));
        let [a, b, c, d, _, _] = slanted.as_coeffs();
        assert!((c.hypot(d) - 0.5f64.hypot(2.0)).abs() < 1e-9 && b.abs() < 1e-9 && c.abs() < 1e-9);
        assert!((a - d).abs() < 1e-9);
    }

    /// Symbols (#2177), as a version 15 file holds them (the test writes
    /// version 14, whose rectangles are simpler): the definition a
    /// group of `LIST sytr` (named in argument 19201), the symbol table
    /// `sblk` naming it for symbol 0x55, and instances on the page
    /// (`LIST symb`) naming the symbol in their `spnd` and placing the
    /// definition with their matrix. They open as one document symbol and
    /// its instances, where the same square drawn through the same
    /// matrix lies.
    #[test]
    fn symbols_open_as_symbols_and_their_instances() {
        // Version 14: its rectangle record is the simpler one.
        let v = 14;
        let square = |m: [f64; 6]| {
            list(
                b"obj ",
                &list(
                    b"lgob",
                    &[
                        chunk(
                            b"loda",
                            &loda(OBJ_RECT, &[(ARG_COORDS, i32s(&[100_000, 100_000, 0]))]),
                        ),
                        list(b"trfl", &chunk(b"trfd", &trfd(v, m))),
                    ]
                    .concat(),
                ),
            )
        };
        let mut record = vec![0u8; 548];
        for u in "Logo".encode_utf16().chain([0]) {
            record.extend_from_slice(&u.to_le_bytes());
        }
        let definition = list(
            b"grp ",
            &[
                chunk(b"spnd", &u32s(&[0x77])),
                list(b"lgob", &chunk(b"loda", &loda(0, &[(ARG_SYMBOL, record)]))),
                square([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            ]
            .concat(),
        );
        let instance = |m: [f64; 6]| {
            list(
                b"symb",
                &[
                    chunk(b"spnd", &u32s(&[0x55])),
                    list(
                        b"lgob",
                        &[
                            chunk(b"loda", &loda(0, &[])),
                            list(b"trfl", &chunk(b"trfd", &trfd(v, m))),
                        ]
                        .concat(),
                    ),
                ]
                .concat(),
            )
        };
        let moved = [2.0, 0.0, 300_000.0, 0.0, 1.0, -200_000.0];
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_100_000, 2_970_000)),
            chunk(b"sblk", &u32s(&[0, 0x55, 0x77])),
            list(b"sytr", &definition),
            list(
                b"page",
                &list(
                    b"layr",
                    &[
                        instance([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
                        instance(moved),
                        square(moved),
                    ]
                    .concat(),
                ),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRF", &body), v);
        assert_eq!(doc.symbols.len(), 1, "{:?}", rep.warnings);
        assert_eq!(doc.symbols[0].name, "Logo");
        let shapes: Vec<&Shape> = doc
            .pages
            .iter()
            .flat_map(|p| &p.layers)
            .flat_map(|l| &l.shapes)
            .collect();
        assert_eq!(shapes.len(), 3, "{:?}", rep.warnings);
        let placed = |s: &Shape| {
            let r = doc.symbols[0].shape.bounds();
            let t = s.transform;
            let p0 = t * Point::new(r.x0, r.y0);
            let p1 = t * Point::new(r.x1, r.y1);
            Rect::from_points(p0, p1)
        };
        let close = |a: Rect, b: Rect| {
            (a.x0 - b.x0).abs() < 1e-6
                && (a.y0 - b.y0).abs() < 1e-6
                && (a.x1 - b.x1).abs() < 1e-6
                && (a.y1 - b.y1).abs() < 1e-6
        };
        let plain = shapes
            .iter()
            .find(|s| !matches!(s.kind, ShapeKind::SymbolInstance { .. }))
            .expect("the plain square");
        let instances: Vec<Rect> = shapes
            .iter()
            .filter(|s| matches!(s.kind, ShapeKind::SymbolInstance { index: 0 }))
            .map(|s| placed(s))
            .collect();
        assert_eq!(instances.len(), 2);
        // The unmoved instance draws the definition where it stands.
        assert!(
            close(
                instances
                    .iter()
                    .copied()
                    .fold(Rect::ZERO, |a, b| if b.width() < 15.0 { b } else { a }),
                doc.symbols[0].shape.bounds()
            ),
            "{instances:?}"
        );
        // The moved one where the square drawn through its matrix lies.
        assert!(
            instances.iter().any(|&r| close(r, plain.bounds())),
            "{instances:?} {:?}",
            plain.bounds()
        );
        // A symbol the file lacks: left out with a warning.
        let lacking = [
            chunk(b"mcfg", &mcfg(v, 2_100_000, 2_970_000)),
            list(
                b"page",
                &list(b"layr", &instance([1.0, 0.0, 0.0, 0.0, 1.0, 0.0])),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRF", &lacking), v);
        assert!(doc.symbols.is_empty());
        assert!(
            rep.warnings.iter().any(|w| w.contains("no definition")),
            "{:?}",
            rep.warnings
        );
    }

    #[test]
    fn clip_containers_draw_their_clpt_group_inside() {
        // A version 12 container (a 30 mm square) naming group 0x55 of the
        // document's LIST clpt, which holds a 10 mm square.
        let square = |side: i32| {
            list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(
                        OBJ_RECT,
                        &[(ARG_COORDS, i32s(&[side * 10_000, side * 10_000, 0]))],
                    ),
                ),
            )
        };
        let group = list(
            b"grp ",
            &[chunk(b"spnd", &u32s(&[0x55])), square(10)].concat(),
        );
        let container = |id: u32| {
            list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(
                        OBJ_RECT,
                        &[
                            (ARG_CLIP_CONTENTS, u32s(&[id, 1, 0, 1])),
                            (ARG_COORDS, i32s(&[300_000, 300_000, 0])),
                        ],
                    ),
                ),
            )
        };
        let read = |id: u32| {
            let body = [
                chunk(b"mcfg", &mcfg(12, 2_540_000, 2_540_000)),
                list(b"clpt", &group),
                list(b"page", &list(b"layr", &container(id))),
            ]
            .concat();
            parse(&riff(b"CDRC", &body), 12)
        };
        let (doc, rep) = read(0x55);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::ClipFrame { frame, contents } => {
                assert!((frame.bounds().width() - 30.0).abs() < 1e-6);
                assert_eq!(contents.len(), 1);
                assert!((contents[0].bounds().width() - 10.0).abs() < 1e-6);
            }
            other => panic!("{other:?}"),
        }
        // The group is not drawn on its own anywhere else.
        assert_eq!(
            doc.pages
                .iter()
                .map(|p| p.layers.iter().map(|l| l.shapes.len()).sum::<usize>())
                .sum::<usize>(),
            1
        );
        // A number naming no group: the container alone, with a warning.
        let (doc, rep) = read(0x99);
        assert!(matches!(
            first_shape(&doc).kind,
            ShapeKind::Rect { .. } | ShapeKind::Path { .. }
        ));
        assert!(
            rep.warnings.iter().any(|w| w.contains("clip container")),
            "{:?}",
            rep.warnings
        );
    }

    /// #2515, #4360: a transparency set on a clip container is shown on
    /// the clip frame, and fades the frame's fill and outline while the
    /// objects inside keep their own opacity; a graded one stays on the
    /// frame inside.
    #[test]
    fn a_clip_containers_transparency_is_the_clip_frames() {
        use tracedraw_core::live::Effect;
        let v = 24u16;
        let style_of =
            |json: &str| [u32s(&[1, json.len() as u32]), json.as_bytes().to_vec()].concat();
        let square = |side: f64, extra: Vec<(u32, Vec<u8>)>| {
            let mut args = extra;
            args.push((ARG_COORDS, f64s(&[side, side, 1.0, 1.0])));
            list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &args)))
        };
        let read = |container_args: Vec<(u32, Vec<u8>)>| {
            let group = list(
                b"grp ",
                &[
                    chunk(b"spnd", &u32s(&[0x55])),
                    square(100_000.0, Vec::new()),
                ]
                .concat(),
            );
            let mut args = container_args;
            args.push((ARG_CLIP_CONTENTS, u32s(&[0x55, 1, 0, 1])));
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                list(b"clpt", &group),
                list(b"page", &list(b"layr", &square(300_000.0, args))),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRO", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).clone()
        };
        let masks = |s: &Shape| {
            s.effects
                .iter()
                .filter(|e| matches!(e, Effect::Transparency { .. }))
                .count()
        };

        // A uniform transparency of 90 in the container's style string.
        let uniform = style_of(
            r#"{"transparency":{"fill":{"type":"1"},"uniformTransparency":"0.9"},"fill":{"type":"1","primaryColor":"RGB255,USER,255,255,255,100,00000000-0000-0000-0000-000000000000"}}"#,
        );
        let clip = read(vec![(ARG_STYLE_STRING, uniform.clone())]);
        let ShapeKind::ClipFrame { frame, contents } = &clip.kind else {
            panic!("not a clip frame: {:?}", clip.kind);
        };
        assert!((clip.opacity - 0.1).abs() < 1e-9, "{}", clip.opacity);
        // The frame keeps it too (Extract Contents gives it back); the
        // contents hold none of their own.
        assert!((frame.opacity - 0.1).abs() < 1e-9, "{}", frame.opacity);
        assert_eq!(contents.len(), 1);
        assert_eq!(contents[0].opacity, 1.0);
        // The objects inside are not faded with it (#4360).
        assert!(clip.clip_contents_opaque());

        // The amount held in the record of argument 8000 (#1706).
        let bare = style_of(r#"{"transparency":{"fill":{"type":"1"}}}"#);
        let body = uniform_transparency_record_v24(1, 55.0);
        let record = [u32s(&[0x514, body.len() as u32]), body].concat();
        let clip = read(vec![(ARG_OPACITY, record), (ARG_STYLE_STRING, bare)]);
        assert!(matches!(clip.kind, ShapeKind::ClipFrame { .. }));
        assert!((clip.opacity - 0.45).abs() < 1e-9, "{}", clip.opacity);

        // A graded transparency: the mask fades the clip frame whole, not
        // the fill of the frame inside alone.
        let graded = style_of(
            r#"{"transparency":{"appliesTo":"2","fill":{"angle":"90","fountainType":"1","primaryColor":"GRAY255,USER,255,100,00000000-0000-0000-0000-000000000000","secondaryColor":"GRAY255,USER,0,100,00000000-0000-0000-0000-000000000000","type":"2","xCenterOffset":"0","xScale":"1","yCenterOffset":"0","yScale":"1"}}}"#,
        );
        let clip = read(vec![(ARG_STYLE_STRING, graded)]);
        let ShapeKind::ClipFrame { frame, .. } = &clip.kind else {
            panic!("not a clip frame: {:?}", clip.kind);
        };
        assert_eq!(masks(&clip), 0, "{:?}", clip.effects);
        assert_eq!(masks(frame), 1, "{:?}", frame.effects);

        // A container with no transparency stays opaque.
        let plain = style_of(r#"{"fill":{"type":"0"}}"#);
        let clip = read(vec![(ARG_STYLE_STRING, plain)]);
        assert!(matches!(clip.kind, ShapeKind::ClipFrame { .. }));
        assert_eq!(clip.opacity, 1.0);
        assert_eq!(masks(&clip), 0);
    }

    #[test]
    fn version_15_artistic_text_coordinates_holding_an_id_are_no_place() {
        let styles = [Style7 {
            chars: 2,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        let t = txsm7(15, true, &styles, "Hi");
        let read = |coords: Vec<u8>| {
            let obj = list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_ARTISTIC_TEXT, &[(ARG_COORDS, coords)])),
                    chunk(b"txsm", &t),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(15, 2_540_000, 2_540_000)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRF", &body), 15);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            match &first_shape(&doc).kind {
                ShapeKind::Text { origin, .. } => *origin,
                other => panic!("{other:?}"),
            }
        };
        // As version 15 files hold it: 0 and a record id (some 41 m, or
        // 9.2 m, which once passed for a place and put the text off the
        // page). The transform places the text.
        for id in [0x1887_1a00, 91_956_000] {
            let o = read(u32s(&[0, id]));
            assert!(o.x.abs() < 1e-9 && o.y.abs() < 1e-9, "{o:?}");
        }
    }

    #[test]
    fn version_12_text_mixes_one_and_two_byte_characters() {
        let styles = [Style7 {
            chars: 6,
            font: None,
            flags: None,
            size_units: None,
            fill: None,
        }];
        // As a version 12 file stores "Stećak": the letters in one byte
        // (Windows-1252) and "ć" as a UTF-16 unit, its record flagged.
        let wide = txsm7(12, false, &styles, "Stećak");
        let tail = 6 * 8 + 4 + 12 + 1; // records, count, UTF-16 text, no path
        let mut d = wide[..wide.len() - tail].to_vec();
        for i in 0..6 {
            d.extend_from_slice(&u16s(&[(i == 3) as u16, 0, 0, 0]));
        }
        let bytes = [b'S', b't', b'e', 0x07, 0x01, b'a', b'k'];
        d.extend_from_slice(&u32s(&[bytes.len() as u32]));
        d.extend_from_slice(&bytes);
        d.push(0);
        let mut warnings = Vec::new();
        let t = text::read_txsm(&d, 12, 0, &mut |w| warnings.push(w)).expect("txsm");
        let got: String = t.paragraphs[0]
            .runs
            .iter()
            .map(|r| r.text.clone())
            .collect();
        assert_eq!(got, "Stećak");
        assert!(warnings.is_empty(), "{warnings:?}");
        // Accented Latin-1 letters stay single bytes ("ç" as E7).
        let wide = txsm7(12, false, &styles, "açaí!");
        let tail = 5 * 8 + 4 + 10 + 1;
        let mut d = wide[..wide.len() - tail].to_vec();
        d.extend_from_slice(&[0; 5 * 8]);
        d.extend_from_slice(&u32s(&[5]));
        d.extend_from_slice(&[b'a', 0xe7, b'a', 0xed, b'!']);
        d.push(0);
        let t = text::read_txsm(&d, 12, 0, &mut |_| {}).expect("txsm");
        let got: String = t.paragraphs[0]
            .runs
            .iter()
            .map(|r| r.text.clone())
            .collect();
        assert_eq!(got, "açaí!");
    }

    /// A version 12 outline: 52 bytes where version 13 has the matrix, and
    /// the marker ids 22 bytes after the first dash.
    fn outl_v12(id: u32, start: u32, end: u32) -> Vec<u8> {
        let mut o = u32s(&[id]);
        // Line type 2 (a line), caps, join, 2 bytes, width, stretch, 2
        // bytes, nib angle.
        o.extend_from_slice(&u16s(&[2, 0, 0, 0]));
        o.extend_from_slice(&i32s(&[2540]));
        o.extend_from_slice(&u16s(&[100, 0]));
        o.extend_from_slice(&i32s(&[0]));
        o.extend_from_slice(&[0; 52]);
        o.extend_from_slice(&color_bgr(0, 0, 0));
        o.extend_from_slice(&[0; 16]);
        o.extend_from_slice(&u16s(&[0]));
        o.extend_from_slice(&[0; 22]);
        o.extend_from_slice(&u32s(&[start, end]));
        o
    }

    #[test]
    fn version_12_outlines_find_their_arrowheads() {
        let triangle = arrw(
            0x07da_c718,
            &[(0, 0), (-777_494, 388_620), (-777_494, -388_874), (0, 0)],
            &[0x0c, 0x44, 0x44, 0x48],
        );
        let main = riff(
            b"CDRD",
            &[
                chunk(b"arrw", &triangle),
                chunk(b"outl", &outl_v12(1, 0x07da_c718, 0)),
                chunk(b"outl", &outl_v12(2, 0, 0x07da_c718)),
            ]
            .concat(),
        );
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 12);
        for c in tree.root.find_all(b"arrw") {
            ctx.read_arrowhead(c);
        }
        for c in tree.root.find_all(b"outl") {
            ctx.read_outline(c);
        }
        let arrows = |id: u32| {
            let s = ctx.outlines[&id].stroke.clone().expect("stroke");
            (s.start_arrow, s.end_arrow)
        };
        assert!(arrows(1).0.is_custom() && arrows(1).1 == Arrowhead::None);
        assert!(arrows(2).0 == Arrowhead::None && arrows(2).1.is_custom());
        assert!(ctx.report.warnings.is_empty(), "{:?}", ctx.report.warnings);
    }

    #[test]
    fn connectors_are_straight_lines_between_their_ends() {
        // ppdt: 0, 1, start, end (25.4 mm apart), then attachment data.
        let mut ppdt = u32s(&[0, 1]);
        ppdt.extend_from_slice(&i32s(&[0, 0, 254_000, 0]));
        ppdt.extend_from_slice(&[0; 32]);
        let obj = list(
            b"obj ",
            &[
                chunk(b"loda", &loda(OBJ_CONNECTOR, &[])),
                list(
                    b"npps",
                    &[chunk(b"ppid", &[0; 16]), chunk(b"ppdt", &ppdt)].concat(),
                ),
            ]
            .concat(),
        );
        // A connector without its record is skipped with a warning.
        let bare = list(b"obj ", &chunk(b"loda", &loda(OBJ_CONNECTOR, &[])));
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &[obj, bare].concat())),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Path { path, closed } => {
                use tracedraw_core::geometry::Shape as _;
                assert!(!closed);
                assert_eq!(path.elements().len(), 2);
                let b = path.bounding_box();
                assert!(
                    (b.width() - 25.4).abs() < 1e-9 && b.height().abs() < 1e-9,
                    "{b:?}"
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(rep.warnings.iter().any(|w| w.contains("0x26")));
    }

    /// A point list is the control polygon of a B-spline (#2723): the
    /// shape is the smooth curve inside it, not the polygon.
    #[test]
    fn point_lists_are_b_splines_steered_by_their_points() {
        // ppdt: u16 count, u32 1, the points, then a u32 for each point.
        let mut ppdt = 4u16.to_le_bytes().to_vec();
        ppdt.extend_from_slice(&u32s(&[1]));
        ppdt.extend_from_slice(&i32s(&[0, 0, 254_000, 0, 254_000, 127_000, 0, 127_000]));
        ppdt.extend_from_slice(&u32s(&[0, 0, 0, 0]));
        let obj = list(
            b"obj ",
            &[
                chunk(b"loda", &loda(OBJ_CONNECTOR, &[])),
                list(
                    b"npps",
                    &[chunk(b"ppid", &[0; 16]), chunk(b"ppdt", &ppdt)].concat(),
                ),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Path { path, closed } => {
                use tracedraw_core::geometry::Shape as _;
                assert!(closed);
                // A move, four curves and the close.
                assert_eq!(path.elements().len(), 6);
                assert!(path
                    .elements()
                    .iter()
                    .all(|e| !matches!(e, tracedraw_core::geometry::PathEl::LineTo(_))));
                // The closed cubic B-spline round a rectangle's corners
                // spans eleven twelfths of each side, in the middle.
                let b = path.bounding_box();
                assert!(
                    (b.width() - 25.4 * 11.0 / 12.0).abs() < 1e-6
                        && (b.height() - 12.7 * 11.0 / 12.0).abs() < 1e-6,
                    "{b:?}"
                );
                assert!((b.center().x - 12.7).abs() < 1e-6, "{b:?}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// #4825: a point whose u32 is 1 is a cusp node: the curve passes
    /// through it with a corner; the others steer it smoothly.
    #[test]
    fn b_spline_cusp_nodes_are_passed_through() {
        use tracedraw_core::geometry::PathEl;
        let pts = [
            Point::new(0.0, 0.0),
            Point::new(20.0, 0.0),
            Point::new(20.0, 10.0),
            Point::new(0.0, 10.0),
        ];
        let ends = |path: &BezPath| -> Vec<Point> {
            path.elements()
                .iter()
                .filter_map(|e| match e {
                    PathEl::MoveTo(p) | PathEl::LineTo(p) | PathEl::CurveTo(_, _, p) => Some(*p),
                    _ => None,
                })
                .collect()
        };
        let smooth = b_spline_path_with_cusps(&pts, &[false; 4], true);
        assert!(!ends(&smooth).contains(&pts[1]));
        let cusp = b_spline_path_with_cusps(&pts, &[false, true, false, false], true);
        let e = ends(&cusp);
        assert!(e.contains(&pts[1]), "{e:?}");
        assert!(!e.contains(&pts[2]));
        assert!(matches!(cusp.elements().last(), Some(PathEl::ClosePath)));
        assert_eq!(
            cusp.elements().iter().filter(|e| matches!(e, PathEl::MoveTo(_))).count(),
            1
        );
        // Open: a cusp between the ends.
        let open = b_spline_path_with_cusps(&pts, &[false, false, true, false], false);
        let e = ends(&open);
        assert_eq!(e.first(), Some(&pts[0]));
        assert_eq!(e.last(), Some(&pts[3]));
        assert!(e.contains(&pts[2]));
    }

    /// An open B-spline starts at its first point and ends at its last,
    /// bending towards the points between (#2723).
    #[test]
    fn open_b_splines_run_from_the_first_point_to_the_last() {
        let pts = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(20.0, 0.0),
        ];
        let path = b_spline_path(&pts, false);
        let els = path.elements();
        assert_eq!(
            els.first(),
            Some(&tracedraw_core::geometry::PathEl::MoveTo(pts[0]))
        );
        assert!(
            matches!(els.last(), Some(tracedraw_core::geometry::PathEl::CurveTo(_, _, e)) if *e == pts[2])
        );
        use tracedraw_core::geometry::Shape as _;
        let b = path.bounding_box();
        assert!(b.height() > 2.0 && b.height() < 10.0, "{b:?}");
        // Two points are the line between them.
        let line = b_spline_path(&pts[..2], false);
        assert_eq!(line.elements().len(), 2);
    }

    #[test]
    fn guidelines_become_page_guides_not_skipped_objects() {
        // 12 bytes, the angle, then the line's points from the page centre:
        // a vertical line 10 mm right of centre, a horizontal one 20 mm
        // below it.
        let guide = |pts: &[i32], angle: i32| {
            let mut a = vec![0u8; 12];
            a.extend_from_slice(&i32s(&[angle]));
            a.extend_from_slice(&i32s(pts));
            chunk(b"loda", &loda(OBJ_GUIDE, &[(ARG_GUIDE_LINE, a)]))
        };
        let far = 228_600_000;
        let v = list(
            b"obj ",
            &guide(&[100_000, -far, 100_000, far, 100_000, far], 90_000_000),
        );
        let h = list(
            b"obj ",
            &guide(&[-far, -200_000, far, -200_000, 0, -200_000], 0),
        );
        let body = [
            chunk(b"mcfg", &mcfg(9, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &[v, h].concat())),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDR9", &body), 9);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        use tracedraw_core::document::GuideLine;
        let page = &doc.pages[0];
        let (cx, cy) = (page.size.width / 2.0, page.size.height / 2.0);
        let lines: Vec<GuideLine> = page.guides.iter().map(|g| g.line).collect();
        assert_eq!(
            lines,
            vec![
                GuideLine::Vertical { x: cx + 10.0 },
                GuideLine::Horizontal { y: cy - 20.0 }
            ]
        );
    }

    /// Version 7 keeps the guidelines every page shows in the document's
    /// `guid` chunk (#1775: the four guidelines around the page of the
    /// reporter's version 7 file): a count, the count again, then a
    /// 40-byte record each as argument 16000. They were not read.
    #[test]
    fn version_7_guidelines_come_from_the_guid_chunk() {
        let far = 228_600_000;
        let record = |angle: i32, pts: &[i32]| {
            let mut a = vec![0u8; 12];
            a.extend_from_slice(&i32s(&[angle]));
            a.extend_from_slice(&i32s(pts));
            a
        };
        let mut guid = u32s(&[2, 2]);
        guid.extend(record(
            90_000_000,
            &[100_000, -far, 100_000, far, 100_000, far],
        ));
        guid.extend(record(0, &[-far, -200_000, far, -200_000, far, -200_000]));
        let body = |v: u16| {
            [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"guid", &guid),
                list(b"page", &list(b"layr", &[])),
                list(b"page", &list(b"layr", &[])),
            ]
            .concat()
        };
        let (doc, rep) = parse(&riff(b"CDR7", &body(7)), 7);
        use tracedraw_core::document::GuideLine;
        for page in &doc.pages {
            let (cx, cy) = (page.size.width / 2.0, page.size.height / 2.0);
            // The guidelines every page shows (#1928: the master page's).
            let lines: Vec<GuideLine> = doc
                .guides_on_page(page.id)
                .expect("a page of the drawing")
                .iter()
                .map(|g| g.line)
                .collect();
            assert_eq!(
                lines,
                vec![
                    GuideLine::Vertical { x: cx + 10.0 },
                    GuideLine::Horizontal { y: cy - 20.0 }
                ],
                "{:?}",
                rep.warnings
            );
        }
        // A short chunk gives what it holds and no more.
        let mut short = guid.clone();
        short.truncate(8 + 40 + 10);
        let body = [
            chunk(b"mcfg", &mcfg(7, 2_540_000, 2_540_000)),
            chunk(b"guid", &short),
            list(b"page", &list(b"layr", &[])),
        ]
        .concat();
        let (doc, _) = parse(&riff(b"CDR7", &body), 7);
        assert_eq!(
            doc.guides_on_page(doc.pages[0].id)
                .expect("the drawing's page")
                .len(),
            1
        );
    }

    #[test]
    fn embedded_packages_keep_their_place_as_a_box() {
        // #3083: a wrapped file (Object Packager) with no picture.
        let mut coords = i32s(&[200_000, 100_000]);
        coords.extend_from_slice(&i32s(&[-100_000, 50_000, 100_000, -50_000]));
        let name: Vec<u8> = "Embedding 3"
            .encode_utf16()
            .chain([0])
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_EMBEDDED, &[(ARG_NAME, name), (ARG_COORDS, coords)]),
            ),
        );
        let ole = crate::ole::tests::compound_named(
            "\u{1}Ole10Native",
            &crate::ole::tests::package_with("New.crv3d", b"the file itself"),
        );
        let body = [
            chunk(b"mcfg", &mcfg(12, 2_540_000, 2_540_000)),
            chunk(b"ole2", &ole),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let ShapeKind::Group { children } = &first_shape(&doc).kind else {
            panic!("{:?}", first_shape(&doc).kind);
        };
        let ShapeKind::Rect { rect, .. } = &children[0].kind else {
            panic!("{:?}", children[0].kind);
        };
        assert!((rect.width() - 20.0).abs() < 1e-9 && (rect.height() - 10.0).abs() < 1e-9);
        assert_eq!(children[0].name.as_deref(), Some("New.crv3d"));
        assert!(rep.warnings.iter().any(|w| w.contains("New.crv3d")));
        // #4491: the file is kept with the object, to open with its own
        // program.
        let f = doc.metadata.embedded_file(first_shape(&doc).id).expect("kept");
        assert_eq!(f.name, "New.crv3d");
        assert_eq!(&f.data[..], b"the file itself");
    }

    #[test]
    fn an_embedded_drawing_shows_its_objects_at_their_own_size() {
        // #3600: a .tdraw wrapped as a package, in a 20 by 10 mm object
        // around the page centre.
        let mut inner = tracedraw_core::Document::new("inner", Size::new(100.0, 50.0));
        let id = inner.ids_mut().shape();
        inner.pages[0].layers[0].shapes.push(Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 40.0, 30.0),
                radius: 0.0,
                corners: None,
            },
        ));
        let file = inner.to_json().expect("json");
        let mut coords = i32s(&[200_000, 100_000]);
        coords.extend_from_slice(&i32s(&[-100_000, 50_000, 100_000, -50_000]));
        let name: Vec<u8> = "Embedding 3"
            .encode_utf16()
            .chain([0])
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let obj = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_EMBEDDED, &[(ARG_NAME, name), (ARG_COORDS, coords)]),
            ),
        );
        let ole = crate::ole::tests::compound_named(
            "\u{1}Ole10Native",
            &crate::ole::tests::package_with("Inner.tdraw", file.as_bytes()),
        );
        let body = [
            chunk(b"mcfg", &mcfg(12, 2_540_000, 2_540_000)),
            chunk(b"ole2", &ole),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        let group = first_shape(&doc);
        let ShapeKind::Group { children } = &group.kind else {
            panic!("{:?}", group.kind);
        };
        assert!(matches!(children[0].kind, ShapeKind::Rect { .. }));
        let b = group.bounds();
        assert!(
            (b.width() - 30.0).abs() < 1e-6 && (b.height() - 20.0).abs() < 1e-6,
            "{b:?}"
        );
        assert!(
            (b.center().x - 127.0).abs() < 1e-6 && (b.center().y - 127.0).abs() < 1e-6,
            "{b:?}"
        );
        assert!(!rep.warnings.iter().any(|w| w.contains("Inner.tdraw")));
    }

    #[test]
    fn embedded_pictures_show_in_their_objects_rectangle() {
        // Size, then two corners: 20 by 10 mm around the page centre.
        let obj = |storage: &str| {
            let mut coords = i32s(&[200_000, 100_000]);
            coords.extend_from_slice(&i32s(&[-100_000, 50_000, 100_000, -50_000]));
            let name: Vec<u8> = storage
                .encode_utf16()
                .chain([0])
                .flat_map(|u| u.to_le_bytes())
                .collect();
            list(
                b"obj ",
                &chunk(
                    b"loda",
                    &loda(OBJ_EMBEDDED, &[(ARG_NAME, name), (ARG_COORDS, coords)]),
                ),
            )
        };
        let body = [
            chunk(b"mcfg", &mcfg(12, 2_540_000, 2_540_000)),
            chunk(b"ole2", &crate::ole::tests::compound_with_picture()),
            list(
                b"page",
                &list(b"layr", &[obj("Embedding 3"), obj("Embedding 9")].concat()),
            ),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        match &first_shape(&doc).kind {
            ShapeKind::Bitmap {
                rect,
                width_px,
                height_px,
                ..
            } => {
                assert_eq!((*width_px, *height_px), (2, 2));
                assert!((rect.width() - 20.0).abs() < 1e-9 && (rect.height() - 10.0).abs() < 1e-9);
            }
            other => panic!("{other:?}"),
        }
        // A storage the file does not hold: skipped, named in a warning.
        assert!(rep.warnings.iter().any(|w| w.contains("Embedding 9")));
        // Without a storage name (version 21 keeps such objects apart):
        // skipped with its own warning, not as an unknown type.
        let bare = list(
            b"obj ",
            &chunk(
                b"loda",
                &loda(OBJ_EMBEDDED, &[(ARG_COORDS, i32s(&[1, 1, 0, 0, 1, 1]))]),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(12, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &bare)),
        ]
        .concat();
        let (_, rep) = parse(&riff(b"CDRC", &body), 12);
        assert!(rep.warnings.iter().any(|w| w.contains("not shown")));
        assert!(!rep.warnings.iter().any(|w| w.contains("0x0a")));
    }

    #[test]
    fn embedded_metafile_pictures_are_drawn_over_their_objects_rectangle() {
        // A player drawing every metafile as a 10 by 5 frame filled by
        // one rectangle (the import crate's player is registered by the
        // app).
        tracedraw_core::document::metafile::set(|_, ids| {
            let path = Rect::new(0.0, 0.0, 10.0, 5.0).to_path(0.1);
            let mut bar = Shape::new(ids.shape(), ShapeKind::Path { path, closed: true });
            bar.fill = Fill::Solid(tracedraw_core::Color::BLACK);
            let mut outline = Stroke::hairline(tracedraw_core::Color::BLACK);
            outline.width = 1.0;
            bar.stroke = Some(outline);
            Some((vec![bar], Size::new(10.0, 5.0)))
        });
        let mut stream = crate::ole::tests::presentation(&[1, 0, 9, 0, 0, 3]);
        stream.resize(4096, 0);
        let ole = crate::ole::tests::compound_named("\u{2}OlePres000", &stream);
        // A version 26 barcode (#1131): no name argument; its `olel`
        // names storage 3. 20 by 10 mm around the page centre.
        let mut coords = i32s(&[200_000, 100_000]);
        coords.extend_from_slice(&i32s(&[-100_000, 50_000, 100_000, -50_000]));
        let mut olel = vec![0, 1, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0];
        olel.extend_from_slice(&[0, 0, 1, 0, 0, 0]);
        let obj = list(
            b"obj ",
            &[
                chunk(b"loda", &loda(OBJ_EMBEDDED, &[(ARG_COORDS, coords)])),
                chunk(b"olel", &olel),
            ]
            .concat(),
        );
        let body = [
            chunk(b"mcfg", &mcfg(12, 2_540_000, 2_540_000)),
            chunk(b"ole2", &ole),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRC", &body), 12);
        assert_eq!(rep.skipped_objects, 0, "{:?}", rep.warnings);
        let shape = first_shape(&doc);
        let ShapeKind::Group { children } = &shape.kind else {
            panic!("{:?}", shape.kind);
        };
        assert_eq!(children.len(), 1);
        assert!(matches!(shape.fill, Fill::None) && shape.stroke.is_none());
        assert_ne!(children[0].id, shape.id);
        let b = shape.transform.transform_rect_bbox(children[0].bounds());
        let c = 127.0;
        for (got, want) in [
            (b.x0, c - 10.0),
            (b.x1, c + 10.0),
            (b.y0, c - 5.0),
            (b.y1, c + 5.0),
        ] {
            assert!((got - want).abs() < 1e-6, "{b:?}");
        }
        // The outline grows with the picture, twice as big (#5941).
        let width = children[0].stroke.as_ref().map(|s| s.width);
        assert!(width.is_some_and(|w| (w - 2.0).abs() < 1e-9), "{width:?}");
    }

    /// A version 16+ `trfd` entry of `tag` 1740: the tag, the entry's
    /// length less 16, the entry type and its body.
    fn trfd_entry(ty: u16, body: &[u8]) -> Vec<u8> {
        let mut e = u32s(&[1740, (body.len() + 10 - 16) as u32]);
        e.extend_from_slice(&u16s(&[ty]));
        e.extend_from_slice(body);
        e
    }

    /// A matrix entry: 6 zero bytes, then a, c, e, b, d, f (offsets in
    /// file units).
    fn trfd_matrix(m: [f64; 6]) -> Vec<u8> {
        let mut b = vec![0u8; 6];
        b.extend_from_slice(&f64s(&m));
        trfd_entry(8, &b)
    }

    /// An envelope entry as version 27 files hold one: 8 unknown and 6
    /// zero bytes, the box (left, top, right, bottom in file units), the
    /// corner point indexes, a running number, 0, the outline's point
    /// count, three more numbers and 8 zero bytes.
    fn trfd_envelope(bx: [i32; 4], corners: [u32; 4], count: u32) -> Vec<u8> {
        let mut b = vec![0x23, 0x02, 0x50, 0x01, 0x5f, 0x00, 0x02, 0x00];
        b.extend_from_slice(&[0; 6]);
        b.extend_from_slice(&i32s(&bx));
        b.extend_from_slice(&u32s(&corners));
        b.extend_from_slice(&u32s(&[4, 0, count, 23, 24, 25, 0, 0]));
        trfd_entry(1, &b)
    }

    /// A version 16+ `trfd` of the given entries: length, count, the
    /// offsets table at 16 (after 0xffff), the entries.
    fn trfd_v16(entries: &[Vec<u8>]) -> Vec<u8> {
        let head = 16 + 4 * (entries.len() + 1);
        let mut offsets = Vec::new();
        let mut at = head;
        for e in entries {
            offsets.push(at as u32);
            at += e.len();
        }
        offsets.push(at as u32);
        let mut out = u32s(&[at as u32, entries.len() as u32, 16, 0xffff]);
        out.extend_from_slice(&u32s(&offsets));
        for e in entries {
            out.extend_from_slice(e);
        }
        out
    }

    /// An `envd` record: the header (length, 2, the offsets table at 60,
    /// the types table at 72), the outline's point count at 16, the node
    /// types from byte 80, then the points.
    fn envd(points: &[(i32, i32)], types: &[u8]) -> Vec<u8> {
        let types_at = 80u32;
        let points_at = types_at + types.len() as u32;
        let len = points_at + 8 * points.len() as u32;
        let mut out = u32s(&[len, 2, 60, 72, points.len() as u32]);
        out.resize(60, 0);
        out.extend_from_slice(&u32s(&[types_at, points_at, len, 30, 40]));
        out.extend_from_slice(types);
        for (x, y) in points {
            out.extend_from_slice(&i32s(&[*x, *y]));
        }
        out
    }

    /// A version 27 file of one 10 mm square curve from the page centre
    /// (fill `fill` when given), whose `trfl` holds `trfd` and `envds`, in
    /// a group when `grouped` (the group's `lgob` holding them instead).
    fn envelope_file(trfd: Vec<u8>, envds: &[Vec<u8>], grouped: bool) -> (Document, ParseReport) {
        envelope_file_of(27, trfd, envds, grouped)
    }

    /// [`envelope_file`] in version `v`.
    fn envelope_file_of(
        v: u16,
        trfd: Vec<u8>,
        envds: &[Vec<u8>],
        grouped: bool,
    ) -> (Document, ParseReport) {
        let mut coords = u32s(&[5]);
        coords.extend_from_slice(&i32s(&[
            0, 0, 0, 100_000, 100_000, 100_000, 100_000, 0, 0, 0,
        ]));
        coords.extend_from_slice(&[0x0c, 0x44, 0x44, 0x44, 0x48]);
        let trfl = |t: Vec<u8>| {
            let mut b = chunk(b"trfd", &t);
            for e in envds {
                b.extend_from_slice(&chunk(b"envd", e));
            }
            list(b"trfl", &b)
        };
        let identity = trfd_v16(&[trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0])]);
        let (own, group) = if grouped {
            (identity, Some(trfd))
        } else {
            (trfd, None)
        };
        let obj = list(
            b"obj ",
            &list(
                b"lgob",
                &[
                    chunk(b"loda", &loda(OBJ_CURVE, &[(ARG_COORDS, coords)])),
                    if grouped {
                        list(b"trfl", &chunk(b"trfd", &own))
                    } else {
                        trfl(own)
                    },
                ]
                .concat(),
            ),
        );
        let layer = match group {
            Some(t) => list(
                b"grp ",
                &[
                    list(b"lgob", &[chunk(b"loda", &loda(7, &[])), trfl(t)].concat()),
                    obj.clone(),
                    obj,
                ]
                .concat(),
            ),
            None => obj,
        };
        let body = [
            chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &layer)),
        ]
        .concat();
        let tag = [b'C', b'D', b'R', b'A' + (v - 10) as u8];
        parse(&riff(&tag, &body), v)
    }

    /// The outline of an envelope over the box (0, 0)-(20, 10) mm whose
    /// top-right corner is raised to 20 mm, as files hold it: clockwise
    /// from the bottom-left corner, the top side a curve with its handles
    /// on the line, the rest straight.
    fn raised_envelope() -> Vec<u8> {
        envd(
            &[
                (0, 0),
                (0, 100_000),
                (66_667, 133_333),
                (133_333, 166_667),
                (200_000, 200_000),
                (200_000, 0),
                (0, 0),
            ],
            &[0x0c, 0x44, 0xc0, 0xc0, 0x84, 0x44, 0x48],
        )
    }

    /// Version 16+ envelopes (#1668): the `trfd` holds the matrices
    /// before the envelope, the envelope (entry type 1: the box it maps
    /// from and its corners among the points of the `envd` chunk after
    /// the `trfd`) and the matrices after it. Seen in a version 27 file
    /// whose "2.0" is enveloped: the objects' outlines are stored as
    /// drawn before the envelope, and read with the matrices only they
    /// came out straight and out of place.
    /// An extrusion entry as the version 27 file of #5999 holds one:
    /// 6 zero bytes, then the record marked 1300 (its length less 8,
    /// 291): three rows of 16.16 values with 1 on the diagonal, the
    /// vanishing point at 68, 5080000 at 76, the far face's size in
    /// percent at 80 and the colour of the faces at 89.
    fn trfd_extrusion(vanishing: (i32, i32), size: u16, marker: u32, shade: bool) -> Vec<u8> {
        let mut r = u32s(&[marker, 291]);
        for row in 0..3 {
            let mut cells = [0u32; 5];
            cells[row] = 0x1_0000;
            r.extend_from_slice(&u32s(&cells));
        }
        r.extend_from_slice(&i32s(&[vanishing.0, vanishing.1, 5_080_000]));
        r.extend_from_slice(&u16s(&[size]));
        r.extend_from_slice(&[4, 100, 4, 100, 4, 100, 100]);
        r.push(1);
        r.extend_from_slice(&u32s(&[12]));
        r.extend_from_slice(&[2, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 100]);
        r.resize(299, 0);
        if shade {
            // As #6067's file: magenta-violet shaded to black, flags 0x85.
            for (at, model, ink) in [(132, 3, [0x33, 0xcc, 0, 0x33]), (175, 2, [0, 0, 0, 100])] {
                r[at] = 1;
                r[at + 1..at + 5].copy_from_slice(&12u32.to_le_bytes());
                r[at + 5..at + 13].copy_from_slice(&[model, 0, 5, 0, 0, 0, 0, 0]);
                r[at + 13..at + 17].copy_from_slice(&ink);
            }
            r[218] = 0x85;
        }
        let mut b = vec![0u8; 6];
        b.extend_from_slice(&r);
        trfd_entry(4, &b)
    }

    /// An extrusion (#5999) is read from its `trfd` entry, whose faces the
    /// file does not keep: TraceDraw's live extrusion towards the
    /// vanishing point (in the space the matrices before the entry make,
    /// taken on through those after it), the far face at 80 % a fifth of
    /// the way there, the faces in the entry's colour. Before, the entry
    /// was passed over and the object opened flat.
    #[test]
    fn an_extrusion_entry_becomes_a_live_extrusion() {
        let entry = trfd_v16(&[
            trfd_matrix([1.0, 0.0, 200_000.0, 0.0, 1.0, 0.0]),
            trfd_extrusion((500_000, -300_000), 80, 1300, false),
            trfd_matrix([1.0, 0.0, 100_000.0, 0.0, 1.0, 0.0]),
        ]);
        let (doc, rep) = envelope_file(entry, &[], false);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = &doc.pages[0].layers[0].shapes[0];
        let [tracedraw_core::live::Effect::Extrude {
            vanishing: Some(v),
            amount,
            kind,
            on_object,
            solid,
            ..
        }] = s.effects.as_slice()
        else {
            panic!("{:?}", s.effects);
        };
        assert!((amount - 0.2).abs() < 1e-9, "{amount}");
        assert_eq!(*kind, Some(tracedraw_core::extrude::ExtrudeKind::SmallBack));
        assert!(*on_object);
        assert_eq!(*solid, Some(Color::cmyk_pct(0.0, 0.0, 0.0, 100.0)));
        // The page centre (127 mm), the point, then the move after it.
        let on_page = s.transform * *v;
        assert!((on_page - Point::new(187.0, 97.0)).hypot() < 1e-6, "{on_page:?}");
        // The square, moved 30 mm in all, keeps its place; its far face
        // lies a fifth of the way to the point.
        let b = s.visual_bounds();
        assert!((b.x0 - 157.0).abs() < 1e-6 && (b.y1 - 137.0).abs() < 1e-6, "{b:?}");
        assert!((b.x1 - 171.0).abs() < 1e-6 && (b.y0 - 121.0).abs() < 1e-6, "{b:?}");
        // A record laid out otherwise is not read, and says so.
        let entry = trfd_v16(&[trfd_extrusion((0, 0), 80, 1301, false)]);
        let (doc, rep) = envelope_file(entry, &[], false);
        assert!(doc.pages[0].layers[0].shapes[0].effects.is_empty());
        assert!(
            rep.warnings.iter().any(|w| w.contains("extrusion could not be read")),
            "{:?}",
            rep.warnings
        );
    }

    /// An extrusion whose faces are shaded (#6067): flags 0x85 after the
    /// third colour, the faces shaded from the second colour (at the
    /// object) to the third (black) instead of the first one solid.
    #[test]
    fn a_shaded_extrusion_entry_shades_its_faces() {
        let entry = trfd_v16(&[trfd_extrusion((500_000, -300_000), 80, 1300, true)]);
        let (doc, rep) = envelope_file(entry, &[], false);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = &doc.pages[0].layers[0].shapes[0];
        let [tracedraw_core::live::Effect::Extrude {
            solid,
            shade_from,
            shade_to,
            ..
        }] = s.effects.as_slice()
        else {
            panic!("{:?}", s.effects);
        };
        assert_eq!(*solid, None);
        assert_eq!(*shade_from, Some(Color::cmyk_pct(20.0, 80.0, 0.0, 20.0)));
        assert_eq!(*shade_to, Some(Color::cmyk_pct(0.0, 0.0, 0.0, 100.0)));
    }

    #[test]
    fn version_16_envelopes_bend_objects_between_their_matrices() {
        // Stretched to 20 x 10 mm, bent so the right side rises to 20 mm,
        // then moved 5 mm up.
        let t = trfd_v16(&[
            trfd_matrix([2.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            trfd_envelope([0, 100_000, 200_000, 0], [0, 1, 4, 5], 7),
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 50_000.0]),
        ]);
        let (doc, rep) = envelope_file(t.clone(), &[raised_envelope()], false);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = first_shape(&doc);
        assert!(
            matches!(s.kind, ShapeKind::Path { closed: true, .. }),
            "{:?}",
            s.kind
        );
        let b = s.page_path().bounding_box();
        let c = 127.0;
        for (got, want) in [
            (b.x0, c),
            (b.x1, c + 20.0),
            (b.y0, c + 5.0),
            (b.y1, c + 25.0),
        ] {
            assert!((got - want).abs() < 0.05, "{b:?}");
        }
        // The top edge rises along the frame's top side: halfway along,
        // it is at 15 mm (+5).
        let p = s.page_path();
        let top_mid = (0..=200)
            .map(|k| Point::new(c + 10.0, c + 5.0 + k as f64 * 0.1))
            .filter(|q| p.winding(*q) != 0)
            .map(|q| q.y)
            .fold(f64::MIN, f64::max);
        assert!((top_mid - (c + 20.0)).abs() < 0.2, "{top_mid}");

        // Without its outline record the envelope is left out, with a
        // warning, and the matrices still apply.
        let (doc, rep) = envelope_file(t, &[], false);
        assert!(
            rep.warnings.iter().any(|w| w.contains("envelope")),
            "{:?}",
            rep.warnings
        );
        let b = first_shape(&doc).page_path().bounding_box();
        assert!(
            (b.height() - 10.0).abs() < 1e-6 && (b.y0 - (c + 5.0)).abs() < 1e-6,
            "{b:?}"
        );
    }

    /// #3222: a version 15 file holds its envelopes as version 16 does
    /// (the dance pads and panels of the reporter's 19-page file, drawn
    /// flat and out of place before): on an object and on a group.
    #[test]
    fn version_15_envelopes_bend_objects_and_groups() {
        let c = 127.0;
        // An object: stretched, bent so its right side rises to 20 mm,
        // then moved 5 mm up.
        let t = trfd_v16(&[
            trfd_matrix([2.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            trfd_envelope([0, 100_000, 200_000, 0], [0, 1, 4, 5], 7),
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 50_000.0]),
        ]);
        let (doc, rep) = envelope_file_of(15, t, &[raised_envelope()], false);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let b = first_shape(&doc).page_path().bounding_box();
        for (got, want) in [
            (b.x0, c),
            (b.x1, c + 20.0),
            (b.y0, c + 5.0),
            (b.y1, c + 25.0),
        ] {
            assert!((got - want).abs() < 0.05, "{b:?}");
        }
        // A group: the matrix before the envelope is already in its
        // objects; the envelope and the move after it are the group's.
        let t = trfd_v16(&[
            trfd_matrix([3.0, 0.0, 0.0, 0.0, 3.0, 0.0]),
            trfd_envelope([0, 100_000, 100_000, 0], [0, 1, 4, 5], 7),
            trfd_matrix([1.0, 0.0, 100_000.0, 0.0, 1.0, 0.0]),
        ]);
        let env = envd(
            &[
                (0, 0),
                (0, 100_000),
                (33_333, 133_333),
                (66_667, 166_667),
                (100_000, 200_000),
                (100_000, 0),
                (0, 0),
            ],
            &[0x0c, 0x44, 0xc0, 0xc0, 0x84, 0x44, 0x48],
        );
        let (doc, rep) = envelope_file_of(15, t, &[env], true);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let ShapeKind::Group { children } = &s.kind else {
            panic!("{:?}", s.kind);
        };
        for child in children {
            let b = s
                .transform
                .transform_rect_bbox(child.page_path().bounding_box());
            for (got, want) in [
                (b.x0, c + 10.0),
                (b.x1, c + 20.0),
                (b.y0, c),
                (b.y1, c + 20.0),
            ] {
                assert!((got - want).abs() < 0.05, "{b:?}");
            }
        }
    }

    /// #6524: a version 15 object with an envelope bakes its pre-envelope
    /// matrices into the bent outline while keeping only the post-envelope
    /// matrix in `shape.transform`; argument 12010 (`ARG_FILL_AXIS`) holds
    /// points in the pre-`trfd` space, so they must go through all
    /// matrices (`fill_axes`) rather than `shape.transform` alone.
    #[test]
    fn version_15_envelope_places_linear_fill_axis_through_all_matrices() {
        let mut coords = u32s(&[5]);
        coords.extend_from_slice(&i32s(&[
            0, 0, 0, 100_000, 100_000, 100_000, 100_000, 0, 0, 0,
        ]));
        coords.extend_from_slice(&[0x0c, 0x44, 0x44, 0x44, 0x48]);
        let mut axis = u32s(&[190]);
        axis.extend_from_slice(&u16s(&[1, 0x1b0a]));
        axis.extend_from_slice(&i32s(&[50_000, 0, 50_000, 50_000]));
        let mut g = vec![0u8; 8];
        g.push(1);
        g.extend_from_slice(&[0; 17]);
        g.extend_from_slice(&i16s(&[45]));
        g.extend_from_slice(&i32s(&[90_000_000]));
        g.extend_from_slice(&i32s(&[0, 0]));
        g.extend_from_slice(&[0; 2]);
        g.extend_from_slice(&u32s(&[0x0001_0000]));
        g.extend_from_slice(&[50, 0]);
        g.extend_from_slice(&u32s(&[2]));
        g.extend_from_slice(&[0; 3]);
        for (c, pos) in [((254, 183, 0), 0u32), ((255, 255, 255), 100)] {
            g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
            g.extend_from_slice(&[0; 26]);
            g.extend_from_slice(&u32s(&[pos]));
            g.extend_from_slice(&[0; 3]);
        }
        let mut fild = u32s(&[1, 1300, (g.len() + 2) as u32]);
        fild.extend_from_slice(&u16s(&[2]));
        fild.extend_from_slice(&g);
        // Pre-envelope matrix moves the 10 x 10 mm square down by 25 mm
        // (`chain.before` = translate(0, -25 mm)); the envelope maps
        // [0..10, -25..-15] onto [0..20, -25..-5], and the matrix after
        // shifts up by 5 mm so the warped box sits at y = [c - 20 .. c].
        // Without `fill_axes`, `shape.transform` omits `chain.before` and
        // places the axis 25 mm too high at y = [c + 5 .. c + 10].
        let t = trfd_v16(&[
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, -250_000.0]),
            trfd_envelope([0, -150_000, 100_000, -250_000], [0, 1, 4, 5], 7),
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 50_000.0]),
        ]);
        let env = envd(
            &[
                (0, -250_000),
                (0, -150_000),
                (66_667, -116_667),
                (133_333, -83_333),
                (200_000, -50_000),
                (200_000, -250_000),
                (0, -250_000),
            ],
            &[0x0c, 0x44, 0xc0, 0xc0, 0x84, 0x44, 0x48],
        );
        let obj = list(
            b"obj ",
            &list(
                b"lgob",
                &[
                    chunk(
                        b"loda",
                        &loda(
                            OBJ_CURVE,
                            &[
                                (ARG_COORDS, coords),
                                (ARG_FILL, u32s(&[1])),
                                (ARG_FILL_AXIS, axis),
                            ],
                        ),
                    ),
                    list(b"trfl", &[chunk(b"trfd", &t), chunk(b"envd", &env)].concat()),
                ]
                .concat(),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(15, 2_540_000, 2_540_000)),
            chunk(b"fild", &fild),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        let (doc, rep) = parse(&riff(b"CDRF", &body), 15);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let Fill::Fountain(f) = &s.fill else {
            panic!("expected fountain");
        };
        let h = f.handles.expect("axis placed");
        let pb = s.page_path().bounding_box();
        let p_start = Fountain::rel_to_page(pb, h.start);
        let p_end = Fountain::rel_to_page(pb, h.end);
        let c = 127.0;
        // Pre-`trfd` points (5, 0) and (5, 5) mm shifted by (0, -25 + 5) = -20 mm.
        assert!(
            (p_start.x - (c + 5.0)).abs() < 1e-4 && (p_start.y - (c - 20.0)).abs() < 1e-4,
            "start landed at {p_start:?} (page box {pb:?})"
        );
        assert!(
            (p_end.x - (c + 5.0)).abs() < 1e-4 && (p_end.y - (c - 15.0)).abs() < 1e-4,
            "end landed at {p_end:?} (page box {pb:?})"
        );
    }

    /// A distortion entry (version 16+, type 0x10) as the version 27
    /// files of #1715 hold one: 6 zero bytes, the kind, the centre (file
    /// units), the option bits, two values, the seed and 36 zero bytes.
    fn trfd_distortion(kind: u16, center: (i32, i32), flags: u32, values: (i32, i32)) -> Vec<u8> {
        let mut b = vec![0u8; 6];
        b.extend_from_slice(&u16s(&[kind]));
        b.extend_from_slice(&i32s(&[center.0, center.1]));
        b.extend_from_slice(&u32s(&[flags]));
        b.extend_from_slice(&i32s(&[values.0, values.1]));
        b.extend_from_slice(&u32s(&[0x6aea_07df]));
        b.extend_from_slice(&[0; 36]);
        trfd_entry(16, &b)
    }

    /// A version 27 file of one straight line of `length` file units from
    /// the page centre to the right (the control object of the Zipper
    /// files of #1715), with `trfd`.
    fn line_file(length: i32, trfd: Vec<u8>) -> (Document, ParseReport) {
        let mut coords = u32s(&[2]);
        coords.extend_from_slice(&i32s(&[0, 0, length, 0]));
        coords.extend_from_slice(&[0x04, 0x44]);
        let obj = list(
            b"obj ",
            &list(
                b"lgob",
                &[
                    chunk(b"loda", &loda(OBJ_CURVE, &[(ARG_COORDS, coords)])),
                    list(b"trfl", &chunk(b"trfd", &trfd)),
                ]
                .concat(),
            ),
        );
        let body = [
            chunk(b"mcfg", &mcfg(27, 2_540_000, 2_540_000)),
            list(b"page", &list(b"layr", &obj)),
        ]
        .concat();
        parse(&riff(b"CDRR", &body), 27)
    }

    /// The outline a shape's live effects draw, on the page.
    fn drawn_page_path(s: &Shape) -> BezPath {
        let ev = tracedraw_core::live::evaluate(s);
        ev.main.page_path()
    }

    /// Version 16+ Zipper distortions (#1715): "Zipper Traning Data 20"
    /// of #1736, a 133.39 mm line moved by the matrix before the entry,
    /// a Zipper (kind 2) of amplitude 41 and frequency 15 about a centre
    /// near its left end and 1.86 mm under it, then stretched 2.04 times
    /// upwards by the matrix after it. It opened as a straight line; it
    /// opens as the line with a live Zipper whose outline has the file's
    /// box (x -78.00 to 59.12, y 27.25 to 54.39 mm from the page centre)
    /// and 17 points: the teeth reach 41 / 800 of the line's length to
    /// either side, the tips (the first point among them) moved by a
    /// fifth of the way from the line's middle to the centre.
    #[test]
    fn version_16_zipper_distortions_open_live() {
        use tracedraw_core::{effects::Distort, live::Effect};
        let t = trfd_v16(&[
            trfd_matrix([1.0, 0.0, -659_298.0, 0.0, 1.0, 313_103.0]),
            trfd_distortion(2, (-595_628, 294_550), 0, (41, 15)),
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 2.04072, -226_944.0]),
        ]);
        let (doc, rep) = line_file(1_333_870, t);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let Some(Effect::Distort(Distort::Zipper {
            amplitude,
            frequency,
            center: Some(center),
            smooth,
            shifted_tips,
            ..
        })) = s.effects.first().cloned()
        else {
            panic!("no Zipper: {:?}", s.effects);
        };
        assert!(
            (amplitude - 41.0 / 100.0 * 133.387 / 8.0).abs() < 1e-3,
            "{amplitude}"
        );
        assert_eq!(frequency, 15);
        assert!(shifted_tips && !smooth);
        // The centre in the line's own space (the matrix before the
        // entry only moves it).
        let local = s.local_path().bounding_box();
        assert!(
            (center.x - (local.x0 + 6.3670)).abs() < 1e-3,
            "{center:?} {local:?}"
        );
        assert!(
            (center.y - (local.y0 - 1.8553)).abs() < 1e-3,
            "{center:?} {local:?}"
        );
        let drawn = drawn_page_path(s);
        assert_eq!(
            drawn
                .elements()
                .iter()
                .filter(|e| !matches!(e, tracedraw_core::geometry::PathEl::ClosePath))
                .count(),
            17
        );
        let b = drawn.bounding_box();
        let c = 127.0;
        for (got, want) in [
            (b.x0, c - 78.00),
            (b.x1, c + 59.12),
            (b.y0, c + 27.25),
            (b.y1, c + 54.39),
        ] {
            assert!((got - want).abs() < 0.02, "{b:?}");
        }
        // Saved again by TraceDraw (drawn as curves, the package's own
        // member keeping the object), it opens with the same live Zipper.
        let bytes = crate::write::document_to_cdr_version(&doc, 27);
        let (back, _) = crate::open_bytes(&bytes, "back").expect("reads back");
        let again = first_shape(&back);
        match again.effects.first() {
            Some(Effect::Distort(Distort::Zipper {
                amplitude: a2,
                frequency: 15,
                center: Some(c2),
                shifted_tips: true,
                ..
            })) => {
                assert!((a2 - amplitude).abs() < 1e-9 && (*c2 - center).hypot() < 1e-6);
            }
            e => panic!("{e:?}"),
        }
        let b2 = drawn_page_path(again).bounding_box();
        assert!(
            (b2.x0 - b.x0).abs() < 0.01 && (b2.y1 - b.y1).abs() < 0.01,
            "{b2:?}"
        );
        // The Smooth bit.
        let t = trfd_v16(&[trfd_distortion(2, (0, 10_000), 1, (82, 20))]);
        let (doc, _) = line_file(1_184_155, t);
        assert!(matches!(
            first_shape(&doc).effects.first(),
            Some(Effect::Distort(Distort::Zipper {
                smooth: true,
                frequency: 20,
                ..
            }))
        ));
    }

    /// Version 16+ Twister distortions (#1715): kind 3, the angle in
    /// degrees, the centre where the matrices before the entry put it
    /// ("Distord Twister" of #1674: the square's middle, -74 to -1001
    /// degrees). Moved only, the object keeps its kind and the centre is
    /// taken back into its own space; stretched, it becomes its outline
    /// through the stretch and the centre stays. Another kind (no file
    /// seen) is left out with a warning.
    #[test]
    fn version_16_twister_distortions_open_live() {
        use tracedraw_core::{effects::Distort, live::Effect};
        let twister = |s: &Shape| match s.effects.first() {
            Some(Effect::Distort(Distort::Twister {
                angle_deg,
                center: Some(c),
            })) => (*angle_deg, *c),
            e => panic!("no Twister: {e:?}"),
        };
        let t = trfd_v16(&[
            trfd_matrix([1.0, 0.0, 20_000.0, 0.0, 1.0, 0.0]),
            trfd_distortion(3, (70_000, 50_000), 0, (-214, 0)),
        ]);
        let (doc, rep) = envelope_file(t, &[], false);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let (angle, c) = twister(s);
        assert_eq!(angle, -214.0);
        assert!((c - Point::new(5.0, 5.0)).hypot() < 1e-9, "{c:?}");
        // The square swirls about its middle (129 to 139, 127 to 137 mm
        // on the page), which stays.
        let drawn = drawn_page_path(s);
        let b = drawn.bounding_box();
        assert!(
            (b.center() - Point::new(134.0, 132.0)).hypot() < 1e-6,
            "{b:?}"
        );
        assert!(drawn != s.page_path());

        let t = trfd_v16(&[
            trfd_matrix([2.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            trfd_distortion(3, (100_000, 50_000), 0, (-74, 0)),
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 50_000.0]),
        ]);
        let (doc, rep) = envelope_file(t, &[], false);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let (angle, c) = twister(s);
        assert_eq!(angle, -74.0);
        assert!((c - Point::new(10.0, 5.0)).hypot() < 1e-9, "{c:?}");
        let b = s.page_path().bounding_box();
        assert!(
            (b.width() - 20.0).abs() < 1e-6 && (b.y0 - 132.0).abs() < 1e-6,
            "{b:?}"
        );

        let t = trfd_v16(&[trfd_distortion(9, (50_000, 50_000), 0, (40, 0))]);
        let (doc, rep) = envelope_file(t, &[], false);
        assert!(first_shape(&doc).effects.is_empty());
        assert!(
            rep.warnings
                .iter()
                .any(|w| w.contains("distortion of kind 9")),
            "{:?}",
            rep.warnings
        );
    }

    /// Version 16+ Push and Pull distortions (#1824): kind 1, the amount
    /// in percent (-200 to 200, negative pulls) and 0. "Push and Pull 1"
    /// and "8" of #1824 are a 56.0022 mm square pulled by 118 and pushed
    /// by 200 about its middle; their boxes (the objects' `bbox`) are
    /// 1.5901 and 3.0000 times the square's side, centred on it. The
    /// outline TraceDraw's Push and Pull draws for this 10 mm square has
    /// boxes of 15.901 and 30.000 mm, the same shares.
    #[test]
    fn version_16_push_and_pull_distortions_open_live() {
        use tracedraw_core::{effects::Distort, live::Effect};
        for (amount, side) in [(-118, 15.901), (200, 30.0)] {
            let t = trfd_v16(&[trfd_distortion(1, (50_000, 50_000), 0, (amount, 0))]);
            let (doc, rep) = envelope_file(t, &[], false);
            assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
            let s = first_shape(&doc);
            match s.effects.first() {
                Some(Effect::Distort(Distort::PushPull {
                    amount: a,
                    center: Some(c),
                })) => {
                    assert_eq!(*a, f64::from(amount));
                    assert!((*c - Point::new(5.0, 5.0)).hypot() < 1e-9, "{c:?}");
                }
                e => panic!("no Push and Pull: {e:?}"),
            }
            let b = drawn_page_path(s).bounding_box();
            let middle = s.page_path().bounding_box().center();
            assert!((b.center() - middle).hypot() < 0.005, "{b:?}");
            assert!((b.width() - side).abs() < 0.005, "{amount}: {b:?}");
            assert!((b.height() - side).abs() < 0.005, "{amount}: {b:?}");
        }
        // Saved again by TraceDraw (drawn as curves, the package's own
        // member keeping the object), it opens with the same live effect.
        let t = trfd_v16(&[trfd_distortion(1, (50_000, 50_000), 0, (-118, 0))]);
        let (doc, _) = envelope_file(t, &[], false);
        let bytes = crate::write::document_to_cdr_version(&doc, 27);
        let (back, _) = crate::open_bytes(&bytes, "back").expect("reads back");
        assert!(matches!(
            first_shape(&back).effects.first(),
            Some(Effect::Distort(Distort::PushPull { amount, .. })) if *amount == -118.0
        ));
    }

    /// Stacked distortions (#1824): "Push and Pull 23" to "27" and "31"
    /// to "36" distort an object again over its distortion, two to five
    /// entries one after the other in its `trfd` (in "25" to "27" with a
    /// matrix between them). The earlier ones are baked into the outline
    /// in order, each about its own centre, and the last stays live, so
    /// the object draws all of them; it opened with the first alone.
    #[test]
    fn version_16_stacked_distortions_draw_them_all() {
        use tracedraw_core::distort::distort;
        use tracedraw_core::{effects::Distort, live::Effect};
        let pp = |amount: f64, x: f64, y: f64| Distort::PushPull {
            amount,
            center: Some(Point::new(x, y)),
        };
        let mut square = BezPath::new();
        square.move_to((0.0, 0.0));
        square.line_to((0.0, 10.0));
        square.line_to((10.0, 10.0));
        square.line_to((10.0, 0.0));
        square.close_path();
        for between in [false, true] {
            let mut entries = vec![
                trfd_matrix([1.0, 0.0, 20_000.0, 0.0, 1.0, -10_000.0]),
                trfd_distortion(1, (70_000, 0), 0, (-200, 0)),
            ];
            if between {
                entries.push(trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0]));
            }
            entries.push(trfd_distortion(1, (40_000, -30_000), 0, (94, 0)));
            entries.push(trfd_distortion(3, (60_000, -10_000), 0, (-90, 0)));
            let (doc, rep) = envelope_file(trfd_v16(&entries), &[], false);
            assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
            let s = first_shape(&doc);
            // The last one live, about its centre in file space.
            assert_eq!(s.effects.len(), 1, "{:?}", s.effects);
            match s.effects.first() {
                Some(Effect::Distort(Distort::Twister {
                    angle_deg,
                    center: Some(c),
                })) => {
                    assert_eq!(*angle_deg, -90.0);
                    assert!((*c - Point::new(6.0, -1.0)).hypot() < 1e-9, "{c:?}");
                }
                e => panic!("no live Twister: {e:?}"),
            }
            // The outline: the square moved by the matrix, pulled, pushed,
            // then twisted.
            let moved = Affine::translate((2.0, -1.0)) * square.clone();
            let want = distort(
                &distort(&distort(&moved, pp(-200.0, 7.0, 0.0)), pp(94.0, 4.0, -3.0)),
                Distort::Twister {
                    angle_deg: -90.0,
                    center: Some(Point::new(6.0, -1.0)),
                },
            );
            let size = doc.pages[0].size;
            let want = Affine::translate((size.width / 2.0, size.height / 2.0)) * want;
            let (got, want) = (drawn_page_path(s).bounding_box(), want.bounding_box());
            for (g, w) in [
                (got.x0, want.x0),
                (got.y0, want.y0),
                (got.x1, want.x1),
                (got.y1, want.y1),
            ] {
                assert!((g - w).abs() < 1e-6, "{got:?} {want:?}");
            }
        }
    }

    /// A group's envelope (#1668): the group's own `lgob` holds the
    /// `trfd` and `envd`; its objects already carry the matrices before
    /// the envelope (the file's dot of "2.0" sat 50 mm away from it
    /// without the matrix after), and are bent and then moved by the
    /// rest.
    #[test]
    fn version_16_group_envelopes_bend_their_objects() {
        let t = trfd_v16(&[
            // Already in the objects: not applied again.
            trfd_matrix([3.0, 0.0, 0.0, 0.0, 3.0, 0.0]),
            trfd_envelope([0, 100_000, 100_000, 0], [0, 1, 4, 5], 7),
            trfd_matrix([1.0, 0.0, 100_000.0, 0.0, 1.0, 0.0]),
        ]);
        let env = envd(
            &[
                (0, 0),
                (0, 100_000),
                (33_333, 133_333),
                (66_667, 166_667),
                (100_000, 200_000),
                (100_000, 0),
                (0, 0),
            ],
            &[0x0c, 0x44, 0xc0, 0xc0, 0x84, 0x44, 0x48],
        );
        let (doc, rep) = envelope_file(t, &[env], true);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let s = first_shape(&doc);
        let ShapeKind::Group { children } = &s.kind else {
            panic!("{:?}", s.kind);
        };
        let c = 127.0;
        for child in children {
            assert!(
                matches!(child.kind, ShapeKind::Path { .. }),
                "{:?}",
                child.kind
            );
            let b = s
                .transform
                .transform_rect_bbox(child.page_path().bounding_box());
            for (got, want) in [
                (b.x0, c + 10.0),
                (b.x1, c + 20.0),
                (b.y0, c),
                (b.y1, c + 20.0),
            ] {
                assert!((got - want).abs() < 0.05, "{b:?}");
            }
        }
    }

    /// A perspective entry as the version 22 file of #2691 holds one: 6
    /// zero bytes, 1, the box (left, top, right, bottom in file units),
    /// the corners it goes to (bottom-left, top-left, top-right,
    /// bottom-right, the first again), then 60 bytes not read.
    fn trfd_perspective(bx: [i32; 4], corners: [(i32, i32); 4]) -> Vec<u8> {
        let mut b = vec![0u8; 6];
        b.extend_from_slice(&u32s(&[1]));
        b.extend_from_slice(&i32s(&bx));
        for (x, y) in corners.iter().chain(std::iter::once(&corners[0])) {
            b.extend_from_slice(&i32s(&[*x, *y]));
        }
        b.extend_from_slice(&u32s(&[492, 68]));
        b.resize(b.len() + 52, 0);
        trfd_entry(2, &b)
    }

    /// Where the corners of a shape's live perspective land on the page.
    fn perspective_on_page(s: &Shape) -> [Point; 4] {
        let corners = s
            .effects
            .iter()
            .find_map(|e| match e {
                tracedraw_core::live::Effect::Perspective { corners } => Some(*corners),
                _ => None,
            })
            .expect("a live perspective");
        corners.map(|p| s.transform * p)
    }

    fn assert_near(got: [Point; 4], want: [(f64, f64); 4]) {
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g.x - w.0).abs() < 1e-6 && (g.y - w.1).abs() < 1e-6,
                "{got:?} against {want:?}"
            );
        }
    }

    /// Version 16+ perspectives (#2691): an entry of type 2 between the
    /// matrices takes its box onto four corners. A version 22 file whose
    /// shop sign is in perspective opened with the sign flat and its
    /// grouped parts out of place, the perspectives left out.
    #[test]
    fn version_16_perspectives_take_their_box_onto_their_corners() {
        // Stretched to 20 x 10 mm, the top-right corner raised to 20 mm,
        // then moved 5 mm up.
        let t = trfd_v16(&[
            trfd_matrix([2.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            trfd_perspective(
                [0, 100_000, 200_000, 0],
                [(0, 0), (0, 100_000), (200_000, 200_000), (200_000, 0)],
            ),
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 50_000.0]),
        ]);
        let (doc, rep) = envelope_file(t, &[], false);
        assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        // The page is 254 mm square, its centre the file's origin.
        let c = 127.0;
        assert_near(
            perspective_on_page(first_shape(&doc)),
            [
                (c, c + 5.0),
                (c + 20.0, c + 5.0),
                (c + 20.0, c + 25.0),
                (c, c + 15.0),
            ],
        );

        // Applied again over the first (the box of the second is where
        // the first left the object): both apply, in order.
        let t = trfd_v16(&[
            trfd_perspective(
                [0, 100_000, 100_000, 0],
                [(0, 0), (0, 100_000), (100_000, 100_000), (100_000, 0)],
            ),
            trfd_matrix([1.0, 0.0, 100_000.0, 0.0, 1.0, 0.0]),
            trfd_perspective(
                [100_000, 100_000, 200_000, 0],
                [
                    (100_000, 0),
                    (100_000, 100_000),
                    (200_000, 150_000),
                    (200_000, 0),
                ],
            ),
        ]);
        let (doc, _) = envelope_file(t, &[], false);
        assert_near(
            perspective_on_page(first_shape(&doc)),
            [
                (c + 10.0, c),
                (c + 20.0, c),
                (c + 20.0, c + 15.0),
                (c + 10.0, c + 10.0),
            ],
        );
    }

    /// A group in perspective (#2691): the group's own `trfd` holds the
    /// perspective and its objects only their own matrices; each object
    /// takes the group's perspective.
    #[test]
    fn version_16_group_perspectives_reach_their_objects() {
        let t = trfd_v16(&[
            trfd_perspective(
                [0, 100_000, 100_000, 0],
                [(0, 0), (0, 100_000), (100_000, 200_000), (100_000, 0)],
            ),
            trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 50_000.0]),
        ]);
        let (doc, rep) = envelope_file(t, &[], true);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        let ShapeKind::Group { children } = &first_shape(&doc).kind else {
            panic!("a group");
        };
        assert_eq!(children.len(), 2);
        let c = 127.0;
        for s in children {
            assert_near(
                perspective_on_page(s),
                [
                    (c, c + 5.0),
                    (c + 10.0, c + 5.0),
                    (c + 10.0, c + 25.0),
                    (c, c + 15.0),
                ],
            );
        }
    }

    /// Envelope records that do not hold together are left out without
    /// a panic: corners past the outline, too few points, a box with no
    /// area, a truncated record.
    #[test]
    fn broken_version_16_envelopes_are_left_out() {
        let good = raised_envelope();
        for (bx, corners, env) in [
            ([0, 100_000, 200_000, 0], [0, 1, 4, 50], good.clone()),
            ([0, 100_000, 0, 0], [0, 1, 4, 5], good.clone()),
            ([0, 100_000, 200_000, 0], [0, 1, 4, 5], good[..100].to_vec()),
            (
                [0, 100_000, 200_000, 0],
                [0, 1, 2, 3],
                envd(&[(0, 0), (0, 1), (0, 0)], &[0x0c, 0x44, 0x48]),
            ),
        ] {
            let t = trfd_v16(&[
                trfd_matrix([2.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
                trfd_envelope(bx, corners, 7),
            ]);
            let (doc, rep) = envelope_file(t, &[env], false);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            let b = first_shape(&doc).page_path().bounding_box();
            assert!((b.width() - 20.0).abs() < 1e-6, "{b:?}");
        }
        assert!(envelope_frame(&[], &[0, 1, 2, 3]).is_none());
        assert!(envelope_entry(&[0; 20], 0).is_none());
    }

    /// The tail of a version 16+ linear fill (#1668): the fill's centre
    /// and a matrix in units of the object's box from its centre; the
    /// fill runs along the matrix's x axis from the centre less half of
    /// it to the centre plus half of it, its bands square to the axis on
    /// the object. Seen in a version 27 file that carries a picture of
    /// itself: its letters are white down to their lower edge, where a
    /// fill whose tail puts the centre 0.21 of the box below the middle
    /// and the run over 0.16 of its height turns yellow; read from the
    /// angle and edge pad alone, the turn lay in the middle.
    #[test]
    fn version_16_linear_fills_are_placed_by_their_frame() {
        let fill = |tail: &[f64]| {
            let mut g = vec![0u8; 8];
            g.push(1);
            g.extend_from_slice(&[0; 17]);
            g.extend_from_slice(&i16s(&[45]));
            g.extend_from_slice(&i32s(&[90_000_000, 0, 0]));
            g.extend_from_slice(&[0; 2]);
            g.extend_from_slice(&u32s(&[0]));
            g.extend_from_slice(&[50, 0]);
            g.extend_from_slice(&u32s(&[2]));
            g.extend_from_slice(&[0; 3]);
            for (c, pos) in [((0, 0, 0), 0u32), ((255, 255, 255), 100)] {
                g.extend_from_slice(&color_bgr(c.0, c.1, c.2));
                g.extend_from_slice(&[0; 26]);
                g.extend_from_slice(&u32s(&[pos]));
                g.extend_from_slice(&[0; 3]);
            }
            g.extend_from_slice(&[0; 3]);
            g.extend_from_slice(&f64s(tail));
            let mut fild = u32s(&[1, 1300, (g.len() + 2) as u32]);
            fild.extend_from_slice(&u16s(&[2]));
            fild.extend_from_slice(&g);
            fild
        };
        // A 20 x 10 mm rectangle (a curve) from the page centre.
        let read = |fild: Vec<u8>| {
            let mut coords = u32s(&[5]);
            coords.extend_from_slice(&i32s(&[
                0, 0, 0, 100_000, 200_000, 100_000, 200_000, 0, 0, 0,
            ]));
            coords.extend_from_slice(&[0x0c, 0x44, 0x44, 0x44, 0x48]);
            let obj = list(
                b"obj ",
                &[
                    chunk(
                        b"loda",
                        &loda(OBJ_CURVE, &[(ARG_COORDS, coords), (ARG_FILL, u32s(&[1]))]),
                    ),
                    chunk(
                        b"trfd",
                        &trfd_v16(&[trfd_matrix([1.0, 0.0, 0.0, 0.0, 1.0, 0.0])]),
                    ),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(27, 2_540_000, 2_540_000)),
                chunk(b"fild", &fild),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRR", &body), 27);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            let s = first_shape(&doc).clone();
            let Fill::Fountain(f) = &s.fill else {
                panic!("{:?}", s.fill);
            };
            (f.clone(), s.page_path().bounding_box())
        };
        let c = 127.0;
        // Straight up from a quarter of the height below the middle, over
        // half of it: black at the bottom edge, white from the middle up.
        let (f, b) = read(fill(&[0.0, -0.25, 0.0, -0.5, 0.0, 0.5, 0.0, 0.0]));
        assert!(f.handles.is_some() && f.edge_pad == 0.0, "{f:?}");
        let t = |x: f64, y: f64| f.param_at(b, Point::new(c + x, c + y)).expect("a frame");
        assert!(t(10.0, 0.0).abs() < 1e-9, "{}", t(10.0, 0.0));
        assert!((t(10.0, 5.0) - 1.0).abs() < 1e-9, "{}", t(10.0, 5.0));
        assert!((t(3.0, 2.5) - 0.5).abs() < 1e-9, "{}", t(3.0, 2.5));
        assert!((f.angle - 90.0).abs() < 1e-9, "{}", f.angle);
        // Along the box's diagonal, (0.5, 0.5) in box units: on the
        // object the axis runs (10, 5) mm. The bands run along the
        // frame's other axis, (-0.5, 0.5) in box units, (-10, 5) mm on
        // the object, which is not square to the first on a box that is
        // not square (#1238).
        let (f, b) = read(fill(&[0.0, 0.0, 0.5, -0.5, 0.0, 0.5, 0.5, 0.0]));
        let t = |x: f64, y: f64| f.param_at(b, Point::new(c + x, c + y)).expect("a frame");
        assert!((t(10.0, 5.0) - 0.5).abs() < 1e-9);
        assert!((t(15.0, 7.5) - 1.0).abs() < 1e-9, "{}", t(15.0, 7.5));
        assert!((t(8.0, 6.0) - 0.5).abs() < 1e-9, "{}", t(8.0, 6.0));
        // #1238: a skewed fill. The same axis with the other one lying
        // along the box's width: the bands are level.
        let (f, b) = read(fill(&[0.0, 0.0, 0.5, -0.5, 0.0, 0.5, 0.0, 0.0]));
        let t = |x: f64, y: f64| f.param_at(b, Point::new(c + x, c + y)).expect("a frame");
        assert!((t(10.0, 5.0) - 0.5).abs() < 1e-9);
        assert!((t(2.0, 5.0) - 0.5).abs() < 1e-9, "{}", t(2.0, 5.0));
        assert!((t(15.0, 7.5) - 1.0).abs() < 1e-9, "{}", t(15.0, 7.5));
        // A second axis of no length, or not a number, falls back to
        // bands square to the first in box units.
        for bad in [0.0, f64::NAN, f64::INFINITY] {
            let (f, _) = read(fill(&[0.0, 0.0, 0.5, bad, 0.0, 0.5, bad, 0.0]));
            assert!(f.handles.is_some(), "{f:?}");
        }
        // A tail of four values, or an axis of no length, keeps the angle
        // and the edge pad.
        for tail in [
            &[0.25, -0.1, 0.5, 0.8][..],
            &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0][..],
        ] {
            let (f, _) = read(fill(tail));
            assert!(f.handles.is_none() && f.edge_pad > 0.0, "{f:?}");
        }
    }

    /// The 117-byte transparency record of a version 16+ object, as
    /// versions 13 to 27 lay it out: the byte 5 and the record's number,
    /// the type (u16) at byte 37 of the body, the start amount in percent
    /// at 61 and the fill id at 105.
    fn transparency_record_v16(kind: u16, percent: f64, fill: u32) -> Vec<u8> {
        transparency_record_v16_to(kind, percent, 0.0, fill)
    }

    /// [`transparency_record_v16`] with the end amount at byte 69.
    fn transparency_record_v16_to(kind: u16, percent: f64, end: f64, fill: u32) -> Vec<u8> {
        let mut b = vec![5u8];
        b.extend_from_slice(&u32s(&[3]));
        b.resize(29, 0);
        b.extend_from_slice(&u32s(&[1]));
        b.resize(37, 0);
        b.extend_from_slice(&u16s(&[kind]));
        b.resize(61, 0);
        b.extend_from_slice(&f64s(&[percent, end]));
        b.resize(81, 0);
        b.extend_from_slice(&u32s(&[2]));
        b.resize(105, 0);
        b.extend_from_slice(&u32s(&[fill]));
        b.resize(117, 0);
        [u32s(&[0x514, 117]), b].concat()
    }

    /// #2960: a version 18 file whose objects' style strings do not
    /// describe their transparency keeps it in argument 8000: a uniform
    /// one (type 0) as its amount, the others as the fill the record
    /// names, a fountain of greys or a pattern, whose lightness is the
    /// opacity. Every kind opened solid.
    #[test]
    fn version_18_transparency_records_without_a_style_string_section() {
        use tracedraw_core::live::Effect;
        use tracedraw_core::style::{Pattern, PatternTile};
        let main = riff(b"CDRI", &chunk(b"mcfg", &mcfg(18, 2_540_000, 2_540_000)));
        let tree = crate::riff::parse(&main).unwrap();
        let mut ctx = Ctx::new(&main, &tree, 18);
        let ramp = Fountain {
            stops: vec![
                Stop::new(0.0, Color::rgb8(255, 255, 255)),
                Stop::new(1.0, Color::rgb8(0, 0, 0)),
            ],
            ..Default::default()
        };
        let two = Fill::Pattern(Pattern::TwoColor {
            tile: PatternTile::Checker,
            front: Color::rgb8(0, 0, 0),
            back: Color::rgb8(255, 255, 255),
            size_mm: 5.0,
            placement: Default::default(),
        });
        ctx.fills.insert(
            7,
            FillDef {
                fill: Fill::Fountain(ramp),
            },
        );
        ctx.fills.insert(8, FillDef { fill: two.clone() });
        ctx.fills.insert(
            9,
            FillDef {
                fill: Fill::Solid(Color::rgb8(10, 20, 30)),
            },
        );
        let mut read_to = |kind: u16, percent: f64, end: f64, fill: u32| {
            // Kept for the reader's lifetime, as file data is.
            let op: &'static [u8] =
                Box::leak(transparency_record_v16_to(kind, percent, end, fill).into_boxed_slice());
            let arg = Arg {
                ty: ARG_OPACITY,
                off: 0,
                end: op.len(),
            };
            ctx.read_transparency_record_v16(op, arg)
        };
        // Uniform: its amount, whatever the fill (the object's own).
        assert!(
            matches!(read_to(0, 40.0, 0.0, 9), Some(RecordTransparency::Opacity(o)) if (o - 0.6).abs() < 1e-9)
        );
        assert!(matches!(
            read_to(0, 40.0, 0.0, 7),
            Some(RecordTransparency::Opacity(_))
        ));
        assert!(read_to(0, 0.0, 0.0, 9).is_none());
        assert!(read_to(0, 250.0, 0.0, 9).is_none());
        // A fountain: its greys, white opaque.
        let Some(RecordTransparency::Mask((Fill::Fountain(f), 2))) = read_to(1, 0.0, 0.0, 7) else {
            panic!("no fountain mask");
        };
        assert_eq!(f.stops[0].color, Color::Gray { v: 1.0 });
        assert_eq!(f.stops[1].color, Color::Gray { v: 0.0 });
        // A two-colour pattern: its colours become greys of their opacity,
        // the transparency running from the end amount for black to the
        // start amount for white (100 and 0 in the reporter's file: white
        // see-through, black solid).
        let Some(RecordTransparency::Mask((
            Fill::Pattern(Pattern::TwoColor { front, back, .. }),
            2,
        ))) = read_to(7, 100.0, 0.0, 8)
        else {
            panic!("no two-colour mask");
        };
        assert_eq!(
            (front, back),
            (Color::Gray { v: 1.0 }, Color::Gray { v: 0.0 })
        );
        // Amounts of 30 % for white and 80 % for black.
        let Some(RecordTransparency::Mask((
            Fill::Pattern(Pattern::TwoColor { front, back, .. }),
            _,
        ))) = read_to(7, 30.0, 80.0, 8)
        else {
            panic!("no two-colour mask");
        };
        let grey = |c: Color| match c {
            Color::Gray { v } => v,
            other => panic!("{other:?}"),
        };
        assert!(
            (grey(front) - 0.2).abs() < 1e-6 && (grey(back) - 0.7).abs() < 1e-6,
            "{front:?} {back:?}"
        );
        // A fill that is neither: opaque, with a warning.
        assert!(read_to(1, 0.0, 0.0, 9).is_none());
        assert!(read_to(1, 0.0, 0.0, 99).is_none());
        assert!(ctx
            .report
            .warnings
            .iter()
            .any(|w| w.contains("names fill 99")));

        // Through an object: a style string without a transparency
        // section and a uniform record of 40 %.
        let rect = |style: &str, op: Vec<u8>| {
            let style = [u32s(&[1, style.len() as u32]), style.as_bytes().to_vec()].concat();
            let args = vec![
                (ARG_OPACITY, op),
                (ARG_STYLE_STRING, style),
                (ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])),
            ];
            let body = [
                chunk(b"mcfg", &mcfg(18, 2_540_000, 2_540_000)),
                list(
                    b"page",
                    &list(
                        b"layr",
                        &list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &args))),
                    ),
                ),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRI", &body), 18);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).clone()
        };
        let fill = r#"{"fill":{"type":"1","primaryColor":"RGB255,USER,102,97,143,100,00000000-0000-0000-0000-000000000000"}}"#;
        let s = rect(fill, transparency_record_v16(0, 40.0, 1));
        assert!((s.opacity - 0.6).abs() < 1e-9, "{}", s.opacity);
        assert!(!s
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Transparency { .. })));
        // An empty transparency section is still none.
        let s = rect(
            r#"{"transparency":{}}"#,
            transparency_record_v16(0, 40.0, 1),
        );
        assert_eq!(s.opacity, 1.0);
        // The style string's own amount wins over the record's.
        let own = r#"{"transparency":{"fill":{"type":"1"},"uniformTransparency":"0.2"}}"#;
        let s = rect(own, transparency_record_v16(0, 40.0, 1));
        assert!((s.opacity - 0.8).abs() < 1e-9, "{}", s.opacity);
    }

    /// #1238 (a version 27 drawing of a car): a transparency taken off
    /// leaves its section in the style string with fill type 0 and the
    /// old amounts, and no transparency argument; the lamps and the
    /// grille opened see-through or gone. And the section's `mode` is
    /// the merge mode, which opened as Normal with a warning, so the
    /// highlights and shades lay over the paint as flat patches.
    #[test]
    fn style_string_transparency_taken_off_and_merge_modes() {
        use tracedraw_core::live::{Effect, MergeMode};
        let rect = |style: &str, op: Option<Vec<u8>>| {
            let style = [u32s(&[1, style.len() as u32]), style.as_bytes().to_vec()].concat();
            let mut args = vec![
                (ARG_STYLE_STRING, style),
                (ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])),
            ];
            if let Some(op) = op {
                args.insert(0, (ARG_OPACITY, op));
            }
            let body = [
                chunk(b"mcfg", &mcfg(27, 2_540_000, 2_540_000)),
                list(
                    b"page",
                    &list(
                        b"layr",
                        &list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &args))),
                    ),
                ),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRR", &body), 27);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            (first_shape(&doc).clone(), rep)
        };
        let style = |ty: u8, amount: &str, mode: u8| {
            format!(
                r#"{{"transparency":{{"fill":{{"type":"{ty}"}},"uniformTransparency":"{amount}","mode":"{mode}"}}}}"#
            )
        };
        // Taken off: solid, whatever amount and mode were left behind.
        let (s, rep) = rect(&style(0, "1", 9), None);
        assert_eq!(s.opacity, 1.0);
        assert!(s.effects.is_empty(), "{:?}", s.effects);
        assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
        // The same section with the argument is a transparency.
        let (s, _) = rect(
            &style(0, "0.3", 0),
            Some(transparency_record_v16(0, 30.0, 1)),
        );
        assert!((s.opacity - 0.7).abs() < 1e-9, "{}", s.opacity);
        // And type 1 without the argument is one too.
        let (s, _) = rect(&style(1, "0.3", 0), None);
        assert!((s.opacity - 0.7).abs() < 1e-9, "{}", s.opacity);
        // The merge modes seen, each a mask of the opacity so merged.
        for (code, mode) in [
            (7, MergeMode::Add),
            (8, MergeMode::Subtract),
            (9, MergeMode::Multiply),
            (29, MergeMode::Overlay),
        ] {
            let (s, rep) = rect(
                &style(1, "0.5", code),
                Some(transparency_record_v16(0, 50.0, 1)),
            );
            assert!(rep.warnings.is_empty(), "{code}: {:?}", rep.warnings);
            assert_eq!(s.opacity, 1.0, "{code}");
            match s.effects.as_slice() {
                [Effect::Transparency {
                    mask: Fill::Solid(Color::Gray { v }),
                    merge,
                    ..
                }] => {
                    assert_eq!(*merge, mode, "{code}");
                    assert!((v - 0.5).abs() < 1e-6, "{code}: {v}");
                }
                other => panic!("{code}: {other:?}"),
            }
        }
        // A merge mode on an object that hides nothing still merges.
        let (s, _) = rect(&style(1, "0", 9), Some(transparency_record_v16(0, 0.0, 1)));
        assert!(
            matches!(
                s.effects.as_slice(),
                [Effect::Transparency {
                    merge: MergeMode::Multiply,
                    ..
                }]
            ),
            "{:?}",
            s.effects
        );
        // A code outside the table: Normal, named in a warning.
        let (s, rep) = rect(
            &style(1, "0.5", 99),
            Some(transparency_record_v16(0, 50.0, 1)),
        );
        assert!((s.opacity - 0.5).abs() < 1e-9, "{}", s.opacity);
        assert!(
            rep.warnings.iter().any(|w| w.contains("merge mode 99")),
            "{:?}",
            rep.warnings
        );
    }

    /// #3095: a fountain transparency in a version 18 file, each kind
    /// (linear, radial, conical, square), with nodes in greys, in another
    /// model, or not given in the style string at all (then the record's
    /// fountain): a graded mask every time, never the object drawn
    /// uniform or solid.
    #[test]
    fn fountain_transparencies_of_every_kind_and_node_model() {
        use tracedraw_core::live::Effect;
        let v = 18u16;
        let ramp = Fill::Fountain(Fountain {
            stops: vec![
                Stop::new(0.0, Color::rgb8(255, 255, 255)),
                Stop::new(0.5, Color::rgb8(128, 128, 128)),
                Stop::new(1.0, Color::rgb8(0, 0, 0)),
            ],
            ..Default::default()
        });
        let read = |style: &str| {
            let style = [u32s(&[1, style.len() as u32]), style.as_bytes().to_vec()].concat();
            let args = vec![
                (ARG_OPACITY, transparency_record_v16(1, 0.0, 5)),
                (ARG_STYLE_STRING, style),
                (ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])),
            ];
            let obj = list(b"obj ", &chunk(b"loda", &loda(OBJ_RECT, &args)));
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"fild", &crate::write::fild_of_version(v, 5, &ramp)),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRJ", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).clone()
        };
        let mask = |s: &Shape| {
            s.effects.iter().find_map(|e| match e {
                Effect::Transparency {
                    mask: Fill::Fountain(f),
                    ..
                } => Some(f.clone()),
                _ => None,
            })
        };
        let grey = |c: Color| c.to_rgb_f32_builtin()[1];
        let fill = r#""fill":{"type":"1","primaryColor":"RGB255,USER,102,97,143,100,00000000-0000-0000-0000-000000000000"}"#;
        let node = |model: &str, v: u8| match model {
            "GRAY" => format!("GRAY255,USER,{v},100,00000000-0000-0000-0000-000000000000"),
            _ => format!("RGB255,USER,{v},{v},{v},100,00000000-0000-0000-0000-000000000000"),
        };
        for (code, kind) in [
            (1, FountainKind::Linear),
            (2, FountainKind::Radial),
            (3, FountainKind::Conical),
            (4, FountainKind::Square),
        ] {
            for model in ["GRAY", "RGB"] {
                let style = format!(
                    r#"{{"transparency":{{"fill":{{"type":"2","fountainType":"{code}","angle":"0","primaryColor":"{}","secondaryColor":"{}","xScale":"1","yScale":"1","xCenterOffset":"0","yCenterOffset":"0"}},"startTransparency":"0","endTransparency":"1"}},{fill}}}"#,
                    node(model, 255),
                    node(model, 0),
                );
                let s = read(&style);
                assert_eq!(s.opacity, 1.0, "{model} {code}");
                let f = mask(&s).unwrap_or_else(|| panic!("{model} {code}: {:?}", s.effects));
                assert_eq!(f.kind, kind, "{model} {code}");
                // Graded from clear to opaque (a radial run is stored
                // from its rim, so its stops come the other way round).
                let (a, b) = (grey(f.stops[0].color), grey(f.stops.last().unwrap().color));
                assert!((a - b).abs() > 0.99, "{model} {code}: {:?}", f.stops);
            }
        }
        // The style string names a fountain but gives no nodes: the
        // record's fountain, mid node and all, not 50 % uniform.
        let s = read(&format!(
            r#"{{"transparency":{{"fill":{{"type":"2"}},"startTransparency":"0","endTransparency":"1"}},{fill}}}"#
        ));
        assert_eq!(s.opacity, 1.0);
        let f = mask(&s).unwrap_or_else(|| panic!("{:?}", s.effects));
        assert_eq!(f.stops.len(), 3, "{:?}", f.stops);
        assert!(
            (grey(f.stops[1].color) - 128.0 / 255.0).abs() < 0.02,
            "{:?}",
            f.stops
        );
    }

    /// #2960: an object's vector pattern transparency read from its
    /// record: the pattern at its own tile size from the bottom-left
    /// corner of the object's box, its colours the greys of their opacity.
    /// #5481: the tiles follow the object, so an object scaled after it
    /// was given the transparency scales its tiles with it.
    #[test]
    fn an_object_with_a_vector_pattern_transparency_record() {
        use tracedraw_core::live::Effect;
        let v = 27u16;
        let read = |style: &str, m: [f64; 6]| {
            let pattern = vector_pattern_fild_v27(
                5,
                (254_000, 254_000),
                [-200_000, 200_000, 200_000, -200_000],
                19,
            );
            let style = [u32s(&[1, style.len() as u32]), style.as_bytes().to_vec()].concat();
            let args = vec![
                (ARG_OPACITY, transparency_record_v16(10, 0.0, 5)),
                (ARG_STYLE_STRING, style),
                (ARG_COORDS, f64s(&[254_000.0, 254_000.0, 1.0, 1.0])),
            ];
            let obj = list(
                b"obj ",
                &[
                    chunk(b"loda", &loda(OBJ_RECT, &args)),
                    chunk(b"trfd", &trfd(v, m)),
                ]
                .concat(),
            );
            let body = [
                chunk(b"mcfg", &mcfg(v, 2_540_000, 2_540_000)),
                chunk(b"vpat", &vpat_with_a_rectangle(19)),
                chunk(b"fild", &pattern),
                list(b"page", &list(b"layr", &obj)),
            ]
            .concat();
            let (doc, rep) = parse(&riff(b"CDRU", &body), v);
            assert_eq!(rep.shapes, 1, "{:?}", rep.warnings);
            first_shape(&doc).clone()
        };
        let fill = r#""fill":{"type":"1","primaryColor":"RGB255,USER,102,97,143,100,00000000-0000-0000-0000-000000000000"}"#;
        // No transparency section, and a section naming a vector pattern
        // (type 10) with its two amounts, which read as their mean before.
        for style in [
            format!("{{{fill}}}"),
            format!(
                r#"{{"transparency":{{"fill":{{"type":"10"}},"startTransparency":"0","endTransparency":"1"}},{fill}}}"#
            ),
        ] {
            for m in [
                [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                [0.5, 0.0, 0.0, 0.5, 300_000.0, 100_000.0],
            ] {
                let s = read(&style, m);
                assert_eq!(s.opacity, 1.0, "{style}");
                let b = s.bounds();
                // At the tile's own size in the object, from the box's
                // bottom-left corner, following the object; the drawing's
                // colours turned into the greys of their opacity.
                let placed = s.effects.iter().any(|e| {
                    matches!(
                        e,
                        Effect::Transparency {
                            mask: Fill::Pattern(tracedraw_core::style::Pattern::Vector { placement, shapes, .. }),
                            target: 2,
                            ..
                        } if {
                            let corner = s.transform * Point::new(placement.offset_x, placement.offset_y);
                            (corner.x - b.x0).abs() < 1e-6
                                && (corner.y - b.y0).abs() < 1e-6
                                && placement.transform_with_object
                                && placement.size.is_none()
                                && shapes.iter().all(|s| matches!(s.fill, Fill::Solid(Color::Gray { .. }) | Fill::None))
                        }
                    )
                });
                assert!(placed, "{style} {m:?}: {:?}", s.effects);
                // The scaled object's box is half as wide on the page.
                assert!(((b.x1 - b.x0) - 25.4 * m[0]).abs() < 1e-6, "{m:?}: {b:?}");
            }
        }
    }
}

/// Outline widths of `s` and everything inside it times `k`; hairlines
/// stay hairlines.
fn scale_outlines(s: &mut Shape, k: f64) {
    if let Some(st) = &mut s.stroke {
        if st.width > Stroke::HAIRLINE + 1e-9 {
            st.width = (st.width * k).max(Stroke::HAIRLINE);
        }
    }
    if let ShapeKind::Group { children } = &mut s.kind {
        for c in children {
            scale_outlines(c, k);
        }
    }
}

/// The texts of `shapes` (groups opened) that show a question mark, each
/// given the one cell of `cells` it matches, the same length with the
/// same character everywhere but where the picture has a question mark;
/// a text more than one cell matches is left as drawn, nothing guessed
/// (#5375). The number of texts mended.
pub(crate) fn mend_question_marks(shapes: &mut [Shape], cells: &[String]) -> usize {
    let fits = |shown: &[char], cell: &str| {
        let c: Vec<char> = cell.chars().collect();
        c.len() == shown.len()
            && c.iter().zip(shown).all(|(a, b)| *b == '?' || a == b)
            && c.iter().zip(shown).any(|(a, b)| *b == '?' && *a != '?')
    };
    let mut mended = 0;
    for s in shapes.iter_mut() {
        match &mut s.kind {
            ShapeKind::Group { children } => mended += mend_question_marks(children, cells),
            ShapeKind::Text { spans, .. } => {
                let shown: Vec<char> = spans.iter().flat_map(|sp| sp.text.chars()).collect();
                if !shown.contains(&'?') {
                    continue;
                }
                // The same value in two cells is still one reading.
                let mut found = cells.iter().filter(|c| fits(&shown, c));
                let Some(first) = found.next() else {
                    continue;
                };
                if found.any(|c| c != first) {
                    continue;
                }
                let mut chars = first.chars();
                for sp in spans.iter_mut() {
                    let n = sp.text.chars().count();
                    sp.text = chars.by_ref().take(n).collect();
                }
                mended += 1;
            }
            _ => {}
        }
    }
    mended
}

#[cfg(test)]
mod mend_tests {
    use super::*;

    fn text(parts: &[&str]) -> Shape {
        Shape::new(
            tracedraw_core::ShapeId(1),
            ShapeKind::Text {
                spans: parts.iter().map(|p| TextSpan::new(*p, "Arial", 10.0)).collect(),
                origin: Point::ZERO,
                frame: None,
                align: TextAlign::Left,
                para: Default::default(),
                on_path: None,
            },
        )
    }

    fn shown(s: &Shape) -> String {
        match &s.kind {
            ShapeKind::Text { spans, .. } => spans.iter().map(|sp| sp.text.as_str()).collect(),
            ShapeKind::Group { children } => children.iter().map(shown).collect::<Vec<_>>().join("|"),
            _ => String::new(),
        }
    }

    /// #5375: a text the picture drew with question marks takes the one
    /// cell of the workbook it matches, across its runs and inside
    /// groups; one more than one cell matches, or none, stays as drawn.
    #[test]
    fn question_marks_are_read_from_the_one_matching_cell() {
        let cells: Vec<String> = ["\u{42f} 7 10", "x 1", "y 1", "00042", "\u{42f} 7 10"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut shapes = vec![
            text(&["? 7 ", "?0"]),
            Shape::new(
                tracedraw_core::ShapeId(2),
                ShapeKind::Group {
                    children: vec![text(&["? 1"]), text(&["00042"]), text(&["?? 9"])],
                },
            ),
        ];
        assert_eq!(mend_question_marks(&mut shapes, &cells), 1);
        assert_eq!(shown(&shapes[0]), "\u{42f} 7 10");
        match &shapes[0].kind {
            ShapeKind::Text { spans, .. } => {
                assert_eq!(spans[0].text, "\u{42f} 7 ");
                assert_eq!(spans[1].text, "10");
            }
            _ => unreachable!(),
        }
        // "? 1" fits two cells: left as drawn; no question mark: as is.
        assert_eq!(shown(&shapes[1]), "? 1|00042|?? 9");
        // A cell that has the question mark itself is not a mending.
        let mut q = vec![text(&["a?"])];
        assert_eq!(mend_question_marks(&mut q, &["a?".to_string()]), 0);
    }
}

/// Lay the tiles of a vector pattern by `m`, the matrix that takes its
/// tile (millimetres, Y up, origin at its bottom-left corner) to the page:
/// its turn, skew and size go in the placement, a flip into the tile's
/// drawing (#6437).
fn lay_vector_pattern(p: &mut tracedraw_core::style::Pattern, m: Affine) {
    let tracedraw_core::style::Pattern::Vector {
        shapes,
        tile,
        placement,
    } = p
    else {
        return;
    };
    let [a, b, c, d, e, f] = m.as_coeffs();
    let (w, h) = (tile.width, tile.height);
    let len = a.hypot(b);
    if len < 1e-12 || w < 1e-12 || h < 1e-12 {
        return;
    }
    let turn = b.atan2(a);
    let (cos, sin) = (turn.cos(), turn.sin());
    // The tile's upward side in the turned frame: along and across.
    let along = c * cos + d * sin;
    let mut across = -c * sin + d * cos;
    let mut origin = Point::new(e, f);
    if across < 0.0 {
        // Flipped: the drawing turned upside down in its tile, the
        // tile's bottom moved to where its top lands.
        let flip = Affine::new([1.0, 0.0, 0.0, -1.0, 0.0, h]);
        for s in shapes.iter_mut() {
            s.transform = flip * s.transform;
        }
        origin = Point::new(e + c * h, f + d * h);
        across = -across;
    }
    if across < 1e-12 {
        return;
    }
    let along = if (-c * sin + d * cos) < 0.0 { -along } else { along };
    placement.size = Some(Size::new(len * w, across * h));
    placement.rotation = turn.to_degrees();
    placement.skew = (along / across).atan().to_degrees();
    placement.offset_x = origin.x;
    placement.offset_y = origin.y;
    placement.transform_with_object = false;
}
