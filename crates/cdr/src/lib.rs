//! tracedraw-cdr: a clean-room reader for `.cdr` files.
//!
//! What we know about the format comes from public reverse-engineering notes
//! and from observing real files, never from any vendor's code.
//!
//! Two containers exist:
//! - **RIFF** (CDR versions 7 through version 13, and the inner stream of newer files):
//!   `RIFF <size> CDR<v>` followed by nested `LIST` chunks.
//! - **ZIP** (version 14 and later): a ZIP archive whose `content/riffData.cdr`
//!   holds the RIFF stream; large payloads live in `content/data/*.dat`
//!   and are referenced from the stream.
//!
//! The reader has three layers:
//! 1. [`container`]: detect the container, hand back the RIFF bytes.
//! 2. [`riff`]: walk the chunk tree without interpreting it.
//! 3. [`parse`]: turn chunks into a [`tracedraw_core::Document`] (best effort).
//!
//! The first two, with the embedded font and compound file readers, live
//! in the `tracedraw-cdr-format` crate, which knows no document model;
//! they are re-exported here under their old paths.
//!
//! Anything we do not understand is skipped with a logged warning, never a
//! failure: opening a file must always yield a document.
#![forbid(unsafe_code)]

pub mod artistic;
mod bitmap_effects;
mod blend_record;
pub mod check;
pub mod cmx;
pub mod container;
mod dimensions;
mod drawing_scale;
mod kept_blends;
mod kept_data;
mod kept_document;
mod kept_effects;
mod object_data;
pub mod parse;
mod shadow_image;
pub mod spot;
mod text;
pub mod wl;
pub mod write;

use std::borrow::Cow;
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use zip::ZipArchive;

pub use container::{Container, Version};
pub use parse::{parse_document, parse_document_with, ParseReport};
pub use tracedraw_cdr_format::raw::{self, RawTable};
pub use tracedraw_cdr_format::{eot, loda, ole, riff, Error, Result};

/// Files list a radial or square gradient's colours from its edge to its
/// centre (a sun drawn red in the middle stores yellow first); ours run
/// from the centre out. The same mirror turns either order into the
/// other.
pub(crate) fn mirror_centred_stops(f: &mut tracedraw_core::Fountain) {
    use tracedraw_core::FountainKind;
    if matches!(f.kind, FountainKind::Radial | FountainKind::Square) {
        for s in &mut f.stops {
            s.pos = 1.0 - s.pos;
        }
        f.stops.reverse();
    }
}

/// Files measure a fountain fill's angle from its object's own x axis:
/// the fill turns with the object (#1257); ours is an angle on the page.
/// Turn `f` by `sign` times the angle the object's matrix `t` turns its x
/// axis by (1 reading, -1 writing). The matrix's stretch and skew leave
/// the angle as it is. From version 16 (`mirrors`) a mirror (a matrix
/// turning the y axis the other way round from the x axis) turns the
/// fill the other way: a fill running up an object flipped upside down
/// runs down the page, as the program that saved the version 22 file of
/// #6055 draws it; saved again with the angle on the page it ran the
/// other way there. In the version 13 file of #1257 a mirror leaves the
/// angle as it is (only where the x axis goes counts). A matrix that
/// neither turns nor mirrors changes nothing.
pub(crate) fn turn_fountain(
    f: &mut tracedraw_core::Fountain,
    t: tracedraw_core::Affine,
    sign: f64,
    mirrors: bool,
) {
    let [a, b, c, d, ..] = t.as_coeffs();
    let mirrored = mirrors && a * d - b * c < 0.0;
    let unturned = a > 0.0 && b.abs() <= 1e-12 * a && !mirrored;
    if !(a.is_finite() && b.is_finite()) || unturned || a.hypot(b) < 1e-12 {
        return;
    }
    let turn = b.atan2(a).to_degrees();
    // Reading, the page's angle is turn - own; writing, own is turn - page.
    let turned = if mirrored {
        turn - f.angle
    } else {
        f.angle + sign * turn
    };
    if !turned.is_finite() {
        return;
    }
    // Kept within (-180, 180].
    let mut angle = turned.rem_euclid(360.0);
    if angle > 180.0 {
        angle -= 360.0;
    }
    f.angle = angle;
}

