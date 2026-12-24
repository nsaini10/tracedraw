//! `.cdr` writer for every version from 7 to 27.
//!
//! The chunk tree follows the layout of real files of each version, record
//! by record (`docs/cdr-format.md`, Writing, lists each record and its
//! sources): versions 7 to 13 are a RIFF file; versions 14 and 15
//! keep that RIFF stream in a ZIP archive as `content/riffData.cdr`; from
//! version 16 the RIFF stream (`content/root.dat`) holds the chunk tree and
//! each payload lives in a data file of the archive (`content/data/*.dat`),
//! reached through a 16-byte redirect record. Coordinates are 1/254000 inch
//! with the origin at the page centre.
//!
//! What is written: pages (after a master page with the guide, desktop and
//! grid layers files carry, and before version 14 the drawing's own
//! layers too, which pages then list in the master's order), layers with
//! names, rectangles, ellipses (with
//! arcs), curves for every other outline (polygons, paths, tables, symbols,
//! expanded effects), groups, artistic text with one font, size and style
//! per run, bitmaps (24-bit), solid and fountain fills, outlines (width,
//! caps, joins, dashes, nib, "scale with object", "behind fill") and
//! uniform transparency. From version 11 a clip frame is a clip
//! container: the frame object names, in argument 8005, a group of the
//! document's `LIST clpt` that holds the contents (#1222). Before 11 a
//! clip frame holding one bitmap becomes that bitmap with the frame as
//! its crop path, other clip frames a group of the frame outline and
//! the contents. Rectangles of versions 15 to 20
//! are written as the curve they draw; from version 21 as rectangles
//! with their corners, skewed ones too (#1238).

use crate::parse::{
    ARG_CLIP_CONTENTS, ARG_COORDS, ARG_FILL, ARG_GUIDE_LINE, ARG_NAME, ARG_OPACITY, ARG_OUTLINE,
    ARG_STYLE, ARG_STYLE_STRING, ARG_SYMBOL, OBJ_ARTISTIC_TEXT, OBJ_BITMAP, OBJ_CURVE, OBJ_ELLIPSE,
    OBJ_GUIDE, OBJ_PARAGRAPH_TEXT, OBJ_RECT,
};
use std::collections::HashMap;
use std::io::Write as _;
use tracedraw_core::{
    document::{Shape, ShapeKind, Symbol, TextSpan},
    geometry::{Affine, BezPath, PathEl, Point, Rect, Shape as _, Size},
    style::{FountainKind, LineCap, LineJoin},
    Color, Document, Fill, Pattern, SharedBytes, Stroke, TextAlign,
};

/// The oldest version saved: every version the writer produces, from 7.
/// Versions 7 to 13 are written as the files of those versions saved by
/// the program that reads them are (#1139).
pub const CHECKED_SINCE: u16 = OLDEST_VERSION;
/// The newest version known to open there (versions 23 to 27, written
/// with the records of version 22, opened with their images in that
/// program's 2026 release, a user's test of 2026-10-18).
pub const CHECKED_UNTIL: u16 = 27;
/// The oldest version the writer produces.
pub const OLDEST_VERSION: u16 = 7;
/// The newest version the writer produces.
pub const NEWEST_VERSION: u16 = 27;
/// The version [`document_to_cdr`] writes: the newest.
pub const DEFAULT_VERSION: u16 = NEWEST_VERSION;

/// The versions the app, the command line and the MCP server save in.
pub fn checked_versions() -> std::ops::RangeInclusive<u16> {
    CHECKED_SINCE..=CHECKED_UNTIL
}

/// The versions [`document_to_cdr_version`] can write, oldest first.
pub fn versions() -> std::ops::RangeInclusive<u16> {
    OLDEST_VERSION..=NEWEST_VERSION
}

/// Write the whole document as a `.cdr` file of [`DEFAULT_VERSION`].
pub fn document_to_cdr(doc: &Document) -> Vec<u8> {
    document_to_cdr_version(doc, DEFAULT_VERSION)
}

/// Write the whole document as a `.cdr` file of `version` (7 to 27; other
/// values are brought into that range).
pub fn document_to_cdr_version(doc: &Document, version: u16) -> Vec<u8> {
    document_to_cdr_version_with(doc, version, &Previews::default())
}

/// Pictures of the drawing stored with it from version 16 (PNG files):
/// the thumbnail and one per page, in page order. Readers show them in
/// file dialogs; the drawing opens without them.
#[derive(Debug, Clone, Default)]
pub struct Previews {
    pub thumbnail: Option<Png>,
    pub pages: Vec<Png>,
    /// The faces the text uses, with their font files where found: listed
    /// in the font table (version 16 and later).
    pub fonts: Vec<FontFace>,
    /// Embed the faces whose licence allows it.
    pub embed_fonts: bool,
    /// The drop shadows of the drawing's objects as pictures, rendered
    /// by the caller. Each is written as a bitmap object beneath its
    /// object, which any reader shows; for a visible object whose shadow
    /// has no picture here the writer draws one from the object's outline
    /// at [`SHADOW_DPI`] ([`crate::shadow_image`]), so a drawing written
    /// without previews keeps its shadows too.
    pub shadows: Vec<ShadowPicture>,
    /// The final pixels of bitmaps painted with an editable fill.
    pub painted_bitmaps: HashMap<tracedraw_core::ShapeId, SharedBytes>,
    /// Write paragraph text as paragraph text, its frame and the text
    /// flowing in it (#1226), where the files can hold it as TraceDraw
    /// draws it. Off by default: the other program's 27.2 release hangs
    /// or closes on opening every file TraceDraw wrote so (versions 20
    /// and 27, #1698), while the same drawings with the text as artistic
    /// text open; so paragraph text goes out as one artistic text per
    /// line, as before 0.33, until a layout of the frame records is
    /// confirmed in that program.
    pub paragraph_frames: bool,
}

/// A PNG file and its size in pixels.
#[derive(Debug, Clone)]
pub struct Png {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Dots per inch of the shadow pictures the writer draws itself when the
/// caller passed none (the resolution `tracedraw_io::SHADOW_PICTURE_DPI`
/// gives the app's and the command line's): enough for a printed page,
/// small enough for a file.
pub const SHADOW_DPI: f64 = 150.0;

/// The picture of one object's drop shadow (see [`Previews::shadows`]):
/// the shadow alone, with transparency, over the page rectangle `rect`.
#[derive(Debug, Clone)]
pub struct ShadowPicture {
    pub shape: tracedraw_core::ShapeId,
    pub rect: Rect,
    pub png: Png,
}

/// [`document_to_cdr_version`] with the pictures stored beside the drawing
/// (version 16 and later).
pub fn document_to_cdr_version_with(doc: &Document, version: u16, previews: &Previews) -> Vec<u8> {
    let v = Ver(version.clamp(OLDEST_VERSION, NEWEST_VERSION));
    let meshes = mesh_fills_kept_as_one_colour(doc);
    if meshes > 0 {
        log::warn!(
            "{meshes} mesh fill(s) written to .cdr as one colour each (mesh fill records are not written)"
        );
    }
    // The guidelines every page shows (#1928) count as each page's; those
    // all pages share go to the master page's guides layer
    // ([`master_guides`]), as files hold them.
    let guided = master_guides_on_pages(doc);
    let doc = guided.as_ref().unwrap_or(doc);
    let on_pages = master_objects_on_pages(doc);
    let doc = on_pages.as_ref().unwrap_or(doc);
    let mut w = Writer::new(v, &doc.symbols, &doc.title);
    w.shadow_pictures = previews.shadows.iter().map(|p| (p.shape, p)).collect();
    w.painted_bitmaps = Some(&previews.painted_bitmaps);
    w.faces = &previews.fonts;
    w.tech = fonts::face_tech(&previews.fonts, previews.embed_fonts);
    w.embed_fonts = previews.embed_fonts;
    w.paragraph_frames = previews.paragraph_frames;
    let mut tree = w.document(doc);
    let font_ids = w.fonts.clone();
    if !v.zip() {
        // RIFF files carry their picture and an empty keywords and
        // comment list right after `vrsn`.
        let at = tree
            .iter()
            .position(|n| matches!(n, Node::Chunk(id, _) if id == b"vrsn"))
            .map_or(0, |i| i + 1);
        let mut extra = Vec::new();
        if let Some(disp) = previews.pages.first().and_then(|p| disp(v, &p.data)) {
            extra.push(chunk(b"DISP", disp));
        }
        let empty = vec![0u8; if v.unicode() { 2 } else { 128 }];
        extra.push(list(
            b"INFO",
            vec![chunk(b"IKEY", empty.clone()), chunk(b"ICMT", empty)],
        ));
        tree.splice(at..at, extra);
    }
    if !v.redirects() {
        tree = compress_riff(tree);
    }
    if !v.zip() {
        tree.push(chunk(b"sumi", sumi(v, doc)));
    }
    // Blends drawn as groups (#986) and objects drawn with their effects
    // and shadows (#1031) open live again in TraceDraw from the package's
    // own members; a RIFF file has no place for them.
    let mut own: Vec<(&str, Vec<u8>)> = Vec::new();
    if let Some(b) = crate::kept_blends::encode(&w.blends, &w.static_ids) {
        own.push((crate::kept_blends::MEMBER, b));
    }
    if let Some(b) = crate::kept_effects::encode(&w.effects) {
        own.push((crate::kept_effects::MEMBER, b));
    }
    // Object data, a clone's link to its master among it (#2879).
    if let Some(b) = crate::kept_data::encode(doc, &w.static_ids) {
        own.push((crate::kept_data::MEMBER, b));
    }
    // The palette, inks and styles, which have no record written yet.
    if let Some(b) = crate::kept_document::encode(doc) {
        own.push((crate::kept_document::MEMBER, b));
    }
    let out = if v.redirects() {
        let (root, files) = pack_redirected(v, &tree);
        zip_v16(
            v,
            doc,
            &root,
            &files,
            previews,
            (&font_ids, &w.run_faces),
            &own,
        )
    } else {
        let riff = riff_file(v.form(), &tree);
        if v.zip() {
            zip_v14(v, doc, &riff, previews, &own)
        } else {
            riff
        }
    };
    // Every file the tests write passes the checker (`check.rs`).
    #[cfg(test)]
    crate::check::assert_clean(&out, v.0);
    out
}

/// Whether master layer `l` goes onto the master page's desktop layer:
/// it shows behind every page and holds no page number field (whose
/// copies show each page's own number). The files of #1775 (one drawing
/// saved in each version from 7 to 21) hold objects that show behind
/// every page on that layer.
fn on_master_desktop(l: &tracedraw_core::document::Layer) -> bool {
    l.scope == tracedraw_core::MasterScope::All
        && l.page_range.is_none()
        && !l.in_front
        && !l.shapes.iter().any(Shape::holds_page_number)
}

/// The drawing with the objects of its other master layers on the pages,
/// or `None` when no such layer holds any. No `.cdr` file seen has
/// objects on a master layer in front of the pages or on some pages
/// only, so the record a reader would take for one is not known; each
/// page such a master layer shows on gets a layer of that name with
/// copies of its objects instead, in front of the page's own layers or
/// behind them as it is drawn there (#1132), so every page looks as it
/// did. The first page keeps the objects' ids, later pages' copies get
/// new ones. The master layers behind every page stay (see
/// [`on_master_desktop`]).
fn master_objects_on_pages(doc: &Document) -> Option<Document> {
    if doc.master.iter().any(|l| l.page_range.is_some()) {
        let indexes: Vec<_> = (0..doc.pages.len()).collect();
        return Some(doc.with_master_layers_on_pages(&indexes));
    }
    use tracedraw_core::id::IdSource;
    fn reid(s: &Shape, ids: &mut IdSource) -> Shape {
        let mut c = s.clone();
        c.id = ids.shape();
        match &mut c.kind {
            ShapeKind::Group { children } => {
                *children = children.iter().map(|k| reid(k, ids)).collect();
            }
            ShapeKind::ClipFrame { frame, contents } => {
                **frame = reid(frame, ids);
                *contents = contents.iter().map(|k| reid(k, ids)).collect();
            }
            _ => {}
        }
        c
    }
    if doc
        .master
        .iter()
        .all(|l| l.shapes.is_empty() || on_master_desktop(l))
    {
        return None;
    }
    let mut out = doc.clone();
    let mut ids = out.ids().clone();
    let mut seen: Vec<tracedraw_core::LayerId> = Vec::new();
    for (i, page) in doc.pages.iter().enumerate() {
        let Ok(drawn) = doc.layers_drawn_for_page(page.id) else {
            continue;
        };
        let mut layers = Vec::with_capacity(drawn.len());
        for l in drawn {
            let master = doc.master.iter().find(|m| m.id == l.id);
            let Some(master) = master else {
                layers.push(l.into_owned());
                continue;
            };
            if l.shapes.is_empty() || on_master_desktop(master) {
                continue;
            }
            let first = !seen.contains(&l.id);
            if first {
                seen.push(l.id);
            }
            let mut copy = l.into_owned();
            copy.id = ids.layer();
            copy.in_front = false;
            copy.scope = tracedraw_core::MasterScope::All;
            copy.page_range = None;
            if !first {
                copy.shapes = copy.shapes.iter().map(|s| reid(s, &mut ids)).collect();
            }
            layers.push(copy);
        }
        if let Some(p) = out.pages.get_mut(i) {
            p.layers = layers;
        }
    }
    out.master.retain(on_master_desktop);
    out.set_ids(ids);
    Some(out)
}

/// Coordinate units per millimetre.
const UNITS_PER_MM: f64 = 254000.0 / 25.4;
/// The "since version" tag records of version 13 and later start with.
const SINCE_13: u32 = 1300;
/// The `trfd` record tag of version 18 and later.
const TRFD_SINCE_18: u32 = 1740;
/// Palette ids (property 7 of a colour) files hold after their default
/// palettes' CMYK and RGB colours.
const PALETTE_CMYK: [u8; 16] = [
    0xcb, 0x19, 0xcd, 0xcc, 0x75, 0x46, 0x5e, 0x4a, 0x8b, 0xda, 0xd0, 0xbb, 0xba, 0xab, 0x8a, 0xf0,
];
const PALETTE_RGB: [u8; 16] = [
    0x5b, 0x96, 0x73, 0x82, 0xfd, 0xa0, 0x34, 0x4e, 0xa5, 0xc2, 0xa2, 0x97, 0x20, 0x14, 0x6c, 0xc3,
];
/// Argument 19170 of objects in versions 9 to 15: 1, 1, 0 on every
/// shape, text and picture of the files seen.
const ARG_DRAW_FLAGS: u32 = 19170;
/// Halftone screen of fills and outlines: 45 degrees, 60 lines per inch.
const SCREEN: [u8; 8] = [0x40, 0xa5, 0xae, 0x02, 0x3c, 0x00, 0x00, 0x00];
/// A full ellipse is stored from 270 to 270 degrees (millionths).
const FULL_ELLIPSE_ANGLE: i32 = 270_000_000;
/// Argument types this writer adds to those `parse.rs` names.
const ARG_ID: u32 = 100;
const ARG_LAYER_COLOR: u32 = 2000;
const ARG_PROPS: u32 = 12000;
/// The rotation angle (millionths of a degree) of objects and groups in
/// versions 7 to 12: 0, the transform holding any turn.
const ARG_ROTATION: u32 = 12030;
const ARG_GUID: u32 = 40050;
/// A page's own size (width and height in coordinate units) in its
/// `lgob`, when it differs from the document's (version 16+ files).
const ARG_PAGE_SIZE: u32 = 19130;
/// On text objects of version 16 and later: 1.
const ARG_TEXT_LINK: u32 = 16015;
/// Version 21: 1 hides the object (it is kept but not drawn).
const ARG_HIDDEN: u32 = 16016;
/// On guides layers of version 17 and later: 2.
const ARG_GUIDES_MODE: u32 = 16001;
/// On guidelines of versions 25 to 27: 2.
const ARG_GUIDE_KIND: u32 = 40160;
/// On the group of `LIST clpt` holding a clip container's contents: the
/// group's number (its `spnd`) plus one, in every clip group of the files
/// of versions 11, 14, 25, 26 and 27 (2 for the group numbered 1).
pub(crate) const ARG_CLIP_GROUP: u32 = 3500;
/// On a clip container (version 27): a 16-byte id of its own, and 0.
const ARG_CLIP_GUID: u32 = 40001;
const ARG_CLIP_ZERO: u32 = 40200;
/// The flags of a `clpt` group ([0, 8, 0x80, 0x10]) and byte 2 of a clip
/// container's flags (0x10), as a version 27 file holds them.
const CLIP_GROUP_FLAGS: [u8; 4] = [0, 8, 0x80, 0x10];
const CLIP_CONTAINER_FLAG: u8 = 0x10;
/// Byte 2 of an object's flags for an object with a transparency (version
/// 16 and later): the version 22 curves with a fully transparent uniform
/// lens and both see-through objects of the version 23 file of #6407 set
/// it (#6681).
const TRANSPARENCY_FLAG: u8 = 0x08;
/// The flags of a drawing's own layer (byte 3: a layer; byte 0 the kind,
/// byte 2 set on a master layer).
const PLAIN_LAYER_FLAGS: [u8; 4] = [0, 0, 0, 0x98];
/// The flags of a drawing's own layer from version 16: bit 0 of byte 1
/// hides it, 0x10 in byte 0 locks it and 0x08 keeps it from print and
/// export, as files of version 27 hold them (`docs/cdr-format.md`,
/// "Modern saved states", #2850).
fn layer_state_flags(l: &tracedraw_core::document::Layer) -> [u8; 4] {
    let mut f = PLAIN_LAYER_FLAGS;
    if l.locked {
        f[0] |= 0x10;
    }
    if !l.printable {
        f[0] |= 0x08;
    }
    if !l.visible {
        f[1] |= 1;
    }
    f
}
/// Layer kinds stored as the `loda` object type of a layer.
const LAYER_PLAIN: u32 = 0;
const LAYER_GRID: u32 = 0x0b;
const LAYER_GUIDES: u32 = 0x0c;
const LAYER_DESKTOP: u32 = 0x11;
/// The record of a live blend (`LIST lnkg` of object type 7 between its
/// two ends, #1192): argument 3000 holds the step count, the spacing,
/// the centres of the two ends and the acceleration (88 bytes); the
/// argument beside it is 12020 (u32 2 and 8 bytes) in files of versions
/// 9 and 13 and 12040 (u32 1 and 12 bytes) in a version 25 file.
const ARG_BLEND: u32 = 3000;
const ARG_BLEND_LINK: u32 = 12020;
const ARG_BLEND_LINK_SINCE_23: u32 = 12040;
/// The flags of a blend's linked group ([1, 0, 0, 0x18] in the version
/// 9 and 25 files; version 13 has byte 1 = 8).
const BLEND_GROUP_FLAGS: [u8; 4] = [1, 0, 0, 0x18];
/// The first text style; text paragraphs refer to the one of their
/// alignment (`style_for`).
const STYLE_ID: u32 = 1;
/// The style graphics refer to (before version 16, argument 200).
const GRAPHIC_STYLE_ID: u32 = STYLE_ID + STYLE_ALIGNS.len() as u32;

/// Alignments of the style table, in style id order from `STYLE_ID`:
/// left, centre, right, justify, as alignment codes (0 none, 1 left,
/// 2 centre, 3 right, 4 full justify, 5 forced; the style strings'
/// numbering too).
const STYLE_ALIGNS: [(TextAlign, u32); 4] = [
    (TextAlign::Left, 1),
    (TextAlign::Center, 2),
    (TextAlign::Right, 3),
    (TextAlign::Justify, 4),
];

/// The style of text with this alignment.
fn style_for(align: TextAlign) -> u32 {
    // The style table holds the four common alignments; forced
    // justification takes the justified style, no alignment the left one.
    let align = match align {
        TextAlign::ForceJustify => TextAlign::Justify,
        TextAlign::None => TextAlign::Left,
        a => a,
    };
    STYLE_ALIGNS
        .iter()
        .position(|(a, _)| *a == align)
        .map_or(STYLE_ID, |i| STYLE_ID + i as u32)
}

/// The version being written and what it implies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ver(u16);

impl Ver {
    /// `CDR` and the version letter: digits up to 9, then `A` (10) to `H`
    /// (17), `J` (18) to `O` (23); `I` is not used. Then `P` (24), `R`
    /// (25), `T` (26) and `U` (27), as files saved in each have them (the
    /// letters between belong to updates).
    fn form(self) -> [u8; 4] {
        let c = match self.0 {
            v @ 0..=9 => b'0' + v as u8,
            v @ 10..=17 => b'A' + (v - 10) as u8,
            v @ 18..=23 => b'J' + (v - 18) as u8,
            24 => b'P',
            25 => b'R',
            26 => b'T',
            _ => b'U',
        };
        [b'C', b'D', b'R', c]
    }
    /// Tagged fill, outline, transform and configuration records.
    fn tagged(self) -> bool {
        self.0 >= 13
    }
    /// The zero 12000 on layers, flag 0x40 on pages and a master page with
    /// an object box, as files from version 14 on have them. Version 13
    /// files saved by three releases of the program that reads them have
    /// none of the three (the master page is flagged [0, 0, 1, 0x90] with
    /// a zero box and no `obbx`, and only objects and groups carry the
    /// 12000); they were written from 13 until 2026-10-29, after a test
    /// whose file differed from those releases' in many other ways too.
    fn page_props(self) -> bool {
        self.0 >= 14
    }
    /// Objects and groups carry argument 12030 (the rotation angle, 0),
    /// as every object and group of files of versions 7 to 12 does (two
    /// drawings saved in each of those versions by the program that reads
    /// them, a real version 11 file with 550 such records and the shapes
    /// of a real version 9 file); no file from 13 on has it.
    fn rotation_arg(self) -> bool {
        (7..=12).contains(&self.0)
    }
    /// A ZIP archive around the RIFF stream.
    fn zip(self) -> bool {
        self.0 >= 14
    }
    /// Colours carry their palette id (property 7): files of versions 14
    /// and 15 saved by the program that reads them, and all later ones.
    /// Version 13 files of that program's own release hold the 76-byte
    /// solid fill without it.
    fn palette_ids(self) -> bool {
        self.0 >= 14
    }
    /// Objects carry argument 19170 (1, 1, 0), as every shape, text and
    /// picture of files of versions 7 to 15 saved by the program that
    /// reads them does (versions 7 and 8 since 2026-10-29: two drawings
    /// saved in them, issue #1139); from 16 none has it.
    fn draw_flags(self) -> bool {
        (7..=15).contains(&self.0)
    }
    /// Payloads in data files, reached through redirect records.
    fn redirects(self) -> bool {
        self.0 >= 16
    }
    /// Names and text in UTF-16 (8-bit before version 12).
    fn unicode(self) -> bool {
        self.0 >= 12
    }
    /// Clip frames go out as clip containers (argument 8005 naming a
    /// group of `LIST clpt`): the layout read from a version 12 file and
    /// written as files of versions 25 and 27 hold it. A version 11 file
    /// (#896) holds its clip frames the same way (2026-10-30, #1226);
    /// before 11 none was seen.
    fn clip_containers(self) -> bool {
        self.0 >= 11
    }
    /// The container's own id (40001) and zero (40200), as files of
    /// versions 25 to 27 have them; the containers of the version 11 file
    /// have neither.
    fn clip_container_ids(self) -> bool {
        self.0 >= 12
    }
    /// Blends go out live: an empty `LIST lnkg` of object type 7 between
    /// the two end objects, as files of versions 9, 13 and 25 hold them
    /// (#1192). Versions 7 and 8 keep the group of the start object and
    /// its steps.
    fn live_blends(self) -> bool {
        self.0 >= 9
    }
    /// The argument beside the blend's step argument: 12020 with u32 2
    /// in the version 9 and 13 files, 12040 with u32 1 in the version 25
    /// file; which version changed it is not known (from 23, where the
    /// records are those of the 2021 to 2026 releases, here).
    fn blend_link_arg(self) -> (u32, Vec<u8>) {
        if self.0 >= 23 {
            (
                ARG_BLEND_LINK_SINCE_23,
                [1u32, 0, 0, 0]
                    .iter()
                    .flat_map(|x| x.to_le_bytes())
                    .collect(),
            )
        } else {
            (
                ARG_BLEND_LINK,
                [2u32, 0, 0].iter().flat_map(|x| x.to_le_bytes()).collect(),
            )
        }
    }
    /// The default spacing of a blend along a path (coordinate units):
    /// 254000 (one inch) in the version 9 and 13 files, 100000 (10 mm)
    /// in the version 25 file.
    fn blend_spacing(self) -> i32 {
        if self.0 >= 23 {
            100_000
        } else {
            254_000
        }
    }
    /// Objects carry their style as a string (argument 201).
    fn style_strings(self) -> bool {
        self.0 >= 16
    }
    /// Style strings and text one byte per character (UTF-16 before).
    fn byte_strings(self) -> bool {
        self.0 >= 17
    }
    /// Rectangles keep their own record (from 15 on their layout changes).
    fn native_rects(self) -> bool {
        self.0 < 15
    }
    /// Rectangles keep their corners in the record of version 15 and
    /// later (#1238), written for the versions whose files show its
    /// layout (21, 22 and 26 agree); versions 15 to 20 keep writing the
    /// curve the corners draw.
    fn corner_rects(self) -> bool {
        self.0 >= 21
    }
    /// The style table's set11 table, and each text style's reference to
    /// it: from version 9, as the public format notes give it to the
    /// bidirectional version 8 (801) and later. The program that reads
    /// these files saves its version 8 (800) files with the 801 table,
    /// but TraceDraw's version 8 file written so crashed its 2010 release
    /// on opening while the same drawing's version 7 and 9 files opened,
    /// and that file differed from the version 9 one only in the
    /// configuration record and the rectangles' radii (#1139).
    fn set11(self) -> bool {
        self.0 >= 9
    }
}

// ---- bytes -------------------------------------------------------------

#[derive(Default)]
struct Buf(Vec<u8>);

impl Buf {
    fn u8(&mut self, x: u8) -> &mut Self {
        self.0.push(x);
        self
    }
    fn u16(&mut self, x: u16) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn u32(&mut self, x: u32) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn i32(&mut self, x: i32) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn f64(&mut self, x: f64) -> &mut Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
    fn zeros(&mut self, n: usize) -> &mut Self {
        self.0.resize(self.0.len() + n, 0);
        self
    }
    /// Zeros up to `len` bytes in all (nothing when already longer).
    fn pad_to(&mut self, len: usize) -> &mut Self {
        if self.0.len() < len {
            self.0.resize(len, 0);
        }
        self
    }
    fn len(&self) -> usize {
        self.0.len()
    }
    fn done(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

/// A rectangle as version 21 and later files keep it (#1238).
struct RectV15 {
    /// The rectangle the record holds: on the page without the
    /// transform's scale, or the rectangle's own for a skewed one.
    rect: Rect,
    /// The size of each corner in `rect`'s units (top left, top right,
    /// bottom right, bottom left, as [`Corners`] keeps them).
    radii: [f64; 4],
    /// The corners' kind: 0 round, 1 scalloped, 2 chamfered.
    kind: u32,
    /// The transform the object takes: turns, mirrors and moves, and for
    /// a skewed rectangle its whole transform.
    place: Affine,
    /// The scale of the rectangle's two axes the record names (1 and 1
    /// when `place` scales nothing).
    scale: (f64, f64),
}

/// A rectangle as version 21 and later files keep it (#1238): the
/// rectangle on the page without the transform's scale, with the size of
/// each corner there in millimetres and the transform left (turns,
/// mirrors and moves). A skewed rectangle keeps its own rectangle and
/// whole transform, and the record names the scale of its axes, as the
/// files of the program that reads them hold a skewed rectangle with
/// corners: the scale along its first axis, and the area's over it
/// along the other. `None` for what the record cannot hold: bowed edges,
/// a stretch of a rectangle with corners, and skewed corners that keep
/// their size.
fn rect_v15(s: &Shape) -> Option<RectV15> {
    let ShapeKind::Rect {
        rect,
        radius,
        corners,
    } = &s.kind
    else {
        return None;
    };
    let t = s.transform;
    let [a, b, c, d, _, _] = t.as_coeffs();
    let (sx, sy) = (a.hypot(b), c.hypot(d));
    if !(sx > 1e-9 && sy > 1e-9 && sx.is_finite() && sy.is_finite()) {
        return None;
    }
    let (local, kind, fixed) = match corners {
        None => ([*radius; 4], tracedraw_core::CornerKind::Round, false),
        Some(k) if k.has_bulge() => return None,
        Some(k) => (k.radii, k.kind, k.fixed),
    };
    let local = local.map(|r| if r.is_finite() { r.max(0.0) } else { 0.0 });
    let any = local.iter().any(|r| *r > 1e-9);
    let kind = match kind {
        tracedraw_core::CornerKind::Round => 0,
        tracedraw_core::CornerKind::Scallop => 1,
        tracedraw_core::CornerKind::Chamfer => 2,
    };
    // Equal corners stop at half the shorter side, as drawn; a corner
    // past it beside smaller ones (#1757) is drawn with its neighbours'
    // room, which the record cannot say.
    let fit = |radii: [f64; 4], half: f64| -> Option<[f64; 4]> {
        let uniform = radii.iter().all(|r| (r - radii[0]).abs() <= 1e-9 * half.max(1.0));
        if !uniform && radii.iter().any(|r| *r > half * (1.0 + 1e-9)) {
            return None;
        }
        Some(radii.map(|r| r.min(half)))
    };
    if (a * c + b * d).abs() > 1e-9 * sx * sy {
        // Skewed: the corners skew with the rectangle, as they do in the
        // files that hold one (#1238). Corners that keep their size on
        // the page draw round under the skew, which the record cannot say.
        if any && fixed {
            return None;
        }
        let sy = (a * d - b * c).abs() / sx;
        if !(sy > 1e-9 && sy.is_finite()) {
            return None;
        }
        let rect = rect.abs();
        let half = rect_corner_half(rect, (sx, sy));
        let radii = fit(local, half)?;
        return Some(RectV15 {
            rect,
            radii,
            kind,
            place: t,
            scale: (sx, sy),
        });
    }
    // Corners keep their shape only under an even scale.
    if any && (sx - sy).abs() > 1e-9 * sx.max(sy) {
        return None;
    }
    let page = Rect::new(rect.x0 * sx, rect.y0 * sy, rect.x1 * sx, rect.y1 * sy);
    let half = page.width().abs().min(page.height().abs()) / 2.0;
    let radii = fit(local.map(|r| if fixed { r } else { r * sx }), half)?;
    Some(RectV15 {
        rect: page,
        radii,
        kind,
        place: t * Affine::scale_non_uniform(1.0 / sx, 1.0 / sy),
        scale: (1.0, 1.0),
    })
}

/// Half the shorter side of `rect` as drawn under the scale of its axes,
/// in the rectangle's own units (which the transform scales by the
/// smaller of the two): what a corner's size in a version 15 and later
/// record is a share of, as the reader takes it (#5101).
fn rect_corner_half(rect: Rect, (sx, sy): (f64, f64)) -> f64 {
    (rect.width().abs() * sx).min(rect.height().abs() * sy) / 2.0 / sx.min(sy)
}

/// The coordinates record of a version 21 and later rectangle drawn from
/// its top left corner down, 128 bytes as the files of versions 21, 22
/// and 26 hold it (#1238): the width and the (negative) height as
/// doubles in coordinate units, the scale of the rectangle's two axes
/// (1 and 1 but for a skewed one), four bytes of flags and a 32-bit
/// field (both 0 here, as a version 22 file of a plain rectangle has
/// them), then for each corner its size as a share of half the shorter
/// side as drawn, its kind and three 32-bit fields (0), the last corner
/// without the last two. The corners run from the right end of the top
/// edge round to the left end, the rectangle's first corner last (as the
/// reader's `file_corners` takes them).
fn rect_v15_record(r: &RectV15) -> Vec<u8> {
    use tracedraw_core::document::Corners;
    let w = r.rect.width();
    let h = r.rect.height();
    let half = rect_corner_half(r.rect, r.scale);
    // Drawn down from the top left corner: the file's first corner (its
    // right and bottom with a positive size) is the top right one.
    let order = [
        Corners::TOP_RIGHT,
        Corners::BOTTOM_RIGHT,
        Corners::BOTTOM_LEFT,
        Corners::TOP_LEFT,
    ];
    let mut c = Buf::default();
    c.f64(w * UNITS_PER_MM)
        .f64(-h * UNITS_PER_MM)
        .f64(r.scale.0)
        .f64(r.scale.1);
    c.zeros(4).u32(0);
    for (i, at) in order.into_iter().enumerate() {
        let share = if half > 1e-12 { (r.radii[at] / half).clamp(0.0, 1.0) } else { 0.0 };
        c.f64(share).u32(r.kind).u32(0);
        if i < 3 {
            c.u32(0).u32(0);
        }
    }
    c.done()
}

fn units(mm: f64) -> i32 {
    if !mm.is_finite() {
        return 0;
    }
    (mm * UNITS_PER_MM)
        .round()
        .clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

fn utf16z(s: &str) -> Vec<u8> {
    let mut v = utf16(s);
    v.extend_from_slice(&[0, 0]);
    v
}

/// Windows-1252 bytes of `s`, or `None` when a character has none.
fn cp1252(s: &str) -> Option<Vec<u8>> {
    const HIGH: [u16; 32] = [
        0x20ac, 0, 0x201a, 0x0192, 0x201e, 0x2026, 0x2020, 0x2021, 0x02c6, 0x2030, 0x0160, 0x2039,
        0x0152, 0, 0x017d, 0, 0, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x02dc,
        0x2122, 0x0161, 0x203a, 0x0153, 0, 0x017e, 0x0178,
    ];
    s.chars()
        .map(|c| {
            let u = c as u32;
            if u < 0x80 || (0xa0..0x100).contains(&u) {
                Some(u as u8)
            } else {
                HIGH.iter()
                    .position(|h| *h != 0 && u32::from(*h) == u)
                    .map(|i| 0x80 + i as u8)
            }
        })
        .collect()
}

/// The character sets a text of versions 7 to 11 may be written in when
/// Windows-1252 has no byte for its letters, in the order they are tried:
/// Thai, Cyrillic, Greek, Central European, Turkish, Baltic, Hebrew,
/// Arabic, Vietnamese, then the double-byte sets of Japanese, Simplified
/// Chinese, Korean and Traditional Chinese.
const OLD_CHARSETS: [u8; 13] = [222, 204, 161, 238, 162, 186, 177, 178, 163, 128, 134, 129, 136];

/// The bytes of `s` in the code page of the character set `charset`
/// (0: Windows-1252), or `None` when a letter has none there.
fn charset_bytes(s: &str, charset: u8) -> Option<Vec<u8>> {
    if charset == 0 {
        return cp1252(s);
    }
    let enc = crate::text::charset_encoding(charset)?;
    let (bytes, _, unmappable) = enc.encode(s);
    (!unmappable).then(|| bytes.into_owned())
}

/// The bytes of the text `s` of a version 7 to 11 file, whose letters
/// are one byte (two in a double-byte set) in the code page of the
/// character set of their font's record (#6429: Thai text went out as
/// "?", only Windows-1252 was written). `known` is the set the font's
/// record already took for another text; with none yet, the first set
/// that holds every letter, which the record then takes. Plain ASCII
/// text fits any set and decides none. `None` when no set fits.
fn old_text_bytes(s: &str, known: Option<u8>) -> Option<(Vec<u8>, Option<u8>)> {
    if s.is_ascii() {
        return Some((s.as_bytes().to_vec(), None));
    }
    match known {
        Some(cs) => charset_bytes(s, cs).map(|b| (b, Some(cs))),
        None => std::iter::once(0)
            .chain(OLD_CHARSETS)
            .find_map(|cs| charset_bytes(s, cs).map(|b| (b, Some(cs)))),
    }
}

/// The one byte a letter of a version 12+ text record takes, or `None`
/// when it must go out as a marked UTF-16 unit: the byte is the letter's
/// own code point, so only U+0000 to U+00FF have one. The program that
/// reads the files takes such a byte as that code point, not as a
/// Windows-1252 byte: curly quotes written as Windows-1252 0x92 and 0x94
/// showed as missing glyphs in its version 18 reader and vanished in
/// its version 21 one (#2124).
fn text_byte(c: char) -> Option<u8> {
    u8::try_from(u32::from(c)).ok()
}

/// A layer or object name: UTF-16 from version 12, 8-bit before.
fn name_bytes(v: Ver, s: &str) -> Vec<u8> {
    if v.unicode() {
        utf16z(s)
    } else {
        let mut b = cp1252(s).unwrap_or_else(|| s.bytes().filter(|c| c.is_ascii()).collect());
        b.push(0);
        b
    }
}

/// A style string argument or record: its length and text (UTF-16 before
/// version 17, counted in units; bytes after).
/// The locale of a text record: a count, then that many UTF-16 units.
fn locale_bytes() -> Vec<u8> {
    let units = utf16(TEXT_LOCALE);
    let mut b = Buf::default();
    b.u32((units.len() / 2) as u32).bytes(&units);
    b.done()
}

/// The locale text records are written with.
const TEXT_LOCALE: &str = "ENU";

/// The two fields after the letter count of a version 16+ run record
/// for a run with the paragraph's own style: no member of its (empty)
/// style applies, and the flags mark a locale (0x04).
const PLAIN_RUN: (u16, u16) = (0, 0x04);

/// The same fields for a run with a style of its own (another colour,
/// font or size than its paragraph): every member of its style applies
/// (0x3fff) and the flags mark a locale and the style (0x04 | 0x10), as
/// the files of the program that reads them hold such runs. Written as
/// a plain run, the style was ignored there and every run of a line
/// took the paragraph's colour (#1297, #1347).
const STYLED_RUN: (u16, u16) = (0x3fff, 0x14);

/// The most style records of their own a version 16+ paragraph can
/// hold besides its plain one: a letter names its record in the 7 high
/// bits of a byte. Letters of further styles take the paragraph's.
const MAX_RUN_STYLES: usize = 127;

/// The style records of a version 16+ paragraph: (letters, style) of
/// each, record 0 the plain one (no style of its own), and the record
/// each run's letters name.
struct RunLooks {
    records: Vec<(usize, Option<String>)>,
    record_of_run: Vec<u8>,
}

fn style_string(v: Ver, s: &str) -> Vec<u8> {
    let mut b = Buf::default();
    if v.byte_strings() {
        b.u32(s.len() as u32).bytes(s.as_bytes());
    } else {
        let units: Vec<u8> = utf16(s);
        b.u32((units.len() / 2) as u32).bytes(&units);
    }
    b.done()
}

/// A random-looking GUID (version 4, as files carry them, in the byte
/// order files store), the same for the same seed and counter.
fn guid(seed: u64, n: u64) -> [u8; 16] {
    let mut x = seed ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut out = [0u8; 16];
    for chunk in out.chunks_mut(8) {
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 33;
        x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        x ^= x >> 33;
        chunk.copy_from_slice(&x.to_le_bytes());
    }
    // Version 4 in the high bits of the third field, variant 10 in the
    // fourth.
    out[7] = (out[7] & 0x0f) | 0x40;
    out[8] = (out[8] & 0x3f) | 0x80;
    out
}

// ---- chunk tree --------------------------------------------------------

#[derive(Debug, Clone)]
enum Node {
    Chunk([u8; 4], Vec<u8>),
    List([u8; 4], Vec<Node>),
    /// A list whose body after its type is a record, not chunks (the
    /// style table before version 16).
    RawList([u8; 4], Vec<u8>),
}

fn chunk(id: &[u8; 4], data: Vec<u8>) -> Node {
    Node::Chunk(*id, data)
}

fn list(kind: &[u8; 4], children: Vec<Node>) -> Node {
    Node::List(*kind, children)
}

fn put_chunk(out: &mut Vec<u8>, id: &[u8], payload: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
}

fn serialize(nodes: &[Node], out: &mut Vec<u8>) {
    for n in nodes {
        match n {
            Node::Chunk(id, data) => put_chunk(out, id, data),
            Node::List(kind, children) => {
                let mut body = kind.to_vec();
                serialize(children, &mut body);
                put_chunk(out, b"LIST", &body);
            }
            Node::RawList(kind, data) => {
                let mut body = kind.to_vec();
                body.extend_from_slice(data);
                put_chunk(out, b"LIST", &body);
            }
        }
    }
}

/// `nodes` as the inflated stream of a `cmpr` list: each chunk's size field
/// holds the index of its size in a pool (every chunk and list in order,
/// lists before their children), padding as in the plain stream.
fn serialize_indexed(nodes: &[Node], out: &mut Vec<u8>, pool: &mut Vec<u32>) {
    for n in nodes {
        let index = pool.len();
        pool.push(0);
        let (id, start): (&[u8], usize) = match n {
            Node::Chunk(id, _) => (id, out.len() + 8),
            Node::List(..) | Node::RawList(..) => (b"LIST", out.len() + 8),
        };
        out.extend_from_slice(id);
        out.extend_from_slice(&(index as u32).to_le_bytes());
        match n {
            Node::Chunk(_, data) => out.extend_from_slice(data),
            Node::List(kind, children) => {
                out.extend_from_slice(kind);
                serialize_indexed(children, out, pool);
            }
            Node::RawList(kind, data) => {
                out.extend_from_slice(kind);
                out.extend_from_slice(data);
            }
        }
        let size = out.len() - start;
        pool[index] = size as u32;
        if size % 2 == 1 {
            out.push(0);
        }
    }
}

/// A `CPng` block: the tag, `01 00 04 00` and the zlib stream of `data`.
fn cpng(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut b = b"CPng\x01\x00\x04\x00".to_vec();
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    // Writing to memory does not fail.
    let _ = enc.write_all(data);
    b.extend_from_slice(&enc.finish().unwrap_or_default());
    b
}

/// A `LIST cmpr` holding `nodes` compressed: the two (compressed,
/// inflated) size pairs, then the chunk stream's `CPng` block and the size
/// pool's, as RIFF files (and version 14 and 15 RIFF streams) hold them.
/// With no nodes both streams are empty.
fn cmpr(nodes: &[Node]) -> Node {
    let mut stream = Vec::new();
    let mut pool = Vec::new();
    serialize_indexed(nodes, &mut stream, &mut pool);
    let pool: Vec<u8> = pool.iter().flat_map(|s| s.to_le_bytes()).collect();
    let (a, b) = (cpng(&stream), cpng(&pool));
    let mut body = Vec::with_capacity(16 + a.len() + b.len());
    for (c, u) in [(a.len(), stream.len()), (b.len(), pool.len())] {
        body.extend_from_slice(&(c as u32).to_le_bytes());
        body.extend_from_slice(&(u as u32).to_le_bytes());
    }
    body.extend_from_slice(&a);
    body.extend_from_slice(&b);
    Node::RawList(*b"cmpr", body)
}

/// `sumi`, the last chunk of RIFF files (before version 14): the box of
/// the first page's drawing (left, top, right, bottom in coordinate units
/// from the page centre), two u16 1, a flag (0), the time saved (Unix
/// seconds), two zero words, the version x 100, a build number, a zero
/// word, the locale (1033), a zero word and the version again: 60 bytes
/// in every version 7 to 13, as the files of those versions saved by the
/// program that reads them and a real version 11 file hold (a real
/// version 9 file stops after 52). Shorter records (44 bytes up to 9 and
/// 56 in 10 and 11, with a zero time and build) were written until
/// 2026-10-29 (#1139).
fn sumi(v: Ver, doc: &Document) -> Vec<u8> {
    let (bbox, centre) = doc
        .pages
        .first()
        .map(|p| {
            let b = doc
                .content_bounds(p.id)
                .ok()
                .flatten()
                .unwrap_or(Rect::ZERO);
            (b, Point::new(p.size.width / 2.0, p.size.height / 2.0))
        })
        .unwrap_or((Rect::ZERO, Point::ZERO));
    let u = |mm: f64| (mm * UNITS_PER_MM).round() as i32;
    let mut b = Buf::default();
    b.i32(u(bbox.x0 - centre.x))
        .i32(u(bbox.y1 - centre.y))
        .i32(u(bbox.x1 - centre.x))
        .i32(u(bbox.y0 - centre.y));
    b.u16(1).u16(1).u32(0).u32(save_time()).u32(0).u32(0);
    b.u32(u32::from(v.0) * 100).u32(build_number());
    b.u32(0).u32(1033).u32(0);
    b.u32(u32::from(v.0) * 100);
    b.done()
}

/// The time a file is saved, in Unix seconds (`web_time`: the browser
/// build has no system clock in `std`).
fn save_time() -> u32 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs().min(u64::from(u32::MAX)) as u32)
}

/// The build number `sumi` carries: TraceDraw's version as one number
/// (0.24.1 is 2401), never 0 as the files of the program that reads them
/// never hold 0 there.
fn build_number() -> u32 {
    let mut parts = env!("CARGO_PKG_VERSION")
        .split('.')
        .map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor, patch) = (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    );
    ((major * 100 + minor) * 100 + patch).max(1)
}

/// RIFF streams before version 16 keep their contents in two compressed
/// lists after the picture and info: the first with the bitmaps (or
/// nothing), the second with the document tables and the pages.
fn compress_riff(tree: Vec<Node>) -> Vec<Node> {
    const INFO: [u8; 4] = *b"INFO";
    const BMPT: [u8; 4] = *b"bmpt";
    let mut head = Vec::new();
    let mut bitmaps = Vec::new();
    let mut body = Vec::new();
    for n in tree {
        match &n {
            Node::Chunk(id, _) if [b"vrsn", b"DISP"].contains(&id) => head.push(n),
            Node::List(INFO, _) => head.push(n),
            Node::List(BMPT, _) => bitmaps.push(n),
            _ => body.push(n),
        }
    }
    head.push(cmpr(&bitmaps));
    head.push(cmpr(&body));
    head
}

/// A RIFF file of the form type and chunks.
fn riff_file(form: [u8; 4], nodes: &[Node]) -> Vec<u8> {
    let mut body = form.to_vec();
    serialize(nodes, &mut body);
    let mut out = Vec::with_capacity(body.len() + 8);
    put_chunk(&mut out, b"RIFF", &body);
    out
}

/// The data files of a version 16+ archive, in the order they are listed.
#[derive(Default)]
struct DataFiles {
    names: Vec<String>,
    data: Vec<Vec<u8>>,
}

impl DataFiles {
    fn index(&mut self, name: &str) -> usize {
        match self.names.iter().position(|n| n == name) {
            Some(i) => i,
            None => {
                self.names.push(name.to_string());
                self.data.push(Vec::new());
                self.names.len() - 1
            }
        }
    }
}

/// Version 16+: the RIFF stream with every chunk a 16-byte record. Up to
/// 8 bytes stay in the record (stream 0xFFFFFFFF); larger payloads go to
/// the data file of their top-level list (the bitmaps, the document
/// tables, the master page, each page).
fn pack_redirected(v: Ver, tree: &[Node]) -> (Vec<u8>, DataFiles) {
    let mut files = DataFiles::default();
    let mut body = v.form().to_vec();
    let mut page = 0usize;
    for node in tree {
        let file = match node {
            Node::List(kind, _) => match kind {
                b"bmpt" => Some("Bitmaps.dat".to_string()),
                b"doc " => Some("data1.dat".to_string()),
                b"page" => {
                    page += 1;
                    Some(if page == 1 {
                        "masterPage.dat".to_string()
                    } else {
                        format!("page{}.dat", page - 1)
                    })
                }
                _ => None,
            },
            _ => None,
        };
        let index = file.map(|f| files.index(&f));
        redirect(std::slice::from_ref(node), index, &mut files, &mut body);
    }
    let mut out = Vec::with_capacity(body.len() + 8);
    put_chunk(&mut out, b"RIFF", &body);
    (out, files)
}

fn redirect(nodes: &[Node], file: Option<usize>, files: &mut DataFiles, out: &mut Vec<u8>) {
    for n in nodes {
        match n {
            Node::List(kind, children) => {
                let mut body = kind.to_vec();
                redirect(children, file, files, &mut body);
                put_chunk(out, b"LIST", &body);
            }
            Node::RawList(kind, data) => {
                let mut body = kind.to_vec();
                body.extend_from_slice(data);
                put_chunk(out, b"LIST", &body);
            }
            Node::Chunk(id, data) => {
                let mut rec = Buf::default();
                match file.and_then(|f| files.data.get_mut(f).map(|d| (f, d))) {
                    Some((f, d)) if data.len() > 8 => {
                        let ofs = d.len();
                        d.extend_from_slice(data);
                        rec.u32(f as u32)
                            .u32(data.len() as u32)
                            .u32(ofs as u32)
                            .u32(0);
                    }
                    _ => {
                        let mut inline = data.clone();
                        inline.resize(8, 0);
                        rec.u32(u32::MAX)
                            .u32(data.len().min(8) as u32)
                            .bytes(&inline[..8]);
                    }
                }
                put_chunk(out, id, &rec.done());
            }
        }
    }
}

/// `DISP`: the picture of a RIFF file (before version 14): a u32 8, then a
/// device-independent bitmap of the drawing fitted into a square on white,
/// 8 bits with a 256-colour palette in every version, 96 pixels before
/// version 13 and 128 in 13, as the files of those versions saved by the
/// program that reads them hold (its version 13 files hold an 8-bit
/// picture too; a 24-bit one was written in 13 until 2026-10-29).
fn disp(v: Ver, png: &[u8]) -> Option<Vec<u8>> {
    let pm = tiny_skia::Pixmap::decode_png(png).ok()?;
    let (sw, sh) = (pm.width() as f64, pm.height() as f64);
    let side: usize = if v.0 >= 13 { 128 } else { 96 };
    let scale = (side as f64 / sw).min(side as f64 / sh);
    let (dw, dh) = (sw * scale, sh * scale);
    let (ox, oy) = ((side as f64 - dw) / 2.0, (side as f64 - dh) / 2.0);
    let px = pm.pixels();
    // The picture's colour at square pixel (x, y), top-down, on white.
    let sample = |x: usize, y: usize| -> [u8; 3] {
        let fx = (x as f64 + 0.5 - ox) / scale;
        let fy = (y as f64 + 0.5 - oy) / scale;
        if fx < 0.0 || fy < 0.0 || fx >= sw || fy >= sh {
            return [255, 255, 255];
        }
        let i = fy as usize * pm.width() as usize + fx as usize;
        match px.get(i) {
            Some(p) => {
                let c = p.demultiply();
                let a = u32::from(c.alpha());
                let w = |v: u8| ((u32::from(v) * a + 255 * (255 - a)) / 255) as u8;
                [w(c.red()), w(c.green()), w(c.blue())]
            }
            None => [255, 255, 255],
        }
    };
    let bpp: u16 = 8;
    let row = (side * usize::from(bpp) / 8).div_ceil(4) * 4;
    let colours: u32 = 256;
    let mut b = Vec::new();
    b.extend_from_slice(&8u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(side as i32).to_le_bytes());
    b.extend_from_slice(&(side as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&bpp.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&((row * side) as u32).to_le_bytes());
    b.extend_from_slice(&3780i32.to_le_bytes());
    b.extend_from_slice(&3780i32.to_le_bytes());
    b.extend_from_slice(&colours.to_le_bytes());
    b.extend_from_slice(&0u32.to_le_bytes());
    // The 8-bit palette: a 6 x 6 x 6 colour cube, then 40 greys.
    let level = |i: usize| (i * 51) as u8;
    for i in 0..216 {
        let (r, g, bl) = (level(i / 36), level(i / 6 % 6), level(i % 6));
        b.extend_from_slice(&[bl, g, r, 0]);
    }
    for i in 0..40u32 {
        let g = (i * 255 / 39) as u8;
        b.extend_from_slice(&[g, g, g, 0]);
    }
    let nearest = |c: [u8; 3]| -> u8 {
        let cube = |v: u8| (u32::from(v) + 25) / 51;
        let idx = cube(c[0]) * 36 + cube(c[1]) * 6 + cube(c[2]);
        let grey = (u32::from(c[0]) + u32::from(c[1]) + u32::from(c[2])) / 3;
        let spread = c
            .iter()
            .map(|v| (i32::from(*v) - grey as i32).abs())
            .max()
            .unwrap_or(0);
        if spread < 8 {
            (216 + (grey * 39 + 127) / 255) as u8
        } else {
            idx as u8
        }
    };
    for y in (0..side).rev() {
        let start = b.len();
        for x in 0..side {
            b.push(nearest(sample(x, y)));
        }
        b.resize(start + row, 0);
    }
    Some(b)
}

/// A PNG picture as a 24-bit bottom-up BMP file on white (the thumbnails
/// of version 14 and 15 packages), or `None` when it cannot be decoded.
fn png_to_bmp(png: &[u8]) -> Option<Vec<u8>> {
    let pm = tiny_skia::Pixmap::decode_png(png).ok()?;
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut b = Vec::with_capacity(size);
    b.extend_from_slice(b"BM");
    b.extend_from_slice(&(size as u32).to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&54u32.to_le_bytes());
    b.extend_from_slice(&40u32.to_le_bytes());
    b.extend_from_slice(&(w as i32).to_le_bytes());
    b.extend_from_slice(&(h as i32).to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&24u16.to_le_bytes());
    b.extend_from_slice(&[0; 4]);
    b.extend_from_slice(&((row * h) as u32).to_le_bytes());
    // 72 pixels per inch, no palette.
    b.extend_from_slice(&2835i32.to_le_bytes());
    b.extend_from_slice(&2835i32.to_le_bytes());
    b.extend_from_slice(&[0; 8]);
    let px = pm.pixels();
    for y in (0..h).rev() {
        let start = b.len();
        for x in 0..w {
            let c = px.get(y * w + x)?.demultiply();
            let a = u32::from(c.alpha());
            let on_white = |v: u8| ((u32::from(v) * a + 255 * (255 - a)) / 255) as u8;
            b.extend_from_slice(&[on_white(c.blue()), on_white(c.green()), on_white(c.red())]);
        }
        b.resize(start + row, 0);
    }
    Some(b)
}

/// `metadata/metadata.xml` of version 14 and 15 packages: a summary of
/// the drawing (fonts used, title, the version that wrote it, pages,
/// layers and the first page's size in coordinate units).
fn summary_xml(v: Ver, doc: &Document) -> String {
    let mut fonts: Vec<String> = Vec::new();
    fn walk(shapes: &[tracedraw_core::Shape], fonts: &mut Vec<String>) {
        for s in shapes {
            match &s.kind {
                tracedraw_core::ShapeKind::Text { spans, .. } => {
                    for sp in spans {
                        if !fonts.contains(&sp.font_family) {
                            fonts.push(sp.font_family.clone());
                        }
                    }
                }
                tracedraw_core::ShapeKind::Group { children } => walk(children, fonts),
                _ => {}
            }
        }
    }
    let mut layers = 0;
    for p in &doc.pages {
        for l in &p.layers {
            layers += 1;
            walk(&l.shapes, &mut fonts);
        }
    }
    fonts.sort();
    let bag = if fonts.is_empty() {
        "                <rdf:Bag />\n".to_string()
    } else {
        let mut b = String::from("                <rdf:Bag>\n");
        for f in &fonts {
            b.push_str(&format!(
                "                    <rdf:li>{}</rdf:li>\n",
                xml_escape(f)
            ));
        }
        b.push_str("                </rdf:Bag>\n");
        b
    };
    let (w, h) = doc
        .pages
        .first()
        .map(|p| (p.size.width, p.size.height))
        .unwrap_or((0.0, 0.0));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n    <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n        <rdf:Description rdf:about=\"\" xmlns=\"{TEXTINFO_NS}\">\n            <FontsUsed>\n{bag}            </FontsUsed>\n            <Title>{}</Title>\n            <AppVersion>{ver}</AppVersion>\n            <CoreVersion>{ver}</CoreVersion>\n            <NumPages>{}</NumPages>\n            <NumLayers>{layers}</NumLayers>\n            <PageWidth>{}</PageWidth>\n            <PageHeight>{}</PageHeight>\n        </rdf:Description>\n    </rdf:RDF>\n</x:xmpmeta>\n",
        xml_escape(&doc.title),
        doc.pages.len(),
        (w * UNITS_PER_MM).round() as i64,
        (h * UNITS_PER_MM).round() as i64,
        ver = u32::from(v.0) * 100,
    )
}

/// Versions 14 and 15: the RIFF stream stored, its pictures as BMP files,
/// a summary, the names and an empty link list, as files of these versions
/// hold them.
/// `own`: the package's members of TraceDraw's own (see
/// [`crate::kept_blends`] and [`crate::kept_effects`]).
fn zip_v14(
    v: Ver,
    doc: &Document,
    riff: &[u8],
    previews: &Previews,
    own: &[(&str, Vec<u8>)],
) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut ok =
        zip.start_file("content/riffData.cdr", stored).is_ok() && zip.write_all(riff).is_ok();
    let thumbnail = previews
        .thumbnail
        .as_ref()
        .and_then(|p| png_to_bmp(&p.data));
    if let Some(bmp) = thumbnail {
        ok &= zip
            .start_file("metadata/thumbnails/thumbnail.bmp", deflated)
            .is_ok()
            && zip.write_all(&bmp).is_ok();
    }
    for (i, p) in previews.pages.iter().enumerate() {
        if let Some(bmp) = png_to_bmp(&p.data) {
            ok &= zip
                .start_file(format!("metadata/thumbnails/page{}.bmp", i + 1), deflated)
                .is_ok()
                && zip.write_all(&bmp).is_ok();
        }
    }
    let textinfo = textinfo_xml(doc);
    let members: [(&str, String); 3] = [
        ("metadata/metadata.xml", summary_xml(v, doc)),
        ("metadata/textinfo.xml", textinfo),
        (
            "links.xml",
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<linkInfo />\n".to_string(),
        ),
    ];
    for (name, text) in members {
        ok &= zip.start_file(name, deflated).is_ok() && zip.write_all(text.as_bytes()).is_ok();
    }
    for (name, b) in own {
        ok &= zip.start_file(*name, deflated).is_ok() && zip.write_all(b).is_ok();
    }
    match zip.finish() {
        Ok(c) if ok => c.into_inner(),
        _ => Vec::new(),
    }
}

// ---- version 16+ package ---------------------------------------------
//
// Version 16 and later files are a package: a `mimetype` member first and
// stored (not compressed), the drawing under `content/`, pictures under
// `previews/`, colour settings under `color/` and a `META-INF/` folder
// whose `container.xml` names the drawing's root file (the layout of an
// open container format). The strings below are the ones files of these
// versions hold; programs reading such a package look for them.

/// The package's media type, the whole of its `mimetype` member.
const PACKAGE_MEDIA_TYPE: &str = "application/x-vnd.corel.zcf.draw.document+zip";
/// The media type `container.xml` gives the root file.
const ROOT_MEDIA_TYPE: &str = "application/x-vnd.corel.cdr.rootdata";
/// The namespace of the package's own attributes in `container.xml`.
const CONTAINER_NS: &str = "urn:corel:namespaces:zcf:xmlns:container";
/// The namespaces of `metadata.xml` and `textinfo.xml`.
const METADATA_NS: &str = "http://namespace.corel.com/cdr/metadata/1.0/";
const TEXTINFO_NS: &str = "http://namespace.corel.com/Cdr/metadata";

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// `META-INF/container.xml`: the root file, then the thumbnail and the
/// page pictures stored.
fn container_xml(doc: &Document, previews: &Previews) -> String {
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n");
    x.push_str(&format!(
        "<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\" xmlns:crl=\"{CONTAINER_NS}\">\n    <rootfiles>\n"
    ));
    x.push_str(&format!(
        "        <rootfile crl:file-kind=\"main\" full-path=\"content/root.dat\" media-type=\"{ROOT_MEDIA_TYPE}\" />\n"
    ));
    if let Some(t) = &previews.thumbnail {
        x.push_str(&format!(
            "        <rootfile crl:file-kind=\"thumbnail\" crl:image-height=\"{}\" crl:image-width=\"{}\" full-path=\"previews/thumbnail.png\" media-type=\"image/png\" />\n",
            t.height, t.width
        ));
    }
    for (i, p) in previews.pages.iter().enumerate() {
        let name = doc
            .pages
            .get(i)
            .map(|pg| pg.name.clone())
            .unwrap_or_else(|| format!("Page {}", i + 1));
        let name = xml_escape(&name);
        x.push_str(&format!(
            "        <rootfile crl:caption=\":[{name}];\" crl:file-kind=\"page\" crl:image-height=\"{}\" crl:image-width=\"{}\" crl:index=\"{}\" full-path=\"previews/page{}.png\" media-type=\"image/png\" />\n",
            p.height,
            p.width,
            i + 1,
            i + 1
        ));
    }
    x.push_str("    </rootfiles>\n</container>\n");
    x
}

/// `META-INF/metadata.xml`: the format and the version that wrote the
/// file (`CoreVersion`, in hundreds), the title and the document
/// information (#3411) under the standard XMP properties: author
/// (`dc:creator`), subject (`dc:description`), keywords (`dc:subject`),
/// copyright (`dc:rights`), notes (`exif:UserComment`) and rating
/// (`xmp:Rating`); empty fields are left out.
fn metadata_xml(v: Ver, doc: &Document) -> String {
    let md = &doc.metadata;
    let alt = |tag: &str, value: &str| {
        format!(
            "            <{tag}>\n                <rdf:Alt>\n                    <rdf:li xml:lang=\"x-default\">{}</rdf:li>\n                </rdf:Alt>\n            </{tag}>\n",
            xml_escape(value)
        )
    };
    let list = |tag: &str, kind: &str, values: Vec<&str>| {
        let mut x = format!("            <{tag}>\n                <rdf:{kind}>\n");
        for v in values {
            x.push_str(&format!(
                "                    <rdf:li>{}</rdf:li>\n",
                xml_escape(v)
            ));
        }
        x.push_str(&format!("                </rdf:{kind}>\n            </{tag}>\n"));
        x
    };
    let mut info = String::new();
    let author = md.author.trim();
    if !author.is_empty() {
        info.push_str(&list("dc:creator", "Seq", vec![author]));
    }
    if !md.subject.trim().is_empty() {
        info.push_str(&alt("dc:description", md.subject.trim()));
    }
    let keywords: Vec<&str> = md
        .keywords
        .split([',', ';'])
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .collect();
    if !keywords.is_empty() {
        info.push_str(&list("dc:subject", "Bag", keywords));
    }
    if !md.copyright.trim().is_empty() {
        info.push_str(&alt("dc:rights", md.copyright.trim()));
    }
    if !md.notes.trim().is_empty() {
        info.push_str(&alt("exif:UserComment", md.notes.trim()));
    }
    if md.rating > 0 {
        info.push_str(&format!(
            "            <xmp:Rating>{}</xmp:Rating>\n",
            md.rating.min(5)
        ));
    }
    // The notes' namespace is declared only when there are notes.
    let exif = if info.contains("<exif:") {
        " xmlns:exif=\"http://ns.adobe.com/exif/1.0/\""
    } else {
        ""
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n    <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n        <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"{exif} xmlns:cdr=\"{METADATA_NS}\">\n            <dc:format>{PACKAGE_MEDIA_TYPE}</dc:format>\n            <cdr:CoreVersion>{}</cdr:CoreVersion>\n{}{info}        </rdf:Description>\n    </rdf:RDF>\n</x:xmpmeta>\n",
        u32::from(v.0) * 100,
        alt("dc:title", &doc.title)
    )
}

/// `META-INF/textinfo.xml`: the names of objects and layers (pages keep
/// theirs in the drawing; their default names are not listed).
fn textinfo_xml(doc: &Document) -> String {
    let mut objects: Vec<String> = Vec::new();
    let mut layers: Vec<String> = Vec::new();
    fn names(shapes: &[tracedraw_core::Shape], out: &mut Vec<String>) {
        for s in shapes {
            if let Some(n) = s.name.as_deref().filter(|n| !n.is_empty()) {
                out.push(n.to_string());
            }
            if let tracedraw_core::ShapeKind::Group { children } = &s.kind {
                names(children, out);
            }
        }
    }
    for p in &doc.pages {
        for l in &p.layers {
            if !layers.contains(&l.name) {
                layers.push(l.name.clone());
            }
            names(&l.shapes, &mut objects);
        }
    }
    objects.sort();
    objects.dedup();
    let bag = |items: &[String]| -> String {
        if items.is_empty() {
            "                <rdf:Bag />\n".to_string()
        } else {
            let mut b = String::from("                <rdf:Bag>\n");
            for i in items {
                b.push_str(&format!(
                    "                    <rdf:li>{}</rdf:li>\n",
                    xml_escape(i)
                ));
            }
            b.push_str("                </rdf:Bag>\n");
            b
        }
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n    <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n        <rdf:Description rdf:about=\"\" xmlns=\"{TEXTINFO_NS}\">\n            <ObjectNames>\n{}            </ObjectNames>\n            <LayerNames>\n{}            </LayerNames>\n            <PageNames>\n                <rdf:Bag />\n            </PageNames>\n        </rdf:Description>\n    </rdf:RDF>\n</x:xmpmeta>\n",
        bag(&objects),
        bag(&layers)
    )
}

/// `styles/document.cdss`: the document's default styles (graphic,
/// artistic and paragraph text, artistic media, callouts, dimensions, bar
/// and QR codes) and its colour styles, as JSON. Every file of versions 17
/// to 26 holds these styles with the same fields; the values are the ones
/// most files hold (black fill and hairline outline, 12 pt text, ...),
/// and `version` is the file's (in hundreds).
const DOCUMENT_STYLES: &str = include_str!("document_styles.json");

fn document_styles(v: Ver) -> String {
    DOCUMENT_STYLES.replacen(
        "\"version\": 0,",
        &format!("\"version\": {},", u32::from(v.0) * 100),
        1,
    )
}

/// `color/docPalette.xml`: the document palette (empty: the colours a
/// drawing uses live in its fills).
const DOC_PALETTE_XML: &str = "<?xml version=\"1.0\"?>\r\n<palette guid=\"3f8e2a71-6c4d-4b19-a0e5-9d2c7b61f483\" name=\"Document Palette\"/>\r\n";

/// `color/color.xml` naming the document's CMYK profile, when it carries
/// one (stored under `color/profiles/cmyk/`), before the colour model, as
/// files with profiles have it. The colour model is the document's
/// primary colour mode: an RGB document was written as a CMYK one, and
/// a reader showed what it could not read as an object's own colour (the
/// contents of a clip frame under the colour eyedropper) in CMYK (#3425).
fn color_xml(doc: &Document) -> String {
    let cmyk = doc
        .cmyk_profile
        .as_ref()
        .map(|p| {
            format!(
                "<ColorProfile id=\"Cmyk\">{}</ColorProfile>",
                xml_escape(&p.name)
            )
        })
        .unwrap_or_default();
    match doc.metadata.primary_color_mode {
        // An RGB document names the profiles its colours are in, in the
        // order files hold them: with the colour model alone, a program
        // of version 20 was reported never to finish opening the file
        // (#5456).
        tracedraw_core::document::PrimaryColorMode::Rgb => COLOR_XML
            .replacen("<ColorModel>Cmyk<", "<ColorModel>Rgb<", 1)
            .replacen(
                "<ColorContext>",
                &format!(
                    "<ColorContext><ColorProfile id=\"Rgb\">{RGB_PROFILE_NAME}</ColorProfile>{cmyk}<ColorProfile id=\"Grayscale\">{GRAY_PROFILE_NAME}</ColorProfile>"
                ),
                1,
            ),
        tracedraw_core::document::PrimaryColorMode::Cmyk => {
            COLOR_XML.replacen("<ColorContext>", &format!("<ColorContext>{cmyk}"), 1)
        }
    }
}

/// The names files give the standard RGB profile and the usual grayscale
/// one in `color/color.xml` (no profile member goes with them).
const RGB_PROFILE_NAME: &str = "sRGB IEC61966-2.1";
const GRAY_PROFILE_NAME: &str = "Dot Gain 15%";

/// The member a CMYK profile is stored as: its name in lower-case letters
/// and digits (`uswebcoatedswopv2.icc`).
fn cmyk_profile_member(name: &str) -> String {
    let file: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let file = if file.is_empty() {
        "profile".to_string()
    } else {
        file
    };
    format!("color/profiles/cmyk/{file}.icc")
}

/// `color/color.xml`: the colour model of the document and which kinds of
/// colour its objects use.
const COLOR_XML: &str = "<Color><ColorContext><ColorModel>Cmyk</ColorModel><RenderingIntent>RelativeColorimetric</RenderingIntent></ColorContext><HasRgbObjects>true</HasRgbObjects><HasCmykObjects>true</HasCmykObjects><HasGrayscaleObjects>false</HasGrayscaleObjects></Color>\r\n";

/// The drawing's font ids by family and the (font id, style flags) of
/// its text runs, for the package's font members.
type FontUses<'a> = (&'a [(u16, String)], &'a [(u16, u32)]);

fn zip_v16(
    v: Ver,
    doc: &Document,
    root: &[u8],
    files: &DataFiles,
    previews: &Previews,
    (font_ids, font_uses): FontUses,
    own: &[(&str, Vec<u8>)],
) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let deflated = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut ok = zip.start_file("mimetype", stored).is_ok()
        && zip.write_all(PACKAGE_MEDIA_TYPE.as_bytes()).is_ok();
    for (name, data) in files.names.iter().zip(&files.data) {
        ok &= zip
            .start_file(format!("content/data/{name}"), deflated)
            .is_ok()
            && zip.write_all(data).is_ok();
    }
    for (name, data) in fonts::members(&previews.fonts, previews.embed_fonts, font_ids, font_uses) {
        ok &= zip.start_file(name, deflated).is_ok() && zip.write_all(&data).is_ok();
    }
    ok &= zip.start_file("content/dataFileList.dat", deflated).is_ok()
        && zip.write_all(files.names.join("\n").as_bytes()).is_ok();
    ok &= zip.start_file("content/root.dat", deflated).is_ok() && zip.write_all(root).is_ok();
    if let Some(t) = &previews.thumbnail {
        ok &= zip.start_file("previews/thumbnail.png", deflated).is_ok()
            && zip.write_all(&t.data).is_ok();
    }
    for (i, p) in previews.pages.iter().enumerate() {
        ok &= zip
            .start_file(format!("previews/page{}.png", i + 1), deflated)
            .is_ok()
            && zip.write_all(&p.data).is_ok();
    }
    ok &= zip.start_file("color/color.xml", deflated).is_ok()
        && zip.write_all(color_xml(doc).as_bytes()).is_ok();
    if let Some(p) = &doc.cmyk_profile {
        ok &= zip
            .start_file(cmyk_profile_member(&p.name), deflated)
            .is_ok()
            && zip.write_all(&p.data).is_ok();
    }
    let members: [(&str, String); 6] = [
        ("META-INF/textinfo.xml", textinfo_xml(doc)),
        ("color/docPalette.xml", DOC_PALETTE_XML.to_string()),
        ("styles/document.cdss", document_styles(v)),
        ("META-INF/metadata.xml", metadata_xml(v, doc)),
        (
            "META-INF/links.xml",
            "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<linkInfo />\n".to_string(),
        ),
        ("META-INF/container.xml", container_xml(doc, previews)),
    ];
    for (name, text) in members {
        ok &= zip.start_file(name, deflated).is_ok() && zip.write_all(text.as_bytes()).is_ok();
    }
    for (name, b) in own {
        ok &= zip.start_file(*name, deflated).is_ok() && zip.write_all(b).is_ok();
    }
    match zip.finish() {
        Ok(c) if ok => c.into_inner(),
        _ => Vec::new(),
    }
}

// ---- records -----------------------------------------------------------

/// 12-byte colour record: model, palette, 4 unknown bytes, 4 values. CMYK
/// keeps its percentages (model 2), grey its level (model 9); everything
/// else is written as sRGB (model 5, stored B G R). A spot colour is
/// written as its process stand-in.
fn colour(c: Color) -> [u8; 12] {
    let (model, values) = match c.process() {
        Color::Cmyk { c, m, y, k } => {
            let pct = |x: f32| (x.clamp(0.0, 1.0) * 100.0).round() as u8;
            (2u16, [pct(c), pct(m), pct(y), pct(k)])
        }
        Color::Gray { v } => (9, [(v.clamp(0.0, 1.0) * 255.0).round() as u8, 0, 0, 0]),
        Color::Registration => (2, [100, 100, 100, 100]),
        other => {
            let [r, g, b] = other.to_rgb8();
            (5, [b, g, r, 0])
        }
    };
    let mut out = [0u8; 12];
    out[0..2].copy_from_slice(&model.to_le_bytes());
    out[2..4].copy_from_slice(&5u16.to_le_bytes());
    out[8..12].copy_from_slice(&values);
    out
}

/// Version 13+: a colour as a property list (type 1, then from version 14
/// the id of the palette the colour comes from, type 7), closed by an
/// empty record.
fn colour_props(v: Ver, c: Color) -> Vec<u8> {
    let mut b = Buf::default();
    b.u8(1).u32(12).bytes(&colour(c));
    if v.palette_ids() {
        b.u8(7).u32(16).bytes(&palette_id(c));
    }
    b.u8(0).u32(0);
    b.done()
}

/// The id files of versions 13 to 25 keep after a colour (property 7):
/// one constant for the CMYK colours of their default palette, another
/// for the RGB ones, both the same in files of six different users;
/// zeros for colours of no palette. TraceDraw's CMYK and RGB colours
/// take the two constants, other models zeros.
fn palette_id(c: Color) -> [u8; 16] {
    match c.process() {
        Color::Cmyk { .. } | Color::Registration => PALETTE_CMYK,
        Color::Gray { .. } => [0; 16],
        _ => PALETTE_RGB,
    }
}

/// The master page's `loda` arguments for a solid page background, as
/// version 21 files hold them: 17000, a record tagged 1300 of 651 bytes (1
/// at its start and at byte 12, the colour's property list at byte 568);
/// 12000, zero; and an empty style string.
fn page_background_args(v: Ver, c: Color) -> Vec<(u32, Vec<u8>)> {
    let mut body = vec![0u8; 651];
    body[0] = 1;
    body[12] = 1;
    let props = colour_props(v, c);
    body[568..568 + props.len()].copy_from_slice(&props);
    let mut rec = Buf::default();
    rec.u32(0x514).u32(body.len() as u32).bytes(&body);
    let mut style = Buf::default();
    style.u32(1).u32(2).bytes(b"{}");
    vec![
        (17000, rec.done()),
        (12000, vec![0; 4]),
        (201, style.done()),
    ]
}

/// A colour as style strings write it. A spot ink goes out as its
/// process tint, as the colour records write it, and the registration
/// colour as 100% of each process ink: both used to fall through to RGB,
/// so a spot colour opened as an RGB colour (#5893).
fn colour_spec(c: Color) -> String {
    const NO_ID: &str = "00000000-0000-0000-0000-000000000000";
    match c.process() {
        Color::Registration => format!("CMYK,USER,100,100,100,100,100,{NO_ID}"),
        Color::Cmyk { c, m, y, k } => {
            let pct = |x: f32| (x.clamp(0.0, 1.0) * 100.0).round() as u8;
            format!(
                "CMYK,USER,{},{},{},{},100,{NO_ID}",
                pct(c),
                pct(m),
                pct(y),
                pct(k)
            )
        }
        other => {
            let [r, g, b] = other.to_rgb8();
            format!("RGB255,USER,{r},{g},{b},100,{NO_ID}")
        }
    }
}

/// The colour a fill shows as one colour (gradients: their first stop).
fn fill_colour(fill: &Fill) -> Option<Color> {
    match fill {
        Fill::None => None,
        Fill::Solid(c) => Some(*c),
        Fill::Fountain(f) => f.stops.first().map(|s| s.color),
        other => stand_in_colour(other),
    }
}

/// How many texts of `doc` (inside groups and clip frames and in symbols
/// too) are fitted to a path, which these files get as the outlines of
/// their letters: the records that tie a text to its path are only known
/// as far as reading them needs, not well enough to write one, so the
/// text is no longer editable there (#6812). The app tells the user
/// after saving.
pub fn fitted_texts_saved_as_curves(doc: &Document) -> usize {
    fn count(shapes: &[Shape]) -> usize {
        shapes
            .iter()
            .map(|s| match &s.kind {
                ShapeKind::Text {
                    on_path: Some(_), ..
                } => 1,
                ShapeKind::Group { children } => count(children),
                ShapeKind::ClipFrame { frame, contents } => {
                    count(std::slice::from_ref(&**frame)) + count(contents)
                }
                _ => 0,
            })
            .sum()
    }
    doc.pages
        .iter()
        .flat_map(|p| &p.layers)
        .map(|l| count(&l.shapes))
        .sum::<usize>()
        + doc
            .symbols
            .iter()
            .map(|s| count(std::slice::from_ref(&s.shape)))
            .sum::<usize>()
}

/// How many objects of `doc` (inside groups and clip frames and in
/// symbols too) have a mesh fill, which these files get as one colour,
/// the mesh's mean colour: the records of mesh fill objects are only
/// known as far as reading them needs (`docs/cdr-format.md`, object type
/// 0x20), not well enough to write one (discussion #2073). The app tells
/// the user after saving.
pub fn mesh_fills_kept_as_one_colour(doc: &Document) -> usize {
    fn count(shapes: &[Shape]) -> usize {
        shapes
            .iter()
            .map(|s| {
                let own = usize::from(matches!(s.fill, Fill::Mesh(_)));
                own + match &s.kind {
                    ShapeKind::Group { children } => count(children),
                    ShapeKind::ClipFrame { frame, contents } => {
                        count(std::slice::from_ref(&**frame)) + count(contents)
                    }
                    _ => 0,
                }
            })
            .sum()
    }
    doc.pages
        .iter()
        .flat_map(|p| &p.layers)
        .map(|l| count(&l.shapes))
        .sum::<usize>()
        + doc
            .symbols
            .iter()
            .map(|s| count(std::slice::from_ref(&s.shape)))
            .sum::<usize>()
}

/// The one colour written for a fill these files cannot hold yet: the
/// mean colour of a bitmap pattern's tile, the middle of a texture's or a
/// two-colour pattern's colours, the mean of a mesh's node colours
/// (weighed by their opacity), else its preview colour.
fn stand_in_colour(fill: &Fill) -> Option<Color> {
    use tracedraw_core::style::{lerp_color, Pattern};
    match fill {
        Fill::Mesh(m) => m.mean_color().or_else(|| fill.preview_color()),
        Fill::Pattern(Pattern::Bitmap { png, .. }) => {
            let pm = tiny_skia::Pixmap::decode_png(png).ok()?;
            let (mut sum, mut weight) = ([0.0f64; 3], 0.0f64);
            for p in pm.pixels() {
                let p = p.demultiply();
                let a = p.alpha() as f64 / 255.0;
                sum[0] += p.red() as f64 * a;
                sum[1] += p.green() as f64 * a;
                sum[2] += p.blue() as f64 * a;
                weight += a;
            }
            if weight <= 0.0 {
                return fill.preview_color();
            }
            let c = |v: f64| (v / weight).round().clamp(0.0, 255.0) as u8;
            Some(Color::rgb8(c(sum[0]), c(sum[1]), c(sum[2])))
        }
        Fill::Pattern(Pattern::TwoColor { front, back, .. }) => {
            Some(lerp_color(*front, *back, 0.5))
        }
        Fill::Texture(t) => Some(lerp_color(t.color_a, t.color_b, 0.5)),
        other => other.preview_color(),
    }
}

/// `pref` (version 16+, after `mcfg`): the document's preferences as
/// pairs of NUL-terminated UTF-16 strings, a key and its value. Files hold
/// up to a hundred and fifty; the three every file of versions 17 to 26
/// holds are written, with the values they hold.
const PREFERENCES: [(&str, &str); 3] = [
    ("Options - General/EmbedFontsOnSave", "1"),
    ("Options - View/SimulateOverprints", "0"),
    ("Options - View/ViewQuality", "4"),
];

fn pref() -> Vec<u8> {
    let mut b = Vec::new();
    for (k, val) in PREFERENCES {
        for s in [k, val] {
            for u in s.encode_utf16() {
                b.extend_from_slice(&u.to_le_bytes());
            }
            b.extend_from_slice(&[0, 0]);
        }
    }
    b
}

fn fountain_type(kind: FountainKind) -> u8 {
    match kind {
        FountainKind::Linear => 1,
        // Colour points are written as a radial gradient (`to_plain`).
        FountainKind::Radial | FountainKind::Points => 2,
        FountainKind::Conical => 3,
        // A shaped gradient is written as a square one (`Fountain::to_plain`).
        FountainKind::Square | FountainKind::Shaped | FountainKind::Diamond => 4,
    }
}

/// [`fild`] for the reader's tests: a fill record of version `v`.
#[cfg(test)]
pub(crate) fn fild_of_version(v: u16, id: u32, fill: &Fill) -> Vec<u8> {
    fild(Ver(v), id, fill)
}

/// A text whose characters' own outlines are dashed, as the object's
/// outline (#5138): the style string's character outline is written
/// without a dash pattern (its layout is not known), so the program that
/// reads the file drew it solid. When every outlined run has the same
/// dashed outline, the object takes it, whose record holds the dashes.
/// The runs keep it too, and runs without an outline of their own take
/// a dashed object outline: the program draws a text's outline from its
/// characters' pen and the dashes from the object's record, as its own
/// files hold them, and with the characters' width 0 it drew no outline
/// at all (#5430). `None` when nothing changes.
fn dashed_outline_on_object(s: &Shape) -> Option<Shape> {
    let ShapeKind::Text { spans, .. } = &s.kind else {
        return None;
    };
    let dashed = |o: &Option<Stroke>| o.as_ref().is_some_and(|o| o.width > 0.0 && !o.dash.is_empty());
    let runs_dashed = spans.iter().any(|sp| dashed(&sp.outline));
    // A solid outline of the object's own goes on the characters too
    // (#6701: with their width 0 the program drew none, dashed or not).
    let object_pen = s.stroke.as_ref().is_some_and(|o| o.width > 0.0);
    if !runs_dashed && !object_pen {
        return None;
    }
    let mut out = s.clone();
    if runs_dashed {
        let first = spans.iter().find_map(|sp| sp.outline.clone().filter(|o| o.width > 0.0))?;
        let all_same = spans
            .iter()
            .filter(|sp| sp.char_count() > 0)
            .all(|sp| sp.outline.as_ref() == Some(&first));
        if all_same {
            out.stroke = Some(first);
        }
    }
    let pen = out.stroke.clone().filter(|o| o.width > 0.0);
    let ShapeKind::Text { spans, .. } = &mut out.kind else {
        return None;
    };
    if let Some(pen) = pen {
        for sp in spans.iter_mut() {
            if sp.outline.is_none() && sp.char_count() > 0 {
                sp.outline = Some(pen.clone());
            }
        }
    }
    (out != *s).then_some(out)
}

/// Text whose letters all have one width other than their own (#2190),
/// with that width on the object instead: the records hold no character
/// width, so the text came back as wide as its font draws it and ended
/// somewhere else. Stretched about its origin, the object shows the same
/// letters in the same places. Text in a frame keeps its frame and its
/// own widths are left out, as before. `None` when nothing changes.
fn letter_width_on_object(s: &Shape) -> Option<Shape> {
    let ShapeKind::Text {
        spans,
        origin,
        frame: None,
        on_path: None,
        ..
    } = &s.kind
    else {
        return None;
    };
    let mut filled = spans.iter().filter(|sp| sp.char_count() > 0);
    let w = filled.next()?.width_pct;
    if !(w.is_finite() && w > 0.0)
        || (w - 100.0).abs() < 1e-6
        || filled.any(|sp| (sp.width_pct - w).abs() > 1e-6)
    {
        return None;
    }
    let origin = *origin;
    let mut out = s.clone();
    out.transform = s.transform
        * Affine::translate(origin.to_vec2())
        * Affine::scale_non_uniform(w / 100.0, 1.0)
        * Affine::translate(-origin.to_vec2());
    if let ShapeKind::Text { spans, .. } = &mut out.kind {
        for sp in spans.iter_mut() {
            sp.width_pct = 100.0;
        }
    }
    Some(out)
}

/// A linear fountain placed by its nodes as the fill records can hold
/// it (#5125): its angle and an edge pad for a run shorter than the
/// object's box along that angle (`page_box`), the nodes dropped. The
/// records keep no nodes, so the run spread over the whole object (a
/// circle fading out over its lower half came back fading over all of
/// it). A run off the box's centre keeps its length only.
fn linear_handles_as_pad(f: &mut tracedraw_core::Fountain, page_box: Rect) {
    if f.kind != tracedraw_core::FountainKind::Linear {
        return;
    }
    let Some(h) = f.handles else {
        return;
    };
    let s = tracedraw_core::Fountain::rel_to_page(page_box, h.start);
    let e = tracedraw_core::Fountain::rel_to_page(page_box, h.end);
    let d = e - s;
    let run = d.hypot();
    if !(run.is_finite() && run > 1e-9) {
        return;
    }
    let (ca, sa) = (d.x / run, d.y / run);
    let whole = page_box.width() * ca.abs() + page_box.height() * sa.abs();
    f.angle = d.y.atan2(d.x).to_degrees();
    f.edge_pad = if whole > run {
        ((whole - run) / (2.0 * whole)).clamp(0.0, 0.49)
    } else {
        0.0
    };
    f.handles = None;
}

/// `fild`: a fill record. See `docs/cdr-format.md` for both layouts.
fn fild(v: Ver, id: u32, fill: &Fill) -> Vec<u8> {
    fild_framed(v, id, fill, None)
}

/// [`fild`]; `frame` (version 16+, a linear fountain with colours that are
/// not all opaque) is the fill's run in the object's box as the block
/// after its colours holds it (see [`fountain_alpha_block`]).
fn fild_framed(v: Ver, id: u32, fill: &Fill, frame: Option<[f64; 8]>) -> Vec<u8> {
    let fill = match fill {
        Fill::Fountain(f) => {
            // Repeats, mirror, inversion and the shaped kind have no field
            // here: the closest plain gradient carries them in its stops.
            let mut f = f.to_plain(64);
            crate::mirror_centred_stops(&mut f);
            Fill::Fountain(f)
        }
        Fill::None | Fill::Solid(_) => fill.clone(),
        other => stand_in_colour(other)
            .map(Fill::Solid)
            .unwrap_or(Fill::None),
    };
    let mut b = Buf::default();
    if !v.tagged() {
        b.u32(id);
        match &fill {
            Fill::Solid(c) => {
                b.u16(1).zeros(2).bytes(&colour(*c)).zeros(8).bytes(&SCREEN);
            }
            Fill::Fountain(f) => {
                b.u16(2).zeros(2).u8(fountain_type(f.kind));
                b.zeros(11).bytes(&SCREEN);
                b.i32((f.edge_pad * 100.0).round() as i32)
                    .i32((f.angle * 1_000_000.0).round() as i32)
                    .i32((f.offset.x * 100.0).round() as i32)
                    .i32((f.offset.y * 100.0).round() as i32)
                    .zeros(2)
                    .bytes(&[3, 0, 1, 0])
                    .u8(50)
                    .u8(0);
                let stops: Vec<_> = f.stops.iter().take(64).collect();
                b.u32(stops.len() as u32);
                for s in stops {
                    b.bytes(&colour(s.color))
                        .u32((s.pos.clamp(0.0, 1.0) * 100.0).round() as u32);
                }
            }
            _ => {
                b.u16(0).zeros(2);
            }
        }
        return b.done();
    }
    // Version 13+: id, tag, length, then the body.
    let mut body = Buf::default();
    let late = v.0 >= 16;
    match &fill {
        Fill::Solid(c) => {
            let mut inner = Buf::default();
            inner.bytes(&colour_props(v, *c)).zeros(8).bytes(&SCREEN);
            if !late {
                inner.zeros(8);
            }
            let inner = inner.done();
            body.u16(1)
                .u32(SINCE_13)
                .u32(inner.len() as u32)
                .bytes(&inner)
                .zeros(8);
        }
        Fill::Fountain(f) => {
            let mut inner = Buf::default();
            inner
                .u8(fountain_type(f.kind))
                .bytes(&[0, 0, 0, 1, 0x51, 0, 0, 0, 0])
                .bytes(&SCREEN)
                .u16((f.edge_pad * 100.0).round().clamp(0.0, 49.0) as u16)
                .i32((f.angle * 1_000_000.0).round() as i32)
                .i32((f.offset.x * 100.0).round() as i32)
                .i32((f.offset.y * 100.0).round() as i32)
                .zeros(2)
                .bytes(&[3, 0, 1, 0])
                .u8(50)
                .u8(0);
            let stops: Vec<_> = f.stops.iter().take(64).collect();
            inner.u16(stops.len() as u16);
            for s in stops {
                inner.u8(1).u32(12).bytes(&colour(s.color));
                if v.palette_ids() {
                    inner.u8(7).u32(16).bytes(&palette_id(s.color));
                }
                inner
                    .zeros(5)
                    .u16((s.pos.clamp(0.0, 1.0) * 100.0).round() as u16);
            }
            // A fountain with clear colours (#5852), or the greys of a
            // graded transparency (#6407): the colours end the body's
            // first part, the block of their run and alphas follows it.
            // Callers give a frame only for those.
            let alpha_frame = frame.filter(|_| late);
            if alpha_frame.is_none() {
                inner.zeros(8);
                if late {
                    // The fill's place and size relative to the object.
                    inner.f64(0.0).f64(0.0).f64(1.0).f64(1.0);
                }
            }
            let inner = inner.done();
            body.u16(2)
                .u32(SINCE_13)
                .u32(inner.len() as u32)
                .bytes(&inner);
            if let Some(frame) = alpha_frame {
                body.bytes(&fountain_alpha_block(f, frame));
            }
            body.zeros(8);
        }
        _ => {
            body.u16(0);
            if !late {
                body.zeros(8);
            }
        }
    }
    let body = body.done();
    b.u32(id).u32(SINCE_13).u32(body.len() as u32).bytes(&body);
    if late {
        b.zeros(8);
    }
    b.done()
}

/// Whether any of the colours a fountain's record holds is not opaque.
fn has_clear_stops(f: &tracedraw_core::Fountain) -> bool {
    f.stops.iter().take(64).any(|s| s.opacity < 0.999)
}

/// The block (tag 1700) after a version 16+ fountain's colours that
/// holds its run and each colour's transparency, as the version 23 file
/// attached to #5852 has it after its fountain: `frame` (eight doubles:
/// the run's centre, x and y, then a matrix a, c, e, b, d, f in the
/// object box's units, as `parse::linear_frame` reads it), a 1 (0 when
/// every colour is opaque), twelve zero bytes, then five bytes per
/// colour (its alpha, 255 opaque to 0 clear, two zero bytes, its
/// midpoint in percent, a zero). With the
/// style string's alphas alone the program that saved that file showed
/// the clear colour opaque until it was clicked there.
fn fountain_alpha_block(f: &tracedraw_core::Fountain, frame: [f64; 8]) -> Vec<u8> {
    let mut data = Buf::default();
    for x in frame {
        data.f64(x);
    }
    // 1 with clear colours (the file of #5852), 0 for the opaque greys
    // of a graded transparency (the version 23 file of #6407).
    data.u32(u32::from(has_clear_stops(f))).zeros(12);
    for s in f.stops.iter().take(64) {
        let alpha = (s.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
        let mid = (s.mid.clamp(0.0, 1.0) * 100.0).round() as u8;
        data.u8(alpha).zeros(2).u8(mid).u8(0);
    }
    let data = data.done();
    let mut b = Buf::default();
    b.u32(1700).u32(data.len() as u32).bytes(&data);
    b.done()
}

/// The run of the linear fountain `f` (on the page, its nodes or its
/// angle and edge pad placing it on `page_box`) in the box `local_box`
/// of the object's own outline, `to_local` taking the page into the
/// object's space: as `parse::linear_frame` reads it, the inverse of it.
fn linear_frame_of(
    f: &tracedraw_core::Fountain,
    page_box: Rect,
    to_local: Affine,
    local_box: Rect,
) -> Option<[f64; 8]> {
    use tracedraw_core::Fountain as F;
    if f.kind != tracedraw_core::FountainKind::Linear
        || local_box.width() < 1e-9
        || local_box.height() < 1e-9
    {
        return None;
    }
    let h = match f.handles {
        Some(h) => h,
        None => {
            // The angle's run over the box, shortened by the edge pad.
            let mut h = f.default_handles(page_box);
            let (s, e) = (F::rel_to_page(page_box, h.start), F::rel_to_page(page_box, h.end));
            let k = F::rel_to_page(page_box, h.skew);
            let pad = f.edge_pad.clamp(0.0, 0.49);
            let d = e - s;
            let (s2, e2) = (s + d * pad, e - d * pad);
            let rel = |p: Point| F::page_to_rel(page_box, p);
            h.start = rel(s2);
            h.end = rel(e2);
            h.skew = rel(s2 + (k - s));
            h
        }
    };
    let local = |r: Point| F::page_to_rel(local_box, to_local * F::rel_to_page(page_box, r));
    let (start, end, skew) = (local(h.start), local(h.end), local(h.skew));
    let a = (end - start) / 2.0;
    if !(a.hypot() > 1e-9 && a.x.is_finite() && a.y.is_finite()) {
        return None;
    }
    let o = (start.to_vec2() + end.to_vec2()) / 4.0;
    // The bands' axis as long as the run's half, as the files hold it.
    let mut y = skew - start;
    if y.hypot() > 1e-12 {
        y = y * (a.hypot() / y.hypot());
    }
    Some([o.x, o.y, a.x, y.x, 0.0, a.y, y.y, 0.0])
}

/// Bytes of the identity matrix as six doubles.
fn identity_matrix() -> Vec<u8> {
    let mut b = Buf::default();
    for x in [1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
        b.f64(x);
    }
    b.done()
}

/// `outl`: an outline record. Before version 13 the outline proper; from
/// 13 tagged records (3: a value of 5000000, 2: the colour, 1: the
/// outline proper) and 8 closing bytes.
fn outl(v: Ver, id: u32, s: Option<&Stroke>) -> Vec<u8> {
    let mut o = Buf::default();
    let (line_type, caps, join, width, stretch, angle, color, dash) = match s {
        None => (
            1u16,
            0u16,
            0u16,
            0i32,
            100u16,
            0i32,
            Color::BLACK,
            Vec::new(),
        ),
        Some(s) => {
            let dash: Vec<u16> = s
                .dash
                .iter()
                .take(10)
                .map(|d| d.round().clamp(0.0, 65535.0) as u16)
                .collect();
            // 2 a solid line, 4 a dashed one: the program's own files of
            // version 27 mark a dashed outline 4, and it drew a record
            // marked 2 solid whatever dashes it held (#5944).
            let mut t = if dash.iter().any(|d| *d > 0) {
                0x04u16
            } else {
                0x02u16
            };
            if s.scale_with_object {
                t |= 0x20;
            }
            if s.behind_fill {
                t |= 0x10;
            }
            let caps = match s.cap {
                LineCap::Butt => 0,
                LineCap::Round => 1,
                LineCap::Square => 2,
            };
            let join = match s.join {
                LineJoin::Miter => 0,
                LineJoin::Round => 1,
                LineJoin::Bevel => 2,
            };
            let width = if s.width <= Stroke::HAIRLINE + 1e-9 {
                0
            } else {
                units(s.width)
            };
            (
                t,
                caps,
                join,
                width,
                (s.stretch.clamp(0.01, 1.0) * 100.0).round() as u16,
                (crate::nib_angle_write(s.nib_angle, s.stretch) * 1_000_000.0).round() as i32,
                s.color,
                dash,
            )
        }
    };
    o.u16(line_type).u16(caps).u16(join);
    if !v.tagged() {
        o.zeros(2);
    }
    o.i32(width).u16(stretch);
    if !v.tagged() {
        o.zeros(2);
    }
    o.i32(angle);
    if !v.tagged() {
        o.zeros(4);
    }
    o.bytes(&identity_matrix())
        .bytes(&colour(color))
        .zeros(8)
        .bytes(&SCREEN)
        .u16(dash.len() as u16);
    let dashes_at = o.len();
    for d in &dash {
        o.u16(*d);
    }
    // The count and ten dash slots fill 22 bytes; the two marker ids
    // follow (none), then 2 bytes we leave zero.
    o.pad_to(dashes_at + 20);
    o.u32(0).u32(0).zeros(2);
    let proper = o.done();
    let mut b = Buf::default();
    b.u32(id);
    if !v.tagged() {
        b.bytes(&proper).zeros(4);
        return b.done();
    }
    let mut proper = proper;
    proper.resize(130, 0);
    let col = colour_props(v, color);
    if (14..=15).contains(&v.0) {
        b.u32(5).u32(48).zeros(48);
    }
    b.u32(3)
        .u32(4)
        .u32(5_000_000)
        .u32(2)
        .u32(col.len() as u32)
        .bytes(&col)
        .u32(1)
        .u32(proper.len() as u32)
        .bytes(&proper)
        .zeros(8);
    b.done()
}

/// `trfd`: one transform record (type 8): the matrix rows (a c e; b d f),
/// translation in coordinate units.
///
/// The record opens with a tag from version 13: [1300, 0] up to version
/// 17, [1740, 56] from 18 (56 = the matrix and the 8 bytes after it).
/// Files of every version accept either tag when they are read. Before
/// 13 the record is 160 bytes (the chunk 184): the matrix and 104 more
/// bytes, which the program that reads these files and a real version 11
/// program leave uninitialised and TraceDraw leaves zero (a real version
/// 9 program stops after the matrix: 56 and 80 bytes, what TraceDraw
/// wrote until 2026-10-29).
fn trfd(v: Ver, m: Affine) -> Vec<u8> {
    trfd_of(&[trfd_matrix(v, m)])
}

/// A `trfd` of the entries `entries` in order (each from [`trfd_matrix`]
/// or [`trfd_envelope`]): the length, the entry count, the start of the
/// offsets table (16), 0xffff, the entries' offsets and the end.
fn trfd_of(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut start = 16 + 4 * (entries.len() as u32 + 1);
    let mut offsets = Vec::with_capacity(entries.len());
    for e in entries {
        offsets.push(start);
        start += e.len() as u32;
    }
    let mut b = Buf::default();
    b.u32(start).u32(entries.len() as u32).u32(16).u32(0xffff);
    for o in offsets {
        b.u32(o);
    }
    b.u32(start);
    for e in entries {
        b.bytes(e);
    }
    b.done()
}

/// The tag a `trfd` entry of `v` starts with, for a body of `len` bytes
/// (the type and what follows it, without the 8 trailing zeros).
fn trfd_tag(v: Ver, rec: &mut Buf, len: u32) {
    if v.0 >= 18 {
        rec.u32(TRFD_SINCE_18).u32(len);
    } else if v.tagged() {
        rec.u32(SINCE_13).u32(0);
    }
}

/// An envelope written as files hold one on an object (#2432): the
/// object's own record stays as it is, its `trfd` holds the envelope
/// after the matrix that places it and an `envd` after the `trfd` holds
/// the frame. In page space here; [`trfd_envelope`] and [`envd`] take it
/// to the file's.
#[derive(Debug, Clone)]
struct NativeEnvelope {
    /// The box the envelope maps from (the box of the letters).
    rect: Rect,
    frame: tracedraw_core::envelope::Frame,
}

/// The `envd` outline of `frame` (already in file space, `m` applied):
/// the nodes run clockwise from the bottom-left corner up the left side,
/// every segment a cubic (node, two handles), the last node back on the
/// first; with the point index of each corner (bottom-left, top-left,
/// top-right, bottom-right).
fn envelope_outline(frame: &tracedraw_core::envelope::Frame) -> (Vec<Point>, Vec<u8>, [u32; 4]) {
    let k = frame.nodes.len();
    let [bl, br, tr, tl] = frame.corners;
    // The frame runs the other way round, from its bottom-left corner
    // `bl`: file node i is frame node bl - i, and the segment from it
    // runs back along the frame's segment from node bl - i - 1.
    let at = |i: usize| (bl + k - i % k) % k;
    let mut pts = vec![frame.nodes[at(0)]];
    let mut types = vec![0x0c];
    for i in 0..k {
        let [h1, h2] = frame.handles[at(i + 1)];
        pts.extend([h2, h1, frame.nodes[at(i + 1)]]);
        types.extend([
            0xd0,
            0xd0,
            if i + 1 == k {
                0x88
            } else if frame.is_corner(at(i + 1)) {
                0x84
            } else {
                0x94
            },
        ]);
    }
    let point = |c: usize| ((bl + k - c) % k * 3) as u32;
    (pts, types, [point(bl), point(tl), point(tr), point(br)])
}

/// The `trfd` entry (type 1) of envelope number `serial` (from 1) in the
/// file, `rect` and the outline's corners from [`envelope_outline`] in
/// file space: as the version 27 files of #1668 hold them, 8 bytes that
/// differ from file to file (written from the outline here) and 6 zero
/// bytes, the box (left, top, right, bottom), the corners' point
/// indexes, the number, 0, the point count and three numbers that rise
/// through the file.
fn trfd_envelope(v: Ver, serial: u32, rect: Rect, corners: [u32; 4], points: &[Point]) -> Vec<u8> {
    let mut rec = Buf::default();
    trfd_tag(v, &mut rec, 72);
    rec.u16(1);
    let mut h: u32 = 0x811c_9dc5;
    for p in points {
        for b in units(p.x)
            .to_le_bytes()
            .into_iter()
            .chain(units(p.y).to_le_bytes())
        {
            h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
    }
    rec.u32(h).u16((h >> 7) as u16).u16(2).zeros(6);
    rec.i32(units(rect.x0))
        .i32(units(rect.y1))
        .i32(units(rect.x1))
        .i32(units(rect.y0));
    for c in corners {
        rec.u32(c);
    }
    let id = 4 + 3 * serial;
    rec.u32(serial)
        .u32(0)
        .u32(points.len() as u32)
        .u32(id)
        .u32(id + 1)
        .u32(id + 2);
    rec.zeros(8);
    rec.done()
}

/// The `envd` record of an outline from [`envelope_outline`] in file
/// space: a header like a `loda`'s (its length, 2 arguments, the offsets
/// table at 60, the types table at 72) with the point count at byte 16,
/// the node types (argument type 30), then the points (type 40).
fn envd(points: &[Point], types: &[u8]) -> Vec<u8> {
    let n = points.len() as u32;
    let types_at = 80u32;
    let points_at = types_at + n;
    let end = points_at + 8 * n;
    let mut b = Buf::default();
    b.u32(end).u32(2).u32(60).u32(72).u32(n).zeros(40);
    b.u32(types_at).u32(points_at).u32(end).u32(30).u32(40);
    b.bytes(types);
    for p in points {
        b.i32(units(p.x)).i32(units(p.y));
    }
    b.done()
}

/// A `trfd` matrix entry (type 8).
fn trfd_matrix(v: Ver, m: Affine) -> Vec<u8> {
    let c = m.as_coeffs();
    let mut rec = Buf::default();
    trfd_tag(v, &mut rec, 56);
    rec.u16(8).zeros(6);
    for x in [
        c[0],
        c[2],
        c[4] * UNITS_PER_MM,
        c[1],
        c[3],
        c[5] * UNITS_PER_MM,
    ] {
        rec.f64(if x.is_finite() { x } else { 0.0 });
    }
    rec.zeros(if v.tagged() { 8 } else { 104 });
    rec.done()
}

/// `txtj`: the line breaking tables that follow every `txsm` from version
/// 11. Files store 528 bytes: a word of 14, then three tables, each a
/// count and that many UTF-16 characters (81 at offset 4, 20 at 312, 8 at
/// 420). Files of versions 11 to 21 carry the same tables in every text;
/// the bytes between them differ from file to file and are written as
/// zeros.
fn txtj() -> Vec<u8> {
    // Offset, length, and the characters before the `?` that fill the
    // rest of the table.
    const TABLES: [(usize, usize, &str); 3] = [
        (
            4,
            81,
            "!%),.?]}??????????????????,.\u{b7}:;?!????????\u{92}\u{94})?]}>\u{bb}???\u{b0}'\"??%\u{89}",
        ),
        (312, 20, "$([\\{?\u{91}\u{93}(?[{<\u{ab}????$"),
        (420, 8, ",.????,."),
    ];
    let mut b = Buf::default();
    b.u32(14);
    for (at, n, chars) in TABLES {
        b.pad_to(at);
        b.u32(n as u32);
        for u in chars
            .encode_utf16()
            .chain(std::iter::repeat(u16::from(b'?')))
            .take(n)
        {
            b.u16(u);
        }
    }
    b.pad_to(528);
    b.done()
}

/// `ftil`: the fill's transform, the identity.
fn ftil() -> Vec<u8> {
    identity_matrix()
}

/// `mcfg`: the document configuration. Every version from 7 gets the
/// record of files of its version, with the fields that are understood
/// (see `docs/cdr-format.md`, Writing).
fn mcfg(v: Ver, w_mm: f64, h_mm: f64) -> Vec<u8> {
    if v.0 >= 21 {
        return mcfg_21(w_mm, h_mm);
    }
    if v.tagged() {
        return mcfg_13(w_mm, h_mm);
    }
    if v.0 == 12 {
        return mcfg_12(w_mm, h_mm);
    }
    if v.0 <= 8 {
        return mcfg_7_8(v, w_mm, h_mm);
    }
    mcfg_9_11(v, w_mm, h_mm)
}

/// The configuration record of versions 13 to 20 (8323 bytes, tag 1300):
/// files of those versions store the version 21 record with two more
/// blocks, 8 bytes at 869 (a scale of 1000 twice for a metric drawing,
/// 2540 for one in inches) and 371 bytes at 890 (three default text
/// settings and a few flags, the same in every file seen; their name
/// fields are left empty). A record that held only the page size made
/// the program that opens the file refuse it.
fn mcfg_13(w_mm: f64, h_mm: f64) -> Vec<u8> {
    let r21 = mcfg_21(w_mm, h_mm);
    let mut block = [0u8; 371];
    for (at, x) in [
        (3, 1u8),
        (19, 1),
        (20, 12),
        (24, 5),
        (26, 5),
        (32, 196),
        (36, 7),
        (37, 16),
        (62, 1),
        (63, 12),
        (67, 5),
        (69, 5),
        (75, 32),
        (77, 196),
        (79, 7),
        (80, 16),
        (105, 1),
        (106, 12),
        (110, 5),
        (112, 5),
        (118, 196),
        (120, 196),
        (122, 7),
        (123, 16),
        (302, 3),
        (306, 1),
        (310, 1),
        (314, 1),
        (322, 1),
        (346, 2),
        (354, 4),
        (358, 100),
        (370, 1),
    ] {
        block[at] = x;
    }
    let mut r = Vec::with_capacity(8323);
    r.extend_from_slice(r21.get(..869).unwrap_or_default());
    r.extend_from_slice(&1000u32.to_le_bytes());
    r.extend_from_slice(&1000u32.to_le_bytes());
    r.extend_from_slice(r21.get(869..882).unwrap_or_default());
    r.extend_from_slice(&block);
    r.extend_from_slice(r21.get(882..).unwrap_or_default());
    r.resize(8323, 0);
    put(&mut r, 0, &SINCE_13.to_le_bytes());
    put(&mut r, 4, &(8323u32 - 8).to_le_bytes());
    r
}

/// The configuration record of version 12 (8152 bytes, no tag): files
/// saved for version 12 hold the version 13 record without the fields
/// that version added (its tag and size, smaller text settings, a few
/// flags) and with a few more zero fields. The steps go through the
/// version 13 record: keep, skip or add zeros.
fn mcfg_12(w_mm: f64, h_mm: f64) -> Vec<u8> {
    enum Step {
        Keep(usize),
        Skip(usize),
        Zeros(usize),
    }
    use Step::{Keep, Skip, Zeros};
    const STEPS: [Step; 42] = [
        Skip(8),
        Keep(17),
        Zeros(2),
        Keep(677),
        Zeros(6),
        Keep(58),
        Skip(5),
        Keep(3),
        Skip(26),
        Keep(67),
        Zeros(2),
        Keep(6),
        Skip(8),
        Keep(34),
        Skip(5),
        Keep(9),
        Skip(31),
        Keep(15),
        Skip(31),
        Keep(11),
        Skip(26),
        Keep(155),
        Zeros(2),
        Keep(72),
        Skip(2),
        Zeros(1),
        Keep(15),
        Skip(31),
        Keep(10),
        Skip(26),
        Keep(56),
        Zeros(4),
        Keep(30),
        Zeros(4),
        Keep(9),
        Zeros(4),
        Keep(20),
        Zeros(3),
        Keep(6296),
        Zeros(4),
        Keep(560),
        Skip(4),
    ];
    let r13 = mcfg_13(w_mm, h_mm);
    let mut out = Vec::with_capacity(8152);
    let mut at = 0usize;
    for step in STEPS {
        match step {
            Keep(n) => {
                out.extend_from_slice(r13.get(at..at + n).unwrap_or_default());
                at += n;
            }
            Skip(n) => at += n,
            Zeros(n) => out.resize(out.len() + n, 0),
        }
    }
    out.resize(8152, 0);
    out
}

/// The configuration record of version 8 (656 bytes, no tag) and of
/// version 7 (536 bytes), with the values files saved for those versions
/// hold: the page size, the paper (A4 code as before), the ruler origin
/// at the page's bottom-left corner, a grid of 0.2 across and down, the
/// units, a scale of 1, the 46.5 inch square twice, the nudge (1000) and
/// the flags and default colour records after them. Version 7 holds the
/// same fields with the page colour (white) inserted after the paper and
/// 4 more bytes after the ruler origin, and stops 120 bytes earlier. A
/// record holding only the page size, followed by zeros, was what these
/// versions got before (every version 7 file written so crashed the
/// program that wrote the samples, issue #98).
fn mcfg_7_8(v: Ver, w_mm: f64, h_mm: f64) -> Vec<u8> {
    const SIZE_8: usize = 656;
    let (w, h) = (units(w_mm), units(h_mm));
    let (paper, landscape) = paper_code(w_mm, h_mm);
    let mut r = vec![0u8; SIZE_8];
    put(&mut r, 0, &w.to_le_bytes());
    put(&mut r, 4, &h.to_le_bytes());
    put(&mut r, 8, &paper.to_le_bytes());
    put(&mut r, 10, &landscape.to_le_bytes());
    put(&mut r, 12, &1u32.to_le_bytes());
    // Ruler origin: the page's bottom-left corner, from the page centre.
    put(&mut r, 24, &(-(w / 2)).to_le_bytes());
    put(&mut r, 28, &(-(h / 2)).to_le_bytes());
    put(&mut r, 32, &0.2f64.to_le_bytes());
    put(&mut r, 40, &0.2f64.to_le_bytes());
    put(&mut r, 48, &2u16.to_le_bytes());
    put(&mut r, 50, &2u16.to_le_bytes());
    put(&mut r, 56, &1.0f64.to_le_bytes());
    for (at, x) in [
        (64, 2i32),
        (68, 11_811_024),
        (72, 11_811_024),
        (76, 3),
        (88, 1_000),
        (92, 10_000),
        (100, 2),
        (444, 1),
        (448, 1),
        (452, 1),
        (456, 1),
        (460, 2),
        (468, 1),
        (476, 1),
        (500, 1),
        (504, 1),
        (512, 1),
        (524, 1),
        (528, 1),
        (532, 1),
        (536, 1),
        (592, 3),
        (600, 1),
        (604, 1),
        (608, 1),
        (616, 1),
        (636, 2),
        (644, 4),
        (648, 100),
        (652, 1),
    ] {
        put(&mut r, at, &x.to_le_bytes());
    }
    // Colour records (model 5, palette 5, black) and the values between.
    for at in [484, 552, 564, 576] {
        put(&mut r, at, &[5, 0, 5, 0]);
    }
    for (at, x) in [(560, 196u16), (572, 32), (574, 196), (584, 196), (586, 196)] {
        put(&mut r, at, &x.to_le_bytes());
    }
    if v.0 >= 8 {
        return r;
    }
    // Version 7: the page colour (model 5, palette 5, white) after the
    // paper, 4 bytes more after the ruler origin, a flag the version 8
    // record leaves zero (its byte 464) and 536 bytes in all.
    let mut r7 = Vec::with_capacity(536);
    r7.extend_from_slice(r.get(..12).unwrap_or_default());
    r7.extend_from_slice(&[5, 0, 5, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0]);
    r7.extend_from_slice(r.get(12..32).unwrap_or_default());
    r7.extend_from_slice(&[0; 4]);
    r7.extend_from_slice(r.get(32..520).unwrap_or_default());
    r7.resize(536, 0);
    put(&mut r7, 464 + 16, &1u32.to_le_bytes());
    r7
}

/// The configuration record of version 11 (4088 bytes), version 10
/// (4096) and version 9 (848), with the values files saved for those
/// versions hold: 4 zero bytes, the page size, the paper (A4 code as
/// before), the ruler origin at the page's bottom-left corner, a grid of
/// 0.2 across and down, the units, a scale of 1, the 46.5 inch square
/// twice, the nudge (1000), the flags and default colour records after
/// them, four drawing scales (2.54 in version 11, 0.000254 before) and
/// 12.0 at the end. The name fields (two default style names and a web
/// folder) are left empty. Version 10 holds 8 bytes more near the end;
/// version 9 lacks the 8 bytes after the nudge and the name fields and
/// stops after the scales. A record holding only the page size, followed
/// by zeros, was what these versions got before: a zero grid and scale
/// (issue #98).
fn mcfg_9_11(v: Ver, w_mm: f64, h_mm: f64) -> Vec<u8> {
    const SIZE_11: usize = 4088;
    let (w, h) = (units(w_mm), units(h_mm));
    let (paper, landscape) = paper_code(w_mm, h_mm);
    let mut r = vec![0u8; SIZE_11];
    put(&mut r, 4, &w.to_le_bytes());
    put(&mut r, 8, &h.to_le_bytes());
    put(&mut r, 12, &paper.to_le_bytes());
    put(&mut r, 14, &landscape.to_le_bytes());
    // 1/8 inch for a page of its own size (0 for a preset), as the
    // version 9 to 11 files of the program that reads them hold.
    if paper == 0 {
        put(&mut r, 36, &31750u32.to_le_bytes());
    }
    // Ruler origin: the page's bottom-left corner, from the page centre.
    put(&mut r, 372, &(-(w / 2)).to_le_bytes());
    put(&mut r, 376, &(-(h / 2)).to_le_bytes());
    let scale = if v.0 >= 11 { 2.54f64 } else { 0.000_254 };
    let fine = if v.0 >= 11 { 0.51f64 } else { 0.000_051 };
    for (at, x) in [
        (384, 0.2f64),
        (392, 0.2),
        (408, 1.0),
        (848, scale),
        (856, scale),
        (864, scale),
        (872, scale),
        (888, fine),
        (904, 0.1),
        (912, 0.1),
        (4080, 12.0),
    ] {
        put(&mut r, at, &x.to_le_bytes());
    }
    put(&mut r, 416, &[2, 0, 2, 0]);
    for (at, x) in [
        (16, 1i32),
        (28, 1),
        (32, 1),
        (400, 2),
        (428, 11_811_024),
        (432, 11_811_024),
        (436, 1),
        (440, 1),
        (444, 1),
        (448, 11_811_024),
        (452, 11_811_024),
        (456, 1),
        (492, 1),
        (496, 1),
        (500, 1),
        (508, 3),
        (520, 1_000),
        (524, 2),
        (528, 2),
        (532, 1),
        (540, 2),
        (544, 10_000),
        (552, 1),
        (556, 1),
        (560, 1),
        (568, 1),
        (592, 196),
        (700, 3),
        (704, 1),
        (708, 1),
        (712, 1),
        (720, 1),
        (744, 2),
        (752, 4),
        (756, 100),
        (768, 1),
        (784, 255),
        (800, 1),
        (836, 1),
        (880, 2),
        (896, 1),
        (920, 2),
        (924, 1),
        (940, 1),
    ] {
        put(&mut r, at, &x.to_le_bytes());
    }
    r[797] = 100;
    // Colour records (model 5, palette 5, black) and the values between.
    for at in [472, 584, 596, 608, 776, 788] {
        put(&mut r, at, &[5, 0, 5, 0]);
    }
    for (at, x) in [(604, 32u16), (606, 196), (616, 196), (618, 196)] {
        put(&mut r, at, &x.to_le_bytes());
    }
    if v.0 >= 11 {
        return r;
    }
    // Version 10: a zero and a 1 more at 940, 4096 bytes in all.
    let mut r10 = Vec::with_capacity(4096);
    r10.extend_from_slice(r.get(..940).unwrap_or_default());
    r10.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    r10.extend_from_slice(r.get(940..).unwrap_or_default());
    if v.0 >= 10 {
        return r10;
    }
    // Version 9: without the two values after the nudge (528), the name
    // fields (620 to 700) and the flag after the last scales (924), 4
    // zero bytes before the scales, and 848 bytes in all.
    let mut r9 = Vec::with_capacity(848);
    r9.extend_from_slice(r10.get(..528).unwrap_or_default());
    r9.extend_from_slice(r10.get(536..620).unwrap_or_default());
    r9.extend_from_slice(&[0; 4]);
    r9.extend_from_slice(r10.get(700..848).unwrap_or_default());
    r9.extend_from_slice(&[0; 4]);
    r9.extend_from_slice(r10.get(848..924).unwrap_or_default());
    r9.resize(848, 0);
    r9
}

/// The paper preset of a `mcfg` record before version 12 and whether the
/// page is landscape (u16 each): 0x0f for A4 and 3 for Letter, the two
/// codes files of versions 7 to 11 show (A4 portrait saves of the program
/// that reads them, a real version 9 Letter file), 0 for a page of any
/// other size (the saves of a 210 x 148 mm page, which hold 1 for its
/// orientation). A preset in landscape is assumed to keep its code.
fn paper_code(w_mm: f64, h_mm: f64) -> (u16, u16) {
    let (short, long) = (w_mm.min(h_mm), w_mm.max(h_mm));
    let near = |a: f64, b: f64| (a - b).abs() < 0.1;
    let code = if near(short, 210.0) && near(long, 297.0) {
        0x0f
    } else if near(short, 215.9) && near(long, 279.4) {
        3
    } else {
        0
    };
    (code, u16::from(w_mm > h_mm))
}

/// Write `bytes` into `rec` at `at` (records are built to their size
/// first, so the offsets are always inside).
fn put(rec: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(dst) = rec.get_mut(at..at + bytes.len()) {
        dst.copy_from_slice(bytes);
    }
}

/// The version 21 and 22 configuration record (7944 bytes): page size and
/// orientation, ruler origin, grid, units, duplicate offset and nudge,
/// drawing scales and the isometric drawing profile, with the values the
/// files of those versions have for a metric drawing. Text fields of the
/// record (a folder for web publishing) are left empty.
fn mcfg_21(w_mm: f64, h_mm: f64) -> Vec<u8> {
    const SIZE: usize = 7944;
    /// Units: 1 inch, 2 millimetre.
    const MM: u16 = 2;
    let mut r = vec![0u8; SIZE];
    let (w, h) = (units(w_mm), units(h_mm));
    put(&mut r, 0, &2100u32.to_le_bytes());
    put(&mut r, 4, &(SIZE as u32 - 8).to_le_bytes());
    put(&mut r, 12, &w.to_le_bytes());
    put(&mut r, 16, &h.to_le_bytes());
    // Paper preset (0: custom size) and orientation (1: landscape).
    put(&mut r, 20, &0u16.to_le_bytes());
    put(&mut r, 22, &u16::from(w > h).to_le_bytes());
    put(&mut r, 24, &1u32.to_le_bytes());
    put(&mut r, 34, &1u32.to_le_bytes());
    put(&mut r, 38, &1u32.to_le_bytes());
    // 1/8 inch, in every version 19 to 21 file seen.
    put(&mut r, 42, &31750u32.to_le_bytes());
    // Ruler origin: the page's bottom-left corner, from the page centre.
    put(&mut r, 670, &(-(w / 2)).to_le_bytes());
    put(&mut r, 674, &(-(h / 2)).to_le_bytes());
    // Grid: 4 a unit across and down, in millimetres.
    put(&mut r, 678, &4.0f64.to_le_bytes());
    put(&mut r, 686, &4.0f64.to_le_bytes());
    put(&mut r, 694, &MM.to_le_bytes());
    put(&mut r, 696, &1.0f64.to_le_bytes());
    // Horizontal and vertical units.
    put(&mut r, 704, &MM.to_le_bytes());
    put(&mut r, 706, &MM.to_le_bytes());
    put(&mut r, 708, &1u16.to_le_bytes());
    // A 46.5 inch square twice, with three flags between.
    for (at, x) in [
        (716, 11_811_024i32),
        (720, 11_811_024),
        (724, 1),
        (728, 1),
        (732, 1),
        (736, 11_811_024),
        (740, 11_811_024),
        (744, 1),
    ] {
        put(&mut r, at, &x.to_le_bytes());
    }
    put(&mut r, 760, &[0x01, 0x0c]);
    put(&mut r, 767, &[0x05]);
    put(&mut r, 777, &[0x07, 0x10]);
    put(&mut r, 811, &1u32.to_le_bytes());
    put(&mut r, 815, &1u32.to_le_bytes());
    put(&mut r, 819, &[1]);
    // Duplicate offset (5 mm across and down), nudge (0.1 mm), super
    // nudge times 2, micro nudge divided by 2.
    for (at, x) in [
        (827, 1i32),
        (831, 50_000),
        (835, 50_000),
        (839, 1_000),
        (843, 2),
        (847, 2),
        (851, 1),
    ] {
        put(&mut r, at, &x.to_le_bytes());
    }
    put(&mut r, 859, &MM.to_le_bytes());
    put(&mut r, 861, &12_700u16.to_le_bytes());
    for at in [869, 873, 877] {
        put(&mut r, at, &[1]);
    }
    put(&mut r, 885, &[0x01, 0x0c, 0, 0, 0, 0x05, 0, 0x05]);
    put(&mut r, 898, &[0xff, 0, 0, 0, 0x07, 0x10]);
    put(&mut r, 928, &[0x01, 0x0c, 0, 0, 0, 0x05, 0, 0x05]);
    put(&mut r, 942, &[0x64, 0, 0, 0x07, 0x10]);
    put(&mut r, 971, &[1]);
    put(&mut r, 1007, &[1]);
    // Four scales of 1, then 2, 0.2, 1 and a 4 by 4 grid.
    for k in 0..4 {
        put(&mut r, 1019 + 8 * k, &1.0f64.to_le_bytes());
    }
    put(&mut r, 1051, &2u32.to_le_bytes());
    put(&mut r, 1055, &0.2f64.to_le_bytes());
    put(&mut r, 1063, &1u32.to_le_bytes());
    put(&mut r, 1067, &4.0f64.to_le_bytes());
    put(&mut r, 1075, &4.0f64.to_le_bytes());
    put(&mut r, 1083, &[4, 1]);
    put(&mut r, 1100, &[1]);
    // The drawing profile: 12, three flags, three scales of 0.8165, the
    // axes at 330, 90 and 210 degrees (millionths) and its name.
    put(&mut r, 7360, &12.0f64.to_le_bytes());
    for at in [7368, 7372, 7376] {
        put(&mut r, at, &1u32.to_le_bytes());
    }
    for k in 0..3 {
        put(&mut r, 7380 + 8 * k, &0.8165f64.to_le_bytes());
    }
    for (k, a) in [330_000_000i32, 90_000_000, 210_000_000]
        .into_iter()
        .enumerate()
    {
        put(&mut r, 7404 + 4 * k, &a.to_le_bytes());
    }
    let name: Vec<u8> = "Isometric"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    put(&mut r, 7416, &name);
    r
}

/// `font`: id, character set, style flags, 10 bytes of classification,
/// the family name: 8-bit in a 74-byte field before version 12, UTF-16 in
/// a 296-byte record after (with the technology value 2 at 160).
/// A font table record: id, character set, the face's style flags (0x40
/// regular, 0x1000 bold, 0x80 italic, 0x2000 bold italic), 10 bytes,
/// then the name. Files list a record for each face their styles use
/// (two for Arial when text is set in Arial and Arial bold); a style
/// naming a face without its record was drawn in a stand-in font.
/// From version 16 the record of a face the package embeds (`face`) also
/// carries what the package's font table says about it: the PANOSE bytes
/// at 8, the character set at 86 and the script name at 88 ("Western"),
/// u32 1 at 156 and the PostScript name at 164 (the embedded faces of the
/// version 19 file of #624 and the version 27 file of #313, #1009). The
/// records of faces not embedded stay as before, so a drawing saved
/// without Embed fonts writes the same bytes.
fn font_record(
    v: Ver,
    id: u16,
    family: &str,
    flags: u32,
    charset: u8,
    face: Option<&fonts::FaceRecord>,
) -> Vec<u8> {
    let mut b = Buf::default();
    b.u16(id).u16(u16::from(charset)).u32(flags);
    let face = face.filter(|f| f.embedded && v.redirects());
    match face {
        Some(f) => b.bytes(&f.panose),
        _ => b.zeros(10),
    };
    if v.unicode() {
        let name: Vec<u16> = family.encode_utf16().take(31).collect();
        for u in &name {
            b.u16(*u);
        }
        if let Some(f) = face {
            b.pad_to(86).u16(u16::from(charset));
            for u in fonts::charset_script(charset).encode_utf16() {
                b.u16(u);
            }
            b.pad_to(156).u32(1).u32(2);
            for u in f.postscript.encode_utf16().take(65) {
                b.u16(u);
            }
        } else {
            b.pad_to(160).u32(2);
        }
        b.pad_to(296);
    } else {
        // In the code page of the record's character set, as the
        // reader takes it.
        let mut name = charset_bytes(family, charset)
            .or_else(|| cp1252(family))
            .unwrap_or_else(|| family.bytes().filter(|c| c.is_ascii()).collect());
        name.truncate(73);
        b.bytes(&name).pad_to(92);
    }
    b.done()
}

/// What the style table's styles use: the fill records of text (black) and
/// of graphics (none), the outline record (none) and the font.
#[derive(Debug, Clone)]
struct StyleUses {
    text_fill: u32,
    graphic_fill: u32,
    outline: u32,
    /// The graphic style's outline: the drawing's default outline for new
    /// graphics, as its fill is their default fill (#6296).
    graphic_outline: u32,
    font: u16,
    /// The style flags of the face of `font` the styles name: the flags
    /// of its first `font` record (0x40 where the regular face is used
    /// or before version 16), so the styles name a face the file has.
    font_flags: u32,
    /// Text formats of versions 7 to 15, one style each after the
    /// graphic style (ids from `GRAPHIC_STYLE_ID + 1`).
    formats: Vec<TextFormat>,
}

/// The look a paragraph of text takes from its style before version 16,
/// as files of versions 13 to 15 keep it: the font, size and style flags
/// in a font entry, the fill and the alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextFormat {
    font: u16,
    size: i32,
    flags: u32,
    fill: u32,
    align: usize,
}

/// Decoration lines of the character settings (`set5`), as files of every
/// version carry them: (position, thickness) in millionths of the font
/// size, for underline (single thin, single thick, double), overline and
/// strikethrough; a double line has two entries.
const DECORATION_LINES: [(i32, i32); 12] = [
    (-90_909, 45_455),
    (-90_909, 90_909),
    (-90_909, 45_455),
    (-181_819, 45_455),
    (845_455, 45_455),
    (868_182, 90_909),
    (800_000, 45_455),
    (890_910, 45_455),
    (333_333, 45_455),
    (356_060, 90_909),
    (378_788, 45_455),
    (287_878, 45_455),
];

/// Whether `g` holds the built-in defaults for new graphics (no fill, the
/// 0.2 mm outline in 100 % K), within a rounding of the width (#6296).
/// Another black, an RGB one, is kept as the user's: a drawing opened
/// with the built-in defaults gets the CMYK one.
pub(crate) fn built_in_graphic_defaults(g: &tracedraw_core::document::DefaultProperties) -> bool {
    let built_in = tracedraw_core::document::ObjectDefaults::default().graphic;
    let (Some(s), Some(b)) = (g.stroke.as_ref(), built_in.stroke.as_ref()) else {
        return false;
    };
    matches!(g.fill, Fill::None)
        && (s.width - b.width).abs() < 1e-6
        && Stroke {
            width: b.width,
            ..s.clone()
        } == *b
}

/// `stlt`: the style table. Its tables (fills, outlines, fonts,
/// alignments, spacings, character settings, then empty tab, bullet,
/// indent, hyphenation and drop cap tables, and from version 9 one set11
/// entry) number their entries in one sequence from 1, as files do, and
/// every style names an entry of each table it uses: a style per
/// alignment for artistic text (ids from `STYLE_ID`, 12 pt, 100 % line
/// spacing) and one for graphics (`GRAPHIC_STYLE_ID`). The version's
/// layout is the one `text::read_stlt` reads.
fn stlt(v: Ver, uses: StyleUses) -> Vec<u8> {
    let n = v.0;
    let mut next = 0u32;
    let mut id = || {
        next += 1;
        next
    };
    // Entries are numbered in the order the tables list them: fills (with
    // one for each text format), the outline, fonts (one for each text
    // format), alignments, spacing, decoration lines and set11.
    let (text_fill, graphic_fill) = (id(), id());
    let format_fills: Vec<u32> = uses.formats.iter().map(|_| id()).collect();
    let outline = id();
    // A second outline entry only where the graphic style's outline is
    // another record than the text styles' (#6296).
    let graphic_outline = if uses.graphic_outline == uses.outline {
        outline
    } else {
        id()
    };
    let font = id();
    let format_fonts: Vec<u32> = uses.formats.iter().map(|_| id()).collect();
    let aligns: Vec<u32> = STYLE_ALIGNS.iter().map(|_| id()).collect();
    let (interval, set5) = (id(), id());
    let set11 = id();
    let format_entries: Vec<(u32, u32)> = format_fills.into_iter().zip(format_fonts).collect();
    let mut t = Buf::default();
    t.u32(STYLE_ALIGNS.len() as u32 + 1 + uses.formats.len() as u32); // records
                                                                      // Fills: id, 4 unknown, the fill record, from 13 the fill's matrix.
    t.u32(2 + uses.formats.len() as u32);
    let fills = [
        (text_fill, uses.text_fill),
        (graphic_fill, uses.graphic_fill),
    ]
    .into_iter()
    .chain(
        uses.formats
            .iter()
            .zip(&format_entries)
            .map(|(f, (fill, _))| (*fill, f.fill)),
    );
    for (entry, record) in fills {
        t.u32(entry).u32(0).u32(record);
        if v.tagged() {
            t.bytes(&identity_matrix());
        }
    }
    // Outlines: id, 4 unknown, the outline record.
    if graphic_outline == outline {
        t.u32(1).u32(outline).u32(0).u32(uses.outline);
    } else {
        t.u32(2).u32(outline).u32(0).u32(uses.outline);
        t.u32(graphic_outline).u32(0).u32(uses.graphic_outline);
    }
    // Fonts: id, a mask (0, 0xffff, 1 before 10; 0, 0xffff three times
    // and 1 after), then the font, size and style of the three scripts
    // (Latin, Asian, other), all in the one font: font id u16 and
    // character set u16, two more font references, then one size and
    // three style flags before 10 (a real version 9 file and the version
    // 7 to 9 saves of the program that reads them), three sizes and three
    // style flags from 10.
    let mask = if v.redirects() { 0xff } else { 0xffff };
    let font_entry = |t: &mut Buf, entry: u32, face: u16, size: i32, flags: u32| {
        let script_font = u32::from(face);
        t.u32(entry).u32(0).u32(mask);
        if n >= 10 {
            t.u32(mask)
                .u32(mask)
                .u32(if v.redirects() { u32::MAX } else { 1 });
        } else {
            t.u32(1);
        }
        t.u16(face).u16(0).u32(script_font).u32(script_font);
        if n >= 10 {
            t.i32(size).i32(size).i32(size);
        } else {
            t.i32(size);
        }
        t.u32(flags).u32(flags).u32(flags);
    };
    t.u32(1 + uses.formats.len() as u32);
    font_entry(
        &mut t,
        font,
        uses.font,
        (12.0 * 254000.0 / 72.0) as i32,
        uses.font_flags,
    );
    for (f, (_, entry)) in uses.formats.iter().zip(&format_entries) {
        font_entry(&mut t, *entry, f.font, f.size, f.flags);
    }
    // Alignments: id, 4 unknown, value.
    t.u32(STYLE_ALIGNS.len() as u32);
    for (entry, (_, code)) in aligns.iter().zip(STYLE_ALIGNS.iter()) {
        t.u32(*entry).u32(0).u32(*code);
    }
    // Spacings: id, 0, a mask (0xffff, from 16 0x3ff), character spacing
    // 0, then 0, 100 %, the line spacing (100 %), 100 %, 0, 200 %, 60 %,
    // 300 % and 0 in millionths: the values every sample file has, of
    // which only the character and line spacings are understood.
    t.u32(1).u32(interval).u32(0);
    t.u32(if v.redirects() { 0x3ff } else { 0xffff });
    t.u32(0).u32(0).u32(1_000_000).u32(1_000_000).u32(1_000_000);
    t.u32(0).u32(2_000_000).u32(600_000).u32(3_000_000).u32(0);
    // Character settings: id, 0, then each decoration line as 0,
    // position, thickness.
    t.u32(1).u32(set5).u32(0);
    for (position, thickness) in DECORATION_LINES {
        t.u32(0).i32(position).i32(thickness);
    }
    // Tabs, bullets, indents, hyphenation, drop caps: none; set11 from 9
    // (see `Ver::set11`).
    for _ in 0..5 {
        t.u32(0);
    }
    if v.set11() {
        t.u32(1).u32(set11).u32(0).u32(0);
    }
    // The records: sections (1: fill and outline; 2: also the character
    // and paragraph settings), id, no parent, 8 unknown, the name (none
    // from 16, as files have it), then the entries they use. Before 12
    // the name ends with a NUL that its length counts ("Default Graphic"
    // is 16 in every 8-bit file seen); from 12 (UTF-16) the length is the
    // characters alone.
    let name = |t: &mut Buf, s: &str| {
        let s = if v.redirects() { "" } else { s };
        if v.unicode() {
            t.u32(s.encode_utf16().count() as u32).bytes(&utf16(s));
        } else {
            let b = cp1252(s).unwrap_or_else(|| s.bytes().filter(|c| c.is_ascii()).collect());
            t.u32(b.len() as u32 + 1).bytes(&b).u8(0);
        }
    };
    let labels = ["Default", "Centred", "Right", "Justified"];
    for (i, (label, align)) in labels.iter().zip(&aligns).enumerate() {
        t.u32(2).u32(STYLE_ID + i as u32).u32(0).zeros(8);
        name(&mut t, label);
        t.u32(text_fill).u32(outline);
        t.u32(font).u32(*align).u32(interval).u32(set5);
        if v.set11() {
            t.u32(set11);
        }
    }
    t.u32(1).u32(GRAPHIC_STYLE_ID).u32(0).zeros(8);
    name(&mut t, "Default Graphic");
    t.u32(graphic_fill).u32(graphic_outline);
    for (i, (f, (fill, font))) in uses.formats.iter().zip(&format_entries).enumerate() {
        let label = format!("Text {}", i + 1);
        t.u32(2)
            .u32(GRAPHIC_STYLE_ID + 1 + i as u32)
            .u32(0)
            .zeros(8);
        name(&mut t, &label);
        t.u32(*fill).u32(outline);
        let align = aligns.get(f.align).copied().unwrap_or(aligns[0]);
        t.u32(*font).u32(align).u32(interval).u32(set5);
        if v.set11() {
            t.u32(set11);
        }
    }
    t.done()
}

/// The ink bytes (C, M, Y, K for each pixel, rows from the top) a CMYK
/// picture is written with: the inks it was read with when they still
/// fit its pixels (`Shape::picture_inks`, #1659), else its pixels taken to
/// CMYK through the colour engine (the drawing's profiles, or the press
/// model), as Convert Colors took them (#3699).
fn cmyk_inks(s: &Shape, png: &[u8]) -> Option<Vec<u8>> {
    use tracedraw_core::picture_inks::PictureInk;
    let pm = tiny_skia::Pixmap::decode_png(png).ok()?;
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let n = w * h;
    let kept = s
        .picture_inks
        .as_ref()
        .filter(|i| i.fits(png) && i.inks == (0..4).map(PictureInk::Process).collect::<Vec<_>>());
    // The planes are one grey picture, the four one under the other.
    if let Some(planes) = kept.and_then(|i| tiny_skia::Pixmap::decode_png(&i.png).ok()) {
        if planes.width() as usize == w && planes.height() as usize == h * 4 {
            let g = planes.pixels();
            let mut out = vec![0u8; n * 4];
            for (at, px) in out.chunks_exact_mut(4).enumerate() {
                for (ch, v) in px.iter_mut().enumerate() {
                    *v = g.get(ch * n + at).map(|p| p.red()).unwrap_or(0);
                }
            }
            return Some(out);
        }
    }
    let grid = cmyk_grid();
    let mut out = Vec::with_capacity(n * 4);
    for p in pm.pixels() {
        let p = p.demultiply();
        out.extend_from_slice(&grid.ink([p.red(), p.green(), p.blue()]));
    }
    Some(out)
}

/// Grid points per channel of [`CmykGrid`].
const CMYK_GRID: usize = 17;

/// RGB to CMYK through the colour engine, sampled on a grid of
/// `CMYK_GRID` points per channel and read by trilinear interpolation, so
/// a large photo takes milliseconds.
struct CmykGrid(Vec<[f32; 4]>);

fn cmyk_grid() -> CmykGrid {
    let n = CMYK_GRID;
    let step = 255.0 / (n - 1) as f32;
    let mut g = Vec::with_capacity(n * n * n);
    for r in 0..n {
        for gr in 0..n {
            for b in 0..n {
                let c = Color::rgb8(
                    (r as f32 * step).round() as u8,
                    (gr as f32 * step).round() as u8,
                    (b as f32 * step).round() as u8,
                )
                .convert_to("CMYK");
                g.push(match c {
                    Color::Cmyk { c, m, y, k } => [c, m, y, k],
                    _ => [0.0, 0.0, 0.0, 1.0],
                });
            }
        }
    }
    CmykGrid(g)
}

impl CmykGrid {
    /// The ink bytes of an RGB pixel, 0 for no ink and 255 for full.
    fn ink(&self, rgb: [u8; 3]) -> [u8; 4] {
        let n = CMYK_GRID;
        let step = 255.0 / (n - 1) as f32;
        let pos = |v: u8| {
            let x = v as f32 / step;
            let i = (x.floor() as usize).min(n - 2);
            (i, x - i as f32)
        };
        let (ri, rf) = pos(rgb[0]);
        let (gi, gf) = pos(rgb[1]);
        let (bi, bf) = pos(rgb[2]);
        let at = |r: usize, g: usize, b: usize| {
            self.0.get((r * n + g) * n + b).copied().unwrap_or([0.0; 4])
        };
        let mut out = [0u8; 4];
        for (ch, o) in out.iter_mut().enumerate() {
            let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
            let c = |r, g, b| at(r, g, b)[ch];
            let x00 = lerp(c(ri, gi, bi), c(ri + 1, gi, bi), rf);
            let x10 = lerp(c(ri, gi + 1, bi), c(ri + 1, gi + 1, bi), rf);
            let x01 = lerp(c(ri, gi, bi + 1), c(ri + 1, gi, bi + 1), rf);
            let x11 = lerp(c(ri, gi + 1, bi + 1), c(ri + 1, gi + 1, bi + 1), rf);
            let v = lerp(lerp(x00, x10, gf), lerp(x01, x11, gf), bf);
            *o = (v * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        out
    }
}

/// A picture written as a `bmp ` record: its bytes, the box size in mm
/// (as bits) it was written at, and the record's id and pixel size.
struct WrittenImage {
    png: SharedBytes,
    size_mm: (u64, u64),
    /// Written as a CMYK image (colour model 3).
    cmyk: bool,
    record: (u32, u32, u32),
}

/// `bmp `: a 24-bit image: id, a file-like header ("UI" block size, the
/// "RI" block with its size and pixel offset), colour model 1, size,
/// bits, row stride, pixel bytes, resolution, then rows bottom-up in
/// B G R order padded to 4 bytes. An image with see-through pixels adds
/// the transparency block files carry (byte 24 gives its place from byte
/// 8): "RI", its length, 0, a 78-byte header (model 99, 1, size, 1 plane,
/// 8 bits, stride, bytes, 64 at 62) and one byte per pixel, 255 opaque,
/// rows bottom-up padded to 4 bytes.
/// Returns the record and the image's width and height in pixels.
#[cfg(test)]
pub(crate) fn bmp_record(id: u32, png: &[u8], size_mm: (f64, f64)) -> Option<(Vec<u8>, u32, u32)> {
    bmp_record_with(id, png, size_mm, None)
}

/// [`bmp_record`], or with `inks` (C, M, Y and K bytes for each pixel,
/// rows from the top, 0 for no ink) a CMYK image: colour model 3, 32
/// bits, the four ink bytes of each pixel in that order, as the reading
/// table has the CMYK images of files (#3699). The transparency block is
/// the same.
pub(crate) fn bmp_record_with(
    id: u32,
    png: &[u8],
    size_mm: (f64, f64),
    inks: Option<&[u8]>,
) -> Option<(Vec<u8>, u32, u32)> {
    // The CDR record stores color and alpha separately. A render pixmap
    // premultiplies RGB, losing the original colors at low alpha.
    let (w, h, rgba) = tracedraw_core::bitmap_warp::decode_rgba(png)?;
    if w == 0 || h == 0 {
        return None;
    }
    let inks = inks.filter(|i| i.len() == w as usize * h as usize * 4);
    let (model, bpp) = if inks.is_some() { (3, 32) } else { (1, 24) };
    let stride = (w as usize * bpp as usize).div_ceil(32) * 4;
    let mut pixels = vec![0u8; stride * h as usize];
    let mask_stride = (w as usize).div_ceil(4) * 4;
    let see_through = rgba.chunks_exact(4).any(|p| p[3] < 255);
    let mut mask = vec![
        0u8;
        if see_through {
            mask_stride * h as usize
        } else {
            0
        }
    ];
    for (row, source_row) in rgba.chunks_exact(w as usize * 4).enumerate() {
        let at = (h as usize - 1 - row) * stride;
        let mask_at = (h as usize - 1 - row) * mask_stride;
        for (x, p) in source_row.chunks_exact(4).enumerate() {
            if let Some(m) = mask.get_mut(mask_at + x) {
                *m = p[3];
            }
            match inks {
                Some(ink) => {
                    let from = (row * w as usize + x) * 4;
                    if let (Some(px), Some(i)) = (
                        pixels.get_mut(at + x * 4..at + x * 4 + 4),
                        ink.get(from..from + 4),
                    ) {
                        px.copy_from_slice(i);
                    }
                }
                None => {
                    if let Some(px) = pixels.get_mut(at + x * 3..at + x * 3 + 3) {
                        px.copy_from_slice(&[p[2], p[1], p[0]]);
                    }
                }
            }
        }
    }
    let per_km = |px: u32, mm: f64| {
        if mm > 1e-6 {
            (px as f64 / mm * 1_000_000.0)
                .round()
                .clamp(1.0, u32::MAX as f64) as u32
        } else {
            2_834_646
        }
    };
    let image_len = 4 + 50 + 32 + 32 + pixels.len();
    let mask_len = if see_through { 78 + mask.len() } else { 0 };
    let len = image_len + mask_len;
    let mask_place = if see_through { image_len as u32 - 8 } else { 0 };
    let mut b = Buf::default();
    b.u32(id)
        .u32(1)
        .u32(0x4955)
        .u32((len - 8) as u32)
        .u32(0)
        .u32(32)
        .u32(mask_place)
        .zeros(4)
        .u32(2)
        .u32(255)
        .u16(0x4952)
        .u32((image_len - 40) as u32)
        .u32(0)
        .u32((image_len - pixels.len() - 40) as u32);
    b.u32(model)
        .u32(1)
        .u32(w)
        .u32(h)
        .u32(1)
        .u32(bpp)
        .u32(stride as u32)
        .u32(pixels.len() as u32);
    b.u32(0)
        .u32(per_km(w, size_mm.0))
        .u32(per_km(h, size_mm.1))
        .u32(0)
        .u32(64)
        .zeros(12);
    b.bytes(&pixels);
    if see_through {
        b.u16(0x4952)
            .u32(mask_len as u32)
            .u32(0)
            .u32(78)
            .u32(99)
            .u32(1)
            .u32(w)
            .u32(h)
            .u32(1)
            .u32(8)
            .u32(mask_stride as u32)
            .u32(mask.len() as u32)
            .zeros(16)
            .u32(64)
            .zeros(12);
        b.bytes(&mask);
    }
    Some((b.done(), w, h))
}

/// `loda`: header (length, argument count, offsets table, types table,
/// object type), the offsets table with the end marker, the types table
/// in reverse order, then the argument bodies back to back. Arguments go
/// highest type first, as files order them.
fn loda(kind: u32, mut args: Vec<(u32, Vec<u8>)>) -> Vec<u8> {
    args.sort_by_key(|a| std::cmp::Reverse(a.0));
    let n = args.len();
    let start_args = 20usize;
    let start_types = start_args + (n + 1) * 4;
    let mut pos = start_types + n * 4;
    let mut offsets = Vec::with_capacity(n + 1);
    for (_, b) in &args {
        offsets.push(pos as u32);
        pos += b.len();
    }
    offsets.push(pos as u32);
    let mut out = Buf::default();
    out.u32(pos as u32)
        .u32(n as u32)
        .u32(start_args as u32)
        .u32(start_types as u32)
        .u32(kind);
    for o in &offsets {
        out.u32(*o);
    }
    for (t, _) in args.iter().rev() {
        out.u32(*t);
    }
    for (_, b) in &args {
        out.bytes(b);
    }
    out.done()
}

/// The mean opacity of a transparency effect's mask: the lightness of
/// its colours, averaged over a fountain's stops.
fn mask_mean_opacity(e: &tracedraw_core::live::Effect) -> Option<f64> {
    let tracedraw_core::live::Effect::Transparency { mask, .. } = e else {
        return None;
    };
    let level = |c: &tracedraw_core::Color| c.luminance().clamp(0.0, 1.0) as f64;
    match mask {
        tracedraw_core::Fill::Solid(c) => Some(level(c)),
        tracedraw_core::Fill::Fountain(f) if !f.stops.is_empty() => {
            Some(f.stops.iter().map(|st| level(&st.color)).sum::<f64>() / f.stops.len() as f64)
        }
        _ => None,
    }
}

/// Opacity argument: 10 unknown bytes (14 from version 13), then the
/// transparency in thousandths.
fn opacity_arg(v: Ver, opacity: f64) -> Vec<u8> {
    let mut b = Buf::default();
    b.zeros(if v.tagged() { 14 } else { 10 })
        .u16(((1.0 - opacity.clamp(0.0, 1.0)) * 1000.0).round() as u16);
    b.done()
}

/// Points and node bytes of a path in local units: bits 7-6 the node kind
/// (00 move, 01 line, 10 curve end, 11 control point), bits 5-4 the
/// node's type (0 cusp, 1 smooth, 2 symmetrical), bit 3 closes the subpath.
fn curve_coords(path: &BezPath) -> Option<Vec<u8>> {
    curve_coords_typed(path, &Default::default())
}

/// [`curve_coords`] for a curve with node types chosen for it.
fn curve_coords_typed(
    path: &BezPath,
    chosen: &std::collections::BTreeMap<usize, tracedraw_core::nodes::NodeType>,
) -> Option<Vec<u8>> {
    use tracedraw_core::nodes::{self, NodeType};
    let continuity: std::collections::BTreeMap<usize, u8> = nodes::nodes(path)
        .into_iter()
        .map(|n| {
            let bits = match nodes::node_type_of_with(&n, chosen) {
                NodeType::Cusp => 0x00,
                NodeType::Smooth => 0x10,
                NodeType::Symmetrical => 0x20,
            };
            (n.index, bits)
        })
        .collect();
    let node_bits = |i: usize| continuity.get(&i).copied().unwrap_or(0);
    let mut pts: Vec<(i32, i32)> = Vec::new();
    let mut types: Vec<u8> = Vec::new();
    let mut last_start = 0usize;
    let mut last = Point::ZERO;
    // A subpath that is only its move draws nothing: dropped.
    let drop_lone_move = |pts: &mut Vec<(i32, i32)>, types: &mut Vec<u8>, start: usize| {
        if pts.len() == start + 1 && types.get(start).is_some_and(|t| t & 0xc0 == 0) {
            pts.pop();
            types.pop();
        }
    };
    // A subpath left open that ends back at its start (a PDF's filled
    // path, which its fill closes) closes on its last node: left open,
    // the program that opens the file drew it without its fill (#5076).
    let close_back_at_start = |pts: &[(i32, i32)], types: &mut Vec<u8>, start: usize| {
        if pts.len() > start + 2
            && pts.last() == pts.get(start)
            && types.get(start).is_some_and(|t| t & 0xc0 == 0)
            && types.last().is_some_and(|t| t & 0xc0 != 0xc0 && t & 0x08 == 0)
        {
            if let Some(t) = types.last_mut() {
                *t |= 0x08;
            }
        }
    };
    for (i, el) in path.elements().iter().enumerate() {
        match el {
            PathEl::MoveTo(p) => {
                drop_lone_move(&mut pts, &mut types, last_start);
                close_back_at_start(&pts, &mut types, last_start);
                pts.push((units(p.x), units(p.y)));
                types.push(node_bits(i));
                last_start = pts.len() - 1;
                last = *p;
            }
            PathEl::LineTo(p) => {
                // A line of no length (a file of an earlier version read
                // back: a curve to the start, then the closing line) is
                // left out. A subpath that is only such a line (the
                // extension lines of a dimension, as files have them)
                // keeps a line of one unit instead: left out, the object
                // was lost on saving.
                let mut q = (units(p.x), units(p.y));
                if pts.len() > last_start && pts.last() == Some(&q) {
                    if pts.len() > last_start + 1 {
                        continue;
                    }
                    q.0 = q.0.saturating_add(1);
                }
                pts.push(q);
                types.push(0x40 | node_bits(i));
                last = *p;
            }
            PathEl::QuadTo(c, p) => {
                // Raised to a cubic.
                let c1 = last + (*c - last) * (2.0 / 3.0);
                let c2 = *p + (*c - *p) * (2.0 / 3.0);
                pts.push((units(c1.x), units(c1.y)));
                types.push(0xc0);
                pts.push((units(c2.x), units(c2.y)));
                types.push(0xc0);
                pts.push((units(p.x), units(p.y)));
                types.push(0x80 | node_bits(i));
                last = *p;
            }
            PathEl::CurveTo(a, b, p) => {
                pts.push((units(a.x), units(a.y)));
                types.push(0xc0);
                pts.push((units(b.x), units(b.y)));
                types.push(0xc0);
                pts.push((units(p.x), units(p.y)));
                types.push(0x80 | node_bits(i));
                last = *p;
            }
            PathEl::ClosePath => {
                // A closing line back to the subpath start, flagged. A
                // subpath already back at its start (letters' outlines
                // end so) closes on its last node instead: a closing
                // line of no length beside a smooth start node made the
                // program that opens the file close when the curve was
                // clicked (#1130).
                let s = pts.get(last_start).copied().unwrap_or((0, 0));
                if pts.len() <= last_start + 1 {
                    drop_lone_move(&mut pts, &mut types, last_start);
                    last_start = pts.len();
                    continue;
                }
                let back = pts.last() == Some(&s) && types.last().is_some_and(|t| t & 0xc0 != 0xc0);
                match types.last_mut() {
                    Some(t) if back => *t |= 0x08,
                    _ => {
                        pts.push(s);
                        types.push(0x48);
                    }
                }
            }
        }
    }
    drop_lone_move(&mut pts, &mut types, last_start);
    close_back_at_start(&pts, &mut types, last_start);
    if pts.is_empty() {
        return None;
    }
    let mut out = Buf::default();
    out.u32(pts.len() as u32);
    for (x, y) in &pts {
        out.i32(*x).i32(*y);
    }
    out.bytes(&types);
    Some(out.done())
}

/// The node marks files of every version (7 to 27 seen) carry in a
/// curve's node bytes: bit 2 on every node but the control points and the node that
/// closes a subpath, and bit 3 also on the start of a closed subpath.
/// Curves without them are drawn without their fill and can make the
/// program that opens the file hang.
fn mark_nodes(coords: &mut [u8]) {
    let n = coords
        .get(0..4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes) as usize;
    if let Some(types) = coords.get_mut(4 + 8 * n..4 + 9 * n) {
        mark_node_types(types);
    }
}

/// The node marks of [`mark_nodes`] set on a curve's node bytes alone
/// (`check` compares a written outline with them).
pub(crate) fn mark_node_types(types: &mut [u8]) {
    let mut start = 0;
    for k in 0..=types.len() {
        let ends = k == types.len() || (k > start && types[k] & 0xc0 == 0);
        if !ends {
            continue;
        }
        let closed = types.get(k.wrapping_sub(1)).is_some_and(|t| t & 0x08 != 0);
        for (i, t) in types.iter_mut().enumerate().take(k).skip(start) {
            if *t & 0xc0 == 0xc0 || (closed && i + 1 == k) {
                continue;
            }
            *t |= 0x04;
        }
        if closed {
            if let Some(t) = types.get_mut(start) {
                *t |= 0x08;
            }
        }
        start = k;
    }
}

/// The page box of `s` as a reader finds what it is written as: for
/// paragraph text that goes out as one artistic text a line, the box of
/// those lines (the frame's box is not in the file); else its own.
fn drawn_bounds(s: &Shape) -> Rect {
    tracedraw_core::document::paragraph_lines_preserving_align(&s.kind)
        .and_then(|kinds| {
            kinds
                .into_iter()
                .map(|kind| Shape { kind, ..s.clone() }.bounds())
                .reduce(|a, b| a.union(b))
        })
        .unwrap_or_else(|| s.bounds())
}

/// A box as `bbox` stores it: top left, then bottom right (file units,
/// y up).
fn box_bytes(r: Rect) -> Vec<u8> {
    let mut b = Buf::default();
    b.i32(units(r.x0))
        .i32(units(r.y1))
        .i32(units(r.x1))
        .i32(units(r.y0));
    b.done()
}

/// `obbx`: the box, then the box with the outline.
fn obbx_bytes(r: Rect, outline: f64) -> Vec<u8> {
    let mut b = box_bytes(r);
    b.extend(box_bytes(r.inflate(outline, outline)));
    b
}

/// The graded transparency `mask` of the group `g` as one mask for each
/// object the group holds (#5399): the same run, its ends placed where
/// they lie on the page over the whole group, given relative to the
/// object's own box, as masks are.
fn group_masks(
    g: &Shape,
    mask: &tracedraw_core::Fountain,
) -> Vec<(tracedraw_core::ShapeId, tracedraw_core::Fountain)> {
    use tracedraw_core::{Fountain, FountainKind};
    let group_box = g.page_path().bounding_box();
    let h = mask.handles.unwrap_or_else(|| {
        let mut h = mask.default_handles(group_box);
        if mask.kind == FountainKind::Linear && mask.edge_pad > 0.0 {
            let pad = mask.edge_pad.clamp(0.0, 0.49);
            let (a, b) = (h.start, h.end);
            h.start = a + (b - a) * pad;
            h.end = b - (b - a) * pad;
        }
        h
    });
    let on_page = |r: Point| Fountain::rel_to_page(group_box, r);
    let (start, end, skew) = (on_page(h.start), on_page(h.end), on_page(h.skew));
    fn leaves(s: &Shape, above: Affine, out: &mut Vec<(tracedraw_core::ShapeId, Rect)>) {
        match &s.kind {
            ShapeKind::Group { children } => {
                let inner = above * s.transform;
                children.iter().for_each(|c| leaves(c, inner, out));
            }
            _ => out.push((s.id, (above * s.page_path()).bounding_box())),
        }
    }
    let mut boxes = Vec::new();
    leaves(g, Affine::IDENTITY, &mut boxes);
    boxes
        .into_iter()
        .map(|(id, b)| {
            let mut m = mask.clone();
            m.edge_pad = 0.0;
            m.handles = Some(tracedraw_core::style::FountainHandles {
                start: Fountain::page_to_rel(b, start),
                end: Fountain::page_to_rel(b, end),
                skew: Fountain::page_to_rel(b, skew),
            });
            (id, m)
        })
        .collect()
}

/// A graded transparency as the `transparency` section of a version 16+
/// style string: a fountain `fill` (`type` 2) of two greys, 255 opaque,
/// with its kind, angle, centre offsets (percent) and scale, and the part
/// it applies to (the layout read in `text::object_transparency_mask`).
/// The fill carries every member the version 22 file of #1544 gives it
/// (steps 256, midpoint `rateValue` 50, screen, skew; #5399).
/// `None` when the mask's ends are not plain colours.
fn graded_transparency_json(g: (&tracedraw_core::Fountain, u8), merge: i64) -> Option<String> {
    let (f, target) = g;
    let mut f = f.clone();
    crate::mirror_centred_stops(&mut f);
    let (first, last) = (f.stops.first()?, f.stops.last()?);
    let grey = |c: &tracedraw_core::Color| (c.luminance().clamp(0.0, 1.0) * 255.0).round() as u32;
    let nil = "00000000-0000-0000-0000-000000000000";
    Some(format!(
        r#"{{"mode":"{merge}","fill":{{"type":"2",{},"primaryColor":"GRAY255,USER,{},100,{nil}","secondaryColor":"GRAY255,USER,{},100,{nil}","primaryAlpha":"255","secondaryAlpha":"255","intermediateColors":[],"spreadMethod":"0","numSteps":"256","mergeMode":"0","mode":"0","anisotropic":"0","overprint":"0","rateAcceleration":"0","rateMethod":"0","rateValue":"50","screenSpec":"0,0,45000000,60,0","skew":"0"}},"appliesTo":"{}","startTransparency":"0","endTransparency":"1"}}"#,
        fountain_geometry_json(&f),
        grey(&first.color),
        grey(&last.color),
        target.min(2),
    ))
}

/// The kind, angle, centre offsets (percent) and scales of a fountain as
/// the `fill` sections of version 16+ style strings give them:
/// `"fountainType":..,"angle":..,"xCenterOffset":..,"yCenterOffset":..,
/// "xScale":..,"yScale":..`.
fn fountain_geometry_json(f: &tracedraw_core::Fountain) -> String {
    use tracedraw_core::FountainKind;
    let kind = match f.kind {
        FountainKind::Radial => 2,
        FountainKind::Conical => 3,
        FountainKind::Square | FountainKind::Diamond => 4,
        _ => 1,
    };
    let scale = 1.0 - 2.0 * f.edge_pad.clamp(0.0, 0.49);
    let (mut sx, mut sy, mut offset) = (scale, scale, f.offset);
    // A radial run's scales are its radius in half sizes of the object
    // (#2735): our own run reaches the box's corners, half its diagonal
    // (exact for a square box), unless its nodes place it.
    if f.kind == FountainKind::Radial {
        match f.handles {
            Some(h) => {
                sx = (h.end - h.start).hypot();
                sy = (h.skew - h.start).hypot();
                offset = h.start;
            }
            None => {
                sx = scale * std::f64::consts::SQRT_2;
                sy = sx;
            }
        }
    }
    format!(
        r#""fountainType":"{kind}","angle":"{}","xCenterOffset":"{}","yCenterOffset":"{}","xScale":"{sx}","yScale":"{sy}""#,
        f.angle,
        offset.x * 100.0,
        offset.y * 100.0,
    )
}

/// The `fill` section of a version 16+ style string for a fountain fill
/// whose colours are not all opaque (#5125): the colours with their
/// alphas (`primaryAlpha`, `secondaryAlpha`, 0 clear to 255 opaque, and
/// each `intermediateColors` entry `position:colour:alpha:0:50`, the
/// layout read in `text::object_fill_stop_opacity`). The `fild` record
/// carries the colours but no transparency, so without it such a fill
/// went out opaque. `None` for a fountain whose colours are all opaque,
/// which keeps the plain section. `f` is the fill as the record holds it
/// (its angle on the object's axis).
fn fountain_alpha_fill_json(f: &tracedraw_core::Fountain, winding: &str) -> Option<String> {
    if f.stops.iter().all(|s| s.opacity >= 0.999) {
        return None;
    }
    let mut f = f.clone();
    crate::mirror_centred_stops(&mut f);
    let (first, last) = (f.stops.first()?, f.stops.last()?);
    let alpha = |o: f32| (o.clamp(0.0, 1.0) * 255.0).round() as u32;
    let middle: Vec<String> = f.stops[1..f.stops.len() - 1]
        .iter()
        .map(|s| {
            format!(
                r#""{}:{}:{}:0:50""#,
                (s.pos.clamp(0.0, 1.0) * 100.0).round(),
                colour_spec(s.color),
                alpha(s.opacity)
            )
        })
        .collect();
    Some(format!(
        r#"{{"type":"2",{},"primaryColor":"{}","secondaryColor":"{}","primaryAlpha":"{}","secondaryAlpha":"{}","intermediateColors":[{}],"spreadMethod":"0","numSteps":"0","mergeMode":"0"{winding}}}"#,
        fountain_geometry_json(&f),
        colour_spec(first.color),
        colour_spec(last.color),
        alpha(first.opacity),
        alpha(last.opacity),
        middle.join(","),
    ))
}

/// The `outline` of an object's style string when it has no outline, as
/// the program's own files of version 27 hold it on pictures and shapes
/// without one (the members in their order, width 0, no `type`).
pub(crate) const NO_OUTLINE_JSON: &str = concat!(
    r#"{"angle":"0","aspect":"100","behindFill":"0","#,
    r#""color":"CMYK,USER,0,0,0,100,100,00000000-0000-0000-0000-000000000000","#,
    r#""dashAdjust":"0","dashDotSpec":"0","dotLength":"0","endCaps":"0","joinType":"0","#,
    r#""justification":"0","leftArrow":"|0","leftArrowAttributes":"0|0|0|0|0|0|0","#,
    r#""matrix":"1,0,0,0,1,0","miterLimit":"5","overlapArrow":"0","overprint":"0","#,
    r#""projectMatrix":"1,0,0,0,1,0","rightArrow":"|0","#,
    r#""rightArrowAttributes":"0|0|0|0|0|0|0","scaleWithObject":"0","#,
    r#""screenSpec":"0,0,45000000,60,0","shareArrow":"0","variableAttributes":"0|0","#,
    r#""width":"0"}"#
);

/// The `outline` of an object's style string for the outline `s`: all
/// the members the program's own files of versions 16 to 27 give an
/// outlined object (#1226: 25 members, `type` 0), in their order, with
/// the outline's width (hairline 0), colour, nib (`aspect` the stretch in
/// percent, `angle` in millionths of a degree as the outline record
/// holds it), place on the line (`justification`), mitre limit in
/// degrees (#384), dashes, ends, corners and its own flags (#5608,
/// #5944). Arrowheads go out as curves beside the line, so none here.
fn outline_style_json(s: &Stroke) -> String {
    let width = if s.width <= Stroke::HAIRLINE + 1e-9 {
        0
    } else {
        units(s.width)
    };
    let caps = match s.cap {
        tracedraw_core::LineCap::Butt => 0,
        tracedraw_core::LineCap::Round => 1,
        tracedraw_core::LineCap::Square => 2,
    };
    let join = match s.join {
        tracedraw_core::LineJoin::Miter => 0,
        tracedraw_core::LineJoin::Round => 1,
        tracedraw_core::LineJoin::Bevel => 2,
    };
    let justification = match s.position {
        tracedraw_core::OutlinePosition::Center => 0,
        tracedraw_core::OutlinePosition::Inside => 1,
        tracedraw_core::OutlinePosition::Outside => 2,
    };
    let aspect = (s.stretch.clamp(0.01, 1.0) * 100.0).round() as u16;
    let angle = (crate::nib_angle_write(s.nib_angle, s.stretch) * 1_000_000.0).round() as i32;
    format!(
        concat!(
            r#"{{"angle":"{angle}","aspect":"{aspect}","behindFill":"{behind}","color":"{color}","#,
            r#""dashAdjust":"0","dashDotSpec":"{dash}","dotLength":"0","endCaps":"{caps}","#,
            r#""joinType":"{join}","justification":"{just}","leftArrow":"|0","#,
            r#""leftArrowAttributes":"0|0|0|0|0|0|0","matrix":"1,0,0,0,1,0","#,
            r#""miterLimit":"{miter}","overlapArrow":"0","overprint":"0","#,
            r#""projectMatrix":"1,0,0,0,1,0","rightArrow":"|0","#,
            r#""rightArrowAttributes":"0|0|0|0|0|0|0","scaleWithObject":"{scale}","#,
            r#""screenSpec":"0,0,45000000,60,0","shareArrow":"0","type":"0","#,
            r#""variableAttributes":"0|0","width":"{width}"}}"#
        ),
        angle = angle,
        aspect = aspect,
        behind = u8::from(s.behind_fill),
        color = colour_spec(s.color),
        dash = dash_dot_spec(Some(s)),
        caps = caps,
        join = join,
        just = justification,
        miter = Stroke::miter_angle_from_ratio(s.miter_ratio()),
        scale = u8::from(s.scale_with_object),
        width = width,
    )
}

/// The style string of an object (versions 16+): its fill, outline and
/// transparency.
fn object_style_json(
    fill: &Fill,
    stroke: Option<&Stroke>,
    opacity: f64,
    graded: Option<(&tracedraw_core::Fountain, u8)>,
    nonzero: bool,
    merge: i64,
    clear_curve: bool,
) -> String {
    // A nonzero fill rule is `winding` "1" in the fill (#1919); even-odd,
    // the default, is left out as most files do.
    let winding = if nonzero { r#","winding":"1""# } else { "" };
    let alpha_fill = match fill {
        Fill::Fountain(f) => fountain_alpha_fill_json(f, winding),
        _ => None,
    };
    let fill_part = match fill_colour(fill) {
        _ if alpha_fill.is_some() => alpha_fill.unwrap_or_default(),
        Some(c) if !matches!(fill, Fill::None) => {
            format!(
                r#"{{"type":"1","primaryColor":"{}"{winding}}}"#,
                colour_spec(c)
            )
        }
        _ => format!(r#"{{"type":"0"{winding}}}"#),
    };
    let outline_part = match stroke {
        // The mitre limit in degrees, where the reader takes it (#384).
        // The dash pattern, ends and corners too (#5608): the program
        // that reads the files draws the outline from here, and a dashed
        // border with none of them came out solid, its corners rounded.
        //
        // Every member, in the order the program's own files of versions
        // 16 to 27 give an outlined object's outline, with `type` 0
        // (#5944): with width, colour, mitre limit, dashes, ends and
        // corners alone, a dashed border saved by 0.60 still opened solid
        // with rounded corners there.
        Some(s) => outline_style_json(s),
        // As the files of versions 16 to 27 hold an object without an
        // outline: every member with width 0 and no `type`. TraceDraw
        // wrote `{"type":"1","width":"0"}`, a type no file holds; the
        // program that reads them closed when such a picture, or a group
        // of such curves, was clicked (#1226).
        None => NO_OUTLINE_JSON.to_string(),
    };
    let transparency = if let Some(g) = graded.and_then(|g| graded_transparency_json(g, merge)) {
        g
    } else if clear_curve {
        concat!(
            r#"{"appliesTo":"0","endTransparency":"1","fill":{"overprint":"0","#,
            r#""primaryColor":"RGB255,USER,0,0,0,100,00000000-0000-0000-0000-000000000000","#,
            r#""screenSpec":"0,0,45000000,60,0","type":"1"},"mode":"0","#,
            r#""startTransparency":"1","uniformTransparency":"1"}"#
        )
        .to_string()
    } else if opacity < 0.999 || merge != 0 {
        // A uniform transparency: a `fill` of type 1 in the section, as
        // the files of version 24 hold one (#1706), with the amount; the
        // object's argument 8000 holds it too (#5125). `type` beside the
        // amount, as written before, is a member no file holds.
        format!(
            r#"{{"mode":"{merge}","fill":{{"type":"1"}},"uniformTransparency":"{}"}}"#,
            ((1.0 - opacity.clamp(0.0, 1.0)) * 1000.0).round() / 1000.0
        )
    } else {
        "{}".to_string()
    };
    format!(r#"{{"fill":{fill_part},"outline":{outline_part},"transparency":{transparency}}}"#)
}

/// The style codes of the font tables: one bit per weight and slant
/// (0x40 regular, 0x80 italic, 0x1000 bold, 0x2000 bold italic), single
/// underline in bits 18 to 20, single strike-through in bits 24 to 26.
/// A face of another weight (a variable font's weight axis set on the
/// text, #1013) takes the code of its weight: one bit per 100 of weight
/// (1 = 100 ... 64 = 400, 1024 = 600, 4096 = 700 ... 65536 = 900), the
/// next bit up its italic.
fn style_flags(sp: &TextSpan) -> u32 {
    let mut f = weight_code(sp);
    if sp.underline.is_on() {
        f |= 1 << 18;
    }
    if sp.strikethrough.is_on() {
        f |= 1 << 24;
    }
    f
}

/// The weight `sp` is drawn at, in the steps of 100 the style codes
/// count: its variable font weight axis when that is set (#1013), else
/// 700 bold and 400 regular.
fn span_weight(sp: &TextSpan) -> u32 {
    match sp.variation("wght").filter(|w| w.is_finite()) {
        Some(w) => (w / 100.0).round().clamp(1.0, 9.0) as u32 * 100,
        None if sp.bold => 700,
        None => 400,
    }
}

/// The style code of `sp`'s face: a power of two counting weights from
/// 1 for 100 (64 = 400, 1024 = 600, 4096 = 700), the italic of a weight
/// the bit above it (128 = 400 italic, 8192 = 700 italic).
fn weight_code(sp: &TextSpan) -> u32 {
    let step = span_weight(sp) / 100 - 1;
    1 << (2 * step + u32::from(sp.italic))
}

/// The weight member of a version 16+ font style: the weight's code,
/// without the italic, which has a member of its own.
fn weight_member(sp: &TextSpan) -> u32 {
    1 << (2 * (span_weight(sp) / 100 - 1))
}

/// The capitals features a run turns on, as members of its character
/// style ("1" as files hold them, #5578), each with its comma.
fn caps_features_json(sp: &TextSpan) -> String {
    crate::text::CAPS_FEATURES
        .iter()
        .filter(|t| sp.feature_on(t))
        .map(|t| format!(r#""{t}":"1","#))
        .collect()
}

/// The style string of a run with a look of its own (versions 16+):
/// its colour and its font, size, weight, slant and lines for the three
/// scripts, with the members the paragraph's default style holds besides
/// them (angle, outline, shifts), as every such run of the files of the
/// program that reads them is complete (#1379).
fn run_style_json(v: Ver, sp: &TextSpan, fill: Option<&Fill>, tech: &fonts::FaceTech) -> String {
    // A fill other than a colour is left to the paragraph's.
    let fill = match fill.and_then(fill_colour) {
        Some(c) => format!("{},", fill_json(&colour_spec(c))),
        None => String::new(),
    };
    format!(
        r#"{{"character":{{{}{}"angle":"{}","outline":{},"RTL":{},"latin":{},"h_shift":"{}","v_shift":"{}","farEast":{}}}}}"#,
        fill,
        caps_features_json(sp),
        char_angle_code(Some(sp)),
        character_outline_json(v, sp.outline.as_ref()),
        font_json(v, Some(sp), 178, tech),
        font_json(v, Some(sp), 0, tech),
        char_shift_codes(Some(sp)).0,
        char_shift_codes(Some(sp)).1,
        font_json(v, Some(sp), 128, tech)
    )
}

/// A character or word spacing percentage as a style string's
/// paragraph holds it: millionths of the space's width.
fn spacing_code(pct: f64, lo: f64, hi: f64) -> i64 {
    if pct.is_finite() {
        (pct.clamp(lo, hi) * 10_000.0).round() as i64
    } else {
        0
    }
}

/// A run's character angle as a style string holds it: millionths of a
/// degree, counter-clockwise, as the reader takes it (#6942: every
/// letter's angle went out as 0).
fn char_angle_code(sp: Option<&TextSpan>) -> i64 {
    let a = sp.map_or(0.0, |s| s.angle_deg);
    if !a.is_finite() {
        return 0;
    }
    (a.rem_euclid(360.0) * 1_000_000.0).round() as i64 % 360_000_000
}

/// A run's horizontal and vertical character shifts as a style string
/// holds them: hundredths of the font size, the vertical one up, as the
/// reader takes them (#6940: superscripts and subscripts set by a
/// baseline shift went out on the baseline).
fn char_shift_codes(sp: Option<&TextSpan>) -> (i64, i64) {
    let Some(sp) = sp else {
        return (0, 0);
    };
    let code = |x: f64| {
        if x.is_finite() {
            x.round().clamp(-10_000.0, 10_000.0) as i64
        } else {
            0
        }
    };
    let up = if sp.size_pt > 0.0 {
        sp.baseline_shift_pt / sp.size_pt * 100.0
    } else {
        0.0
    };
    (code(sp.offset_x_pct), code(up))
}

/// CMYK black, the colour of text and outlines that set none.
const BLACK_SPEC: &str = "CMYK,USER,0,0,0,100,100,00000000-0000-0000-0000-000000000000";

/// The `dashDotSpec` member of a style string's outline (#5608): "0" for
/// a solid line, else the count of the dash pattern's lengths and the
/// lengths, in widths of the line as the outline record holds them
/// ("2,1,1": dashes and gaps one width long, as the guides' style of a
/// version 27 file holds its dotted line). The program that reads the
/// files draws an object's outline from its style string: a dashed
/// border written with "0" there came out solid in it.
fn dash_dot_spec(outline: Option<&Stroke>) -> String {
    let dash: Vec<u16> = outline
        .map(|s| {
            s.dash
                .iter()
                .take(10)
                .map(|d| d.round().clamp(0.0, 65535.0) as u16)
                .collect()
        })
        .unwrap_or_default();
    if dash.is_empty() || dash.iter().all(|d| *d == 0) {
        return "0".to_string();
    }
    let mut out = dash.len().to_string();
    for d in dash {
        out.push(',');
        out.push_str(&d.to_string());
    }
    out
}

/// The `outline` member of a character style: none (width 0), with the
/// members files give it; from version 19 `variableAttributes` too, as
/// every text of the files of versions 19 and 22 to 27 the program's
/// recent releases save holds it (#1698; its 2019 release leaves it out
/// up to 21).
///
/// A run with an outline of its own (`outline`, #4055) writes its
/// width, colour, joins, ends, mitre limit and whether it is drawn
/// behind the fill; one without writes width 0, which leaves the
/// object's outline on its characters.
fn character_outline_json(v: Ver, outline: Option<&Stroke>) -> String {
    use tracedraw_core::{LineCap, LineJoin};
    let screen = "0,0,45000000,60,0";
    let variable = if v.0 >= 19 {
        r#""variableAttributes":"0|0","#
    } else {
        ""
    };
    let own = outline.filter(|s| s.width.is_finite() && s.width > 0.0);
    let flag = |on: bool| if on { "1" } else { "0" };
    // Where the outline lies on the letters (#4356).
    let place = own.map_or(0, |s| crate::text::outline_position_code(s.position));
    let (color, width, behind, scale, caps, join, mitre) = match own {
        Some(s) => (
            colour_spec(s.color),
            units(s.width).max(1),
            flag(s.behind_fill),
            flag(s.scale_with_object),
            match s.cap {
                LineCap::Butt => 0,
                LineCap::Round => 1,
                LineCap::Square => 2,
            },
            match s.join {
                LineJoin::Miter => 0,
                LineJoin::Round => 1,
                LineJoin::Bevel => 2,
            },
            Stroke::miter_angle_from_ratio(s.miter_ratio()).to_string(),
        ),
        None => (BLACK_SPEC.to_string(), 0, "0", "0", 0, 0, "5".to_string()),
    };
    let dashes = dash_dot_spec(own);
    format!(
        r#"{{"overprint":"0","angle":"0","aspect":"100","dashDotSpec":"{dashes}","behindFill":"{behind}","miterLimit":"{mitre}","justification":"{place}","dashAdjust":"0","rightArrow":"|0","screenSpec":"{screen}","overlapArrow":"0","shareArrow":"0","dotLength":"0","scaleWithObject":"{scale}","matrix":"1,0,0,0,1,0","color":"{color}","leftArrow":"|0","projectMatrix":"1,0,0,0,1,0","leftArrowAttributes":"0|0|0|0|0|0|0","endCaps":"{caps}","rightArrowAttributes":"0|0|0|0|0|0|0","joinType":"{join}",{variable}"width":"{width}"}}"#
    )
}

/// The `character` member of a run's style string: its fill and its
/// font for the three scripts, each with every member the paragraph's
/// default style gives a font ([`font_json`]). A run named its font with
/// six members only (no character set, technology or script), and a
/// text of two colours, whose runs carry their own styles, then lost
/// its embedded font in the program that opened it, which asked for
/// the font and drew the whole text in one colour; the runs of a file
/// that program saved name their fonts as the paragraph style does
/// (#1297).
fn character_json(v: Ver, sp: &TextSpan, fill: Option<&Fill>, tech: &fonts::FaceTech) -> String {
    let fill = match fill.and_then(fill_colour) {
        Some(c) => format!("{},", fill_json(&colour_spec(c))),
        None => String::new(),
    };
    let features = caps_features_json(sp);
    format!(
        r#""character":{{{fill}{features}"latin":{},"RTL":{},"farEast":{}}}"#,
        font_json(v, Some(sp), 0, tech),
        font_json(v, Some(sp), 178, tech),
        font_json(v, Some(sp), 128, tech)
    )
}

/// The `fill` member of a character style: a solid colour with the
/// members files give it.
fn fill_json(colour: &str) -> String {
    format!(
        r#""fill":{{"type":"1","overprint":"0","secondaryColor":"CMYK,USER,0,0,0,0,100,00000000-0000-0000-0000-000000000000","primaryColor":"{colour}","screenSpec":"0,0,45000000,60,0"}}"#
    )
}

/// The `effect` member of a character style's fonts (#5578): 2 all
/// capitals, 1 small capitals (the files set it with `smcp`), else 0.
fn caps_effect(sp: &TextSpan) -> u8 {
    if sp.all_caps {
        2
    } else if sp.feature_on("smcp") {
        1
    } else {
        0
    }
}

/// The font of one script in a character style (`latin`, `RTL` with
/// character set 178, `farEast` with 128): `sp`'s family, size in
/// coordinate units, weight code, slant and lines, with the members
/// files hold when nothing sets them; 24 pt Arial without a span. The
/// `technology` and `version` are those of the font drawing the run
/// (`tech`), as files give them for every face they find (#1484); 4 and
/// an empty version for a face without its font file. From version 22
/// an empty `font_axes` too, as every font of the files of versions 22
/// to 27 holds it when no variable font axis is set (#1698; the files
/// of versions 19 to 21 have none).
fn font_json(v: Ver, sp: Option<&TextSpan>, charset: u32, tech: &fonts::FaceTech) -> String {
    let (technology, version, symbol) = sp
        .and_then(|sp| tech.get(&(sp.font_family.clone(), sp.bold, sp.italic)))
        .map_or((4, String::new(), false), |(k, v, symbol)| {
            (*k, v.replace('\\', "\\\\").replace('"', "\\\""), *symbol)
        });
    // A symbol font's Latin slot names the symbol character set (#5740).
    let charset = if charset == 0 && symbol { 2 } else { charset };
    let effect = sp.map_or(0, caps_effect);
    let (family, size, weight, italic, underline, strike, script) = match sp {
        Some(sp) => (
            sp.font_family.replace('\\', "\\\\").replace('"', "\\\""),
            (sp.size_pt * 254000.0 / 72.0).round() as i64,
            weight_member(sp),
            u8::from(sp.italic),
            crate::text::line_style_code(sp.underline),
            crate::text::line_style_code(sp.strikethrough),
            match sp.position {
                tracedraw_core::TextPosition::Superscript => 1,
                tracedraw_core::TextPosition::Subscript => 2,
                _ => 0,
            },
        ),
        None => ("Arial".to_string(), 254000 * 24 / 72, 64, 0, 0, 0, 0),
    };
    let axes = if v.0 >= 22 { r#","font_axes":"""# } else { "" };
    format!(
        r#"{{"overline":"0","effect":"{effect}","version":"{version}","italic":"{italic}","weight":"{weight}","underline":"{underline}","charset":"{charset}","technology":"{technology}","size":"{size}","font":"{family}","script":"{script}","strikeout":"{strike}"{axes}}}"#
    )
}

/// The distance between a paragraph's baselines as TraceDraw lays the
/// paragraph out, mm: its line spacing on the tallest line height and
/// size among `runs` (the face's own ascent, descent and gap, 1.2 times
/// the size for a face without a file, as the text layout takes them).
fn paragraph_line_step(
    style: &tracedraw_core::ParagraphStyle,
    runs: &[TextSpan],
    faces: &[FontFace],
) -> f64 {
    const PT_MM: f64 = 25.4 / 72.0;
    let mut line = 0.0_f64;
    let mut size = 0.0_f64;
    for sp in runs {
        let s = sp.size_pt.max(0.0) * PT_MM;
        size = size.max(s);
        line = line.max(face_line_height(sp, faces).map_or(s * 1.2, |k| k * s));
    }
    if size <= 0.0 {
        size = 12.0 * PT_MM;
        line = size * 1.2;
    }
    let step = style.line_step(line, size);
    if step.is_finite() && step > 0.0 {
        step
    } else {
        size * 1.2
    }
}

/// A face's line height (ascent, descent and line gap) per unit of size,
/// from its font file; `None` when the text's face has no file.
fn face_line_height(sp: &TextSpan, faces: &[FontFace]) -> Option<f64> {
    let named =
        |f: &&FontFace| f.family.eq_ignore_ascii_case(&sp.font_family) && f.data.is_some();
    let face = faces
        .iter()
        .filter(named)
        .find(|f| f.bold == sp.bold && f.italic == sp.italic)
        .or_else(|| faces.iter().find(named))?;
    let data = face.data.as_ref()?;
    let face = ttf_parser::Face::parse(data, 0).ok()?;
    let em = f64::from(face.units_per_em());
    let h = f64::from(face.ascender()) - f64::from(face.descender()) + f64::from(face.line_gap());
    (em > 0.0 && h > 0.0).then(|| h / em)
}

/// The members of a paragraph text's paragraph style (versions 16+)
/// beyond those artistic text has: hyphenation, bullets, drop caps,
/// indents and tabs. Every paragraph of every paragraph text of the
/// files of versions 19, 22 and 27 holds them (18 paragraphs, 2026-11-04,
/// #1698); TraceDraw gave its paragraph text the members of artistic
/// text only, and the program that reads the files hung on opening any
/// of them. The values are those of the version 27 file when nothing is
/// set (no hyphenation, bullet or drop cap, no indent), each a JSON value.
pub(crate) const FRAME_TEXT_PARAGRAPH: &[(&str, &str)] = &[
    ("autoHyphenate", r#""0""#),
    ("breakAllCapWords", r#""0""#),
    ("breakCapitalizedWords", r#""0""#),
    ("bulletAngle", r#""0""#),
    ("bulletChar", r#""22200000""#),
    ("bulletFill", r#"{"type":"0"}"#),
    ("bulletFirstCharIndent", r#""37500""#),
    (
        "bulletFont",
        r#"{"charset":"0","effect":"0","font":"Arial","overline":"0","script":"0","size":"42333","strikeout":"0","technology":"0","underline":"0","version":"","weight":"12480"}"#,
    ),
    ("bulletHShift", r#""0""#),
    ("bulletHanging", r#""1""#),
    ("bulletOn", r#""0""#),
    ("bulletOutline", r#"{"width":"0"}"#),
    ("bulletVShift", r#""0""#),
    ("dropCapOn", r#""0""#),
    ("firstLineIndent", r#""0""#),
    ("hangingIndent", r#""0""#),
    ("hyphenateHotZone", r#""127000""#),
    ("hyphenateMinCharsAfter", r#""2""#),
    ("hyphenateMinCharsBefore", r#""3""#),
    ("hyphenateMinWordLength", r#""6""#),
    ("leftMargin", r#""0""#),
    ("linesToDrop", r#""3""#),
    ("restOfLinesIndent", r#""0""#),
    ("spacingFromText", r#""0""#),
    ("tabLeaderChar", r#""2e000000""#),
    ("tabLeaderSpacing", r#""1""#),
    (
        "tabs",
        r#""0,0,75000|0,0,150000|0,0,225000|0,0,300000|0,0,375000|0,0,450000|0,0,525000|0,0,600000|0,0,675000|0,0,750000|0,0,825000|0,0,900000""#,
    ),
];

/// A text paragraph's whole default style, as files of versions 16 and
/// later write it: the first run's font, size, weight and colour, the
/// alignment, and every other member with the values files hold when it
/// is not set; paragraph text (`frame_text`) with the members of
/// [`FRAME_TEXT_PARAGRAPH`] too, its `tabs` member holding `tabs` when
/// the paragraph has stops of its own.
#[allow(clippy::too_many_arguments)]
fn full_text_style(
    v: Ver,
    sp: Option<&TextSpan>,
    fill: Option<&Fill>,
    align: TextAlign,
    line_step_mm: f64,
    tabs: &[tracedraw_core::TabStop],
    tech: &fonts::FaceTech,
    frame_text: bool,
    spacing: (f64, f64),
) -> String {
    // Paragraph text holds one `tabs` member, among the members of
    // [`FRAME_TEXT_PARAGRAPH`]: the paragraph's own stops when it has
    // them, else the files' default; artistic text holds its stops only
    // when it has some.
    let own_tabs = tab_list(tabs);
    let frame_members: String = if frame_text {
        FRAME_TEXT_PARAGRAPH
            .iter()
            .map(|(k, v)| match (*k, &own_tabs) {
                ("tabs", Some(list)) => format!(r#""tabs":"{list}","#),
                ("tabLeaderChar", Some(_)) => {
                    format!(r#""tabLeaderChar":"{}","#, leader_char_code(tabs))
                }
                _ => format!(r#""{k}":{v},"#),
            })
            .collect()
    } else {
        String::new()
    };
    let tabs = if frame_text {
        String::new()
    } else {
        tabs_members(tabs)
    };
    let colour = fill
        .and_then(fill_colour)
        .map(colour_spec)
        .unwrap_or_else(|| BLACK_SPEC.to_string());
    format!(
        concat!(
            r#"{{"character":{{{fill},"#,
            r#""angle":"{angle}","outline":{outline},"#,
            r#""RTL":{rtl},"latin":{latin},"h_shift":"{h_shift}","v_shift":"{v_shift}","farEast":{far}}},"frame":{{}},"#,
            r#""paragraph":{{{frame_members}"interCharSpacing":"{char_spacing}","thickOverlineAbsolute":"0","thickAbsolute":"0","dblStrikeout2Thickness":"45455","dblStrikeout2Distance":"287878","dblOverline1Absolute":"0","maxInterCharSpacing":"2000000","dblUnderline1Distance":"-90909","dblOverline2Absolute":"0","dblStrikeout1Distance":"378788","dblStrikeout1Absolute":"0","thickThickness":"90909","dblUnderline2Distance":"-181819","dblUnderline2Thickness":"45455","interLineSpacing":"{leading}","dblOverline1Thickness":"45455","afterParaSpacing":"0","thickOverlineThickness":"90909","spacingMethod":"1","dblStrikeout2Absolute":"0","thickStrikeoutAbsolute":"0","thinThickness":"45455","interLangSpacing":"0","interWordSpacing":"{word_spacing}","maxInterWordSpacing":"3000000","thinAbsolute":"0","dblUnderline1Absolute":"0","dblUnderline2Absolute":"0","dblUnderline1Thickness":"45455","thinOverlineAbsolute":"0","thinOverlineThickness":"45455","thinDistance":"-90909","beforeParaSpacing":"{leading}","dblOverline2Distance":"890910","thinOverlineDistance":"845455","dblOverline2Thickness":"45455","thinStrikeoutAbsolute":"0","dblOverline1Distance":"800000","thinStrikeoutDistance":"333333","minInterWordSpacing":"600000","thinStrikeoutThickness":"45455","thickDistance":"-90909","thickOverlineDistance":"868182","thickStrikeoutDistance":"356060","thickStrikeoutThickness":"90909","dblStrikeout1Thickness":"45455",{tabs}"justify":"{justify}"}}}}"#
        ),
        tabs = tabs,
        // Character and word spacing in millionths of the space's width
        // (1000000, the space as the font has it, is the files' default
        // word spacing): they went out as the defaults and came back so
        // (#6938).
        char_spacing = spacing_code(spacing.0, -100.0, 2000.0),
        word_spacing = spacing_code(spacing.1, 0.0, 2000.0),
        angle = char_angle_code(sp),
        h_shift = char_shift_codes(sp).0,
        v_shift = char_shift_codes(sp).1,
        fill = fill_json(&colour),
        outline = character_outline_json(v, sp.and_then(|s| s.outline.as_ref())),
        rtl = font_json(v, sp, 178, tech),
        latin = font_json(v, sp, 0, tech),
        far = font_json(v, sp, 128, tech),
        justify = justify_code(align),
        // The line spacing as a distance between baselines (spacing
        // method 1, tenths of a micron) and the space before as the same
        // distance from the paragraph before (no extra room): written as
        // a share of the character height, the program that opened the
        // file took that height from the face in its own way, and text in
        // a face whose own lines are short (a legacy Hindi face, #5308)
        // opened with its lines about 1.7 times as far apart.
        leading = (line_step_mm.clamp(0.01, 10_000.0) * 10_000.0).round() as i64,
        frame_members = frame_members,
    )
}

/// A paragraph's tab stops as members of a version 16+ style string's
/// paragraph, as the samples of #1852 hold them: `tabs` (each stop 0,
/// its kind code and its position in coordinate units, `|` between), the
/// leader spacing 1 and the leader character "." (`2e000000`, its code
/// as four little-endian bytes); nothing for a paragraph without stops
/// of its own.
fn tabs_members(tabs: &[tracedraw_core::TabStop]) -> String {
    match tab_list(tabs) {
        Some(list) => {
            let c = leader_char_code(tabs);
            format!(r#""tabs":"{list}","tabLeaderSpacing":"1","tabLeaderChar":"{c}","#)
        }
        None => String::new(),
    }
}

/// The `tabLeaderChar` of a paragraph's stops: the code of the first
/// leader's character as four little-endian bytes in hex, a dot
/// (`2e000000`) when none has one. The files hold one leader character
/// a paragraph (#5347).
fn leader_char_code(tabs: &[tracedraw_core::TabStop]) -> String {
    let c = tabs.iter().find_map(|t| t.leader).unwrap_or('.');
    format!("{:08x}", (c as u32).swap_bytes())
}

/// The value of a `tabs` member for a paragraph's own stops (each stop
/// 1 with a leader and 0 without (#5347), its kind code and its position
/// in coordinate units, `|` between), or `None` for a paragraph without
/// stops of its own.
fn tab_list(tabs: &[tracedraw_core::TabStop]) -> Option<String> {
    if tabs.is_empty() {
        return None;
    }
    let list: Vec<String> = tracedraw_core::normalized_tabs(tabs)
        .iter()
        .take(crate::text::TAB_ENTRY_STOPS)
        .map(|t| {
            let on = u8::from(t.leader.is_some_and(|c| !c.is_whitespace()));
            format!("{on},{},{}", crate::text::tab_code(t.kind), units(t.pos))
        })
        .collect();
    Some(list.join("|"))
}

/// The alignment of each paragraph of a text (its own, or `align`).
fn paragraph_aligns(spans: &[TextSpan], align: TextAlign) -> Vec<TextAlign> {
    tracedraw_core::paragraphs::paragraph_formats_of(
        spans,
        align,
        &tracedraw_core::ParagraphStyle::default(),
    )
    .into_iter()
    .map(|f| f.align)
    .collect()
}

/// The `justify` value of a style string: 1 left, 2 centre, 3 right, 4
/// full justify (5 forced).
fn justify_code(align: TextAlign) -> u32 {
    match align {
        TextAlign::None => 0,
        TextAlign::Left => 1,
        TextAlign::Center => 2,
        TextAlign::Right => 3,
        TextAlign::Justify => 4,
        TextAlign::ForceJustify => 5,
    }
}

/// The coordinates argument of paragraph text (object type 6) as the files
/// of versions 7 to 27 hold it: 0, the frame's width and height, 1, 1,
/// from version 9 a 0, the width again, then zeros (88 bytes in all
/// before 9, 92 from 9; the files' last four bytes vary and are written
/// as zeros).
fn paragraph_coords(v: Ver, f: Size) -> Vec<u8> {
    let (w, h) = (units(f.width), units(f.height));
    let mut c = Buf::default();
    c.i32(0).i32(w).i32(h).u32(1).u32(1);
    if v.0 >= 9 {
        c.u32(0);
    }
    c.i32(w);
    c.pad_to(if v.0 >= 9 { 92 } else { 88 });
    c.done()
}

/// The size record of a paragraph text frame in a `txsm` of versions 7
/// to 15, after the frame's matrix (and, from 8, its on-path flag and,
/// in 15, the 12 bytes after it), as the files hold it: 0, 1, (from 8 a
/// u16 0), the width, 0, the height going down from the frame's top,
/// then zeros: 36 bytes in 7, 34 from 8 to 13, 36 in 14 and 15.
fn frame_record_7(n: u16, f: Size) -> Vec<u8> {
    let mut r = Buf::default();
    r.u32(0).u32(1);
    if n >= 8 {
        r.u16(0);
    }
    r.i32(units(f.width)).i32(0).i32(-units(f.height));
    r.pad_to(if (8..14).contains(&n) { 34 } else { 36 });
    r.done()
}

/// The settings of a paragraph frame (version 16+ `txsm` frame record):
/// the columns, each one's width and the gap after it (the last one's 0,
/// one column as wide as the frame in the files seen; columns apart by a
/// bar, `"556846,127000|556846,0"`, as a version 27 file of two columns
/// lists them, #3506), equal columns,
/// left to right, the text from the top (`v_justify` 0, the one value
/// seen; `writes_frame` lets other vertical placings go out as lines).
fn frame_json(f: Size, para: &tracedraw_core::ParagraphStyle) -> String {
    let n = para.columns.max(1);
    let gutter = if n > 1 { para.gutter.max(0.0) } else { 0.0 };
    let width = ((f.width - gutter * f64::from(n - 1)) / f64::from(n)).max(0.0);
    let columns: Vec<String> = (0..n)
        .map(|k| {
            let gap = if k + 1 < n { units(gutter) } else { 0 };
            format!("{},{gap}", units(width))
        })
        .collect();
    format!(
        r#"{{"frame":{{"columns":"{}","equalWidthColumns":"1","rtlColumns":"0","v_justify":"0"}}}}"#,
        columns.join("|")
    )
}

/// The guidelines every page of `doc` has, when its pages are all of one
/// size (a master guideline lies as far from each page's centre): they go
/// on the master page's guides layer once, as the files of versions 11,
/// 15 and 25 to 27 keep their guidelines (#1161).
/// The drawing with the master page's guidelines (#1928) added to every
/// page's own, or `None` when it has none.
fn master_guides_on_pages(doc: &Document) -> Option<Document> {
    if doc.master_guides.is_empty() {
        return None;
    }
    let mut out = doc.clone();
    for p in &mut out.pages {
        let own = std::mem::take(&mut p.guides);
        p.guides = doc.master_guides.clone();
        for g in own {
            if !p.guides.iter().any(|h| h.line == g.line) {
                p.guides.push(g);
            }
        }
    }
    out.master_guides.clear();
    Some(out)
}

fn master_guides(doc: &Document) -> Vec<tracedraw_core::document::GuideLine> {
    let Some(first) = doc.pages.first() else {
        return Vec::new();
    };
    let same_size = doc.pages.iter().all(|p| {
        (p.size.width - first.size.width).abs() < 1e-6
            && (p.size.height - first.size.height).abs() < 1e-6
    });
    if !same_size {
        return Vec::new();
    }
    let mut out = Vec::new();
    for g in &first.guides {
        if !out.contains(&g.line)
            && doc
                .pages
                .iter()
                .all(|p| p.guides.iter().any(|h| h.line == g.line))
        {
            out.push(g.line);
        }
    }
    out
}

// ---- the writer ----------------------------------------------------------

struct Writer<'a> {
    v: Ver,
    symbols: &'a [Symbol],
    fills: Vec<Vec<u8>>,
    fill_ids: HashMap<String, u32>,
    outlines: Vec<Vec<u8>>,
    outline_ids: HashMap<String, u32>,
    fonts: Vec<(u16, String)>,
    /// The character set each font's record names in versions 7 to 11,
    /// taken from the first text set in it that Windows-1252 cannot
    /// hold (see [`old_text_bytes`]); 0 (Latin) for the rest.
    font_charsets: HashMap<u16, u8>,
    bitmaps: Vec<Vec<u8>>,
    /// Bitmap pattern fills already written, matched by their picture's
    /// content (the pointer first, then the bytes) and size.
    bitmap_fills: Vec<(SharedBytes, u32, u32, u64, u32)>,
    /// Images already written as `bmp ` records, matched the same way
    /// (picture, then the box size in mm as bits): the id and pixel size.
    /// The same picture placed many times is stored once (#2923).
    bitmap_images: Vec<WrittenImage>,
    /// Static ids (`usdn`), object ids (argument 100), next fill, outline
    /// and bitmap ids.
    next_usdn: u32,
    next_object: u32,
    /// The number the next transparency record (argument 8000, version
    /// 16+) takes, from 1 as files number them (#5125).
    next_transparency: u32,
    /// Graded transparencies (mask, target) of the objects being written,
    /// by shape: version 16+ style strings carry them.
    graded: std::collections::HashMap<tracedraw_core::ShapeId, (tracedraw_core::Fountain, u8)>,
    /// The merge mode of an object's transparency, other than Normal
    /// (version 16+, #5620): it went out as Normal, so a Texturize or
    /// Subtract transparency was lost in the program that reads the
    /// files.
    merges: std::collections::HashMap<tracedraw_core::ShapeId, tracedraw_core::live::MergeMode>,
    next_fill: u32,
    next_outline: u32,
    next_bitmap: u32,
    /// The next text object's `spnd` number.
    next_spnd: u32,
    /// Text formats met so far (versions 7 to 15), see [`TextFormat`].
    text_formats: Vec<TextFormat>,
    guid_seed: u64,
    guids: u64,
    /// The GUIDs of the master page's guides, desktop and grid layers,
    /// which each page's entries for them repeat.
    master_guids: [[u8; 16]; 3],
    has_text: bool,
    /// The static id each object was written with, by shape (the
    /// outermost list written for it), and the blends written as groups:
    /// the package's own member names them (#986).
    static_ids: HashMap<tracedraw_core::ShapeId, u32>,
    blends: Vec<crate::kept_blends::Written>,
    /// The objects written as what their effects and shadows draw, for
    /// the package's own member (#1031), and the pictures of the
    /// objects' drop shadows the caller rendered (see
    /// [`Previews::shadows`]).
    effects: Vec<crate::kept_effects::Written>,
    /// How deep inside [`Self::drawn_as`] the writer is: what an object
    /// with effects is drawn as is kept by that object's entry.
    drawing_effects: usize,
    /// The envelope the next text [`Self::place`] writes holds as the
    /// files' own (#2432), and how many such envelopes were written.
    native_envelope: Option<NativeEnvelope>,
    envelopes: u32,
    shadow_pictures: HashMap<tracedraw_core::ShapeId, &'a ShadowPicture>,
    painted_bitmaps: Option<&'a HashMap<tracedraw_core::ShapeId, SharedBytes>>,
    /// Clip containers (#1222): the groups of the document's `LIST clpt`
    /// holding the contents of the clip frames written; the number the
    /// container being written names (taken by [`Self::place`]); how
    /// deep inside clip contents the writer is (objects there carry no
    /// `usdn` and no argument 12000, as the files have them).
    clip_groups: Vec<Node>,
    clip_container: Option<u32>,
    clip_depth: usize,
    /// Live symbols (version 14 on, #3250): the definitions written, the
    /// groups of the document's `LIST sytr`; each symbol's number (its
    /// group's `spnd`) and the box its definition covers, by its index in
    /// the document's symbols; the symbols being written (one that draws
    /// itself goes out drawn).
    symbol_groups: Vec<Node>,
    symbol_numbers: HashMap<usize, (u32, Rect)>,
    symbols_writing: Vec<usize>,
    /// The faces the text uses, with their font files (see
    /// [`Previews::fonts`]), and what [`fonts::split_family`] said for
    /// each family named with a weight.
    faces: &'a [FontFace],
    /// Embed the faces whose licence allows it (see
    /// [`Previews::embed_fonts`]).
    embed_fonts: bool,
    /// Write paragraph text as paragraph text (see
    /// [`Previews::paragraph_frames`]).
    paragraph_frames: bool,
    split_families: HashMap<(String, bool), Option<(String, u16)>>,
    /// What [`fonts::drawn_style`] said for each face the runs name.
    drawn_styles: HashMap<(String, bool, bool), Option<(u16, bool)>>,
    /// The technology and version of the faces the runs name (see
    /// [`fonts::FaceTech`]).
    tech: fonts::FaceTech,
    /// The faces the runs of version 16+ text use (font id, face bits of
    /// the style flags), for the font table as [`Writer::text_formats`]
    /// gives them before.
    run_faces: Vec<(u16, u32)>,
    /// The drawing's layers as the master page and every page list them
    /// before version 14 (see [`layer_slots`]).
    layer_slots: Vec<LayerSlot>,
    /// The document's page size (`mcfg`): the first page's. A page of
    /// another size carries its own from version 16.
    doc_size: tracedraw_core::geometry::Size,
    /// The guidelines every page has, written once on the master page's
    /// guides layer (#1161); the others go on their page.
    master_guides: Vec<tracedraw_core::document::GuideLine>,
}

/// One of the drawing's layers as files before version 14 list them: by
/// name, and by rank among the layers of a page sharing that name (two
/// layers named "Layer 1" on one page take two slots). The master page
/// lists every slot without objects and every page lists them all in the
/// same order, with its own layer's objects or none, so a page's entry
/// stands for the master's entry of the same rank (positional pairing:
/// a real version 9 file, two version 13 files of other releases and the
/// version 7 to 13 saves of the program that reads them all list the same
/// layers in the same order on both).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LayerSlot {
    name: String,
    nth: usize,
}

/// The slots of a page's layers, front to back as files list them.
fn slots_of(page: &tracedraw_core::document::Page) -> Vec<LayerSlot> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    page.layers
        .iter()
        .rev()
        .map(|l| {
            let nth = seen.entry(l.name.as_str()).or_insert(0);
            let slot = LayerSlot {
                name: l.name.clone(),
                nth: *nth,
            };
            *nth += 1;
            slot
        })
        .collect()
}

/// The slots of every page in a shared front-to-back order. The order
/// respects each page's own layers, including layers present on only
/// some pages. Unconstrained slots retain their first-seen order.
fn layer_slots(doc: &Document) -> Vec<LayerSlot> {
    use std::collections::HashSet;
    let mut slots: Vec<LayerSlot> = Vec::new();
    for page in &doc.pages {
        for slot in slots_of(page) {
            if !slots.contains(&slot) {
                slots.push(slot);
            }
        }
    }
    let mut pending: Vec<(LayerSlot, HashSet<LayerSlot>)> = slots
        .iter()
        .cloned()
        .map(|slot| (slot, HashSet::new()))
        .collect();
    for page in &doc.pages {
        let page_slots = slots_of(page);
        for pair in page_slots.windows(2) {
            let [before, after] = pair else {
                continue;
            };
            if let Some((_, earlier)) = pending.iter_mut().find(|(slot, _)| slot == after) {
                earlier.insert(before.clone());
            }
        }
    }
    let mut ordered = Vec::with_capacity(slots.len());
    while !pending.is_empty() {
        let Some(next) = pending.iter().position(|(_, earlier)| earlier.is_empty()) else {
            log::warn!("legacy layer orders conflict. Keeping the first-page order");
            return slots;
        };
        let (slot, _) = pending.remove(next);
        for (_, earlier) in &mut pending {
            earlier.remove(&slot);
        }
        ordered.push(slot);
    }
    ordered
}

/// The master page's layers, in the order of `Writer::master_guids`.
#[derive(Debug, Clone, Copy)]
enum MasterLayer {
    Guides,
    Desktop,
    Grid,
}

impl MasterLayer {
    fn flags(self) -> [u8; 4] {
        match self {
            MasterLayer::Guides => [0x0a, 0, 1, 0x98],
            MasterLayer::Desktop => [0x08, 0, 1, 0x98],
            MasterLayer::Grid => [0x1a, 1, 1, 0x98],
        }
    }

    fn kind(self) -> u32 {
        match self {
            MasterLayer::Guides => LAYER_GUIDES,
            MasterLayer::Desktop => LAYER_DESKTOP,
            MasterLayer::Grid => LAYER_GRID,
        }
    }

    fn name(self) -> &'static str {
        match self {
            MasterLayer::Guides => "Guides",
            MasterLayer::Desktop => "Desktop",
            MasterLayer::Grid => "Document Grid",
        }
    }
}

/// Where a written object sits: its box and the box with its outline.
struct Placed {
    nodes: Vec<Node>,
    bounds: Option<Rect>,
}

impl<'a> Writer<'a> {
    fn new(v: Ver, symbols: &'a [Symbol], title: &str) -> Self {
        let seed = title.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
        });
        let master_guids = [guid(seed, 1), guid(seed, 2), guid(seed, 3)];
        Writer {
            v,
            symbols,
            fills: Vec::new(),
            fill_ids: HashMap::new(),
            outlines: Vec::new(),
            outline_ids: HashMap::new(),
            fonts: Vec::new(),
            font_charsets: HashMap::new(),
            bitmaps: Vec::new(),
            next_usdn: 1,
            static_ids: HashMap::new(),
            effects: Vec::new(),
            shadow_pictures: HashMap::new(),
            painted_bitmaps: None,
            blends: Vec::new(),
            clip_groups: Vec::new(),
            clip_container: None,
            clip_depth: 0,
            symbol_groups: Vec::new(),
            symbol_numbers: HashMap::new(),
            symbols_writing: Vec::new(),
            next_object: 1,
            next_transparency: 1,
            graded: std::collections::HashMap::new(),
            merges: std::collections::HashMap::new(),
            next_fill: 1,
            next_outline: 1,
            next_bitmap: 1,
            bitmap_fills: Vec::new(),
            bitmap_images: Vec::new(),
            next_spnd: 1,
            text_formats: Vec::new(),
            guid_seed: seed,
            guids: master_guids.len() as u64,
            master_guids,
            has_text: false,
            faces: &[],
            embed_fonts: false,
            paragraph_frames: false,
            split_families: HashMap::new(),
            drawn_styles: HashMap::new(),
            drawing_effects: 0,
            native_envelope: None,
            envelopes: 0,
            tech: fonts::FaceTech::new(),
            run_faces: Vec::new(),
            layer_slots: Vec::new(),
            doc_size: tracedraw_core::geometry::Size::new(210.0, 297.0),
            master_guides: Vec::new(),
        }
    }

    /// `spans` with their faces named as files name them, `None` when
    /// every span keeps its own: a span in a family named with its weight
    /// ("Titillium Web SemiBold", how text in a semibold face reads) is
    /// written as the family ("Titillium Web") at that weight, carried
    /// as the weight axis value the style codes are taken from (#892).
    fn file_spans(&mut self, spans: &[TextSpan]) -> Option<Vec<TextSpan>> {
        let mut out: Option<Vec<TextSpan>> = None;
        for (i, sp) in spans.iter().enumerate() {
            if sp.variation("wght").is_some() {
                continue;
            }
            let key = (sp.font_family.clone(), sp.bold);
            let split = match self.split_families.get(&key) {
                Some(s) => s.clone(),
                None => {
                    let s = fonts::split_family(&sp.font_family, sp.bold, self.faces);
                    self.split_families.insert(key, s.clone());
                    s
                }
            };
            let Some((family, weight)) = split else {
                // Text drawn by a face of its family that is not the one
                // it asks for (regular text drawn by the bold file) goes
                // out as that face (#1733).
                let key = (sp.font_family.clone(), sp.bold, sp.italic);
                let drawn = match self.drawn_styles.get(&key) {
                    Some(d) => *d,
                    None => {
                        let d = self
                            .faces
                            .iter()
                            .find(|f| {
                                f.family == sp.font_family
                                    && f.bold == sp.bold
                                    && f.italic == sp.italic
                            })
                            .and_then(|f| fonts::written_style(f, self.embed_fonts));
                        self.drawn_styles.insert(key, d);
                        d
                    }
                };
                if let Some((weight, italic)) = drawn {
                    if let Some(file_sp) = out.get_or_insert_with(|| spans.to_vec()).get_mut(i) {
                        file_sp.italic = italic;
                        match weight {
                            700 => file_sp.bold = true,
                            // Bold thickened from the regular face goes
                            // out regular beside it (#5830).
                            400 => file_sp.bold = false,
                            w => file_sp.set_variation("wght", Some(f64::from(w))),
                        }
                    }
                }
                continue;
            };
            // Italic of an upright file goes out upright (#1733).
            let upright = sp.italic
                && self
                    .faces
                    .iter()
                    .find(|f| {
                        f.family == sp.font_family && f.bold == sp.bold && f.italic == sp.italic
                    })
                    .is_some_and(fonts::slanted_upright);
            if let Some(file_sp) = out.get_or_insert_with(|| spans.to_vec()).get_mut(i) {
                file_sp.font_family = family;
                if upright {
                    file_sp.italic = false;
                }
                // Bold text drawn by the family's bold face stays bold
                // (written at 700); another weight is carried on the
                // weight axis the style codes are taken from.
                if !sp.bold {
                    file_sp.set_variation("wght", Some(f64::from(weight)));
                }
            }
        }
        out
    }

    fn guid(&mut self) -> [u8; 16] {
        self.guids += 1;
        guid(self.guid_seed, self.guids)
    }

    fn fill_id(&mut self, fill: &Fill) -> u32 {
        // A bitmap pattern goes by its picture's content, not by its
        // printed bytes (about five characters per byte of the PNG, kept
        // for the whole write).
        if let Fill::Pattern(Pattern::Bitmap {
            png,
            width_px,
            height_px,
            size_mm,
            ..
        }) = fill
        {
            let key = (*width_px, *height_px, size_mm.to_bits());
            if let Some(f) = self
                .bitmap_fills
                .iter()
                .find(|f| (f.1, f.2, f.3) == key && f.0 == *png)
            {
                return f.4;
            }
            let id = self.next_fill;
            self.next_fill += 1;
            self.fills.push(fild(self.v, id, fill));
            self.bitmap_fills
                .push((png.clone(), key.0, key.1, key.2, id));
            return id;
        }
        self.fill_id_framed(fill, None)
    }

    /// [`Self::fill_id`] for a fill whose record holds its run in the
    /// object's box (`frame`, see [`fild_framed`]): one record per run.
    fn fill_id_framed(&mut self, fill: &Fill, frame: Option<[f64; 8]>) -> u32 {
        let key = match frame {
            Some(fr) => format!("{fill:?} {fr:?}"),
            None => format!("{fill:?}"),
        };
        if let Some(id) = self.fill_ids.get(&key) {
            return *id;
        }
        let id = self.next_fill;
        self.next_fill += 1;
        self.fills.push(fild_framed(self.v, id, fill, frame));
        self.fill_ids.insert(key, id);
        id
    }

    fn outline_id(&mut self, stroke: Option<&Stroke>) -> u32 {
        let key = format!("{stroke:?}");
        if let Some(id) = self.outline_ids.get(&key) {
            return *id;
        }
        let id = self.next_outline;
        self.next_outline += 1;
        self.outlines.push(outl(self.v, id, stroke));
        self.outline_ids.insert(key, id);
        id
    }

    fn font_id(&mut self, family: &str) -> u16 {
        if let Some((id, _)) = self.fonts.iter().find(|(_, f)| f == family) {
            return *id;
        }
        let id = self.fonts.len() as u16 + 1;
        self.fonts.push((id, family.to_string()));
        id
    }

    /// The `bmp ` record for `png`: its id and the image's size in
    /// pixels. A picture already written at the same box size reuses its
    /// record, as files of the program that reads them share one image
    /// among its copies; writing it once per object made a 17 MB file
    /// with repeated pictures hundreds of MB (#2923).
    ///
    /// A CMYK picture (`Shape::cmyk_bitmap`) is written as a CMYK image
    /// with its inks (`cmyk_inks`), so it opens as CMYK; it went out as
    /// RGB pixels and opened as RGB (#3699).
    fn bitmap_id(
        &mut self,
        s: &Shape,
        png: &SharedBytes,
        size_mm: (f64, f64),
    ) -> Option<(u32, u32, u32)> {
        let key = (size_mm.0.to_bits(), size_mm.1.to_bits());
        let cmyk = s.cmyk_bitmap;
        if let Some(found) = self
            .bitmap_images
            .iter()
            .find(|b| b.size_mm == key && b.cmyk == cmyk && b.png == *png)
        {
            return Some(found.record);
        }
        let id = self.next_bitmap;
        let inks = if cmyk { cmyk_inks(s, png) } else { None };
        let (rec, w, h) = bmp_record_with(id, png, size_mm, inks.as_deref())?;
        self.next_bitmap += 1;
        self.bitmaps.push(rec);
        self.bitmap_images.push(WrittenImage {
            png: png.clone(),
            size_mm: key,
            cmyk,
            record: (id, w, h),
        });
        Some((id, w, h))
    }

    /// The whole file: version chunks, bitmaps, the document tables, the
    /// master page and every page.
    fn document(&mut self, doc: &Document) -> Vec<Node> {
        let first = doc
            .pages
            .first()
            .map(|p| p.size)
            .unwrap_or(tracedraw_core::geometry::Size::new(210.0, 297.0));
        self.doc_size = first;
        self.master_guides = master_guides(doc);
        // The master page's guidelines, written now as they fill the
        // tables too.
        let centre = Point::new(first.width / 2.0, first.height / 2.0);
        let master_guides: Vec<Node> = self
            .master_guides
            .clone()
            .iter()
            .map(|g| self.guide(g, centre))
            .collect();
        // The objects of the master layers behind every page, on the
        // master page's desktop layer (front to back, as files list
        // them), written now as they fill the tables too (#1775).
        let mut desktop = Vec::new();
        let mut unused = None;
        for layer in doc.master.iter().rev().filter(|l| on_master_desktop(l)) {
            desktop.extend(self.layer_objects(layer, centre, &mut unused));
        }
        let desktop_name = doc
            .master
            .iter()
            .find(|l| on_master_desktop(l) && !l.shapes.is_empty())
            .map(|l| l.name.clone());
        // Pages first: they fill the tables.
        self.layer_slots = if self.v.zip() {
            Vec::new()
        } else {
            layer_slots(doc)
        };
        let mut pages = Vec::new();
        let mut content: Option<Rect> = None;
        for (index, page) in doc.pages.iter().enumerate() {
            let (node, b) = self.page(page, index);
            if content.is_none() {
                content = b;
            }
            pages.push(node);
        }
        let v = self.v;
        // The faces the text styles use, for the font table: the face bits
        // of their style flags (lines left out).
        let format_faces: Vec<(u16, u32)> = self
            .text_formats
            .iter()
            .map(|f| (f.font, f.flags & 0x3_ffff))
            .chain(self.run_faces.iter().copied())
            .collect();
        let mut out = Vec::new();
        if v.redirects() {
            let mut fver = Buf::default();
            fver.u16(v.0 * 100).u16(1).u16(0).u16(v.0);
            out.push(chunk(b"fver", fver.done()));
        }
        out.push(chunk(b"vrsn", (v.0 * 100).to_le_bytes().to_vec()));
        if !self.bitmaps.is_empty() {
            let bmps = std::mem::take(&mut self.bitmaps)
                .into_iter()
                .map(|b| chunk(b"bmp ", b))
                .collect();
            out.push(list(b"bmpt", bmps));
        }
        let mut docl = Vec::new();
        if !v.redirects() {
            docl.push(chunk(b"pfrd", vec![0; if v.tagged() { 2 } else { 1 }]));
        }
        let mut config = mcfg(v, first.width, first.height);
        crate::drawing_scale::write(v.0, &mut config, &doc.metadata.rulers);
        docl.push(chunk(b"mcfg", config));
        if v.redirects() {
            docl.push(chunk(b"pref", pref()));
        }
        let content = content.unwrap_or(Rect::ZERO);
        let centre = Point::new(first.width / 2.0, first.height / 2.0);
        docl.push(chunk(b"ptrt", box_bytes(content - centre.to_vec2())));
        // The styles name a font, so the font table is never empty.
        if self.fonts.is_empty() {
            self.font_id("Arial");
        }
        // The face the style table names: the first record of the first
        // font, as the file of #1733 names its one face there (Khand at
        // 0x1000, the bold face, with no regular record).
        let first_font = self.fonts.first().map(|(id, _)| *id);
        let mut style_face = 0x40;
        if !self.fonts.is_empty() {
            // What the package's font table says about each embedded
            // face, for the records of version 16 and later (faces not
            // embedded keep their plain records).
            let records = if v.redirects() {
                fonts::records(self.faces, self.embed_fonts, &self.fonts, &self.run_faces)
            } else {
                Vec::new()
            };
            let record_of = |id: u16, flags: u32| {
                records
                    .iter()
                    .find(|r| r.embedded && r.describes(id, flags))
            };
            let mut fonts = Vec::new();
            for (id, f) in &self.fonts {
                // The faces the text asks for, and the faces the font
                // table lists for them (a bold face drawing bold italic
                // text), each of which has its record in files (#1455).
                let mut faces: Vec<u32> = format_faces
                    .iter()
                    .filter(|(fid, _)| fid == id)
                    .map(|(_, flags)| *flags)
                    .chain(
                        records
                            .iter()
                            .filter(|r| r.number == *id)
                            .flat_map(|r| r.flags.iter().copied()),
                    )
                    .collect();
                // Files of version 16 and later hold a record for each
                // face used and none for a regular face nothing uses: the
                // file of #1733 that program saved has one "Khand" record,
                // the bold one. A plain record beside it named a regular
                // face the file neither embeds nor needs, which was asked
                // for where the font is not installed. Before 16 the
                // regular record is the font the text styles name.
                if faces.is_empty() || !v.redirects() {
                    faces.push(0x40);
                }
                faces.sort_unstable();
                faces.dedup();
                if Some(*id) == first_font {
                    style_face = faces[0];
                }
                // A symbol font's records name the symbol character set
                // from version 16, as its font table entry does (#5740).
                let symbol = v.redirects()
                    && self
                        .faces
                        .iter()
                        .any(|face| &face.family == f && fonts::face_charset(face) == 2);
                let charset = if symbol {
                    2
                } else {
                    self.font_charsets.get(id).copied().unwrap_or(0)
                };
                for flags in faces {
                    fonts.push(chunk(
                        b"font",
                        font_record(
                            v,
                            *id,
                            f,
                            flags,
                            charset,
                            record_of(*id, flags),
                        ),
                    ));
                }
            }
            docl.push(list(b"fntt", fonts));
        }
        // Every object refers to a fill and an outline, and the styles to
        // the fills of text (black), no outline for text, and for graphics
        // the drawing's defaults for new objects, which the file keeps in
        // its default graphic style (#6296: they were lost, a .cdr opened
        // with the built-in ones).
        // The built-in defaults are written as before (no fill and no
        // outline, which a reader takes for "none kept").
        let graphic = &doc.defaults.graphic;
        let (graphic_fill, graphic_stroke) = if built_in_graphic_defaults(graphic) {
            (Fill::None, None)
        } else {
            (graphic.fill.clone(), graphic.stroke.clone())
        };
        let uses = StyleUses {
            text_fill: self.fill_id(&Fill::Solid(Color::BLACK)),
            graphic_fill: self.fill_id(&graphic_fill),
            outline: self.outline_id(None),
            graphic_outline: self.outline_id(graphic_stroke.as_ref()),
            font: self.fonts.first().map(|(id, _)| *id).unwrap_or(1),
            font_flags: style_face,
            formats: std::mem::take(&mut self.text_formats),
        };

        let fills = std::mem::take(&mut self.fills)
            .into_iter()
            .map(|f| list(b"filc", vec![chunk(b"fild", f)]))
            .collect();
        docl.push(list(b"filt", fills));
        let outlines = std::mem::take(&mut self.outlines)
            .into_iter()
            .map(|o| chunk(b"outl", o))
            .collect();
        docl.push(list(b"otlt", outlines));
        let styles = stlt(v, uses);
        if v.redirects() {
            docl.push(chunk(b"stlt", styles));
        } else {
            // Before version 16 the style table is the body of a list.
            docl.push(Node::RawList(*b"stlt", styles));
        }
        // The contents of the clip containers, after the style table as
        // a version 27 file has them.
        if !self.clip_groups.is_empty() {
            docl.push(list(b"clpt", std::mem::take(&mut self.clip_groups)));
        }
        // The symbols' definitions and the table naming each symbol's
        // group (#3250): entries of a zero, the symbol's number and its
        // group's `spnd` (the same number here), as the reader takes them.
        if !self.symbol_groups.is_empty() {
            docl.push(list(b"sytr", std::mem::take(&mut self.symbol_groups)));
            let mut numbers: Vec<u32> = self.symbol_numbers.values().map(|(n, _)| *n).collect();
            numbers.sort_unstable();
            let mut table = Vec::with_capacity(numbers.len() * 12);
            for n in numbers {
                table.extend_from_slice(&0u32.to_le_bytes());
                table.extend_from_slice(&n.to_le_bytes());
                table.extend_from_slice(&n.to_le_bytes());
            }
            docl.push(chunk(b"sblk", table));
        }
        if !v.zip() {
            // RIFF files (before version 14) end the document tables
            // with an empty `uil` list.
            docl.push(list(b"uil ", Vec::new()));
        }
        out.push(list(b"doc ", docl));
        let background = match doc.pages.first().and_then(|p| p.background.as_ref()) {
            Some(Fill::Solid(c)) => Some(*c),
            _ => None,
        };
        out.push(self.master_page(background, master_guides, desktop, desktop_name));
        out.extend(pages);
        out
    }

    /// A layer list: its flags, its properties (kind, a GUID from version
    /// 14, the colour and, unless it is a page's entry for a master layer,
    /// the name) and its objects.
    fn layer_entry(
        &mut self,
        flags: [u8; 4],
        kind: u32,
        name: Option<&str>,
        guid: [u8; 16],
        objects: Vec<Node>,
    ) -> Node {
        let v = self.v;
        let colour_bytes = match kind {
            LAYER_GUIDES => Color::rgb8(0, 0, 255),
            LAYER_GRID => Color::rgb8(194, 194, 193),
            _ => Color::cmyk_pct(0.0, 0.0, 0.0, 100.0),
        };
        let mut args = Vec::new();
        if let Some(name) = name {
            args.push((ARG_NAME, name_bytes(v, name)));
        }
        if v.tagged() {
            args.push((ARG_LAYER_COLOR, colour_props(v, colour_bytes)));
        } else {
            args.push((ARG_LAYER_COLOR, colour(colour_bytes).to_vec()));
        }
        // A zero 12000 from version 14, as layers of files of versions 14
        // to 27 have it; no layer of a version 7 to 13 file saved by four
        // different writers has one (objects and groups have it).
        if v.page_props() {
            args.push((ARG_PROPS, vec![0; 4]));
        }
        if v.0 >= 17 && kind == LAYER_GUIDES {
            args.push((ARG_GUIDES_MODE, 2u32.to_le_bytes().to_vec()));
        }
        if v.zip() {
            args.push((ARG_GUID, guid.to_vec()));
        }
        let mut children = vec![
            chunk(b"flgs", flags.to_vec()),
            list(b"lgob", vec![chunk(b"loda", loda(kind, args))]),
        ];
        children.extend(objects);
        list(b"layr", children)
    }

    /// A layer of its own, with a new GUID.
    fn layer(&mut self, flags: [u8; 4], kind: u32, name: &str, objects: Vec<Node>) -> Node {
        let guid = self.guid();
        self.layer_entry(flags, kind, Some(name), guid, objects)
    }

    /// A layer of the master page (`page` false), or a page's entry for it:
    /// the same flags and GUID, and from version 14 no name.
    fn master_layer(&mut self, which: MasterLayer, page: bool) -> Node {
        self.master_layer_with(which, page, Vec::new())
    }

    /// [`Self::master_layer`] holding `objects`.
    fn master_layer_with(&mut self, which: MasterLayer, page: bool, objects: Vec<Node>) -> Node {
        let guid = self.master_guids[which as usize];
        let name = (!page || !self.v.zip()).then(|| which.name());
        self.layer_entry(which.flags(), which.kind(), name, guid, objects)
    }

    /// A guideline as files of versions 11, 15 and 25 to 27 hold one: an
    /// object of type 0x16 whose argument 16000 holds 12 bytes (zeros
    /// from 25, leftovers before), the angle (millionths of a degree: 0
    /// horizontal, 90 000 000 vertical) and three points from the page's
    /// centre: the line's two ends 22 860 mm out (900 inches) and the
    /// second again; coordinates 12 zero bytes, no fill, a blue outline,
    /// and from 25 argument 40160 = 2; in 11 (and assumed 7 to 12)
    /// argument 16016 = 1; in 9 to 15 argument 19170 with 999 (11) or
    /// 5000 (15) where objects have 1. An angled guideline (not seen)
    /// is written alike through its point at its angle (#1161).
    fn guide(&mut self, line: &tracedraw_core::document::GuideLine, centre: Point) -> Node {
        use tracedraw_core::document::GuideLine;
        let v = self.v;
        const REACH: f64 = 22860.0;
        let (point, angle) = match *line {
            GuideLine::Horizontal { y } => (Point::new(centre.x, y), 0.0),
            GuideLine::Vertical { x } => (Point::new(x, centre.y), 90.0),
            GuideLine::Angled { x, y, angle } => (Point::new(x, y), angle.rem_euclid(180.0)),
        };
        let angle = if angle.is_finite() { angle } else { 0.0 };
        let p = point - centre.to_vec2();
        // Horizontal and vertical lines run through the centre's x or y,
        // as the files hold them; others through their own point.
        let dir = match *line {
            GuideLine::Horizontal { .. } => tracedraw_core::Vec2::new(1.0, 0.0),
            GuideLine::Vertical { .. } => tracedraw_core::Vec2::new(0.0, 1.0),
            GuideLine::Angled { .. } => {
                let r = angle.to_radians();
                tracedraw_core::Vec2::new(r.cos(), r.sin())
            }
        };
        let (a, b) = (p - dir * REACH, p + dir * REACH);
        let mut rec = Buf::default();
        rec.zeros(12)
            .i32((angle * 1_000_000.0).round() as i32)
            .i32(units(a.x))
            .i32(units(a.y))
            .i32(units(b.x))
            .i32(units(b.y))
            .i32(units(b.x))
            .i32(units(b.y));
        let colour = Color::rgb8(0, 0, 255);
        let stroke = Stroke::new(colour, 1.0 / UNITS_PER_MM);
        let fill_id = self.fill_id(&Fill::None);
        let outline_id = self.outline_id(Some(&stroke));
        let id = self.next_object;
        self.next_object += 1;
        let mut args: Vec<(u32, Vec<u8>)> = vec![
            (ARG_COORDS, vec![0; 12]),
            (ARG_FILL, fill_id.to_le_bytes().to_vec()),
            (ARG_OUTLINE, outline_id.to_le_bytes().to_vec()),
            (ARG_ID, id.to_le_bytes().to_vec()),
        ];
        if v.style_strings() {
            let json = format!(
                r#"{{"fill":{{}},"outline":{{"color":"{}","type":"0","width":"1"}}}}"#,
                colour_spec(colour)
            );
            let mut a = Buf::default();
            a.u32(1).bytes(&style_string(v, &json));
            args.push((ARG_STYLE_STRING, a.done()));
        } else {
            args.push((ARG_STYLE, GRAPHIC_STYLE_ID.to_le_bytes().to_vec()));
        }
        args.push((ARG_PROPS, vec![0; 4]));
        if v.rotation_arg() {
            args.push((ARG_ROTATION, vec![0; 4]));
        }
        args.push((ARG_GUIDE_LINE, rec.done()));
        if v.0 <= 12 {
            args.push((ARG_HIDDEN, 1u32.to_le_bytes().to_vec()));
        }
        if v.draw_flags() {
            let mark: u32 = if v.0 >= 13 { 5000 } else { 999 };
            args.push((
                ARG_DRAW_FLAGS,
                [1u32, mark, 0]
                    .iter()
                    .flat_map(|x| x.to_le_bytes())
                    .collect(),
            ));
        }
        if v.0 >= 25 {
            args.push((ARG_GUIDE_KIND, 2u32.to_le_bytes().to_vec()));
        }
        // Its box: the line, 2 units across.
        let t = 2.0 / UNITS_PER_MM;
        let (pa, pb) = (a + centre.to_vec2(), b + centre.to_vec2());
        let page_box = Rect::new(
            pa.x.min(pb.x) - if dir.x.abs() < 1e-9 { t } else { 0.0 },
            pa.y.min(pb.y) - if dir.y.abs() < 1e-9 { t } else { 0.0 },
            pa.x.max(pb.x) + if dir.x.abs() < 1e-9 { t } else { 0.0 },
            pa.y.max(pb.y) + if dir.y.abs() < 1e-9 { t } else { 0.0 },
        );
        let mut body = self.head([0, 2, 0, 8], page_box, 0.0, centre);
        body.push(list(
            b"lgob",
            vec![
                chunk(b"loda", loda(OBJ_GUIDE, args)),
                chunk(b"ftil", ftil()),
                list(b"trfl", vec![chunk(b"trfd", trfd(v, Affine::IDENTITY))]),
            ],
        ));
        list(b"obj ", body)
    }

    /// The master page: guides, desktop and grid layers, no objects; from
    /// version 21 the page background colour in its `loda`.
    ///
    /// Before version 14 the drawing's own layers stand between the
    /// desktop and the grid, named and empty: files of versions 7 to 13
    /// put the same layers in the same order on the master page and on
    /// every page (a real version 9 file, two releases' version 13 files
    /// and the version 7 to 13 saves of the program that reads them all
    /// list guides, desktop, "Layer 1", grid on both), the master defining
    /// each layer and a page's entry of the same rank carrying its
    /// objects. From 14 pages list their own layers by GUID and the master
    /// keeps only its three.
    fn master_page(
        &mut self,
        background: Option<Color>,
        guides: Vec<Node>,
        desktop: Vec<Node>,
        desktop_name: Option<String>,
    ) -> Node {
        let v = self.v;
        let mut children = vec![chunk(
            b"flgs",
            vec![if v.page_props() { 0x40 } else { 0 }, 0, 1, 0x90],
        )];
        let unit = 1.0 / UNITS_PER_MM;
        let tiny = Rect::new(-2.0 * unit, -2.0 * unit, 2.0 * unit, 2.0 * unit);
        if v.page_props() {
            children.push(chunk(b"bbox", box_bytes(tiny)));
            children.push(chunk(b"obbx", obbx_bytes(tiny, 0.0)));
        } else {
            children.push(chunk(b"bbox", vec![0; 16]));
        }
        // The desktop layer holds the objects of the master layers behind
        // every page, named after the first of them (#1775).
        let desktop = match desktop_name {
            Some(name) if !desktop.is_empty() => {
                let which = MasterLayer::Desktop;
                let guid = self.master_guids[which as usize];
                self.layer_entry(which.flags(), which.kind(), Some(&name), guid, desktop)
            }
            _ => self.master_layer_with(MasterLayer::Desktop, false, desktop),
        };
        let mut layers = vec![
            self.master_layer_with(MasterLayer::Guides, false, guides),
            desktop,
        ];
        if !v.zip() {
            let slots = std::mem::take(&mut self.layer_slots);
            for slot in &slots {
                layers.push(self.layer(PLAIN_LAYER_FLAGS, LAYER_PLAIN, &slot.name, Vec::new()));
            }
            self.layer_slots = slots;
        }
        layers.push(self.master_layer(MasterLayer::Grid, false));
        children.push(list(b"gobj", layers));
        match background {
            Some(c) if v.0 >= 21 => {
                children.push(list(
                    b"lgob",
                    vec![chunk(b"loda", loda(0, page_background_args(v, c)))],
                ));
            }
            _ if v.redirects() => {
                children.push(list(b"lgob", vec![chunk(b"loda", loda(0, Vec::new()))]));
            }
            _ => {}
        }
        list(b"page", children)
    }

    /// A page: its flags, the box of its objects, its entries for the
    /// master's guides and desktop layers, its own guides layer (from
    /// version 14), its layers and its entry for the master's grid layer.
    /// Before 14 the layers come in the master page's order, one entry per
    /// slot of [`layer_slots`], empty where the page has no such layer.
    /// `index` is the page's place, from 0.
    fn page(
        &mut self,
        page: &tracedraw_core::document::Page,
        index: usize,
    ) -> (Node, Option<Rect>) {
        let v = self.v;
        // A page of another size than the document's keeps its own in its
        // `lgob` (argument 19130), as version 16+ files hold it; files of
        // earlier versions give every page the document's size, so their
        // objects are placed from that page's centre, where a reader puts
        // them again.
        let own_size = (page.size.width - self.doc_size.width).abs() > 1e-6
            || (page.size.height - self.doc_size.height).abs() > 1e-6;
        let own_size = own_size && v.redirects();
        let size = if own_size { page.size } else { self.doc_size };
        let centre = Point::new(size.width / 2.0, size.height / 2.0);
        // The page's own guidelines (those not on the master page): from
        // version 14 on its own guides layer (assumed: the files seen keep
        // theirs on the master page), before on its entry for the
        // master's guides layer, as version 12 files hold them.
        let own: Vec<tracedraw_core::document::GuideLine> = page
            .guides
            .iter()
            .map(|g| g.line)
            .filter(|l| !self.master_guides.contains(l))
            .collect();
        let own: Vec<Node> = own.iter().map(|l| self.guide(l, centre)).collect();
        let (entry, own) = if v.zip() {
            (Vec::new(), own)
        } else {
            (own, Vec::new())
        };
        let mut layers = vec![
            self.master_layer_with(MasterLayer::Guides, true, entry),
            self.master_layer(MasterLayer::Desktop, true),
        ];
        if v.zip() {
            layers.push(self.layer([0x0a, 0, 0, 0x98], LAYER_GUIDES, "Guides", own));
        }
        let mut content: Option<Rect> = None;
        if v.zip() {
            // Front to back, as files list them.
            for layer in page.layers.iter().rev() {
                // From version 16 a layer's state is a flag, as the
                // files' own layers carry it (#2850): a hidden layer
                // keeps its objects. Before, it goes out empty.
                let (flags, objects) = if v.style_strings() {
                    let objects = self.objects(&layer.shapes, centre, 0);
                    if let (true, Some(b)) = (layer.visible, objects.bounds) {
                        content = Some(content.map_or(b, |c| c.union(b)));
                    }
                    (layer_state_flags(layer), objects.nodes)
                } else {
                    (
                        PLAIN_LAYER_FLAGS,
                        self.layer_objects(layer, centre, &mut content),
                    )
                };
                layers.push(self.layer(flags, LAYER_PLAIN, &layer.name, objects));
            }
        } else {
            let slots = std::mem::take(&mut self.layer_slots);
            let mut by_slot: Vec<Option<&tracedraw_core::document::Layer>> =
                vec![None; slots.len()];
            for (layer, slot) in page.layers.iter().rev().zip(slots_of(page)) {
                if let Some(i) = slots.iter().position(|s| *s == slot) {
                    by_slot[i] = Some(layer);
                }
            }
            for (slot, layer) in slots.iter().zip(by_slot) {
                let objects = match layer {
                    Some(layer) => self.layer_objects(layer, centre, &mut content),
                    None => Vec::new(),
                };
                layers.push(self.layer(PLAIN_LAYER_FLAGS, LAYER_PLAIN, &slot.name, objects));
            }
            self.layer_slots = slots;
        }
        layers.push(self.master_layer(MasterLayer::Grid, true));
        let page_box = content.map(|c| c - centre.to_vec2()).unwrap_or(Rect::ZERO);
        let mut children = vec![chunk(
            b"flgs",
            vec![if v.page_props() { 0x40 } else { 0 }, 0, 0, 0x90],
        )];
        children.push(chunk(b"bbox", box_bytes(page_box)));
        children.push(chunk(b"obbx", obbx_bytes(page_box, 0.0)));
        children.push(list(b"gobj", layers));
        // A name of the user's own (not the "Page N" a reader gives the
        // page at its place) goes into the page's `lgob` as argument 1000
        // after a zero 12000, ending in a line feed, as files of versions
        // 15 and 27 hold it. From version 14 only: no file of an earlier
        // version seen names a page.
        let name = page.name.trim_end_matches(['\n', '\r', '\0']);
        let named = v.zip() && !name.trim().is_empty() && name != format!("Page {}", index + 1);
        if own_size || named {
            let mut args = Vec::new();
            if own_size {
                let mut size = Buf::default();
                size.i32(units(page.size.width))
                    .i32(units(page.size.height));
                args.push((ARG_PAGE_SIZE, size.done()));
            }
            if named {
                args.push((ARG_PROPS, vec![0; 4]));
                args.push((ARG_NAME, name_bytes(v, &format!("{name}\n"))));
            }
            children.push(list(b"lgob", vec![chunk(b"loda", loda(0, args))]));
        }
        (list(b"page", children), content)
    }

    /// The objects of a layer (none when it is hidden), widening `content`
    /// by their box.
    fn layer_objects(
        &mut self,
        layer: &tracedraw_core::document::Layer,
        centre: Point,
        content: &mut Option<Rect>,
    ) -> Vec<Node> {
        if !layer.visible {
            return Vec::new();
        }
        let placed = self.objects(&layer.shapes, centre, 0);
        if let Some(b) = placed.bounds {
            *content = Some(content.map_or(b, |c| c.union(b)));
        }
        placed.nodes
    }

    /// Objects of a layer or group, front to back as files store them.
    fn objects(&mut self, shapes: &[Shape], centre: Point, depth: usize) -> Placed {
        self.objects_with_ids(shapes, centre, depth).0
    }

    /// [`Writer::objects`] with the static id each shape was written
    /// with, in the shapes' order (none for a shape written as nothing or
    /// as several lists).
    fn objects_with_ids(
        &mut self,
        shapes: &[Shape],
        centre: Point,
        depth: usize,
    ) -> (Placed, Vec<Option<u32>>) {
        let mut nodes = Vec::new();
        let mut bounds: Option<Rect> = None;
        let mut ids = vec![None; shapes.len()];
        if depth > 60 {
            return (Placed { nodes, bounds }, ids);
        }
        let pairs = self.blend_pairs(shapes);
        let mut written = vec![false; shapes.len()];
        for (i, s) in shapes.iter().enumerate().rev() {
            if written[i] {
                continue;
            }
            // A live blend: its two ends go out together, the upper one
            // first, where the upper one stood (#1192).
            if let Some((start, end)) = pairs[i] {
                written[start] = true;
                let s = &shapes[start];
                let p = match end {
                    Some(end) => {
                        written[end] = true;
                        self.live_blend(s, &shapes[end], end > start, centre, depth)
                    }
                    None => {
                        // The end lives in the effect alone: it lies over
                        // the start unless the steps are drawn below.
                        let Some(tracedraw_core::live::Effect::Blend { end, options, .. }) =
                            s.effects.first()
                        else {
                            continue;
                        };
                        let mut end = (**end).clone();
                        end.effects.clear();
                        self.live_blend(s, &end, !options.steps_below, centre, depth)
                    }
                };
                if let Some(b) = p.bounds {
                    bounds = Some(bounds.map_or(b, |c| c.union(b)));
                }
                nodes.extend(p.nodes);
                continue;
            }
            let before = self.next_usdn;
            let p = self.object(s, centre, depth);
            // One list for the shape: the last static id given is its
            // own (a group's head follows its children).
            if p.nodes.len() == 1 && self.next_usdn > before {
                self.static_ids.insert(s.id, self.next_usdn - 1);
                ids[i] = Some(self.next_usdn - 1);
            }
            if let Some(b) = p.bounds {
                bounds = Some(bounds.map_or(b, |c| c.union(b)));
            }
            nodes.extend(p.nodes);
        }
        (Placed { nodes, bounds }, ids)
    }

    /// The common head of an object or group list: flags, boxes and the
    /// static id.
    fn head(&mut self, flags: [u8; 4], page_box: Rect, outline: f64, centre: Point) -> Vec<Node> {
        let b = page_box - centre.to_vec2();
        let mut head = vec![
            chunk(b"flgs", flags.to_vec()),
            chunk(b"bbox", box_bytes(b)),
            chunk(b"obbx", obbx_bytes(b, outline)),
        ];
        // The objects inside a clip container's group carry no static id
        // (files of versions 25 and 27).
        if self.clip_depth == 0 {
            let usdn = self.next_usdn;
            self.next_usdn += 1;
            head.push(chunk(b"usdn", usdn.to_le_bytes().to_vec()));
        }
        head
    }

    /// A clip frame as a clip container (version 12 on, #1222): the
    /// contents go, on the page like any other objects, into a group of
    /// the document's `LIST clpt` numbered by its `spnd`; the frame is
    /// written as an object of its own look naming that number in
    /// argument 8005. A reader draws the group inside the frame. Without
    /// contents that reach the file, the frame alone.
    fn clip_container(
        &mut self,
        s: &Shape,
        frame: &Shape,
        contents: &[Shape],
        centre: Point,
        depth: usize,
    ) -> Placed {
        let kids: Vec<Shape> = contents
            .iter()
            .map(|c| {
                let mut c = c.clone();
                c.absorb(s.transform);
                c
            })
            .collect();
        self.clip_depth += 1;
        let inner = self.objects(&kids, centre, depth + 1);
        self.clip_depth -= 1;
        let mut f = frame.clone();
        f.absorb(s.transform);
        // The frame's effects would make it several objects; the first
        // would take the container's arguments.
        f.effects.clear();
        // The clip frame's transparency is the container's: a frame is
        // drawn at the clip frame's opacity, its own ignored, so the
        // container takes that (and a graded transparency kept for it).
        // The frame's own was written, so a transparent picture in a
        // frame was saved opaque (#2513).
        f.opacity = s.opacity;
        if let Some(g) = self.graded.get(&s.id).cloned() {
            self.graded.insert(f.id, g);
        }
        if f.name.is_none() {
            f.name = s.name.clone();
        }
        let Some(b) = inner.bounds else {
            return self.object(&f, centre, depth);
        };
        // The group takes the next number and its argument 3500 the one
        // after it, which no other object takes: every clip group of the
        // files of versions 11, 14, 25, 26 and 27 holds its number plus
        // one there. (Written 2 for every group before: a second clip, or
        // text written before the first, broke that.)
        let number = self.next_spnd;
        self.next_spnd += 2;
        let mut group_args = vec![(ARG_CLIP_GROUP, (number + 1).to_le_bytes().to_vec())];
        // The zero rotation every object of versions 7 to 12 carries; the
        // clip groups of the version 11 file have it too.
        if self.v.rotation_arg() {
            group_args.push((ARG_ROTATION, vec![0; 4]));
        }
        let b = b - centre.to_vec2();
        let mut body = vec![
            chunk(b"spnd", number.to_le_bytes().to_vec()),
            chunk(b"flgs", CLIP_GROUP_FLAGS.to_vec()),
            chunk(b"bbox", box_bytes(b)),
            chunk(b"obbx", obbx_bytes(b, 0.0)),
            list(b"lgob", vec![chunk(b"loda", loda(0, group_args))]),
        ];
        body.extend(inner.nodes);
        self.clip_groups.push(list(b"grp ", body));
        self.clip_container = Some(number);
        let usdn_before = self.next_usdn;
        let kept_before = self.effects.len();
        let placed = self.object(&f, centre, depth);
        if self.clip_container.take().is_some() {
            // The frame became no object: the group would name nothing.
            self.clip_groups.pop();
        } else if self.v.zip()
            && self.drawing_effects == 0
            && self.clip_depth == 0
            && placed.nodes.len() == 1
            && self.next_usdn > usdn_before
            && crate::kept_effects::clip_contents_kept(contents)
        {
            // The contents carry no static id, so the package's member
            // keeps the clip frame whole by the frame's (#3804); it holds
            // what the frame itself kept.
            self.effects.truncate(kept_before);
            self.effects.push(crate::kept_effects::Written {
                objects: vec![self.next_usdn - 1],
                main: 0,
                bounds: s.bounds(),
                source: s.clone(),
            });
        }
        placed
    }

    /// The blends of a list that go out live (#1192): for each shape
    /// whose only effect is a blend, and which is visible, the index of
    /// the start (itself) and of its end: a visible sibling without
    /// effects of its own, or `None` when the end lives in the effect
    /// alone. Both entries of a pair hold it, so the pair is written when
    /// the loop (front to back) reaches the upper one. A blend whose end
    /// is elsewhere (another layer, inside a group, an object with
    /// effects) or already taken keeps going out as a drawn group.
    fn blend_pairs(&self, shapes: &[Shape]) -> Vec<Option<(usize, Option<usize>)>> {
        let mut pairs = vec![None; shapes.len()];
        if !self.v.live_blends() {
            return pairs;
        }
        for (i, s) in shapes.iter().enumerate() {
            let [tracedraw_core::live::Effect::Blend { end_id, .. }] = s.effects.as_slice() else {
                continue;
            };
            if !s.visible || pairs[i].is_some() {
                continue;
            }
            match end_id {
                Some(e) => {
                    let Some(j) = shapes.iter().position(|t| t.id == *e) else {
                        continue;
                    };
                    if j == i
                        || pairs[j].is_some()
                        || !shapes[j].effects.is_empty()
                        || !shapes[j].visible
                    {
                        continue;
                    }
                    pairs[i] = Some((i, Some(j)));
                    pairs[j] = Some((i, Some(j)));
                }
                None => pairs[i] = Some((i, None)),
            }
        }
        pairs
    }

    /// A blend as the files hold it (#1192): the two end objects as
    /// objects of their own with an empty `LIST lnkg` between them whose
    /// `loda` is of object type 7 and holds the step count, the spacing
    /// and the centres of the two ends (argument 3000). A reader draws
    /// the steps between the two and keeps the blend live, so its steps
    /// and acceleration can be changed there. The upper object goes
    /// first, as files store objects; `end_upper` says which. From
    /// version 23 the record also holds the accelerations, the rotation
    /// and loop, Apply to sizing and the colour direction
    /// ([`crate::blend_record`], #1192), counted from the lower object;
    /// a path is not written. A version 14+ package names the start
    /// object in its own member so TraceDraw opens the blend with all its
    /// settings.
    fn live_blend(
        &mut self,
        s: &Shape,
        end: &Shape,
        end_upper: bool,
        centre: Point,
        depth: usize,
    ) -> Placed {
        let Some(tracedraw_core::live::Effect::Blend {
            steps,
            options,
            accel_objects,
            accel_colors,
            rotation,
            ..
        }) = s.effects.first()
        else {
            return self.object(s, centre, depth);
        };
        // The settings as the record counts them, from the lower object
        // (#1192).
        let settings = crate::blend_record::Settings {
            accel_objects: *accel_objects,
            accel_colors: *accel_colors,
            rotation: *rotation,
            loop_rotation: options.loop_rotation,
            accel_sizing: options.accel_sizing,
            color_blend: options.color_blend,
        };
        let settings = if end_upper {
            settings
        } else {
            settings.reversed()
        };
        let blend = s.effects[0].clone();
        if s.shadow.is_some_and(|sh| sh.opacity > 0.0) {
            log::warn!("a blended object's drop shadow is not written to .cdr (the blend is kept)");
        }
        let mut start = s.clone();
        start.effects.clear();
        start.shadow = None;
        let mut end = end.clone();
        end.shadow = None;
        // Where the steps lie: between the two ends, as the blend draws
        // them (the end copy of an effect that holds its end is not a
        // step).
        let ev = tracedraw_core::live::evaluate(s);
        let steps_box = ev
            .below
            .iter()
            .chain(&ev.above)
            .filter(|x| x.id != end.id)
            .map(|x| x.bounds())
            .reduce(|a, b| a.union(b))
            .unwrap_or_else(|| start.bounds().union(end.bounds()));
        let (first, second) = if end_upper {
            (&end, &start)
        } else {
            (&start, &end)
        };
        let mut nodes = Vec::new();
        let mut bounds: Option<Rect> = None;
        let static_id = |w: &mut Self, shape: &Shape, p: &Placed, before: u32| {
            if p.nodes.len() == 1 && w.next_usdn > before {
                w.static_ids.insert(shape.id, w.next_usdn - 1);
            }
        };
        let before = self.next_usdn;
        let p1 = self.object(first, centre, depth);
        static_id(self, first, &p1, before);
        if p1.nodes.is_empty() {
            // Nothing written for the upper end: the other goes alone.
            return self.object(second, centre, depth);
        }
        let mut arg = Buf::default();
        let count = (*steps).clamp(1, tracedraw_core::live::MAX_BLEND_STEPS) as u16;
        let spacing = options
            .spacing
            .filter(|d| d.is_finite() && *d > 0.0)
            .map_or(self.v.blend_spacing(), units);
        arg.u16(count).u16(0).i32(spacing).zeros(20);
        // The centres of the two ends' boxes, the lower (later) one first.
        for x in [second, first] {
            let c = x.bounds().center() - centre.to_vec2();
            arg.i32(units(c.x)).i32(units(c.y));
        }
        if self.v.0 >= crate::blend_record::SETTINGS_SINCE {
            // Accelerations, rotation, loop, sizing and colour direction
            // where the version 27 files of #1192 keep them.
            arg.bytes(&crate::blend_record::encode(&settings));
        } else {
            arg.u32(crate::blend_record::DEFAULT_FLAGS)
                .zeros(8)
                .f64(0.0)
                .f64(0.0);
        }
        arg.zeros(16);
        let number = self.next_spnd;
        self.next_spnd += 1;
        let mut body = vec![chunk(b"spnd", number.to_le_bytes().to_vec())];
        body.extend(self.head(BLEND_GROUP_FLAGS, steps_box, 0.0, centre));
        let link = self.v.blend_link_arg();
        body.push(list(
            b"lgob",
            vec![chunk(b"loda", loda(7, vec![link, (ARG_BLEND, arg.done())]))],
        ));
        let before = self.next_usdn;
        let p2 = self.object(second, centre, depth);
        static_id(self, second, &p2, before);
        if p2.nodes.is_empty() {
            return p1;
        }
        for p in [&p1, &p2] {
            if let Some(b) = p.bounds {
                bounds = Some(bounds.map_or(b, |c| c.union(b)));
            }
        }
        // The package names the start object, so the blend opens in
        // TraceDraw with the settings the record has no place for (#986).
        if let Some(&start_id) = self.static_ids.get(&start.id) {
            self.blends.push(crate::kept_blends::Written {
                group: start_id,
                count: 0,
                start: 0,
                end: self.static_ids.contains_key(&end.id).then_some(end.id),
                blend,
            });
        }
        nodes.extend(p1.nodes);
        nodes.push(list(b"lnkg", body));
        nodes.extend(p2.nodes);
        Placed { nodes, bounds }
    }

    /// The number of symbol `index` (#3250), its definition written
    /// into the document's `LIST sytr` the first time: a group numbered
    /// by its `spnd`, the symbol's name in argument 19201 (a UTF-16 name
    /// at byte 548, as the reader takes it), the definition's objects at
    /// their own place. `None` when the symbol is missing, draws nothing
    /// or draws itself; the instance then goes out drawn.
    fn symbol_number(&mut self, index: usize, centre: Point, depth: usize) -> Option<(u32, Rect)> {
        if let Some(found) = self.symbol_numbers.get(&index) {
            return Some(*found);
        }
        if self.symbols_writing.contains(&index) {
            return None;
        }
        let symbol = self.symbols.get(index)?;
        let (shape, name) = (symbol.shape.clone(), symbol.name.clone());
        self.symbols_writing.push(index);
        let inner = self.objects(std::slice::from_ref(&shape), centre, depth + 1);
        self.symbols_writing.pop();
        let b = inner.bounds?;
        let number = self.next_spnd;
        self.next_spnd += 1;
        let mut record = vec![0u8; 548];
        for u in name.encode_utf16().take(255).chain([0]) {
            record.extend_from_slice(&u.to_le_bytes());
        }
        // 1580 bytes, as the definitions of the version 15 file seen.
        record.resize(record.len().max(1580), 0);
        let mut body = vec![chunk(b"spnd", number.to_le_bytes().to_vec())];
        body.extend(self.head([0, 0, 0, 0x10], b, 0.0, centre));
        body.push(list(
            b"lgob",
            vec![chunk(
                b"loda",
                loda(0, vec![(ARG_PROPS, vec![0; 4]), (ARG_SYMBOL, record)]),
            )],
        ));
        body.extend(inner.nodes);
        self.symbol_groups.push(list(b"grp ", body));
        self.symbol_numbers.insert(index, (number, b));
        Some((number, b))
    }

    /// A live symbol instance (version 14 on, #3250): a `LIST symb`
    /// naming its symbol's number, its `trfd` placing the definition as
    /// the instance's transform does (about the page centre, the file's
    /// origin), its name as a group's.
    fn symbol_instance(
        &mut self,
        s: &Shape,
        index: usize,
        centre: Point,
        depth: usize,
    ) -> Option<Placed> {
        let (number, def_box) = self.symbol_number(index, centre, depth)?;
        let to_file = Affine::translate(-centre.to_vec2());
        let own = to_file * s.transform * to_file.inverse();
        let b = s.transform.transform_rect_bbox(def_box);
        let id = self.next_object;
        self.next_object += 1;
        let mut args = vec![(ARG_ID, id.to_le_bytes().to_vec()), (ARG_PROPS, vec![0; 4])];
        if let Some(n) = s.name.as_deref().filter(|n| !n.is_empty()) {
            args.push((ARG_NAME, name_bytes(self.v, n)));
        }
        let mut body = vec![chunk(b"spnd", number.to_le_bytes().to_vec())];
        // The flags of the instances of the version 15 file seen.
        body.extend(self.head([0, 0, 8, 0x20], b, 0.0, centre));
        body.push(list(
            b"lgob",
            vec![
                chunk(b"loda", loda(0, args)),
                list(b"trfl", vec![chunk(b"trfd", trfd(self.v, own))]),
            ],
        ));
        Some(Placed {
            nodes: vec![list(b"symb", body)],
            bounds: Some(b),
        })
    }

    /// A group list of `children`, named `name` (argument 1000 of its
    /// `loda`, as files name groups).
    fn group(
        &mut self,
        children: &[Shape],
        name: Option<&str>,
        own: Affine,
        centre: Point,
        depth: usize,
    ) -> Placed {
        let inner = self.objects(children, centre, depth + 1);
        let Some(b) = inner.bounds else {
            return Placed {
                nodes: Vec::new(),
                bounds: None,
            };
        };
        let id = self.next_object;
        self.next_object += 1;
        let mut body = self.head([0, 0, 0, 0x10], b, 0.0, centre);
        body.push(list(
            b"lgob",
            vec![
                chunk(b"loda", {
                    // Groups carry a zero 12000 in every version, and the
                    // zero rotation (12030) in 7 to 12, as objects do.
                    let mut args =
                        vec![(ARG_ID, id.to_le_bytes().to_vec()), (ARG_PROPS, vec![0; 4])];
                    if self.v.rotation_arg() {
                        args.push((ARG_ROTATION, vec![0; 4]));
                    }
                    // From version 14, where a file's group carries one;
                    // the records of older versions stay as they were.
                    if let Some(n) = name.filter(|n| !n.is_empty() && self.v.zip()) {
                        args.push((ARG_NAME, name_bytes(self.v, n)));
                    }
                    loda(0, args)
                }),
                // The group's own matrix, which its objects also carry in
                // theirs, as the files hold it (#5505): a turned group
                // keeps its angle.
                list(
                    b"trfl",
                    vec![chunk(
                        b"trfd",
                        trfd(self.v, Affine::translate(-centre.to_vec2()) * own),
                    )],
                ),
            ],
        ));
        body.extend(inner.nodes);
        Placed {
            nodes: vec![list(b"grp ", body)],
            bounds: Some(b),
        }
    }

    /// A bitmap object: image rectangle, image id and crop path (the whole
    /// rectangle, or `crop` in the bitmap's local space).
    ///
    /// The record is laid out as the files of every version seen (14,
    /// 18, 19 and 27) hold their bitmaps: the image's box starts at the
    /// origin and spans its size, the object's transform placing it on
    /// the page; so the shape's own `rect` offset moves into the
    /// transform here and the crop path moves with it (#1226, #1268).
    /// Versions 7 to 13 kept the box where the picture lay on the page
    /// and the number 0 until #3696 and #3698: a version 13 file so
    /// written opened without its cropped or converted pictures, while
    /// the same drawing saved as version 15 showed them.
    fn bitmap_object(&mut self, s: &Shape, centre: Point, crop: Option<&BezPath>) -> Placed {
        let ShapeKind::Bitmap { rect, png, .. } = &s.kind else {
            return Placed {
                nodes: Vec::new(),
                bounds: None,
            };
        };
        let painted = self.painted_bitmaps.filter(|_| s.bitmap_alpha_fill);
        let png = painted.and_then(|fills| fills.get(&s.id)).unwrap_or(png);
        // The image's resolution gives it the size of the object's box,
        // which the object's transform places and scales, as every bitmap
        // of the files seen holds it; the picture's pixel size is the
        // image's own (#1222). The resolution was taken from the size on
        // the page, so a scaled picture's box and image disagreed, and the
        // pixel size from the shape, which need not match its picture.
        let Some((image, width_px, height_px)) =
            self.bitmap_id(s, png, (rect.width(), rect.height()))
        else {
            return Placed {
                nodes: Vec::new(),
                bounds: None,
            };
        };
        let v = self.v;
        // The page box is the shape's as it stands; the record then
        // speaks in the image's own space, from the origin.
        let page_box = match crop {
            Some(p) => (s.transform * p.clone()).bounding_box(),
            None => (s.transform * rect.to_path(0.01)).bounding_box(),
        };
        let (shift, local, number) = (
            Affine::translate((rect.x0, rect.y0)),
            Rect::new(0.0, 0.0, rect.width(), rect.height()),
            image,
        );
        let transform = s.transform * shift;
        // As files of versions 7 to 27 hold it: the top-left and the
        // bottom-right corner, the image's own box the same way, 2 and
        // the bits per pixel (u16 each), the size in pixels, the image's
        // number among the drawing's bitmap objects' images (1, 2, ...,
        // in order of first use: files never hold 0 there), the image id,
        // then 0, 0, -1, 0, 0. The program that wrote the samples shows
        // no image when the pixel size is left at zero. Images get their
        // ids in order of first use and copies share them (#2923), so the
        // number is the image id, in every version (versions 7 to 13
        // wrote 0 until #3696).
        let corners = |c: &mut Buf| {
            c.i32(units(local.x0))
                .i32(units(local.y1))
                .i32(units(local.x1))
                .i32(units(local.y0));
        };
        let mut c = Buf::default();
        corners(&mut c);
        corners(&mut c);
        // A CMYK image has 32 bits per pixel (#3699).
        let bits = if s.cmyk_bitmap { 32 } else { 24 };
        c.u16(2)
            .u16(bits)
            .u32(width_px)
            .u32(height_px)
            .u32(number)
            .u32(image)
            .u32(0)
            .u32(0)
            .u32(u32::MAX);
        if v.0 != 8 {
            c.zeros(8);
        }
        let outline = {
            let mut p = BezPath::new();
            p.move_to((local.x0, local.y1));
            p.line_to((local.x1, local.y1));
            p.line_to((local.x1, local.y0));
            p.line_to((local.x0, local.y0));
            p.close_path();
            p
        };
        let path_bytes = match crop {
            Some(p) => curve_coords(&(shift.inverse() * p.clone())),
            None => curve_coords(&outline),
        };
        let mut path_bytes = path_bytes.unwrap_or_else(|| 0u32.to_le_bytes().to_vec());
        // The outline's nodes carry the marks a curve's do (0x0c, 0x44,
        // 0x44, 0x44, 0x48 for the box), as every bitmap of the files the
        // program that reads them wrote has them, versions 14 to 27.
        // Without them (0x00, 0x40, ...) the bitmap showed and opened,
        // but a click on it made that program close at once, also after
        // it had saved the file again (#1226).
        mark_nodes(&mut path_bytes);
        c.bytes(&path_bytes);
        // Files of versions 14, 18, 19 and 27 end the record with 4 zero bytes
        // after the node types (none seen in older files).
        if v.0 >= 14 {
            c.zeros(4);
        }
        self.place(
            s,
            OBJ_BITMAP,
            c.done(),
            &Fill::None,
            transform,
            page_box,
            None,
            centre,
        )
    }

    /// An object list: head, attributes with the transform and, for text,
    /// the text record (and, from version 16, the character settings for
    /// the object's style string).
    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        s: &Shape,
        kind: u32,
        coords: Vec<u8>,
        fill: &Fill,
        transform: Affine,
        page_box: Rect,
        text: Option<(Vec<u8>, String, u32)>,
        centre: Point,
    ) -> Placed {
        let v = self.v;
        // Files measure a fountain fill's angle from the object's x axis
        // (#1257); ours is on the page.
        // The fill as the record holds it, its angle on the object's axis.
        let record_fill = match fill {
            Fill::Fountain(f) => {
                let mut f = f.clone();
                linear_handles_as_pad(&mut f, s.page_path().bounding_box());
                crate::turn_fountain(&mut f, transform, -1.0, v.0 >= 16);
                Fill::Fountain(f)
            }
            _ => fill.clone(),
        };
        // A linear fountain with clear colours holds its run and their
        // alphas in its record (#5852), in the box of the object's own
        // outline.
        let frame = match fill {
            Fill::Fountain(f) if v.0 >= 16 && has_clear_stops(f) => {
                let local = s.local_path().bounding_box();
                let page = (transform * s.local_path()).bounding_box();
                let mut plain = f.to_plain(64);
                crate::mirror_centred_stops(&mut plain);
                plain.handles = f.handles;
                linear_frame_of(&plain, page, transform.inverse(), local)
            }
            _ => None,
        };
        let fill_id = self.fill_id_framed(&record_fill, frame);
        // A calligraphic nib that scales with the object as the file holds
        // it: before the object's matrix (#5427).
        let record_stroke = s.stroke.clone().map(|mut st| {
            crate::nib_in_object(&mut st, transform);
            st
        });
        let outline_id = self.outline_id(record_stroke.as_ref());
        let id = self.next_object;
        self.next_object += 1;
        // An object with a transparency record has a `ttil` beside its
        // `ftil`, as in the files (#1706).
        let mut ttil = false;
        let mut clear_curve = false;
        let mut args: Vec<(u32, Vec<u8>)> = vec![
            (ARG_COORDS, coords),
            (ARG_FILL, fill_id.to_le_bytes().to_vec()),
            (ARG_OUTLINE, outline_id.to_le_bytes().to_vec()),
            (ARG_ID, id.to_le_bytes().to_vec()),
        ];
        if !s.visible && v.0 >= 21 {
            args.push((ARG_HIDDEN, 1u32.to_le_bytes().to_vec()));
        }
        if v.style_strings() {
            let graded = self.graded.get(&s.id).map(|(f, t)| (f, *t));
            let nonzero = s.fill_rule == tracedraw_core::shaping::FillRule::NonZero;
            let merge = self
                .merges
                .get(&s.id)
                .map_or(0, |m| crate::parse::merge_mode_code(*m));
            clear_curve =
                v.0 == 22 && kind == OBJ_CURVE && s.opacity == 0.0 && graded.is_none() && merge == 0;
            let mut json = object_style_json(
                &record_fill,
                s.stroke.as_ref(),
                s.opacity,
                graded,
                nonzero,
                merge,
                clear_curve,
            );
            if let Some((_, character, _)) = &text {
                // Text objects keep their character settings there too.
                json.pop();
                json.push(',');
                json.push_str(character);
                json.push('}');
                // Paragraph text has none in any file.
                if kind != OBJ_PARAGRAPH_TEXT {
                    args.push((ARG_TEXT_LINK, 1u32.to_le_bytes().to_vec()));
                }
            }
            let mut a = Buf::default();
            a.u32(1).bytes(&style_string(v, &json));
            args.push((ARG_STYLE_STRING, a.done()));
            // The transparency in argument 8000 too, as the files of the
            // program that reads them hold every one there (#5125): a
            // graded transparency in the style string alone opened
            // opaque in it.
            let record = if clear_curve {
                Some(self.clear_curve_record())
            } else {
                self.transparency_record(s, transform, fill_id)
            };
            if let Some(record) = record {
                args.push((ARG_OPACITY, record));
                ttil = true;
            }
        } else {
            // Artistic text carries 1 in argument 16015 as from 16: every
            // artistic text object of the version 7 to 13 and 15 files seen
            // (the version 14 files, which open, were written without it
            // and stay so); paragraph text has none in any version.
            if text.is_some() && v.0 != 14 && kind != OBJ_PARAGRAPH_TEXT {
                args.push((ARG_TEXT_LINK, 1u32.to_le_bytes().to_vec()));
            }
            // Text refers to the style of its alignment, as its paragraphs;
            // graphics to the graphic style.
            let style = text
                .as_ref()
                .map_or(GRAPHIC_STYLE_ID, |(_, _, style)| *style);
            args.push((ARG_STYLE, style.to_le_bytes().to_vec()));
            // Versions 13 to 15 keep a transparency in argument 8000 as
            // the 117-byte record of the files of those versions (#5725:
            // saved as them, every transparency went out opaque).
            if v.tagged() {
                if let Some(record) = self.transparency_record(s, transform, fill_id) {
                    args.push((ARG_OPACITY, record));
                }
            }
        }
        // A zero 12000 in every version and, in 7 to 12, the zero
        // rotation angle (12030), as every object of the files of those
        // versions has them; not inside a clip container's group, whose
        // objects have neither (version 27).
        if self.clip_depth == 0 {
            args.push((ARG_PROPS, vec![0; 4]));
        }
        // A clip container names the group of its contents, with an id of
        // its own and a zero, as a version 27 file has it.
        let container = self.clip_container.take();
        if let Some(n) = container {
            args.push((
                ARG_CLIP_CONTENTS,
                [n, 1, 0, 1].iter().flat_map(|x| x.to_le_bytes()).collect(),
            ));
            if v.clip_container_ids() {
                args.push((ARG_CLIP_GUID, self.guid().to_vec()));
                args.push((ARG_CLIP_ZERO, vec![0; 4]));
            }
        }
        if v.rotation_arg() {
            args.push((ARG_ROTATION, vec![0; 4]));
        }
        if v.draw_flags() {
            args.push((
                ARG_DRAW_FLAGS,
                [1u32, 1, 0].iter().flat_map(|x| x.to_le_bytes()).collect(),
            ));
        }
        if let Some(n) = &s.name {
            args.push((ARG_NAME, name_bytes(v, n)));
        }
        // From version 13 the argument holds the tagged record written
        // above; the older bare value made a version 15 file "contain an
        // invalid object" in the program that wrote the samples.
        if s.opacity < 0.999 && !v.tagged() {
            args.push((ARG_OPACITY, opacity_arg(v, s.opacity)));
        }
        let outline = s.stroke.as_ref().map(|st| st.width / 2.0).unwrap_or(0.0);
        // Text objects start with a number of their own (`spnd`: 1, 2, ...
        // in the order written, as files number them). Every text of the
        // files of versions 7 to 15 saved by the program that reads them
        // is flagged 8 like the shapes; 9 was seen in one version 17 file,
        // and the version 14 and 15 files written with 9 open, so 14 to 17
        // keep it.
        let mut body = Vec::new();
        let mut flags = [0, 2, 0, 8];
        // A locked object stays locked in the program that reads the
        // file, as its own locked objects are flagged (#2347).
        if s.locked {
            flags[0] |= crate::parse::OBJECT_LOCKED;
        }
        if !s.visible && v.0 >= 21 {
            flags[1] |= crate::parse::OBJECT_HIDDEN;
        }
        if container.is_some() {
            flags[2] |= CLIP_CONTAINER_FLAG;
        }
        // Every object with a transparency record carries the bit, as
        // both objects of the version 23 file of #6407 (a uniform and a
        // graded transparency) have it: without it the program that reads
        // the files opened a version 20 rectangle with a uniform
        // transparency solid, record and style string notwithstanding
        // (#6681). Version 22's fully clear curves have it too.
        if clear_curve || (ttil && v.style_strings()) {
            flags[2] |= TRANSPARENCY_FLAG;
        }
        if text.is_some() {
            body.push(chunk(b"spnd", self.next_spnd.to_le_bytes().to_vec()));
            self.next_spnd += 1;
            if (14..18).contains(&v.0) {
                flags[3] = 9;
            }
        }
        // Hidden v22 bitmaps carry a tiny box at the page centre. Their
        // real coordinates and matrix still place them when shown again.
        let recorded_box = if !s.visible && v.0 == 22 && kind == OBJ_BITMAP {
            let edge = 2.0 / UNITS_PER_MM;
            Rect::new(
                centre.x - edge,
                centre.y - edge,
                centre.x + edge,
                centre.y + edge,
            )
        } else {
            page_box
        };
        body.extend(self.head(flags, recorded_box, outline, centre));
        let recenter = Affine::translate(-centre.to_vec2());
        let mut trfl = vec![chunk(b"trfd", trfd(v, recenter * transform))];
        // A text's envelope written as the files' own (#2432): after the
        // matrix, with its outline in an `envd` after the `trfd`.
        if let Some(e) = text.as_ref().and_then(|_| self.native_envelope.take()) {
            self.envelopes += 1;
            let (points, types, corners) = envelope_outline(&e.frame.transformed(recenter));
            let rect = recenter.transform_rect_bbox(e.rect);
            trfl = vec![
                chunk(
                    b"trfd",
                    trfd_of(&[
                        trfd_matrix(v, recenter * transform),
                        trfd_envelope(v, self.envelopes, rect, corners, &points),
                    ]),
                ),
                chunk(b"envd", envd(&points, &types)),
            ];
        }
        let mut lgob = vec![chunk(b"loda", loda(kind, args)), chunk(b"ftil", ftil())];
        if ttil {
            lgob.push(chunk(b"ttil", ftil()));
        }
        lgob.push(list(b"trfl", trfl));
        body.push(list(b"lgob", lgob));
        if let Some((t, _, _)) = text {
            // The line breaking tables follow every text record in every
            // version (the saves of versions 7 to 10 of the program that
            // reads them hold them too; they were written from 11 only).
            body.push(chunk(b"txsm", t));
            body.push(chunk(b"txtj", txtj()));
        }
        Placed {
            nodes: vec![list(b"obj ", body)],
            bounds: Some(recorded_box),
        }
    }

    /// Version 22's fully transparent uniform record. Both endpoints are
    /// 100%, the mask names its own RGB black fill, and the fields used
    /// for graded transparency and later uniform records are zero.
    fn clear_curve_record(&mut self) -> Vec<u8> {
        let black = self.fill_id(&Fill::Solid(Color::rgb8(0, 0, 0)));
        let mut record = Buf::default();
        record
            .u32(0x514)
            .u32(117)
            .u8(5)
            .u32(self.next_transparency)
            .zeros(56)
            .f64(100.0)
            .f64(100.0)
            .zeros(28)
            .u32(black)
            .zeros(8);
        self.next_transparency += 1;
        record.done()
    }

    /// Argument 8000 of a version 16+ object with a transparency (#5125):
    /// the 117-byte record tagged 1300 the files hold (see
    /// `docs/cdr-format.md`, rows "Version 16+ graded transparency record"
    /// and "Version 16+ uniform transparency record"). A graded one names
    /// a fountain fill of greys (the mask) and the run's start and end in
    /// the object's own space (`transform` maps it to the page); a uniform
    /// one its amount and the object's own fill (`fill_id`). `None` for an
    /// opaque object.
    fn transparency_record(
        &mut self,
        s: &Shape,
        transform: Affine,
        fill_id: u32,
    ) -> Option<Vec<u8>> {
        use tracedraw_core::FountainKind;
        let graded = self.graded.get(&s.id).cloned();
        // The merge mode at byte 77, as in the version 15 record (#5620).
        let merge = self
            .merges
            .get(&s.id)
            .map_or(0, |m| crate::parse::merge_mode_code(*m)) as u32;
        if graded.is_none()
            && merge == 0
            && s.opacity.partial_cmp(&0.999) != Some(std::cmp::Ordering::Less)
        {
            return None;
        }
        let inverse = transform.inverse();
        let page_box = s.page_path().bounding_box();
        let mut rec = Buf::default();
        rec.u32(0x514)
            .u32(117)
            .u8(5)
            .u32(self.next_transparency)
            .u32(0)
            .u32(0);
        self.next_transparency += 1;
        match graded {
            Some((mask, _)) => {
                let kind: u16 = match mask.kind {
                    FountainKind::Radial => 2,
                    FountainKind::Conical => 3,
                    FountainKind::Square | FountainKind::Diamond => 4,
                    _ => 1,
                };
                // The run's ends on the page, then in the object's space.
                let h = mask.handles.unwrap_or_else(|| {
                    let mut h = mask.default_handles(page_box);
                    if mask.kind == FountainKind::Linear && mask.edge_pad > 0.0 {
                        let pad = mask.edge_pad.clamp(0.0, 0.49);
                        let (a, b) = (h.start, h.end);
                        h.start = a + (b - a) * pad;
                        h.end = b - (b - a) * pad;
                    }
                    h
                });
                let page_start = tracedraw_core::Fountain::rel_to_page(page_box, h.start);
                let page_end = tracedraw_core::Fountain::rel_to_page(page_box, h.end);
                let (start, end) = (inverse * page_start, inverse * page_end);
                // Version 16+: no box, the object's own fill at 33 and -1
                // at 57, as the version 23 file of #5852 the program that
                // reads the files saved holds them (fills 1, the object's,
                // and 2, the greys, at 33 and 105). The grey fill's number
                // was written at 33 too, with the object's page box
                // (#5399), and that program still opened the object
                // opaque. Versions 13 to 15 keep the box on the page.
                if self.v.style_strings() {
                    rec.zeros(16);
                } else {
                    // The box in the object's own space, as the two
                    // points: it was the page box, the same only for an
                    // object drawn at its size, and on an object scaled
                    // down the points of a linear run fell outside it, so
                    // the reading program opened it opaque (#5873).
                    let corners = [
                        Point::new(page_box.x0, page_box.y0),
                        Point::new(page_box.x1, page_box.y0),
                        Point::new(page_box.x1, page_box.y1),
                        Point::new(page_box.x0, page_box.y1),
                    ];
                    let own_box = corners.iter().fold(Rect::from_points(start, end), |r, &c| {
                        r.union_pt(inverse * c)
                    });
                    for x in [own_box.x0, own_box.y1, own_box.x1, own_box.y0] {
                        rec.i32(units(x));
                    }
                }
                // The mask as a fountain of greys, its angle on the
                // object's axis as fills are written.
                let mut grey = mask.clone();
                for st in &mut grey.stops {
                    st.color = Color::Gray {
                        v: st.color.luminance().clamp(0.0, 1.0),
                    };
                    st.opacity = 1.0;
                }
                // Version 16+: a linear run lies in the greys' record, in
                // the box of the object's own outline (the block of
                // #5852), and the record holds no points, as the version
                // 23 file of #6407 the program that reads the files saved
                // holds it; with the points here and none there that
                // program opened the object opaque.
                let frame = if self.v.0 >= 16 {
                    let mut plain = grey.to_plain(64);
                    crate::mirror_centred_stops(&mut plain);
                    plain.handles = Some(h);
                    // The box of the outline as written, in the space
                    // `transform` maps to the page.
                    let local = (inverse * s.page_path()).bounding_box();
                    linear_frame_of(&plain, page_box, inverse, local)
                } else {
                    None
                };
                crate::turn_fountain(&mut grey, transform, -1.0, self.v.0 >= 16);
                let grey_id = self.fill_id_framed(&Fill::Fountain(grey), frame);
                // Version 16+: -1 at 33, as that file holds it (and the
                // version 18 records of #2960). The greys' number (#5399)
                // and the object's own fill (#5852) there left the object
                // opaque in that program.
                let at_33 = if self.v.style_strings() { u32::MAX } else { grey_id };
                rec.u32(1).u32(at_33).u16(kind).u16(0);
                let points = if frame.is_some() {
                    [0.0; 4]
                } else {
                    [start.x, start.y, end.x, end.y]
                };
                for x in points {
                    rec.i32(units(x));
                }
                // 125 at 57 in the version 13 and 15 files of #1257.
                let at_57 = if self.v.style_strings() { u32::MAX } else { 125 };
                rec.u32(at_57).f64(0.0).f64(100.0).u32(merge).u32(2).zeros(20);
                rec.u32(grey_id).zeros(8);
            }
            None => {
                let percent = ((1.0 - s.opacity.clamp(0.0, 1.0)) * 100_000.0).round() / 1000.0;
                // No box, as in the version 24 file of #1706. Versions 13
                // to 15 mark a uniform transparency with 0 at byte 29 (the
                // version 15 file of #3222), later ones with 1.
                let uniform_mark = u32::from(self.v.style_strings());
                rec.zeros(16).u32(uniform_mark).u32(u32::MAX);
                rec.u16(0).u16(0).zeros(16);
                // Version 16+: 0 before the percent and, at 105, a black
                // uniform fill of its own, as every uniform transparency
                // of the version 27 file of #6053 holds them. The object's
                // own fill was written there, and the program that reads
                // the files saved showed the object opaque (#6053).
                // Versions 13 to 15 keep -1 and the object's fill.
                // Before 27, -1 before the percent, as the version 23
                // file of #6407 holds it (0 there went out from 0.60.2 on
                // and the object opened opaque); 27 keeps the 0 of the
                // version 27 file of #6053.
                let (at_65, at_105) = if self.v.style_strings() {
                    let at_65 = if self.v.0 >= 27 { 0 } else { u32::MAX };
                    (at_65, self.fill_id(&Fill::Solid(Color::BLACK)))
                } else {
                    (u32::MAX, fill_id)
                };
                rec.u32(at_65).f64(percent).f64(0.0).u32(merge).u32(2).zeros(20);
                rec.u32(at_105).zeros(8);
            }
        }
        Some(rec.done())
    }

    /// The picture of the drop shadow of `s` (in page space), when it is
    /// visible and casts one: the caller's (see [`Previews::shadows`]), or
    /// one drawn here from the object's outline. A hidden object, kept
    /// from version 21, casts none.
    fn shadow_picture(&self, s: &Shape) -> Option<ShadowPicture> {
        let sh = s.shadow.as_ref()?;
        if !s.visible || sh.opacity.is_nan() || sh.opacity <= 0.0 {
            return None;
        }
        if let Some(p) = self.shadow_pictures.get(&s.id) {
            return Some((*p).clone());
        }
        let (rect, pm) = crate::shadow_image::shadow_image(s, SHADOW_DPI)?;
        if !(rect.width() > 0.0 && rect.height() > 0.0) {
            return None;
        }
        let data = pm.encode_png().ok()?;
        Some(ShadowPicture {
            shape: s.id,
            rect,
            png: Png {
                data,
                width: pm.width(),
                height: pm.height(),
            },
        })
    }

    /// `s` written as the objects `all` (bottom to top, the object itself
    /// at `main_at`), with the picture of its drop shadow as a bitmap
    /// object beneath them. From version 14 the package's own member
    /// names them, so `s` opens live again in TraceDraw (#1031).
    fn drawn_as(
        &mut self,
        s: &Shape,
        mut all: Vec<Shape>,
        mut main_at: usize,
        shadow: Option<ShadowPicture>,
        centre: Point,
        depth: usize,
    ) -> Placed {
        if let Some(p) = shadow {
            let mut picture = Shape::new(
                // No object of the drawing: the shape's static id stays
                // the object's own.
                tracedraw_core::ShapeId(u64::MAX),
                ShapeKind::Bitmap {
                    rect: p.rect,
                    width_px: p.png.width,
                    height_px: p.png.height,
                    png: p.png.data.into(),
                    fx: None,
                },
            );
            picture.stroke = None;
            all.insert(0, picture);
            main_at += 1;
        }
        self.drawing_effects += 1;
        let (placed, ids) = self.objects_with_ids(&all, centre, depth + 1);
        self.drawing_effects -= 1;
        if self.v.zip() {
            if let (Some(objects), Some(main)) = (
                ids.into_iter().collect::<Option<Vec<u32>>>(),
                all.get(main_at),
            ) {
                // Paragraph text written with its frame reads back as
                // itself, other paragraph text as its lines.
                let bounds = if self.writes_frame(main) {
                    main.bounds()
                } else {
                    drawn_bounds(main)
                };
                self.effects.push(crate::kept_effects::Written {
                    objects,
                    main: main_at,
                    bounds,
                    source: s.clone(),
                });
            }
        }
        placed
    }

    /// Name text `s` written with its slant left out (`bounds`, the box
    /// of the text as written, see [`Self::file_spans`]) in the package's
    /// own member by the static id it took, so TraceDraw opens it as it
    /// was (#1733); text given no static id (inside clip contents) opens
    /// as written.
    fn keep_slanted(&mut self, s: &Shape, bounds: Option<Rect>, usdn_before: u32) {
        if let Some(bounds) = bounds.filter(|_| self.next_usdn > usdn_before) {
            self.effects.push(crate::kept_effects::Written {
                objects: vec![self.next_usdn - 1],
                main: 0,
                bounds,
                source: s.clone(),
            });
        }
    }

    /// Name paragraph text `s` written as its lines (not as the files'
    /// paragraph frame, see [`Self::writes_frame`]) in the package's own
    /// member by the static id they took, so it opens here as the frame
    /// it was, linked to the frames before and after it (#4716, #3324).
    /// An entry upright text written for a slant made for it (#1733)
    /// gives way: the frame holds the slant too.
    fn keep_frame(&mut self, s: &Shape, usdn_before: u32) {
        if !self.v.zip()
            || self.drawing_effects > 0
            || self.clip_depth > 0
            || self.clip_container.is_some()
            || self.next_usdn <= usdn_before
            || !matches!(&s.kind, ShapeKind::Text { frame: Some(_), on_path: None, .. })
            || self.writes_frame(s)
        {
            return;
        }
        let usdn = self.next_usdn - 1;
        if self
            .effects
            .last()
            .is_some_and(|e| e.objects == [usdn] && e.source.id == s.id)
        {
            self.effects.pop();
        }
        self.effects.push(crate::kept_effects::Written {
            objects: vec![usdn],
            main: 0,
            bounds: drawn_bounds(s),
            source: s.clone(),
        });
    }

    /// The envelope artistic text `s` keeps as the files' own (#2432):
    /// from version 16, for text under one envelope and nothing else,
    /// mapped as putty without keeping lines straight (as files' envelopes
    /// on text read back), placed by a matrix that only moves and scales
    /// it. Other text goes out as the curves its effects draw.
    fn native_text_envelope(&self, s: &Shape) -> Option<NativeEnvelope> {
        use tracedraw_core::{envelope::Mapping, live::Effect};
        if self.v.0 < 16 || s.shadow.is_some() || !s.visible {
            return None;
        }
        let [e @ Effect::Envelope {
            keep_lines: false,
            mapping: Mapping::Putty,
            reference: None,
            ..
        }] = s.effects.as_slice()
        else {
            return None;
        };
        let ShapeKind::Text {
            frame: None,
            on_path: None,
            para,
            ..
        } = &s.kind
        else {
            return None;
        };
        if para.vertical {
            return None;
        }
        let [a, b, c, d, _, _] = s.transform.as_coeffs();
        if b.abs() > 1e-9 || c.abs() > 1e-9 || a.abs() < 1e-9 || d.abs() < 1e-9 {
            return None;
        }
        let frame = e.envelope_frame()?;
        let rect = s.local_path().bounding_box();
        if !(rect.width() > 0.0 && rect.height() > 0.0) {
            return None;
        }
        Some(NativeEnvelope {
            rect: s.transform.transform_rect_bbox(rect),
            frame: frame.transformed(s.transform),
        })
    }

    fn object(&mut self, s: &Shape, centre: Point, depth: usize) -> Placed {
        // One letter width for the whole text goes out as the object's.
        let widened;
        let s = match letter_width_on_object(s) {
            Some(w) => {
                widened = w;
                &widened
            }
            None => s,
        };
        // Dashed characters' outlines go out as the object's (#5138), and
        // the object's outline on the characters (#5430, #6701).
        let dashed;
        let s = match dashed_outline_on_object(s) {
            Some(d) => {
                dashed = d;
                &dashed
            }
            None => s,
        };
        let none = || Placed {
            nodes: Vec::new(),
            bounds: None,
        };
        // Hidden objects are kept from version 21 (a flag); before, and
        // for containers, they are left out.
        let keeps_hidden = self.v.0 >= 21
            && !matches!(
                s.kind,
                ShapeKind::Group { .. }
                    | ShapeKind::ClipFrame { .. }
                    | ShapeKind::Table(_)
                    | ShapeKind::SymbolInstance { .. }
            );
        if !s.visible && !keeps_hidden {
            return none();
        }
        // Bitmap filters keep their source and settings in our member,
        // with a picture other readers can show without a filter engine.
        if let Some(picture) = s.drawn_as() {
            return self.drawn_as(s, vec![picture], 0, None, centre, depth);
        }
        if let Some(fx) = &s.raster_fx {
            if fx.effects.iter().any(|e| e.visible) && fx.png.is_empty() {
                log::warn!("bitmap effect picture unavailable; .cdr keeps the source without its filter picture");
            }
            let mut plain = s.clone();
            plain.raster_fx = None;
            return self.drawn_as(s, vec![plain], 0, None, centre, depth);
        }
        // An object holding what these files cannot hold yet (a pattern,
        // texture, PostScript or mesh fill, fountain options, an outline
        // fill, arrowheads, overprint) goes out with stand-ins: the fill
        // as one colour or the nearest plain fountain, the arrowheads as
        // curves above the line in the outline's colour, which `outl`
        // has no place for. From version 14 the package's own member
        // keeps the object, so it opens here as it was saved.
        if self.drawing_effects == 0 && s.effects.is_empty() && crate::kept_effects::not_held(s) {
            let shadow = s.shadow.as_ref().and_then(|_| self.shadow_picture(s));
            let mut plain = s.clone();
            plain.shadow = None;
            let mut heads = Vec::new();
            if let Some(st) = plain.stroke.as_mut() {
                if crate::kept_effects::has_arrowheads(st) {
                    for head in tracedraw_core::arrowhead_paths(&s.page_path(), st) {
                        let mut h = Shape::new(
                            // No object of the drawing: the line keeps its
                            // static id.
                            tracedraw_core::ShapeId(u64::MAX),
                            ShapeKind::Path {
                                path: head,
                                closed: true,
                            },
                        );
                        h.fill = Fill::Solid(st.color);
                        h.stroke = None;
                        h.visible = s.visible;
                        h.locked = s.locked;
                        h.overprint_fill = s.overprint_outline;
                        heads.push(h);
                    }
                    st.start_arrow = tracedraw_core::Arrowhead::None;
                    st.end_arrow = tracedraw_core::Arrowhead::None;
                }
            }
            let mut all = vec![plain];
            all.extend(heads);
            return self.drawn_as(s, all, 0, shadow, centre, depth);
        }
        // An object with live effects goes out as what they draw, and its
        // drop shadow as a picture of it beneath it (the caller's, or one
        // drawn here). From version 14 the package's own member keeps the
        // object itself, so it opens live again in TraceDraw (#1031). This
        // comes before paragraph text is split into lines, so the shadow
        // goes out once. A hidden object casts no picture.
        if s.effects.is_empty() && s.shadow.is_some() {
            let shadow = self.shadow_picture(s);
            let mut plain = s.clone();
            plain.shadow = None;
            return self.drawn_as(s, vec![plain], 0, shadow, centre, depth);
        }
        // Artistic text under an envelope alone goes out as text holding
        // the envelope as the files' own, so it stays text there (#2432);
        // the package's member keeps the object, so it opens here with
        // its envelope as it was.
        if let Some(e) = self.native_text_envelope(s) {
            let mut plain = s.clone();
            plain.effects.clear();
            let usdn_before = self.next_usdn;
            let kept_before = self.effects.len();
            self.native_envelope = Some(e);
            let placed = self.object(&plain, centre, depth);
            self.native_envelope = None;
            if self.v.zip() && self.drawing_effects == 0 && self.next_usdn > usdn_before {
                // It replaces the entry upright text written for a slant
                // takes (#1733): the object holds both.
                let usdn = self.next_usdn - 1;
                self.effects.truncate(kept_before);
                self.effects.push(crate::kept_effects::Written {
                    objects: vec![usdn],
                    main: 0,
                    bounds: s.bounds(),
                    source: s.clone(),
                });
            }
            return placed;
        }
        if !s.effects.is_empty() {
            let ev = tracedraw_core::live::evaluate(s);
            let mut all: Vec<Shape> = ev.below.clone();
            let mut main = ev.main.clone();
            // Before version 13 a graded transparency is written as a
            // uniform one: the mean opacity of its mask (as files read
            // before masks were). From 13 the transparency record keeps
            // the gradient itself (#5725).
            let graded = s.effects.iter().find_map(|e| match e {
                tracedraw_core::live::Effect::Transparency {
                    mask: Fill::Fountain(f),
                    target,
                    ..
                } => Some((f.clone(), *target)),
                _ => None,
            });
            // The transparency's merge mode (#5620), on the object and,
            // for a group, on every object it holds, as its transparency.
            let merge = s.effects.iter().find_map(|e| match e {
                tracedraw_core::live::Effect::Transparency { merge, .. }
                    if *merge != tracedraw_core::live::MergeMode::Normal =>
                {
                    Some(*merge)
                }
                _ => None,
            });
            if let Some(m) = merge.filter(|_| self.v.tagged()) {
                fn ids(s: &Shape, out: &mut Vec<tracedraw_core::ShapeId>) {
                    out.push(s.id);
                    match &s.kind {
                        ShapeKind::Group { children, .. } => {
                            children.iter().for_each(|c| ids(c, out));
                        }
                        // A clip frame's transparency goes out on its
                        // frame, as the files hold it: the frame wrote the
                        // amount with the Normal mode, so a Subtract
                        // transparency over a picture came back plain in
                        // the program that made the file (#5620).
                        ShapeKind::ClipFrame { frame, .. } => out.push(frame.id),
                        _ => {}
                    }
                }
                let mut all_ids = Vec::new();
                ids(&main, &mut all_ids);
                for id in all_ids {
                    self.merges.insert(id, m);
                }
            }
            match graded {
                Some((mask, target))
                    if self.v.tagged() && matches!(main.kind, ShapeKind::Group { .. }) =>
                {
                    // A group carries no transparency in the file: each
                    // object it holds takes the group's, its run kept where
                    // it lies over the whole group (#5399). It went out
                    // opaque.
                    for (id, mask) in group_masks(&main, &mask) {
                        self.graded.insert(id, (mask, target));
                    }
                }
                Some(g) if self.v.tagged() => {
                    self.graded.insert(main.id, g);
                }
                _ => {
                    if let Some(o) = s.effects.iter().find_map(mask_mean_opacity) {
                        main.opacity *= o;
                    }
                }
            }
            let main_at = all.len();
            all.push(main);
            all.extend(ev.above.iter().cloned());
            for x in all.iter_mut() {
                x.effects.clear();
                x.shadow = None;
            }
            // A blend goes out as one plain group of what it draws: its
            // start object and its steps as curves (and its end when the
            // effect holds it), ordinary objects held together as the
            // blend is one object here. They were loose objects of the
            // layer; a blend of two texts saved so closed the program
            // that wrote the samples when the text was clicked (#946).
            let blends = s
                .effects
                .iter()
                .any(|e| matches!(e, tracedraw_core::live::Effect::Blend { .. }));
            if blends && all.len() > 1 {
                // The blend's group has no place for the shadow's picture
                // (#986 restores the group alone): the blend goes out
                // without its shadow, as `docs/cdr-format.md` says.
                if s.visible && s.shadow.is_some_and(|sh| sh.opacity > 0.0) {
                    log::warn!(
                        "a blended object's drop shadow is not written to .cdr (the blend is kept)"
                    );
                }
                let start = ev.below.len();
                let before = self.next_usdn;
                let placed =
                    self.group(&all, s.name.as_deref(), Affine::IDENTITY, centre, depth + 1);
                // A blend that is the object's only effect opens live
                // again in TraceDraw: the package names the group (#986).
                if let [blend @ tracedraw_core::live::Effect::Blend { end_id, .. }] =
                    s.effects.as_slice()
                {
                    if placed.nodes.len() == 1 && self.next_usdn > before {
                        self.blends.push(crate::kept_blends::Written {
                            group: self.next_usdn - 1,
                            count: all.len(),
                            start,
                            end: *end_id,
                            blend: blend.clone(),
                        });
                    }
                }
                return placed;
            }
            let shadow = self.shadow_picture(s);
            return self.drawn_as(s, all, main_at, shadow, centre, depth);
        }
        // Paragraph text goes out as paragraph text, its frame and the
        // text flowing in it (#1226), when the files' paragraph text can
        // hold it as TraceDraw draws it (see [`Self::writes_frame`]). Any
        // other goes out as a group of artistic texts, one a line placed
        // where its frame put it, so it keeps its look. Its effects and
        // shadow were taken above, so the lines carry neither (a shadow
        // written once per line and once for the text was the result
        // before).
        let lines = if self.writes_frame(s) {
            None
        } else {
            tracedraw_core::document::paragraph_lines_preserving_align(&s.kind)
        };
        if let Some(kinds) = lines {
            let children: Vec<Shape> = kinds
                .into_iter()
                .map(|kind| Shape { kind, ..s.clone() })
                .collect();
            let group = match children.len() {
                0 => return none(),
                1 => children.into_iter().next().unwrap_or_else(|| s.clone()),
                _ => Shape {
                    kind: ShapeKind::Group { children },
                    transform: Affine::IDENTITY,
                    effects: Vec::new(),
                    // The lines carry the text's transparency.
                    opacity: 1.0,
                    ..s.clone()
                },
            };
            let usdn_before = self.next_usdn;
            let kept_before = self.effects.len();
            let placed = self.object(&group, centre, depth);
            if placed.nodes.len() == 1 {
                // An entry its lines made (upright text written for a
                // slant, #1733) gives way to the frame's.
                self.effects.truncate(kept_before);
                self.keep_frame(s, usdn_before);
            }
            return placed;
        }
        let v = self.v;
        match &s.kind {
            ShapeKind::Group { children } => {
                let kids: Vec<Shape> = children
                    .iter()
                    .map(|c| {
                        let mut c = c.clone();
                        c.absorb(s.transform);
                        // A group's transparency is written on each object
                        // it holds.
                        c.absorb_opacity(s.opacity);
                        c
                    })
                    .collect();
                return self.group(&kids, s.name.as_deref(), s.transform, centre, depth);
            }
            ShapeKind::SymbolInstance { index } if v.zip() && s.effects.is_empty() => {
                if let Some(placed) = self.symbol_instance(s, *index, centre, depth) {
                    return placed;
                }
                let kids: Vec<Shape> = s
                    .expand(self.symbols)
                    .into_iter()
                    .map(|mut c| {
                        c.absorb(s.transform);
                        c
                    })
                    .collect();
                return self.group(&kids, s.name.as_deref(), Affine::IDENTITY, centre, depth);
            }
            ShapeKind::Table(_) | ShapeKind::SymbolInstance { .. } => {
                let kids: Vec<Shape> = s
                    .expand(self.symbols)
                    .into_iter()
                    .map(|mut c| {
                        c.absorb(s.transform);
                        c
                    })
                    .collect();
                return self.group(&kids, s.name.as_deref(), Affine::IDENTITY, centre, depth);
            }
            ShapeKind::ClipFrame { frame, contents } if v.clip_containers() => {
                return self.clip_container(s, frame, contents, centre, depth);
            }
            ShapeKind::ClipFrame { frame, contents }
                if contents.len() == 1
                    && matches!(contents[0].kind, ShapeKind::Bitmap { .. })
                    && contents[0].effects.is_empty() =>
            {
                // A clipped bitmap is a bitmap object with a crop path.
                let bm = &contents[0];
                let clip = bm.transform.inverse() * frame.page_path();
                let mut b = bm.clone();
                b.transform = s.transform * bm.transform;
                // The clip frame's transparency covers the picture (#2513).
                b.absorb_opacity(s.opacity);
                return self.bitmap_object(&b, centre, Some(&clip));
            }
            ShapeKind::ClipFrame { frame, contents } => {
                // Before version 12 (no clip container seen): the frame's
                // fill under the contents and its outline over them,
                // unclipped.
                let mut f = (**frame).clone();
                f.absorb(s.transform);
                // The clip frame's transparency is on each of them, as a
                // group's is (#2513); the frame's own is not drawn.
                f.opacity = 1.0;
                f.absorb_opacity(s.opacity);
                let mut kids = Vec::new();
                if !matches!(f.fill, Fill::None) {
                    let mut under = f.clone();
                    under.stroke = None;
                    kids.push(under);
                }
                for c in contents {
                    let mut c = c.clone();
                    c.absorb(s.transform);
                    c.absorb_opacity(s.opacity);
                    kids.push(c);
                }
                if f.stroke.is_some() {
                    f.fill = Fill::None;
                    // The shadow went out under the fill.
                    f.shadow = None;
                    kids.push(f);
                }
                return self.group(&kids, s.name.as_deref(), Affine::IDENTITY, centre, depth);
            }
            ShapeKind::Bitmap { .. } => return self.bitmap_object(s, centre, None),
            _ => {}
        }
        let page_box = s.bounds();
        // From version 21 a rectangle keeps its corners, each with its
        // own size, round, scalloped or chamfered (#1238), so the program
        // that reads the file can still edit them.
        if v.corner_rects() {
            if let Some(r) = rect_v15(s) {
                let t = r.place * Affine::translate((r.rect.x0, r.rect.y1));
                let c = rect_v15_record(&r);
                return self.place(s, OBJ_RECT, c, &s.fill, t, page_box, None, centre);
            }
        }
        // Rectangles one round radius describes stay rectangles (before
        // version 15); other corners go out as the curve they draw.
        let plain = s.plain_rect().filter(|_| v.native_rects());
        match &s.kind {
            ShapeKind::Rect { .. } if plain.is_some() => {
                // Files draw rectangles from their top left corner down
                // (a negative height), which sets the way corners turn.
                let (rect, radius, place) = plain.unwrap_or((Rect::ZERO, 0.0, s.transform));
                let t = place * Affine::translate((rect.x0, rect.y1));
                let r = units(radius);
                let mut c = Buf::default();
                c.i32(units(rect.width())).i32(-units(rect.height())).i32(r);
                if v.0 >= 9 {
                    c.i32(r).i32(r).i32(r);
                }
                self.place(s, OBJ_RECT, c.done(), &s.fill, t, page_box, None, centre)
            }
            // A ring (a pie with a thickness) goes out as the curve it
            // draws; the file's ellipses have no inner edge.
            ShapeKind::Ellipse { rect, arc } if arc.is_none_or(|a| !(a.pie && a.inner > 0.0)) => {
                let t = s.transform * Affine::translate((rect.x0, rect.y0));
                let (a1, a2, pie) = match arc {
                    Some(a) => (
                        (a.start_deg * 1_000_000.0).round() as i32,
                        (a.end_deg * 1_000_000.0).round() as i32,
                        u32::from(a.pie),
                    ),
                    None => (FULL_ELLIPSE_ANGLE, FULL_ELLIPSE_ANGLE, 0),
                };
                let mut c = Buf::default();
                c.i32(units(rect.width()))
                    .i32(units(rect.height()))
                    .i32(a1)
                    .i32(a2)
                    .u32(pie);
                self.place(s, OBJ_ELLIPSE, c.done(), &s.fill, t, page_box, None, centre)
            }
            // Text fitted to a path goes out as the outline of its letters
            // (below); other text as text.
            ShapeKind::Text {
                spans,
                origin,
                align,
                para,
                frame,
                on_path: None,
            } => {
                // Each paragraph goes out with its own alignment (and line
                // spacing from version 16); the object takes the first
                // paragraph's.
                let own_align = *align;
                let file_spans = self.file_spans(spans);
                // Bold TraceDraw thickens from a regular face goes out
                // regular beside the embedded face (#5830); text all of it
                // so, of one size and colour and with no outline of its
                // own, takes an outline of its colour as wide as the
                // thickening, so other programs show it as heavy as here.
                let kept_source = s;
                let thickened = file_spans
                    .as_ref()
                    .filter(|f| {
                        s.stroke.is_none()
                            && !f.is_empty()
                            && spans.iter().zip(f.iter()).all(|(a, b)| a.bold && !b.bold)
                            && spans.iter().all(|sp| {
                                (sp.size_pt - spans[0].size_pt).abs() < 1e-9
                                    && sp.fill.as_ref().is_none_or(|f| *f == s.fill)
                            })
                    })
                    .and_then(|_| match &s.fill {
                        Fill::Solid(c) => {
                            let mut o = s.clone();
                            let mut st = tracedraw_core::Stroke::new(
                                *c,
                                spans[0].size_pt * 25.4 / 72.0 * 0.02,
                            );
                            st.join = tracedraw_core::LineJoin::Round;
                            st.cap = tracedraw_core::LineCap::Round;
                            o.stroke = Some(st);
                            Some(o)
                        }
                        _ => None,
                    });
                let s = thickened.as_ref().unwrap_or(s);
                // Italic TraceDraw slants from an upright file goes out
                // upright (#1733); the package's own member keeps the
                // text, so TraceDraw opens it italic again. The box is the
                // written text's, as it reads back.
                let slant_kept = file_spans
                    .as_ref()
                    .filter(|f| {
                        spans
                            .iter()
                            .zip(f.iter())
                            .any(|(a, b)| a.italic && !b.italic || a.bold && !b.bold)
                    })
                    .filter(|_| self.v.zip() && self.drawing_effects == 0)
                    .map(|f| {
                        let mut written = s.clone();
                        if let ShapeKind::Text { spans, .. } = &mut written.kind {
                            spans.clone_from(f);
                        }
                        if self.writes_frame(&written) {
                            written.bounds()
                        } else {
                            drawn_bounds(&written)
                        }
                    });
                let usdn_before = self.next_usdn;
                let spans = file_spans.as_deref().unwrap_or(spans);
                let first_align = paragraph_aligns(spans, own_align)
                    .first()
                    .copied()
                    .unwrap_or(own_align);
                let align = &first_align;
                // A paragraph frame hangs from the object's (0, 0), its
                // top left (`writes_frame` let only such frames through).
                let frame = frame.filter(|_| self.writes_frame(s));
                // Vertical text with its columns from the right goes out
                // as files hold it (#1544): a horizontal line turned a
                // quarter clockwise, set in the vertical form of its face,
                // the family's name with a leading `@`.
                let at_spans: Option<Vec<TextSpan>> =
                    (para.vertical && para.columns_from_right() && frame.is_none()).then(|| {
                        spans
                            .iter()
                            .map(|sp| {
                                let mut sp = sp.clone();
                                if !sp.font_family.starts_with('@') {
                                    sp.font_family = format!("@{}", sp.font_family);
                                }
                                sp
                            })
                            .collect()
                    });
                let turn = if at_spans.is_some() {
                    tracedraw_core::document::vertical_line_frame()
                } else {
                    Affine::IDENTITY
                };
                let spans = at_spans.as_deref().unwrap_or(spans);
                let t = match frame {
                    Some(f) => s.transform * Affine::translate((origin.x, origin.y + f.height)),
                    None => s.transform * Affine::translate(origin.to_vec2()) * turn,
                };
                self.has_text = true;
                let record = if v.0 >= 16 {
                    self.txsm16(
                        spans,
                        own_align,
                        para,
                        &s.fill,
                        Affine::translate(-centre.to_vec2()) * t,
                        frame,
                    )
                } else {
                    self.txsm7(spans, own_align, &s.fill, frame)
                };
                if let Some(f) = frame {
                    // Its box on the page is the frame's, as files have it.
                    let corners = [
                        Point::new(0.0, 0.0),
                        Point::new(f.width, 0.0),
                        Point::new(0.0, -f.height),
                        Point::new(f.width, -f.height),
                    ]
                    .map(|p| t * p);
                    let page_box = corners
                        .iter()
                        .skip(1)
                        .fold(Rect::from_points(corners[0], corners[0]), |r, p| {
                            r.union_pt(*p)
                        });
                    let character = format!(
                        r#"{},"frame":{{}},"paragraph":{{"justify":"{}"}}"#,
                        spans
                            .first()
                            .map(|sp| character_json(
                                v,
                                sp,
                                Some(sp.fill.as_ref().unwrap_or(&s.fill)),
                                &self.tech
                            ))
                            .unwrap_or_else(|| r#""character":{}"#.to_string()),
                        justify_code(*align)
                    );
                    let placed = self.place(
                        s,
                        OBJ_PARAGRAPH_TEXT,
                        paragraph_coords(v, f),
                        &s.fill,
                        t,
                        page_box,
                        Some((record, character, style_for(*align))),
                        centre,
                    );
                    self.keep_slanted(kept_source, slant_kept, usdn_before);
                    return placed;
                }
                // The character settings of the first run, the width of
                // the lines as the frame's one column (files give artistic
                // text its line width there) and the alignment.
                let lines_box = s.local_path().bounding_box();
                // (A turned line runs down the box of the columns.)
                let width = if at_spans.is_some() {
                    lines_box.height()
                } else {
                    lines_box.width()
                };
                let character = format!(
                    r#"{},"frame":{{"equalWidthColumns":"1","rtlColumns":"0","columns":"{},0"}},"paragraph":{{"justify":"{}"}}"#,
                    spans
                        .first()
                        .map(|sp| {
                            character_json(
                                v,
                                sp,
                                Some(sp.fill.as_ref().unwrap_or(&s.fill)),
                                &self.tech,
                            )
                        })
                        .unwrap_or_else(|| r#""character":{}"#.to_string()),
                    units(if width.is_finite() { width } else { 0.0 }).max(0),
                    justify_code(*align)
                );
                let mut c = Buf::default();
                c.i32(0).i32(0);
                let placed = self.place(
                    s,
                    OBJ_ARTISTIC_TEXT,
                    c.done(),
                    &s.fill,
                    t,
                    page_box,
                    Some((record, character, style_for(*align))),
                    centre,
                );
                self.keep_slanted(kept_source, slant_kept, usdn_before);
                placed
            }
            _ => {
                let coords = match &s.kind {
                    // A curve that fills nonzero (#1919) goes out as the
                    // outline of the area it covers, which fills the same
                    // under the even-odd rule: before version 16 no file
                    // seen holds a fill rule, and from 16 the program that
                    // reads the files still filled such curves even-odd,
                    // with holes where their parts overlap, although
                    // their style strings hold `winding` "1" (#2733). The
                    // winding stays in the style string, so TraceDraw
                    // reads the curve back as nonzero.
                    // A curve the merge leaves as it is (no contours
                    // overlapping one turning the same way) keeps its
                    // chosen node types, as any other curve.
                    ShapeKind::Path { path, .. }
                        if s.fill_rule == tracedraw_core::shaping::FillRule::NonZero
                            && !matches!(s.fill, Fill::None) =>
                    {
                        let merged = tracedraw_core::shaping::nonzero_as_even_odd(path);
                        if merged == *path {
                            curve_coords_typed(path, &s.node_types)
                        } else {
                            curve_coords(&merged)
                        }
                    }
                    ShapeKind::Path { path, .. } => curve_coords_typed(path, &s.node_types),
                    // The outline of a text fitted to a path, or bent,
                    // fills nonzero as the text does (#2733): written as
                    // the area it covers, in every version.
                    ShapeKind::Text { .. } => curve_coords(
                        &tracedraw_core::shaping::nonzero_as_even_odd(&s.local_path()),
                    ),
                    _ => curve_coords(&s.local_path()),
                };
                let Some(mut coords) = coords else {
                    return none();
                };
                let nonzero_text;
                let s = if matches!(s.kind, ShapeKind::Text { .. }) {
                    let mut t = s.clone();
                    t.fill_rule = tracedraw_core::shaping::FillRule::NonZero;
                    nonzero_text = t;
                    &nonzero_text
                } else {
                    s
                };
                // The node marks of every version's files. (Version 13 and
                // 14 files written with them once closed the program that
                // read them, but those curves also lacked the 8 bytes below;
                // without the marks a version 15 file lost its filled
                // curves.)
                mark_nodes(&mut coords);
                if v.0 < 16 {
                    // Before 16 the record ends with 8 more bytes after the
                    // node bytes (zeros, or leftovers, in files of versions
                    // 11, 12 and 15). Without them the program that wrote
                    // the samples took the fill and outline ids after the
                    // record for those bytes and dropped the curve.
                    coords.extend_from_slice(&[0; 8]);
                }
                self.place(
                    s,
                    OBJ_CURVE,
                    coords,
                    &s.fill,
                    s.transform,
                    page_box,
                    None,
                    centre,
                )
            }
        }
    }

    /// Whether `s` goes out as paragraph text, its frame and the text
    /// flowing in it, as the files of versions 7 and 9 to 27 hold it
    /// (#1226): a frame of horizontal text placed by a transform that
    /// neither scales nor slants (the other program's transform scales
    /// the frame and not the letters, TraceDraw's both), from the top,
    /// not fitted to the frame, not linked to other frames (each frame
    /// would hold all the text) and, before 16, of one column. Version 8
    /// is left out: its two layouts give frames of 32 and 34 bytes and no
    /// file of the layout TraceDraw writes (800) holding one was seen.
    /// The others go out as one artistic text per line, and so does every
    /// frame unless [`Previews::paragraph_frames`] asks for them (#1698).
    fn writes_frame(&self, s: &Shape) -> bool {
        let ShapeKind::Text {
            frame: Some(f),
            para,
            on_path: None,
            ..
        } = &s.kind
        else {
            return false;
        };
        let n = self.v.0;
        let [a, b, c, d, e, g] = s.transform.as_coeffs();
        let rigid = [a, b, c, d, e, g].iter().all(|x| x.is_finite())
            && (a.hypot(b) - 1.0).abs() < 1e-6
            && (c.hypot(d) - 1.0).abs() < 1e-6
            && (a * c + b * d).abs() < 1e-6;
        let linked = s
            .data
            .iter()
            .any(|(k, _)| k == "text.next" || k == "text.prev");
        self.paragraph_frames
            && n != 8
            && rigid
            && !linked
            && f.width > 1e-3
            && f.height > 1e-3
            && f.width.is_finite()
            && f.height.is_finite()
            && !para.vertical
            && !para.fit_to_frame
            && para.vertical_align == tracedraw_core::VerticalAlign::Top
            && (para.columns <= 1 || n >= 16)
    }

    /// Paragraphs of the text: the runs between line breaks, each run with
    /// its own style.
    fn paragraphs(spans: &[TextSpan]) -> Vec<Vec<TextSpan>> {
        let mut out: Vec<Vec<TextSpan>> = vec![Vec::new()];
        for sp in spans {
            let mut parts = sp.text.split('\n').peekable();
            while let Some(part) = parts.next() {
                if !part.is_empty() {
                    let mut run = sp.clone();
                    run.text = part.replace('\r', "");
                    if let Some(last) = out.last_mut() {
                        last.push(run);
                    }
                }
                if parts.peek().is_some() {
                    out.push(Vec::new());
                }
            }
        }
        out
    }

    /// The style records of a version 16+ paragraph of `runs`, whose
    /// default style is `first`'s (see [`RunLooks`]): runs whose style
    /// string is `first`'s take the plain record 0, every other look a
    /// record of its own (up to [`MAX_RUN_STYLES`]), in the order the
    /// looks first appear. `fill` is the object's, for runs without one.
    fn run_looks(
        v: Ver,
        runs: &[TextSpan],
        first: Option<&TextSpan>,
        fill: &Fill,
        tech: &fonts::FaceTech,
    ) -> RunLooks {
        let json = |sp: &TextSpan| run_style_json(v, sp, sp.fill.as_ref().or(Some(fill)), tech);
        let base = first.map(json);
        // Record 0 counts the paragraph's end.
        let mut records: Vec<(usize, Option<String>)> = vec![(1, None)];
        let mut record_of_run = Vec::with_capacity(runs.len());
        for sp in runs {
            let letters = sp.text.encode_utf16().count();
            let own = json(sp);
            let k = if letters == 0 || Some(&own) == base.as_ref() {
                0
            } else if let Some(k) = records
                .iter()
                .position(|(_, s)| s.as_deref() == Some(own.as_str()))
            {
                k
            } else if records.len() <= MAX_RUN_STYLES {
                records.push((0, Some(own)));
                records.len() - 1
            } else {
                0
            };
            if let Some(r) = records.get_mut(k) {
                r.0 += letters;
            }
            record_of_run.push(k as u8);
        }
        RunLooks {
            records,
            record_of_run,
        }
    }

    /// `txsm` of versions 7 to 15: one frame, a paragraph per line, one
    /// style per run (font, encoding, style flags, size and, when it
    /// differs from the object's, the fill), the text in UTF-16 from
    /// version 12 (one byte for U+0000 to U+00FF) and in Windows-1252
    /// before.
    /// The style id of a text format (versions 7 to 15), adding it to
    /// the style table when new.
    fn text_style(&mut self, f: TextFormat) -> u32 {
        let i = match self.text_formats.iter().position(|x| *x == f) {
            Some(i) => i,
            None => {
                self.text_formats.push(f);
                self.text_formats.len() - 1
            }
        };
        GRAPHIC_STYLE_ID + 1 + i as u32
    }

    fn txsm7(
        &mut self,
        spans: &[TextSpan],
        align: TextAlign,
        fill: &Fill,
        frame: Option<Size>,
    ) -> Vec<u8> {
        let v = self.v;
        let n = v.0;
        // Before 12 the letters are Windows-1252, which has no line
        // separator: a line break inside a paragraph (U+2028) goes out as
        // a paragraph break, the nearest the format holds, instead of a
        // "?" that also turned every other letter beyond ASCII into one.
        let broken: Vec<TextSpan>;
        let spans = if !v.unicode() && spans.iter().any(|s| s.text.contains('\u{2028}')) {
            broken = spans
                .iter()
                .map(|s| TextSpan {
                    text: s.text.replace('\u{2028}', "\n"),
                    ..s.clone()
                })
                .collect();
            &broken[..]
        } else {
            spans
        };
        // As files of versions 7 to 15 hold artistic text: -1, -1, 0, -1,
        // 8, a number growing with the version (2 in 7, 4 in 8 (both
        // variants), 4 in 9, 5 in 10 and 11, 6 in 12, 8 in 13, 9 in 14, 11
        // in 15), 0, 3, 0; one frame with an identity matrix (six f64). A
        // header of zeros and a zero matrix made the program that wrote
        // the samples drop the text of a version 15 file as an invalid
        // object.
        let layout = match n {
            0..=7 => 2,
            8 | 9 => 4,
            10 | 11 => 5,
            12 => 6,
            13 => 8,
            14 => 9,
            _ => 11,
        };
        // Paragraph text starts with 0 (its frames hold their size).
        let mut t = Buf::default();
        t.u32(if frame.is_some() { 0 } else { u32::MAX })
            .u32(u32::MAX)
            .u32(0)
            .u32(u32::MAX)
            .u32(8)
            .u32(layout)
            .u32(0)
            .u32(3)
            .u32(0);
        if n >= 15 {
            t.zeros(1);
        }
        if n < 8 {
            t.u32(0); // not on a path
        }
        // One frame, numbered as the text object (its `spnd`), as files of
        // versions 12 to 15 number it (it was 1 for every text).
        t.u32(1).u32(self.next_spnd);
        for m in [1.0f64, 0.0, 0.0, 0.0, 1.0, 0.0] {
            t.bytes(&m.to_le_bytes());
        }
        if n >= 8 {
            t.u32(0); // not on a path
            if n >= 15 {
                t.zeros(8 + 4);
            }
        }
        if let Some(f) = frame {
            t.bytes(&frame_record_7(n, f));
        }
        let paragraphs = Self::paragraphs(spans);
        t.u32(paragraphs.len() as u32);
        let aligns = paragraph_aligns(spans, align);
        for (pi, runs) in paragraphs.iter().enumerate() {
            let a = aligns.get(pi).copied().unwrap_or(align);
            let align_index = STYLE_ALIGNS.iter().position(|(x, _)| *x == a).unwrap_or(0);
            // The paragraph's look lives in a style of its own (font, size,
            // weight, colour, alignment), as files of versions 13 to 15
            // keep it; the run records then only override what differs.
            // Overrides of the font in those records were not shown by the
            // program that wrote the samples.
            let format_of = |w: &mut Self, sp: &TextSpan| TextFormat {
                font: w.font_id(&sp.font_family),
                size: (sp.size_pt * 254000.0 / 72.0).round() as i32,
                flags: style_flags(sp),
                fill: w.fill_id(sp.fill.as_ref().unwrap_or(fill)),
                align: align_index,
            };
            let base = match runs.first() {
                Some(sp) => format_of(self, sp),
                None => format_of(self, &TextSpan::new("", "Arial", 12.0)),
            };
            let style_id = self.text_style(base);
            t.u32(style_id).zeros(1);
            // From 13 artistic text has one more byte; paragraph text
            // not (the files of 13 to 15).
            if n >= 13 && frame.is_none() {
                t.zeros(1);
            }
            // The records: before 14 one per distinct look of the paragraph
            // (its size and fill, what a record carries), the paragraph's
            // own look first, each counting the letters that wear it and
            // the first the paragraph's end too; every letter names its
            // record. The files of versions 7 to 13 saved by the program
            // that reads them are so, and its 14 and 15 saves too, but the
            // files of 14 and 15 written with one record per run open
            // there and stay as they were. A run whose weight or slant
            // differs from the paragraph's carries its style flags (flag
            // 0x02, the face code as the text styles hold it): "Runs: bold
            // red and italic" saved by that program in version 7 is a
            // record of 12 letters with no override, one of 6 with the
            // italic code (0x80) and one of 8 with the bold code (0x1000)
            // and the red fill (#1139). Overrides of the font are written
            // in no version: no file of 7 to 15 shows them.
            let by_look = n < 14;
            let last_run = runs.len().saturating_sub(1);
            // (size, fill, style flags, letters) of each record, and each
            // run's record.
            let mut records: Vec<(i32, u32, u32, usize)> = Vec::new();
            let mut record_of_run: Vec<usize> = Vec::with_capacity(runs.len());
            if by_look {
                records.push((base.size, base.fill, base.flags, 1));
            }
            for (ri, sp) in runs.iter().enumerate() {
                let look = format_of(self, sp);
                let same = |r: &(i32, u32, u32, usize)| {
                    (r.0, r.1, r.2) == (look.size, look.fill, look.flags)
                };
                // The last run counts the paragraph's end too, as files
                // count it.
                let end = usize::from(!by_look && ri == last_run);
                let index = match records.iter().position(same).filter(|_| by_look) {
                    Some(i) => i,
                    // A letter names its record in 7 bits: the runs past
                    // the 128th record take the first one's look.
                    None if records.len() > MAX_RUN_STYLES => 0,
                    None => {
                        records.push((look.size, look.fill, look.flags, 0));
                        records.len() - 1
                    }
                };
                if let Some(r) = records.get_mut(index) {
                    r.3 += sp.text.encode_utf16().count() + end;
                }
                record_of_run.push(index);
            }
            t.u32(records.len() as u32);
            for (size, fill_id, style, letters) in &records {
                let mut flags = 0u8;
                if *style != base.flags {
                    flags |= 0x02;
                }
                if *size != base.size {
                    flags |= 0x04;
                }
                if *fill_id != base.fill {
                    flags |= 0x40;
                }
                t.u16((*letters).min(65535) as u16).u8(flags);
                if n >= 8 {
                    t.u8(0);
                }
                if flags & 0x02 != 0 {
                    t.u32(*style);
                    // The face it names has its font record, as the file
                    // above lists Arial's italic and bold faces.
                    let face = (base.font, *style & 0x3_ffff);
                    if !self.run_faces.contains(&face) {
                        self.run_faces.push(face);
                    }
                }
                if flags & 0x04 != 0 {
                    t.i32(*size);
                }
                if flags & 0x40 != 0 {
                    t.u32(*fill_id);
                    if v.tagged() {
                        t.zeros(48);
                    }
                }
            }
            // The letters, each description numbering its record times 2
            // in its third byte (4 bytes before 12, 8 from 12).
            let mut text = String::new();
            let mut record_of_letter: Vec<u8> = Vec::new();
            for (ri, sp) in runs.iter().enumerate() {
                text.push_str(&sp.text);
                let number = record_of_run.get(ri).copied().unwrap_or(0).min(127) as u8;
                record_of_letter
                    .extend(std::iter::repeat_n(number, sp.text.encode_utf16().count()));
            }
            // A letter is a UTF-16 unit: a letter beyond U+FFFF (an emoji,
            // a mathematical letter) is two, a surrogate pair.
            let chars = text.encode_utf16().count();
            if v.unicode() {
                // From version 12 a letter of U+0000 to U+00FF is one byte
                // (its code point) unless bit 0 of the first byte of its
                // 8-byte record marks it as a UTF-16 unit in two bytes.
                // Text all in UTF-16 with no letter marked made the
                // program that wrote the samples crash. Letters Windows-1252
                // holds above 0x7f but Latin-1 does not (curly quotes,
                // dashes, the euro) go out marked too (#2124).
                let mut descriptions = Buf::default();
                let mut bytes = Vec::new();
                let units = text.chars().flat_map(|c| {
                    let mut pair = [0u16; 2];
                    let n = c.encode_utf16(&mut pair).len();
                    (0..n).map(move |k| (c, pair[k]))
                });
                for (i, (c, unit)) in units.enumerate() {
                    let number = record_of_letter.get(i).copied().unwrap_or(0);
                    match text_byte(c) {
                        Some(b) => {
                            descriptions.u8(0).u8(0).u8(number << 1).zeros(5);
                            bytes.push(b);
                        }
                        None => {
                            descriptions.u8(1).u8(0).u8(number << 1).zeros(5);
                            bytes.extend_from_slice(&unit.to_le_bytes());
                        }
                    }
                }
                t.u32(chars as u32).bytes(&descriptions.done());
                t.u32(bytes.len() as u32).bytes(&bytes);
            } else {
                // Before 12: 4-byte descriptions (the saves of versions 7
                // to 11 number the letters so; zeros were written until
                // 2026-10-29) and one byte per letter in Windows-1252.
                t.u32(chars as u32);
                for number in &record_of_letter {
                    t.u8(0).u8(0).u8(number << 1).u8(0);
                }
                let known = self.font_charsets.get(&base.font).copied();
                let bytes = match old_text_bytes(&text, known) {
                    Some((bytes, cs)) => {
                        if let (None, Some(cs)) = (known, cs) {
                            self.font_charsets.insert(base.font, cs);
                        }
                        bytes
                    }
                    None => text
                        .chars()
                        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
                        .collect(),
                };
                t.bytes(&bytes);
            }
            t.u8(0); // no per-letter path data
        }
        t.done()
    }

    /// `txsm` of version 16 and later, as files store text: the frame
    /// flag set (artistic text) or 0 (paragraph text), layout 1700 in
    /// versions 16 to 18 and 1800 from 19 (#1698), one frame with the
    /// text's matrix, then a paragraph per line with the default style
    /// string (the first run's style and the alignment) and one record
    /// per run whose style string the letters select; text one byte per
    /// letter of U+0000 to U+00FF (its code point), other letters as
    /// marked UTF-16 units.
    fn txsm16(
        &mut self,
        spans: &[TextSpan],
        align: TextAlign,
        para: &tracedraw_core::ParagraphStyle,
        fill: &Fill,
        m: Affine,
        frame: Option<Size>,
    ) -> Vec<u8> {
        let v = self.v;
        let mut t = Buf::default();
        // Text from version 19 has the header of every text of the files
        // of versions 19, 22 to 27 that the program's recent releases save
        // (artistic and paragraph text alike): 1 where the files of its
        // 2019 release (versions 16 to 21) and TraceDraw until 0.39 have
        // -1, 14 from version 22, layout 1800, then 4 zero bytes after the
        // paragraphs from 22. Paragraph text starts with 0, artistic text
        // with 1 (-1 before 19). TraceDraw wrote paragraph text with
        // artistic text's 1700 header, which no paragraph text of any
        // file has, and the program that reads the files hung on opening
        // it; its user reports one-line text hanging too (#1698).
        let recent = v.0 >= 19;
        let none = if recent { 1 } else { u32::MAX };
        // Paragraph text starts with 0: its frames hold their size and
        // its paragraphs no flag byte.
        t.u32(if frame.is_some() { 0 } else { none })
            .u32(none)
            .u32(0)
            .u32(none)
            .u32(8)
            // 12 in version 16, 13 from 17, 14 from 22; the layout is 1700
            // in 16 to 18, as files saved for those versions have them (a
            // version 16 file with 13 and 1600 was refused as holding an
            // invalid object).
            .u32(match v.0 {
                22.. => 14,
                17.. => 13,
                _ => 12,
            })
            .u32(0)
            .u32(3)
            .u32(0)
            .u16(if recent { 1800 } else { 1700 })
            .zeros(3);
        // One frame, numbered as the text object (its `spnd`), the text's
        // matrix, not on a path, 8 unknown. A frame number other than the
        // object's own makes the program that opens the file hang.
        t.u32(1).u32(self.next_spnd);
        let c = m.as_coeffs();
        for x in [
            c[0],
            c[2],
            c[4] * UNITS_PER_MM,
            c[1],
            c[3],
            c[5] * UNITS_PER_MM,
        ] {
            t.f64(if x.is_finite() { x } else { 0.0 });
        }
        t.u32(0).zeros(8);
        if let Some(f) = frame {
            // The frame as files of versions 19, 22 and 27 hold it: 0,
            // its height going down from its top, 0, its width, then its
            // settings (the columns) as a style string.
            t.i32(0)
                .i32(-units(f.height))
                .i32(0)
                .i32(units(f.width))
                .bytes(&style_string(v, &frame_json(f, para)));
        }
        let paragraphs = Self::paragraphs(spans);
        t.u32(paragraphs.len() as u32);
        let formats = tracedraw_core::paragraphs::paragraph_formats_of(spans, align, para);
        let styles = tracedraw_core::paragraphs::paragraph_styles(spans, align, para);
        for (pi, runs) in paragraphs.iter().enumerate() {
            let format = formats.get(pi);
            let align = format.map_or(align, |f| f.align);
            for sp in runs {
                let id = self.font_id(&sp.font_family);
                // The face bits and the single underline bit, which files
                // set in the records of underlined faces (#1455).
                let face = (id, style_flags(sp) & (0x3_ffff | fonts::UNDERLINE_FLAG));
                if !self.run_faces.contains(&face) {
                    self.run_faces.push(face);
                }
            }
            let first = runs.first().or(spans.first());
            let measured: &[TextSpan] = if runs.is_empty() {
                first.map(std::slice::from_ref).unwrap_or(&[])
            } else {
                runs
            };
            let leading = paragraph_line_step(
                styles.get(pi).map_or(para, |(_, s)| s),
                measured,
                self.faces,
            );
            // The paragraph's default style is complete, as files hold it:
            // a style that leaves out the spacings makes the program that
            // opens the file hang.
            // The colour is the first run's own when it has one: a
            // paragraph of one run keeps its colour only here (#1057).
            let first_fill = first.and_then(|sp| sp.fill.as_ref()).unwrap_or(fill);
            let tabs = format.map_or(&[][..], |f| f.tabs.as_slice());
            let default = full_text_style(
                v,
                first,
                Some(first_fill),
                align,
                leading,
                tabs,
                &self.tech,
                frame.is_some(),
                format.map_or((para.char_spacing_pct, para.word_spacing_pct), |f| {
                    (f.char_spacing_pct, f.word_spacing_pct)
                }),
            );
            t.u32(style_for(align)).zeros(1);
            if frame.is_none() {
                t.u8(0);
            }
            t.bytes(&style_string(v, &default));
            // The records, a table of the paragraph's looks as the files
            // of the program that reads them hold it: first the plain
            // record, for the letters in the paragraph's own style, with
            // an empty style and counting the paragraph's end too, then
            // one record per other look (colour, font, size), each with
            // its complete style marked as applying, counting the letters
            // that wear it. Every letter names its record. A record is
            // its letter count, which of the style's members apply,
            // flags, a locale, then its style. Records of no letters make
            // the program that opens the file hang.
            let looks = Self::run_looks(v, runs, first, fill, &self.tech);
            t.u32(looks.records.len() as u32);
            for (n, json) in &looks.records {
                let (members, flags) = if json.is_some() {
                    STYLED_RUN
                } else {
                    PLAIN_RUN
                };
                t.u16((*n).min(usize::from(u16::MAX)) as u16)
                    .u16(members)
                    .u16(flags)
                    .bytes(&locale_bytes())
                    .bytes(&style_string(
                        v,
                        json.as_deref().unwrap_or(r#"{"character":{}}"#),
                    ));
            }
            let mut text = String::new();
            let mut index = Vec::new();
            for (sp, k) in runs.iter().zip(&looks.record_of_run) {
                text.push_str(&sp.text);
                let kern = crate::text::range_kern_raw(sp.tracking_pct / 100.0 / crate::parse::SPACE_EM);
                index.extend(std::iter::repeat_n(
                    (*k, kern),
                    sp.text.encode_utf16().count(),
                ));
            }
            t.u32(index.len() as u32);
            // The letters are one byte each from version 16 (files saved
            // for 16 hold them so, while their style strings are UTF-16;
            // UTF-16 letters in a version 16 file are read as half the
            // text by the program that opens it), the letter's code point
            // for U+0000 to U+00FF, except a letter beyond them (Cyrillic,
            // Greek, most of Central European, and the curly quotes,
            // dashes and euro Windows-1252 puts in 0x80 to 0x9f, #2124):
            // bit 0 of its record's flags marks it as a UTF-16 unit of two
            // bytes, as from version 12 (#368). A letter beyond the 16-bit
            // range is two letters, a surrogate pair of marked units; it
            // went out as "?" (an emoji, a mathematical letter).
            let mut bytes = Vec::new();
            let units = text.chars().flat_map(|c| {
                let mut pair = [0u16; 2];
                let n = c.encode_utf16(&mut pair).len();
                (0..n).map(move |k| (c, pair[k]))
            });
            for ((c, unit), (k, kern)) in units.zip(&index) {
                let one = if v.0 >= 16 { text_byte(c) } else { None };
                let wide = one.is_none();
                // The letter's range kerning (#5578): its low 16 bits
                // over the wide flag, its sign in bit 0 of the record's
                // number byte.
                t.u16(u16::from(wide && v.0 >= 16) | (*kern as u16 & 0xfffe))
                    .u8(k.saturating_mul(2) | ((*kern >> 16) & 1) as u8)
                    .zeros(5);
                match one {
                    Some(b) => bytes.push(b),
                    None => bytes.extend_from_slice(&unit.to_le_bytes()),
                }
            }
            t.u32(bytes.len() as u32).bytes(&bytes).u8(0);
        }
        if v.0 >= 22 {
            t.u32(0);
        }
        t.done()
    }
}

mod fonts;
pub use fonts::{embedded_size, left_out, FontFace, LeftOut};

#[cfg(test)]
mod tests;