/// Files give a calligraphic nib's angle as the way its narrow side
/// (`width * stretch`) points: at 0 degrees a stretched nib draws
/// horizontal lines at the full width and vertical ones thin (#5427).
/// TraceDraw's `nib_angle` is the way its full width points, a quarter
/// turn on. Kept within (-90, 90], as a nib is the same turned half way.
pub(crate) fn nib_angle_from_file(file_deg: f64) -> f64 {
    half_turn_angle(file_deg + 90.0)
}

/// The inverse of [`nib_angle_from_file`], for writing.
pub(crate) fn nib_angle_to_file(nib_deg: f64) -> f64 {
    half_turn_angle(nib_deg - 90.0)
}

/// [`nib_angle_from_file`] for a nib of `stretch` (0 to 1): a round one
/// keeps the angle the file gives it, as files of round pens hold 0.
pub(crate) fn nib_angle_read(file_deg: f64, stretch: f64) -> f64 {
    if stretch >= 0.999 {
        file_deg
    } else {
        nib_angle_from_file(file_deg)
    }
}

/// [`nib_angle_to_file`] for a nib of `stretch`, round ones as they are.
pub(crate) fn nib_angle_write(nib_deg: f64, stretch: f64) -> f64 {
    if stretch >= 0.999 {
        nib_deg
    } else {
        nib_angle_to_file(nib_deg)
    }
}

fn half_turn_angle(deg: f64) -> f64 {
    if !deg.is_finite() {
        return 0.0;
    }
    let mut a = deg.rem_euclid(180.0);
    if a > 90.0 {
        a -= 180.0;
    }
    a
}

/// A calligraphic nib (full `width` along `angle_deg`, `width * stretch`
/// across it) put through the linear part of `m`: the width, stretch and
/// angle of the ellipse that comes out.
fn nib_through(width: f64, stretch: f64, angle_deg: f64, m: [f64; 4]) -> (f64, f64, f64) {
    let (a, b) = (width / 2.0, width / 2.0 * stretch);
    let (s, c) = angle_deg.to_radians().sin_cos();
    // E = R(angle) diag(a, b); N = m E (m = [m0 m2; m1 m3]).
    let e = [c * a, s * a, -s * b, c * b];
    let n = [
        m[0] * e[0] + m[2] * e[1],
        m[1] * e[0] + m[3] * e[1],
        m[0] * e[2] + m[2] * e[3],
        m[1] * e[2] + m[3] * e[3],
    ];
    // N Nᵀ: its eigenvalues are the squared half axes.
    let sxx = n[0] * n[0] + n[2] * n[2];
    let syy = n[1] * n[1] + n[3] * n[3];
    let sxy = n[0] * n[1] + n[2] * n[3];
    let mean = (sxx + syy) / 2.0;
    let r = (((sxx - syy) / 2.0).powi(2) + sxy * sxy).sqrt();
    let big = (mean + r).max(0.0).sqrt();
    let small = (mean - r).max(0.0).sqrt();
    let angle = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    if !(big.is_finite() && big > 1e-12) {
        return (width, stretch, angle_deg);
    }
    (
        2.0 * big,
        (small / big).clamp(0.01, 1.0),
        half_turn_angle(angle.to_degrees()),
    )
}

/// A calligraphic outline that scales with its object: files draw the
/// nib through the object's matrix, stretch and all (#5427: a 0.6 mm nib
/// at 35 % on a line stretched 24.8 times along its length is a 0.6 mm
/// thick line with flat ends, not one with ends 5 mm long), while
/// TraceDraw scales the nib by the matrix's mean scale only. Read: the
/// nib as the matrix makes it, over that mean scale.
pub(crate) fn nib_on_page(s: &mut tracedraw_core::Stroke, t: tracedraw_core::Affine) {
    let [a, b, c, d, ..] = t.as_coeffs();
    let k = (a * d - b * c).abs().sqrt();
    if !s.scale_with_object || s.stretch >= 0.999 || !(k.is_finite() && k > 1e-9) {
        return;
    }
    let (w, st, ang) = nib_through(s.width, s.stretch, s.nib_angle, [a, b, c, d]);
    s.width = w / k;
    // A nib the matrix makes round, but for the stretch kept in whole
    // percents, is a round pen (#5502: squares stretched to 46 % wide
    // keep a 46 % nib turned across, 2.5 mm round on the page; drawn
    // as a 99.4 % nib, their mitred and bevelled corners came out round).
    if st >= 1.0 - 0.005 / s.stretch - 1e-9 {
        s.stretch = 1.0;
        s.nib_angle = 0.0;
        return;
    }
    s.stretch = st;
    s.nib_angle = ang;
}

/// The inverse of [`nib_on_page`], for writing: the nib that the
/// object's matrix turns into the one TraceDraw draws.
pub(crate) fn nib_in_object(s: &mut tracedraw_core::Stroke, t: tracedraw_core::Affine) {
    let [a, b, c, d, ..] = t.as_coeffs();
    let det = a * d - b * c;
    let k = det.abs().sqrt();
    if !s.scale_with_object || s.stretch >= 0.999 || !(k.is_finite() && k > 1e-9) {
        return;
    }
    let inv = [d / det, -b / det, -c / det, a / det];
    let (w, st, ang) = nib_through(s.width * k, s.stretch, s.nib_angle, inv);
    s.width = w;
    s.stretch = st;
    s.nib_angle = ang;
}

/// Read a `.cdr` file into a document. The report lists what was skipped.
pub fn open(path: impl AsRef<Path>) -> Result<(tracedraw_core::Document, ParseReport)> {
    open_with_storage(path.as_ref(), false, None)
}

/// A native file open with optional storage for large external streams.
pub fn open_with_storage(
    path: &Path,
    damaged: bool,
    store: Option<container::StoreStream>,
) -> Result<(tracedraw_core::Document, ParseReport)> {
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled");
    let read = || {
        open_reader_with_storage(
            BufReader::new(std::fs::File::open(path)?),
            title,
            || Ok(()),
            store,
        )
    };
    if damaged {
        open_accepting_damage(read)
    } else {
        read()
    }
}

// Optional ZIP members may be missing or unreadable as drawing data.
// Keep underlying file errors separate so a failed drive read cannot
// silently turn into a document with a missing stream or metadata.
struct ArchiveSource<R> {
    inner: R,
    error: Option<io::Error>,
}

fn record_io_error(slot: &mut Option<io::Error>, error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::Interrupted || slot.is_some() {
        return error;
    }
    let reported = io::Error::new(error.kind(), error.to_string());
    *slot = Some(error);
    reported
}

impl<R: Read> Read for ArchiveSource<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner
            .read(buf)
            .map_err(|e| record_io_error(&mut self.error, e))
    }
}

impl<R: Seek> Seek for ArchiveSource<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner
            .seek(pos)
            .map_err(|e| record_io_error(&mut self.error, e))
    }
}

/// Read a drawing from a seekable source. A CDR ZIP is opened directly on
/// the source, without buffering the entire compressed archive. `building`
/// runs after the drawing streams are read, before interpreting the drawing.
pub fn open_reader<R: Read + Seek>(
    source: R,
    title: &str,
    building: impl FnOnce() -> io::Result<()>,
) -> Result<(tracedraw_core::Document, ParseReport)> {
    open_reader_with_storage(source, title, building, None)
}

/// The seekable reader with an OS-specific scratch stream provider.
pub fn open_reader_with_storage<R: Read + Seek>(
    mut source: R,
    title: &str,
    building: impl FnOnce() -> io::Result<()>,
    store: Option<container::StoreStream>,
) -> Result<(tracedraw_core::Document, ParseReport)> {
    let mut bytes = Vec::new();
    source.by_ref().take(4).read_to_end(&mut bytes)?;
    if bytes == b"PK\x03\x04" {
        match source.rewind() {
            Ok(()) => {
                let mut source = ArchiveSource {
                    inner: source,
                    error: None,
                };
                let free = parse::FREE_RAM.load(std::sync::atomic::Ordering::Relaxed);
                let read = open_zip_keeping(&mut source, title, free, building, store);
                if let Some(error) = source.error {
                    return Err(error.into());
                }
                return read.map(|(doc, report, _)| (doc, report));
            }
            // A pipe has already supplied the prefix. Read its remainder
            // sequentially, as native file opening did before ZIP seeking.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotSeekable | io::ErrorKind::Unsupported
                ) => {}
            Err(e) => return Err(e.into()),
        }
    }
    source.read_to_end(&mut bytes)?;
    building()?;
    open_buffer_keeping(bytes.into(), title).map(|(doc, report, _)| (doc, report))
}

/// Same as [`open`], from memory. CMX exchange files (RIFF form `CMX1`)
/// are read as well, by [`cmx::open_bytes`].
pub fn open_bytes(bytes: &[u8], title: &str) -> Result<(tracedraw_core::Document, ParseReport)> {
    open_bytes_keeping(bytes, title).map(|(doc, report, _)| (doc, report))
}

/// The small picture of the first page (or of the drawing) a `.cdr` file
/// carries: width, height and straight RGBA pixels. The package's
/// `previews/` or `metadata/thumbnails/` member, or the `DISP` picture at
/// the top of a RIFF file. The drawing itself is not read, so this
/// answers at once for a file of any size; `None` when the file carries
/// no picture or it does not read.
pub fn carried_preview(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let container = container::detect(bytes).ok()?;
    let p = container::page_preview(bytes, &container).or_else(|| top_level_disp(bytes))?;
    let (w, h) = (p.width, p.height);
    (w > 0 && h > 0 && w <= 4096 && h <= 4096 && p.rgba.len() == (w as usize) * (h as usize) * 4)
        .then_some((w, h, p.rgba))
}

/// The `DISP` chunk among the first chunks of a RIFF file, decoded.
fn top_level_disp(bytes: &[u8]) -> Option<spot::Preview> {
    if !bytes.starts_with(b"RIFF") {
        return None;
    }
    let mut at = 12usize;
    // It stands right after the version; a few chunks are looked at.
    for _ in 0..16 {
        let head = bytes.get(at..at.checked_add(8)?)?;
        let size = u32::from_le_bytes(head[4..8].try_into().ok()?) as usize;
        let data = bytes.get(at + 8..(at + 8).checked_add(size)?)?;
        if &head[..4] == b"DISP" {
            return spot::Preview::from_disp(data);
        }
        at = (at + 8).checked_add(size)?.checked_add(size & 1)?;
    }
    None
}

/// [`open_bytes`] for a file refused as damaged ([`Error::Damaged`]),
/// opened anyway at the user's word (#4332): the damaged streams give
/// what could be read, the report's warnings name them and the objects
/// that could not be read from them are counted as skipped.
pub fn open_bytes_damaged(
    bytes: &[u8],
    title: &str,
) -> Result<(tracedraw_core::Document, ParseReport)> {
    open_accepting_damage(|| open_bytes(bytes, title))
}

/// [`open`] for a file the user asks to read despite damaged streams.
pub fn open_damaged(path: impl AsRef<Path>) -> Result<(tracedraw_core::Document, ParseReport)> {
    open_accepting_damage(|| open(path))
}

fn open_accepting_damage(
    read: impl FnOnce() -> Result<(tracedraw_core::Document, ParseReport)>,
) -> Result<(tracedraw_core::Document, ParseReport)> {
    let (read, damaged) = container::accept_damaged(read);
    let (doc, mut report) = read?;
    for d in damaged {
        report
            .warnings
            .push(format!("damaged stream read as far as it goes: {d}"));
    }
    Ok((doc, report))
}

/// Tell the reader how much RAM is free, so it can sample large pictures
/// and raise the inflate ceiling before it starts. Call this before
/// [`open_bytes`]. `free` of 0 means unknown (a 2 GiB desktop is assumed).
pub fn set_open_ram(free: u64) {
    parse::set_free_ram(free);
    let cap = if free >= 1 << 30 {
        (free / 4 * 3).clamp(1 << 30, 6 << 30)
    } else {
        1 << 30
    };
    riff::set_inflate_total_cap(cap);
}

/// The CMYK profile (ICC bytes) CMYK pictures show through when the file
/// carries none; `None`: the built-in press model (#5450). Call this
/// before [`open_bytes`].
pub fn set_fallback_cmyk_profile(data: Option<Vec<u8>>) {
    parse::set_fallback_cmyk_profile(data);
}

/// The rendering intent and black point compensation CMYK pictures are
/// read with, as Colour Management shows CMYK colours (#5450). Call this
/// before [`open_bytes`].
pub fn set_cmyk_picture_intent(intent: tracedraw_core::icc::Intent, black_point: bool) {
    parse::set_cmyk_picture_intent(intent, black_point);
}

/// [`open_bytes`] that also hands back the records the reader left
/// uninterpreted (the chunks and `loda` arguments it does not read),
/// keyed by object, as bytes shared with the file's streams. Empty for
/// CMX and `WL` files. The writer does not use it yet; it is what a
/// later save will put back untouched.
pub fn open_bytes_keeping(
    bytes: &[u8],
    title: &str,
) -> Result<(tracedraw_core::Document, ParseReport, RawTable)> {
    open_buffer_keeping(Cow::Borrowed(bytes), title)
}

fn open_buffer_keeping(
    bytes: Cow<'_, [u8]>,
    title: &str,
) -> Result<(tracedraw_core::Document, ParseReport, RawTable)> {
    if cmx::is_cmx(&bytes) {
        return cmx::open_bytes(&bytes, title).map(|(d, r)| (d, r, RawTable::default()));
    }
    if wl::is_wl(&bytes) {
        return wl::open_bytes(&bytes, title).map(|(d, r)| (d, r, RawTable::default()));
    }
    if bytes.starts_with(b"PK\x03\x04") {
        let free = parse::FREE_RAM.load(std::sync::atomic::Ordering::Relaxed);
        return open_zip_keeping(Cursor::new(bytes), title, free, || Ok(()), None);
    }
    let container = container::detect(&bytes)?;
    finish_open::<Cursor<&[u8]>>(
        bytes.into_owned(),
        Vec::new(),
        container.version,
        title,
        None,
    )
}

fn open_zip_keeping<R: Read + Seek>(
    source: R,
    title: &str,
    free: u64,
    building: impl FnOnce() -> io::Result<()>,
    store: Option<container::StoreStream>,
) -> Result<(tracedraw_core::Document, ParseReport, RawTable)> {
    let mut archive = ZipArchive::new(source)?;
    let package = container::detect_zip(&mut archive)?;
    let container::ContainerKind::Zip {
        riff_member,
        data_files,
    } = package.kind
    else {
        return Err(Error::NotCdr);
    };
    let plan = container::StreamPlan::new(
        &mut archive,
        &riff_member,
        &data_files,
        free,
        store.is_some(),
    )?;
    let riff = container::zip_riff_stream(&mut archive, &riff_member)?;
    let externals = plan.read(&mut archive, &data_files, free, store)?;
    building()?;
    finish_open(riff, externals, package.version, title, Some(&mut archive))
}

fn finish_open<R: Read + Seek>(
    riff: Vec<u8>,
    externals: Vec<riff::Bytes>,
    version: Version,
    title: &str,
    mut archive: Option<&mut ZipArchive<R>>,
) -> Result<(tracedraw_core::Document, ParseReport, RawTable)> {
    let riff = Arc::new(riff);
    // Spot colours of libraries the style strings name in full (#5893).
    let mut named_spots = Default::default();
    if version.0 >= 16 {
        spot::named_library_colours(&riff, &mut named_spots);
        for stream in &externals {
            spot::named_library_colours(stream, &mut named_spots);
        }
    }
    let root = riff::parse_with_buffers(&riff, externals, version.0)?;
    let cmyk_profile = archive.as_deref_mut().and_then(container::zip_cmyk_profile);
    let mut member = |name, limit| {
        archive
            .as_deref_mut()
            .and_then(|zip| container::zip_own_member(zip, name, limit))
    };
    // Blends TraceDraw saved as groups open live again (#986).
    let kept = member(kept_blends::MEMBER, kept_blends::MAX_MEMBER)
        .map(|b| kept_blends::decode(&b))
        .unwrap_or_default();
    // Objects TraceDraw saved as what their effects and shadows draw open
    // live again too (#1031).
    let kept_effects = member(kept_effects::MEMBER, kept_effects::MAX_MEMBER)
        .map(|b| kept_effects::decode(&b))
        .unwrap_or_default();
    // Object data, a clone's link to its master among it (#2879).
    let kept_data = member(kept_data::MEMBER, kept_data::MAX_MEMBER)
        .map(|b| kept_data::decode(&b))
        .unwrap_or_default();
    let mut doc_report = parse::parse_document_kept_data(
        &root,
        &riff,
        version,
        cmyk_profile.as_ref().map(|p| p.data.as_slice()),
        (&kept, &kept_effects),
        &kept_data,
        archive
            .as_deref_mut()
            .is_some_and(container::zip_previews_show_spreads),
    );
    doc_report.0.title = title.to_string();
    let named_inks = spot::name_library_inks(&mut doc_report.0, &named_spots);
    if !named_inks.is_empty() {
        let left = doc_report.0.inks.len() - named_inks.len();
        doc_report
            .1
            .warnings
            .retain(|w| !w.ends_with("the file names them by number only"));
        if left > 0 {
            doc_report.1.warn(format!(
                "{left} spot colour(s) from colour libraries: the file names them by number only"
            ));
        }
    }
    let palette = archive
        .as_deref_mut()
        .map(container::zip_document_palette)
        .unwrap_or_default();
    // The spot inks the drawing's colours name take the process colour
    // the document palette gives them (#6737).
    spot::inks_from_palette(&mut doc_report.0, &palette);
    doc_report.0.palette = palette
        .into_iter()
        .map(|(name, c)| spot::palette_ink(&mut doc_report.0, &name, c))
        .collect();
    // Spot library colours take what the file's page preview shows; a
    // version 3 file's thumbnail (`imhd`, a `.bmp` of the drawing) serves
    // the same way.
    if !doc_report.0.inks.is_empty() && named_inks.len() < doc_report.0.inks.len() {
        let thumbnail = || {
            let mut found = None;
            root.root.walk(&mut |c, _| {
                if c.is(b"imhd") && found.is_none() {
                    found = Some(c.clone());
                }
            });
            let c = found?;
            let mut p = spot::Preview::decode(root.data(&riff, &c))?;
            p.covers_drawing = true;
            Some(p)
        };
        // RIFF files from version 4 to 13 carry a `DISP` picture of the
        // drawing fitted into a square.
        let disp = || {
            let mut found = None;
            root.root.walk(&mut |c, _| {
                if c.is(b"DISP") && found.is_none() {
                    found = Some(c.clone());
                }
            });
            spot::Preview::from_disp(root.data(&riff, &found?))
        };
        let preview = if version.0 < 4 {
            thumbnail()
        } else {
            archive
                .as_deref_mut()
                .and_then(container::zip_page_preview)
                .or_else(disp)
        };
        if let Some(preview) = preview {
            let n = spot::colours_from_preview_except(&mut doc_report.0, &preview, &named_inks);
            if n > 0 {
                doc_report.1.warn(format!(
                    "{n} spot colour(s) take their look from the file's preview"
                ));
            }
        }
    }
    // The palette, inks and styles TraceDraw keeps in a member of its
    // own, where the file gives none (after the spot inks the file
    // names take their look from its preview).
    if let Some(k) = archive
        .as_deref_mut()
        .and_then(|zip| {
            container::zip_own_member(zip, kept_document::MEMBER, kept_document::MAX_MEMBER)
        })
        .and_then(|b| kept_document::decode(&b))
    {
        kept_document::restore(&mut doc_report.0, k);
    }
    let (fonts, notes) = archive
        .as_deref_mut()
        .map(container::zip_embedded_fonts)
        .unwrap_or_default();
    doc_report.0.fonts = fonts;
    doc_report.0.cmyk_profile = cmyk_profile;
    // An RGB document stays one (#3425).
    if let Some(mode) = archive
        .as_deref_mut()
        .and_then(container::zip_primary_color_mode)
    {
        doc_report.0.metadata.primary_color_mode = mode;
    }
    // Author, subject, keywords, copyright, notes and rating (#3411).
    if let Some(info) = archive.and_then(container::zip_document_info) {
        let md = &mut doc_report.0.metadata;
        for (field, value) in [
            (&mut md.author, info.author),
            (&mut md.subject, info.subject),
            (&mut md.keywords, info.keywords),
            (&mut md.copyright, info.copyright),
            (&mut md.notes, info.notes),
        ] {
            if !value.is_empty() {
                *field = value;
            }
        }
        if info.rating > 0 {
            md.rating = info.rating;
        }
    }
    for n in notes {
        doc_report.1.warn(n);
    }
    // What the reader left, by object: the records a later save can put
    // back. The version the report settled on reads the argument tables.
    let version = doc_report.1.version.unwrap_or(version).0;
    let kept = raw::collect(&root, riff, version, &parse::known());
    doc_report.1.unknown = kept.summary();
    Ok((doc_report.0, doc_report.1, kept))
}

#[cfg(test)]
mod open_reader_tests {
    use super::*;
    use std::io::Write;

    fn package() -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [
            ("content/riffData.cdr", &b"RIFF\x04\0\0\0CDRN"[..]),
            ("color/color.xml", &b"<ColorModel>Rgb</ColorModel>"[..]),
            (
                "META-INF/metadata.xml",
                &b"<dc:creator>Fixture</dc:creator>"[..],
            ),
            ("content/dataFileList.dat", &b"Used.dat\n"[..]),
            ("content/data/Used.dat", &b"a data stream"[..]),
        ] {
            writer.start_file(name, options).expect("member");
            writer.write_all(bytes).expect("member bytes");
        }
        writer
            .start_file("unreferenced.dat", options)
            .expect("member");
        writer.write_all(&vec![0; 2 << 20]).expect("unused data");
        writer.finish().expect("package").into_inner()
    }

    struct ReadBudget {
        inner: Cursor<Vec<u8>>,
        left: usize,
    }

    impl Read for ReadBudget {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let max = self.left.min(buf.len());
            if max == 0 && !buf.is_empty() {
                return Err(io::Error::other("read budget exceeded"));
            }
            let count = self.inner.read(&mut buf[..max])?;
            self.left -= count;
            Ok(count)
        }
    }

    impl Seek for ReadBudget {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    struct TestSource {
        bytes: Cursor<Vec<u8>>,
        fail_read_at: Option<u64>,
        seekable: bool,
    }

    impl Read for TestSource {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if Some(self.bytes.position()) == self.fail_read_at {
                return Err(io::Error::other("source read failed"));
            }
            self.bytes.read(buf)
        }
    }

    impl Seek for TestSource {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            if !self.seekable {
                return Err(io::ErrorKind::NotSeekable.into());
            }
            self.bytes.seek(pos)
        }
    }

    #[test]
    fn optional_members_do_not_hide_file_read_errors() {
        let bytes = package();
        for payload in [
            &b"a data stream"[..],
            &b"<dc:creator>Fixture</dc:creator>"[..],
        ] {
            let offset = bytes
                .windows(payload.len())
                .position(|b| b == payload)
                .unwrap();
            let source = TestSource {
                bytes: Cursor::new(bytes.clone()),
                fail_read_at: Some(offset as u64),
                seekable: true,
            };
            assert!(matches!(open_reader(source, "disk error", || Ok(())),
                Err(Error::Io(e)) if e.to_string() == "source read failed"));
        }
    }

    #[test]
    fn a_sequential_source_keeps_the_prefix_for_riff_and_zip_drawings() {
        for bytes in [package(), b"RIFF\x04\0\0\0CDRN".to_vec()] {
            let source = TestSource {
                bytes: Cursor::new(bytes),
                fail_read_at: None,
                seekable: false,
            };
            let (_, report) = open_reader(source, "pipe", || Ok(())).expect("sequential open");
            assert_eq!(report.version, Some(Version(22)));
        }
    }

    #[test]
    fn a_seekable_cdr_reads_metadata_without_reading_the_whole_archive() {
        let mut building = false;
        let source = ReadBudget {
            inner: Cursor::new(package()),
            left: 256 << 10,
        };
        let (doc, report) = open_reader(source, "seekable", || {
            building = true;
            Ok(())
        })
        .expect("open on a reader with less reading budget than the package size");
        assert!(building);
        assert_eq!(doc.title, "seekable");
        assert_eq!(doc.metadata.author, "Fixture");
        assert_eq!(
            doc.metadata.primary_color_mode,
            tracedraw_core::document::PrimaryColorMode::Rgb
        );
        assert_eq!(report.version, Some(Version(22)));
    }

    #[test]
    fn a_seekable_cdr_checks_the_total_before_building_the_document() {
        let source = Cursor::new(package());
        let mut building = false;
        let result = open_zip_keeping(
            source,
            "over budget",
            16,
            || {
                building = true;
                Ok(())
            },
            None,
        );
        assert!(matches!(
            result,
            Err(Error::NeedsMemory { need: 25, free: 16 })
        ));
        assert!(!building);
    }
}

#[cfg(test)]
mod nib_tests {
    use tracedraw_core::{Affine, Color, Stroke};

    #[test]
    fn a_files_nib_angle_names_its_narrow_side() {
        assert_eq!(super::nib_angle_from_file(0.0), 90.0);
        assert_eq!(super::nib_angle_from_file(-90.0), 0.0);
        assert_eq!(super::nib_angle_from_file(30.0), -60.0);
        for a in [-89.0, -45.0, 0.0, 12.5, 90.0] {
            let back = super::nib_angle_to_file(super::nib_angle_from_file(a));
            assert!((back - a).abs() < 1e-9 || (back - a).abs() > 179.9, "{a} {back}");
        }
    }

    /// The red lines of #5427: a 0.6 mm nib at 35 %, its narrow side
    /// across, on a line stretched 24.8 times along its length, mirrored.
    #[test]
    fn a_nib_that_scales_with_its_object_goes_through_the_whole_matrix() {
        let mut s = Stroke::new(Color::BLACK, 0.6);
        s.stretch = 0.35;
        s.nib_angle = super::nib_angle_from_file(0.0);
        s.scale_with_object = true;
        let t = Affine::new([-24.8234405402312, 0.0, 0.0, 1.0, 5.0, 7.0]);
        let file = s.clone();
        super::nib_on_page(&mut s, t);
        let k = 24.8234405402312f64.sqrt();
        // On the page: 0.21 x 24.8 = 5.2 mm along the line, 0.6 mm across.
        let (major, minor) = (s.width * k, s.width * k * s.stretch);
        assert!((major - 0.21 * 24.8234405402312).abs() < 1e-6, "{s:?}");
        assert!((minor - 0.6).abs() < 1e-6, "{s:?}");
        assert!(s.nib_angle.abs() < 1e-6, "{s:?}");
        // Written back, the file's nib again.
        super::nib_in_object(&mut s, t);
        assert!((s.width - file.width).abs() < 1e-9, "{s:?}");
        assert!((s.stretch - file.stretch).abs() < 1e-9, "{s:?}");
        assert!((s.nib_angle - file.nib_angle).abs() < 1e-6, "{s:?}");
        // A round pen, or one that keeps its size, is left as it is.
        let mut round = Stroke::new(Color::BLACK, 0.6);
        round.scale_with_object = true;
        super::nib_on_page(&mut round, t);
        assert_eq!(round.width, 0.6);
        let mut fixed = file.clone();
        fixed.scale_with_object = false;
        let kept = fixed.clone();
        super::nib_on_page(&mut fixed, t);
        assert_eq!(fixed, kept);
        assert_eq!(super::nib_angle_read(30.0, 1.0), 30.0);
        assert_eq!(super::nib_angle_write(30.0, 1.0), 30.0);
    }

    /// The squares of #5502: stretched to 46.29 % wide, each keeps a
    /// 5.4 mm nib at 46 % (whole percents), turned across, which the
    /// matrix makes a 2.5 mm round pen less 0.6 % of rounding. It is
    /// read as a round pen, so mitred and bevelled corners stay sharp.
    #[test]
    fn a_nib_the_matrix_makes_round_is_a_round_pen() {
        let mut s = Stroke::new(Color::BLACK, 5.4006);
        s.stretch = 0.46;
        s.nib_angle = super::nib_angle_read(-90.0, 0.46);
        s.scale_with_object = true;
        let t = Affine::new([0.4629082270103847, 0.0, 0.0, 1.0, 30.0, 279.0]);
        super::nib_on_page(&mut s, t);
        assert_eq!(s.stretch, 1.0, "{s:?}");
        assert_eq!(s.nib_angle, 0.0, "{s:?}");
        let k = 0.4629082270103847f64.sqrt();
        assert!((s.width * k - 2.5).abs() < 0.01, "{s:?}");
    }
}
