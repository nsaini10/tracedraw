//! The property bar's pieces: values in
//! white fields stacked two to a column with a small icon before each,
//! spin arrows, icon buttons that stay pressed, the object origin selector,
//! and the page, object, outline and zoom bars built from them.

use crate::ui::btn_icons::IconUi;
use crate::app::{App, Units};
use crate::i18n::tr;
use crate::theme::Tokens;
use crate::ui::tips::RichTip;
use egui::{epaint, Color32, Painter, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};
use tracedraw_core::{
    document::ShapeKind,
    geometry::{Affine, Point, Rect as GeoRect, Size},
    Command, CornerKind, Corners,
};

/// Height of the bar's content: two stacked rows of fields.
/// Two fields stacked: 19 px each, sharing their middle border.
pub const BAR_H: f32 = 37.0;
const ROW: f32 = 19.0;
/// A property bar button's side: 28 px at the medium button size, with
/// a [`Tokens::prop_icon`] icon.
pub(crate) fn btn() -> f32 {
    crate::theme::Tokens::prop_button()
}

/// The small pictures before fields and on the bar's buttons, drawn on a
/// 16 x 16 grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pic {
    Width,
    Height,
    PageWidth,
    PageHeight,
    Portrait,
    Landscape,
    AllPages,
    CurrentPage,
    /// Fit page to drawing: a page shrunk onto the object on it.
    FitPage,
    Nudge,
    /// Super nudge: the nudge arrows with a plus (#2608).
    SuperNudge,
    /// Micro nudge: the nudge arrows with a minus (#2608).
    MicroNudge,
    DupX,
    DupY,
    TreatFilled,
    Rotate,
    Lock(bool),
    MirrorH,
    MirrorV,
    Pen,
    ZoomIn,
    ZoomOut,
    ZoomSelected,
    ZoomAll,
    ZoomPage,
    ZoomWidth,
    ZoomHeight,
    Ellipse,
    Pie,
    Arc,
    ArcDirection,
    CornerRound,
    CornerScallop,
    CornerChamfer,
    /// Clear the rounding of a curve's corners: a sharp corner and a
    /// small cross.
    CornerClear,
    /// Relative corner scaling: a small corner, a larger one, an arrow.
    CornerScaling,
    ToFront,
    ToBack,
    ToCurves,
    // The Shape tool's buttons.
    AddNode,
    DeleteNode,
    JoinNodes,
    BreakCurve,
    ToLine,
    ToCurve,
    NodeCusp,
    NodeSmooth,
    NodeSymmetrical,
    ReverseDirection,
    ExtendToClose,
    ExtractSubpath,
    CloseCurve,
    /// The Pen's preview mode: a node, a dashed segment to a pointer.
    PenPreview,
    /// The Pen's automatic adding and deleting of nodes: a curve with a
    /// node, a plus and a minus.
    AutoAddDelete,
    StretchNodes,
    RotateNodes,
    AlignNodes,
    ReflectH,
    ReflectV,
    Elastic,
    SelectAllNodes,
    ReduceNodes,
    // The Star tool's kinds.
    Star,
    ComplexStar,
    // Arranging several objects: grouping, combining and shaping, drawn
    // as a square behind a circle.
    Group,
    Ungroup,
    UngroupAll,
    Combine,
    BreakApart,
    Weld,
    Trim,
    Intersect,
    Simplify,
    FrontMinusBack,
    BackMinusFront,
    Boundary,
    AlignDistribute,
    // Text: alignments, bullets, drop cap, the Text docker, editing, and
    // wrapping paragraph text around an object.
    TextLeft,
    /// Text in lines, and text in columns (vertical text).
    TextHorizontal,
    TextVertical,
    TextCenter,
    TextRight,
    TextJustify,
    /// No alignment: lines crossed by a red X.
    TextNone,
    /// Forced justification: every line full width.
    TextForceJustify,
    Bullets,
    DropCap,
    TextProperties,
    EditText,
    WrapText,
    // The Transformations docker's pages (Rotate has its own above).
    Position,
    ScaleMirror,
    SizeBox,
    SkewBox,
    // Envelopes (drawn in `ui::envelope_ui`): the four modes, Add New,
    // Clear, Copy and Keep Lines.
    EnvelopeStraight,
    EnvelopeSingleArc,
    EnvelopeDoubleArc,
    EnvelopeUnconstrained,
    EnvelopeAddNew,
    EnvelopeClear,
    EnvelopeCopy,
    KeepLines,
    // Menu rows (drawn by `menu_pics`).
    Tabs,
    Columns,
    TextStatistics,
    ConvertText,
    FitTextToPath,
    StraightenText,
    AlignBaseline,
    ChangeCase,
    Encode,
    ConvertToBitmap,
    StraightenImage,
    EditBitmap,
    CropBitmap,
    Resample,
    BreakLink,
    UpdateLink,
    QuickTrace,
    TraceSilhouette,
    TraceLineArt,
    TraceLogo,
    TracePhoto,
    TraceTechnical,
    TraceSketch,
    NewWindow,
    RefreshWindow,
    CloseWindow,
    CloseAll,
    Cascade,
    TileHorizontally,
    TileVertically,
    CombineWindows,
    DockWindow,
}

fn q(r: Rect, x: f32, y: f32) -> Pos2 {
    r.min + Vec2::new(x, y) * (r.width() / 16.0)
}

pub fn draw_pic(painter: &Painter, r: Rect, pic: Pic, color: Color32) {
    let k = r.width() / 16.0;
    let s = Stroke::new(1.1 * k, color);
    let thin = Stroke::new(0.85 * k, color);
    let line = |a: (f32, f32), b: (f32, f32), st: Stroke| {
        painter.line_segment([q(r, a.0, a.1), q(r, b.0, b.1)], st);
    };
    let poly = |pts: &[(f32, f32)], fill: Color32, st: Stroke| {
        painter.add(epaint::PathShape::convex_polygon(
            pts.iter().map(|(x, y)| q(r, *x, *y)).collect(),
            fill,
            st,
        ));
    };
    let outline = |pts: &[(f32, f32)], st: Stroke| {
        painter.add(epaint::PathShape::closed_line(
            pts.iter().map(|(x, y)| q(r, *x, *y)).collect(),
            st,
        ));
    };
    let arrow_h = |y: f32, x0: f32, x1: f32| {
        line((x0, y), (x1, y), thin);
        poly(
            &[(x0, y), (x0 + 2.5, y - 2.0), (x0 + 2.5, y + 2.0)],
            color,
            Stroke::NONE,
        );
        poly(
            &[(x1, y), (x1 - 2.5, y - 2.0), (x1 - 2.5, y + 2.0)],
            color,
            Stroke::NONE,
        );
    };
    let arrow_v = |x: f32, y0: f32, y1: f32| {
        line((x, y0), (x, y1), thin);
        poly(
            &[(x, y0), (x - 2.0, y0 + 2.5), (x + 2.0, y0 + 2.5)],
            color,
            Stroke::NONE,
        );
        poly(
            &[(x, y1), (x - 2.0, y1 - 2.5), (x + 2.0, y1 - 2.5)],
            color,
            Stroke::NONE,
        );
    };
    let magnifier = |painter: &Painter| {
        painter.circle_stroke(q(r, 6.5, 6.5), 4.6 * k, s);
        painter.line_segment(
            [q(r, 9.8, 9.8), q(r, 14.5, 14.5)],
            Stroke::new(2.0 * k, color),
        );
    };
    match pic {
        Pic::EnvelopeStraight
        | Pic::EnvelopeSingleArc
        | Pic::EnvelopeDoubleArc
        | Pic::EnvelopeUnconstrained
        | Pic::EnvelopeAddNew
        | Pic::EnvelopeClear
        | Pic::EnvelopeCopy
        | Pic::KeepLines => crate::ui::envelope_ui::draw_envelope_pic(painter, r, pic, color),
        Pic::Tabs
        | Pic::Columns
        | Pic::TextStatistics
        | Pic::ConvertText
        | Pic::FitTextToPath
        | Pic::StraightenText
        | Pic::AlignBaseline
        | Pic::ChangeCase
        | Pic::Encode
        | Pic::ConvertToBitmap
        | Pic::StraightenImage
        | Pic::EditBitmap
        | Pic::CropBitmap
        | Pic::Resample
        | Pic::BreakLink
        | Pic::UpdateLink
        | Pic::QuickTrace
        | Pic::TraceSilhouette
        | Pic::TraceLineArt
        | Pic::TraceLogo
        | Pic::TracePhoto
        | Pic::TraceTechnical
        | Pic::TraceSketch
        | Pic::NewWindow
        | Pic::RefreshWindow
        | Pic::CloseWindow
        | Pic::CloseAll
        | Pic::Cascade
        | Pic::TileHorizontally
        | Pic::TileVertically
        | Pic::CombineWindows
        | Pic::DockWindow => crate::ui::menu_pics::draw(painter, r, pic, color),
        Pic::Width => {
            line((2.0, 3.0), (2.0, 13.0), thin);
            line((14.0, 3.0), (14.0, 13.0), thin);
            arrow_h(8.0, 3.0, 13.0);
        }
        Pic::Height => {
            line((3.0, 2.0), (13.0, 2.0), thin);
            line((3.0, 14.0), (13.0, 14.0), thin);
            arrow_v(8.0, 3.0, 13.0);
        }
        Pic::PageWidth => {
            outline(&[(2.0, 1.5), (14.0, 1.5), (14.0, 14.5), (2.0, 14.5)], thin);
            line((2.0, 5.0), (14.0, 5.0), thin);
            arrow_h(9.5, 3.0, 13.0);
        }
        Pic::PageHeight => {
            outline(&[(2.0, 1.5), (14.0, 1.5), (14.0, 14.5), (2.0, 14.5)], thin);
            line((5.5, 1.5), (5.5, 14.5), thin);
            arrow_v(10.0, 3.0, 13.0);
        }
        Pic::Portrait => outline(&[(4.0, 1.5), (12.0, 1.5), (12.0, 14.5), (4.0, 14.5)], s),
        Pic::Landscape => outline(&[(1.5, 4.0), (14.5, 4.0), (14.5, 12.0), (1.5, 12.0)], s),
        Pic::AllPages => {
            outline(&[(1.5, 1.5), (9.5, 1.5), (9.5, 11.5), (1.5, 11.5)], s);
            poly(
                &[(6.0, 4.5), (14.5, 4.5), (14.5, 14.5), (6.0, 14.5)],
                crate::theme::Tokens::field(),
                s,
            );
        }
        Pic::CurrentPage => {
            outline(&[(1.5, 1.5), (9.5, 1.5), (9.5, 14.5), (1.5, 14.5)], s);
            for x in [11.5, 13.5] {
                line((x, 5.0), (x, 14.5), Stroke::new(1.4 * k, color));
            }
        }
        Pic::FitPage => {
            outline(&[(1.5, 1.5), (14.5, 1.5), (14.5, 14.5), (1.5, 14.5)], thin);
            poly(
                &[(5.0, 5.0), (11.0, 5.0), (11.0, 11.0), (5.0, 11.0)],
                color,
                s,
            );
            arrow_h(8.0, 1.5, 4.5);
            arrow_h(8.0, 11.5, 14.5);
        }
        Pic::Nudge => {
            arrow_h(8.0, 1.0, 15.0);
            arrow_v(8.0, 1.0, 15.0);
        }
        Pic::SuperNudge | Pic::MicroNudge => {
            arrow_h(6.0, 0.5, 11.5);
            arrow_v(6.0, 0.5, 11.5);
            line((11.5, 13.5), (15.5, 13.5), s);
            if pic == Pic::SuperNudge {
                line((13.5, 11.5), (13.5, 15.5), s);
            }
        }
        Pic::DupX | Pic::DupY => {
            outline(&[(1.5, 1.5), (9.0, 1.5), (9.0, 9.0), (1.5, 9.0)], thin);
            outline(&[(5.0, 5.0), (12.5, 5.0), (12.5, 12.5), (5.0, 12.5)], thin);
            painter.text(
                q(r, 14.5, 13.5),
                egui::Align2::CENTER_CENTER,
                if pic == Pic::DupX { "x" } else { "y" },
                egui::FontId::proportional(7.5 * k),
                color,
            );
        }
        Pic::TreatFilled => {
            for (a, b) in [
                ((2.0, 2.0), (14.0, 2.0)),
                ((14.0, 2.0), (14.0, 14.0)),
                ((14.0, 14.0), (2.0, 14.0)),
                ((2.0, 14.0), (2.0, 2.0)),
            ] {
                // Dashed frame.
                for i in 0..4 {
                    let t0 = i as f32 / 4.0;
                    let t1 = t0 + 0.14;
                    line(
                        (a.0 + (b.0 - a.0) * t0, a.1 + (b.1 - a.1) * t0),
                        (a.0 + (b.0 - a.0) * t1, a.1 + (b.1 - a.1) * t1),
                        s,
                    );
                }
            }
            for (x, y) in [(2.0, 2.0), (14.0, 2.0), (2.0, 14.0), (14.0, 14.0)] {
                painter.rect_filled(
                    Rect::from_center_size(q(r, x, y), Vec2::splat(2.6 * k)),
                    0.0,
                    color,
                );
            }
        }
        Pic::Rotate => {
            let mut pts = Vec::new();
            for i in 0..=14 {
                let t = std::f32::consts::PI * (0.15 + 1.5 * i as f32 / 14.0);
                pts.push(q(r, 8.0 + 5.5 * t.cos(), 8.0 - 5.5 * t.sin()));
            }
            painter.add(epaint::PathShape::line(pts, s));
            poly(
                &[(13.5, 5.0), (15.5, 9.5), (11.0, 8.5)],
                color,
                Stroke::NONE,
            );
        }
        Pic::Lock(locked) => {
            painter.rect_filled(
                Rect::from_min_max(q(r, 3.5, 7.5), q(r, 12.5, 14.5)),
                k,
                color,
            );
            let arm = if locked {
                vec![
                    q(r, 5.5, 7.5),
                    q(r, 5.5, 4.0),
                    q(r, 8.0, 2.0),
                    q(r, 10.5, 4.0),
                    q(r, 10.5, 7.5),
                ]
            } else {
                vec![
                    q(r, 5.5, 7.5),
                    q(r, 5.5, 4.0),
                    q(r, 8.0, 2.0),
                    q(r, 10.5, 3.5),
                ]
            };
            painter.add(epaint::PathShape::line(arm, Stroke::new(1.4 * k, color)));
        }
        Pic::Position => {
            // An object moved: its old place, the arrow, its new place.
            outline(&[(1.5, 8.5), (7.5, 8.5), (7.5, 14.5), (1.5, 14.5)], thin);
            painter.rect_filled(
                Rect::from_min_max(q(r, 8.5, 1.5), q(r, 14.5, 7.5)),
                0.0,
                color,
            );
            line((5.0, 11.0), (9.5, 6.5), s);
            poly(&[(10.5, 5.5), (6.6, 6.4), (9.6, 9.4)], color, Stroke::NONE);
        }
        Pic::ScaleMirror => {
            // A small object in the corner of the large one it becomes.
            outline(&[(1.5, 1.5), (14.5, 1.5), (14.5, 14.5), (1.5, 14.5)], thin);
            painter.rect_filled(
                Rect::from_min_max(q(r, 1.5, 9.5), q(r, 6.5, 14.5)),
                0.0,
                color,
            );
            line((6.5, 9.5), (11.0, 5.0), s);
            poly(&[(12.5, 3.5), (8.4, 4.4), (11.6, 7.6)], color, Stroke::NONE);
        }
        Pic::SizeBox => {
            outline(&[(5.0, 5.0), (14.5, 5.0), (14.5, 14.5), (5.0, 14.5)], s);
            arrow_h(2.0, 5.0, 14.5);
            arrow_v(2.0, 5.0, 14.5);
        }
        Pic::SkewBox => {
            outline(&[(5.5, 2.5), (15.0, 2.5), (10.5, 13.5), (1.0, 13.5)], s);
        }
        Pic::MirrorH => {
            line((8.0, 1.0), (8.0, 15.0), Stroke::new(0.8 * k, color));
            outline(&[(1.5, 3.5), (6.0, 8.0), (1.5, 12.5)], s);
            poly(
                &[(14.5, 3.5), (10.0, 8.0), (14.5, 12.5)],
                color,
                Stroke::NONE,
            );
        }
        Pic::MirrorV => {
            line((1.0, 8.0), (15.0, 8.0), Stroke::new(0.8 * k, color));
            outline(&[(3.5, 1.5), (8.0, 6.0), (12.5, 1.5)], s);
            poly(
                &[(3.5, 14.5), (8.0, 10.0), (12.5, 14.5)],
                color,
                Stroke::NONE,
            );
        }
        Pic::Pen => {
            // A fountain pen nib.
            poly(
                &[
                    (8.0, 1.0),
                    (12.0, 7.0),
                    (10.0, 12.5),
                    (6.0, 12.5),
                    (4.0, 7.0),
                ],
                Color32::TRANSPARENT,
                s,
            );
            line((8.0, 4.0), (8.0, 9.0), thin);
            painter.circle_filled(q(r, 8.0, 9.0), 1.0 * k, color);
            line((5.5, 14.5), (10.5, 14.5), s);
        }
        Pic::ZoomIn | Pic::ZoomOut => {
            magnifier(painter);
            line((4.5, 6.5), (8.5, 6.5), s);
            if pic == Pic::ZoomIn {
                line((6.5, 4.5), (6.5, 8.5), s);
            }
        }
        Pic::ZoomSelected => {
            magnifier(painter);
            outline(&[(4.5, 4.5), (8.5, 4.5), (8.5, 8.5), (4.5, 8.5)], thin);
        }
        Pic::ZoomAll => {
            magnifier(painter);
            painter.circle_stroke(q(r, 5.5, 7.0), 1.6 * k, thin);
            painter.circle_stroke(q(r, 8.0, 6.0), 1.6 * k, thin);
        }
        Pic::ZoomPage => {
            outline(
                &[
                    (2.0, 1.5),
                    (9.0, 1.5),
                    (11.0, 3.5),
                    (11.0, 14.5),
                    (2.0, 14.5),
                ],
                thin,
            );
            painter.circle_stroke(q(r, 10.5, 10.5), 3.0 * k, s);
            line((12.7, 12.7), (15.0, 15.0), Stroke::new(1.6 * k, color));
        }
        Pic::ZoomWidth => {
            arrow_h(2.0, 1.0, 15.0);
            painter.circle_stroke(q(r, 7.5, 9.0), 3.5 * k, s);
            line((10.0, 11.5), (13.5, 15.0), Stroke::new(1.6 * k, color));
        }
        Pic::ZoomHeight => {
            arrow_v(2.0, 1.0, 15.0);
            painter.circle_stroke(q(r, 9.0, 7.5), 3.5 * k, s);
            line((11.5, 10.0), (15.0, 13.5), Stroke::new(1.6 * k, color));
        }
        Pic::Ellipse => {
            painter.circle_stroke(q(r, 8.0, 8.0), 6.5 * k, s);
        }
        Pic::Pie | Pic::Arc => {
            let mut pts = Vec::new();
            for i in 0..=20 {
                let t = std::f32::consts::FRAC_PI_2 + 1.5 * std::f32::consts::PI * i as f32 / 20.0;
                pts.push(q(r, 8.0 + 6.5 * t.cos(), 8.0 - 6.5 * t.sin()));
            }
            if pic == Pic::Pie {
                pts.push(q(r, 8.0, 8.0));
                painter.add(epaint::PathShape::closed_line(pts, s));
            } else {
                painter.add(epaint::PathShape::line(pts, s));
            }
        }
        Pic::ArcDirection => {
            let mut pts = Vec::new();
            for i in 0..=12 {
                let t = std::f32::consts::PI * (1.0 - i as f32 / 12.0);
                pts.push(q(r, 8.0 + 6.0 * t.cos(), 10.0 - 6.0 * t.sin()));
            }
            painter.add(epaint::PathShape::line(pts, s));
            poly(
                &[(12.0, 10.0), (15.5, 7.5), (15.5, 12.0)],
                color,
                Stroke::NONE,
            );
            poly(&[(4.0, 10.0), (0.5, 7.5), (0.5, 12.0)], color, Stroke::NONE);
        }
        Pic::CornerRound => {
            line((2.0, 15.0), (2.0, 8.0), s);
            line((8.0, 2.0), (15.0, 2.0), s);
            let mut pts = Vec::new();
            for i in 0..=8 {
                let t = std::f32::consts::PI * (1.0 - 0.5 * i as f32 / 8.0);
                pts.push(q(r, 8.0 + 6.0 * t.cos(), 8.0 - 6.0 * t.sin()));
            }
            painter.add(epaint::PathShape::line(pts, s));
        }
        Pic::CornerClear => {
            painter.add(epaint::PathShape::line(
                vec![q(r, 2.0, 15.0), q(r, 2.0, 2.0), q(r, 15.0, 2.0)],
                s,
            ));
            line((8.0, 8.0), (14.0, 14.0), s);
            line((14.0, 8.0), (8.0, 14.0), s);
        }
        Pic::CornerScallop => {
            line((2.0, 15.0), (2.0, 8.0), s);
            line((8.0, 2.0), (15.0, 2.0), s);
            // A quarter circle centred on the corner, bending inwards.
            let mut pts = Vec::new();
            for i in 0..=8 {
                let t = std::f32::consts::FRAC_PI_2 * (1.0 - i as f32 / 8.0);
                pts.push(q(r, 2.0 + 6.0 * t.cos(), 2.0 + 6.0 * t.sin()));
            }
            painter.add(epaint::PathShape::line(pts, s));
        }
        Pic::CornerChamfer => {
            painter.add(epaint::PathShape::line(
                vec![
                    q(r, 2.0, 15.0),
                    q(r, 2.0, 8.0),
                    q(r, 8.0, 2.0),
                    q(r, 15.0, 2.0),
                ],
                s,
            ));
        }
        Pic::CornerScaling => {
            // The corner at two sizes and an arrow from the small to the
            // large one.
            for (o, rad) in [(1.5f32, 6.0f32), (8.0, 3.5)] {
                let c = o + rad;
                let mut pts = vec![q(r, o, 15.0)];
                for i in 0..=8 {
                    let t = std::f32::consts::PI * (1.0 - 0.5 * i as f32 / 8.0);
                    pts.push(q(r, c + rad * t.cos(), c - rad * t.sin()));
                }
                pts.push(q(r, 15.0, o));
                painter.add(epaint::PathShape::line(pts, thin));
            }
            line((8.6, 8.6), (5.4, 5.4), thin);
            poly(&[(4.6, 4.6), (7.6, 5.4), (5.4, 7.6)], color, Stroke::NONE);
        }
        Pic::ToFront | Pic::ToBack => {
            let front = pic == Pic::ToFront;
            let (back, top) = if front {
                ((1.5, 1.5, 9.5, 9.5), (6.5, 6.5, 14.5, 14.5))
            } else {
                ((6.5, 6.5, 14.5, 14.5), (1.5, 1.5, 9.5, 9.5))
            };
            outline(
                &[
                    (back.0, back.1),
                    (back.2, back.1),
                    (back.2, back.3),
                    (back.0, back.3),
                ],
                thin,
            );
            poly(
                &[
                    (top.0, top.1),
                    (top.2, top.1),
                    (top.2, top.3),
                    (top.0, top.3),
                ],
                color,
                Stroke::NONE,
            );
        }
        Pic::ToCurves => {
            let mut pts = Vec::new();
            for i in 0..=12 {
                let t = i as f32 / 12.0;
                pts.push(q(
                    r,
                    1.5 + 13.0 * t,
                    12.0 - 9.0 * (t * std::f32::consts::PI).sin(),
                ));
            }
            painter.add(epaint::PathShape::line(pts, s));
            for (x, y) in [(1.5, 12.0), (8.0, 3.0), (14.5, 12.0)] {
                painter.rect_filled(
                    Rect::from_center_size(q(r, x, y), Vec2::splat(2.6 * k)),
                    0.0,
                    color,
                );
            }
        }
        Pic::TextLeft | Pic::TextCenter | Pic::TextRight | Pic::TextJustify => {
            // Lines of text of different lengths, set as the alignment.
            for (i, w) in [12.0, 8.0, 11.0, 7.0].iter().enumerate() {
                let y = 3.0 + i as f32 * 3.3;
                let w = if pic == Pic::TextJustify && i < 3 {
                    12.0
                } else {
                    *w
                };
                let x0 = match pic {
                    Pic::TextLeft | Pic::TextJustify => 2.0,
                    Pic::TextCenter => 8.0 - w / 2.0,
                    _ => 14.0 - w,
                };
                line((x0, y), (x0 + w, y), Stroke::new(1.3 * k, color));
            }
        }
        Pic::TextHorizontal => {
            // Three lines read across, an arrow along the first.
            for (i, w) in [12.0, 9.0, 11.0].iter().enumerate() {
                let y = 4.0 + i as f32 * 4.0;
                line((2.0, y), (2.0 + w, y), Stroke::new(1.3 * k, color));
            }
            arrow_h(14.0, 2.0, 14.0);
        }
        Pic::TextVertical => {
            // Three columns read down, from the right, an arrow along the
            // first.
            for (i, h) in [12.0, 9.0, 11.0].iter().enumerate() {
                let x = 12.0 - i as f32 * 4.0;
                line((x, 2.0), (x, 2.0 + h), Stroke::new(1.3 * k, color));
            }
            arrow_v(2.0, 2.0, 14.0);
        }
        Pic::TextNone | Pic::TextForceJustify => {
            for i in 0..4 {
                let y = 3.0 + i as f32 * 3.3;
                let w = if pic == Pic::TextNone {
                    [12.0, 8.0, 11.0, 7.0][i]
                } else {
                    12.0
                };
                line((2.0, y), (2.0 + w, y), Stroke::new(1.3 * k, color));
            }
            if pic == Pic::TextNone {
                let red = Stroke::new(1.4 * k, egui::Color32::from_rgb(0xD0, 0x30, 0x30));
                line((8.0, 7.5), (15.0, 14.5), red);
                line((15.0, 7.5), (8.0, 14.5), red);
            }
        }
        Pic::Bullets => {
            for i in 0..3 {
                let y = 3.5 + i as f32 * 4.5;
                painter.circle_filled(q(r, 3.0, y), 1.3 * k, color);
                line((6.0, y), (14.5, y), Stroke::new(1.2 * k, color));
            }
        }
        Pic::DropCap => {
            // A large letter over two lines, then the lines below it.
            outline(&[(1.5, 1.5), (7.5, 1.5), (7.5, 8.5), (1.5, 8.5)], thin);
            line((3.0, 7.0), (4.5, 3.0), s);
            line((4.5, 3.0), (6.0, 7.0), s);
            line((3.6, 5.6), (5.4, 5.6), thin);
            for (x0, y) in [(9.5, 2.5), (9.5, 5.5), (9.5, 8.5), (1.5, 11.5), (1.5, 14.5)] {
                line((x0, y), (14.5, y), Stroke::new(1.2 * k, color));
            }
        }
        Pic::TextProperties => {
            // A letter beside a paragraph's lines.
            line((1.5, 13.5), (4.5, 3.0), s);
            line((4.5, 3.0), (7.5, 13.5), s);
            line((2.6, 9.6), (6.4, 9.6), thin);
            for y in [4.0, 7.5, 11.0, 14.0] {
                line((9.5, y), (14.5, y), Stroke::new(1.2 * k, color));
            }
        }
        Pic::EditText => {
            // "ab" and a text cursor.
            painter.text(
                q(r, 6.0, 9.0),
                egui::Align2::CENTER_CENTER,
                "ab",
                egui::FontId::proportional(8.5 * k),
                color,
            );
            line((12.0, 2.5), (12.0, 14.0), s);
            line((10.5, 2.5), (13.5, 2.5), thin);
            line((10.5, 14.0), (13.5, 14.0), thin);
        }
        Pic::WrapText => {
            // Lines of text going round a square.
            poly(
                &[(6.0, 5.5), (10.0, 5.5), (10.0, 10.5), (6.0, 10.5)],
                color,
                Stroke::NONE,
            );
            for y in [2.5, 13.5] {
                line((1.5, y), (14.5, y), Stroke::new(1.2 * k, color));
            }
            for y in [6.0, 10.0] {
                line((1.5, y), (4.5, y), Stroke::new(1.2 * k, color));
                line((11.5, y), (14.5, y), Stroke::new(1.2 * k, color));
            }
        }
        _ => draw_node_pic(painter, r, pic, color),
    }
}

thread_local! {
    // Set each frame from the settings on the thread that draws.
    static ALT_NODE_PICS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Customization > Appearance > Other Join Nodes and Break Curve
/// pictures (#4854).
pub fn set_alt_node_pics(on: bool) {
    ALT_NODE_PICS.with(|a| a.set(on));
}

fn alt_node_pics() -> bool {
    ALT_NODE_PICS.with(std::cell::Cell::get)
}

/// The Shape tool's pictures: curves with their nodes (small squares),
/// handles and marks, on the same 16 x 16 grid.
fn draw_node_pic(painter: &Painter, r: Rect, pic: Pic, color: Color32) {
    let k = r.width() / 16.0;
    let s = Stroke::new(1.1 * k, color);
    let thin = Stroke::new(0.8 * k, color);
    let line = |a: (f32, f32), b: (f32, f32), st: Stroke| {
        painter.line_segment([q(r, a.0, a.1), q(r, b.0, b.1)], st);
    };
    let node = |x: f32, y: f32, filled: bool| {
        let rr = Rect::from_center_size(q(r, x, y), Vec2::splat(3.2 * k));
        if filled {
            painter.rect_filled(rr, 0.0, color);
        } else {
            painter.rect_filled(rr, 0.0, crate::theme::Tokens::field());
            painter.rect_stroke(rr, 0.0, thin, egui::StrokeKind::Inside);
        }
    };
    // An arch from (x0, y) to (x1, y) rising by `h`.
    let arch = |x0: f32, x1: f32, y: f32, h: f32, st: Stroke| {
        let mut pts = Vec::new();
        for i in 0..=12 {
            let t = i as f32 / 12.0;
            pts.push(q(
                r,
                x0 + (x1 - x0) * t,
                y - h * (t * std::f32::consts::PI).sin(),
            ));
        }
        painter.add(epaint::PathShape::line(pts, st));
    };
    let arrow = |tip: (f32, f32), dir: (f32, f32)| {
        let (dx, dy) = dir;
        let len = (dx * dx + dy * dy).sqrt().max(1e-3);
        let (ux, uy) = (dx / len, dy / len);
        let (px, py) = (-uy, ux);
        let back = (tip.0 - ux * 3.0, tip.1 - uy * 3.0);
        painter.add(epaint::PathShape::convex_polygon(
            vec![
                q(r, tip.0, tip.1),
                q(r, back.0 + px * 2.0, back.1 + py * 2.0),
                q(r, back.0 - px * 2.0, back.1 - py * 2.0),
            ],
            color,
            Stroke::NONE,
        ));
    };
    let dashed = |a: (f32, f32), b: (f32, f32)| {
        let n = 6;
        for i in 0..n {
            if i % 2 == 0 {
                let t0 = i as f32 / n as f32;
                let t1 = (i + 1) as f32 / n as f32;
                line(
                    (a.0 + (b.0 - a.0) * t0, a.1 + (b.1 - a.1) * t0),
                    (a.0 + (b.0 - a.0) * t1, a.1 + (b.1 - a.1) * t1),
                    thin,
                );
            }
        }
    };
    match pic {
        Pic::AddNode | Pic::DeleteNode => {
            arch(1.5, 12.5, 14.0, 8.0, s);
            node(7.0, 6.0, true);
            line((10.5, 3.0), (15.0, 3.0), s);
            if pic == Pic::AddNode {
                line((12.75, 0.8), (12.75, 5.2), s);
            }
        }
        // The other pictures for Join Nodes and Break Curve, asked in
        // Customization > Appearance (#4854): two ends pulled into one
        // node; one node cut in two with the ends apart.
        Pic::JoinNodes if alt_node_pics() => {
            line((1.0, 12.0), (5.0, 8.0), s);
            line((15.0, 12.0), (11.0, 8.0), s);
            node(5.0, 8.0, false);
            node(11.0, 8.0, false);
            arrow((7.2, 8.0), (1.0, 0.0));
            arrow((8.8, 8.0), (-1.0, 0.0));
            node(8.0, 13.5, true);
            line((6.0, 13.5), (10.0, 13.5), thin);
        }
        Pic::BreakCurve if alt_node_pics() => {
            line((1.0, 12.0), (6.0, 8.5), s);
            line((15.0, 12.0), (10.0, 8.5), s);
            node(6.0, 8.5, true);
            node(10.0, 8.5, true);
            // The cut between them.
            line((9.0, 2.0), (7.0, 15.0), thin);
        }
        Pic::JoinNodes => {
            arch(1.0, 8.0, 13.0, 7.0, s);
            arch(8.0, 15.0, 13.0, 7.0, s);
            node(8.0, 13.0, true);
            arrow((7.0, 11.0), (1.0, 1.0));
            arrow((9.0, 11.0), (-1.0, 1.0));
        }
        Pic::BreakCurve => {
            arch(1.0, 7.0, 13.0, 7.0, s);
            arch(9.0, 15.0, 13.0, 7.0, s);
            node(6.5, 13.0, true);
            node(9.5, 13.0, true);
        }
        Pic::ToLine => {
            line((2.0, 13.0), (14.0, 3.0), s);
            node(2.0, 13.0, true);
            node(14.0, 3.0, true);
        }
        Pic::ToCurve => {
            arch(2.0, 14.0, 13.0, 9.0, s);
            node(2.0, 13.0, true);
            node(14.0, 13.0, true);
        }
        Pic::NodeCusp => {
            line((1.5, 13.0), (8.0, 6.0), s);
            line((8.0, 6.0), (14.5, 13.0), s);
            line((8.0, 6.0), (3.0, 2.0), thin);
            line((8.0, 6.0), (13.0, 2.0), thin);
            node(8.0, 6.0, true);
        }
        Pic::NodeSmooth => {
            arch(1.5, 14.5, 14.0, 9.0, s);
            line((3.0, 5.0), (12.0, 5.0), thin);
            painter.circle_filled(q(r, 8.0, 5.0), 1.9 * k, color);
        }
        Pic::NodeSymmetrical => {
            arch(1.5, 14.5, 14.0, 9.0, s);
            line((2.5, 5.0), (13.5, 5.0), thin);
            painter.add(epaint::PathShape::convex_polygon(
                vec![
                    q(r, 8.0, 3.0),
                    q(r, 10.0, 5.0),
                    q(r, 8.0, 7.0),
                    q(r, 6.0, 5.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Pic::ReverseDirection => {
            arch(2.0, 14.0, 12.0, 6.0, s);
            arrow((2.0, 12.5), (-0.4, 1.0));
            node(14.0, 12.0, true);
        }
        Pic::ExtendToClose => {
            arch(1.0, 7.0, 13.0, 7.0, s);
            arch(9.0, 15.0, 13.0, 7.0, s);
            node(7.0, 13.0, true);
            node(9.0, 13.0, true);
            dashed((7.0, 13.0), (9.0, 13.0));
            line((6.0, 15.0), (10.0, 15.0), thin);
        }
        Pic::ExtractSubpath => {
            let rr = Rect::from_min_max(q(r, 1.5, 4.5), q(r, 10.5, 14.5));
            painter.rect_stroke(rr, 0.0, thin, egui::StrokeKind::Middle);
            let inner = Rect::from_min_max(q(r, 6.5, 1.5), q(r, 14.5, 9.5));
            painter.rect_filled(inner, 0.0, crate::theme::Tokens::field());
            painter.rect_stroke(inner, 0.0, s, egui::StrokeKind::Middle);
            arrow((14.5, 1.5), (1.0, -1.0));
        }
        Pic::CloseCurve => {
            let mut pts = Vec::new();
            for i in 0..=14 {
                let a = std::f32::consts::PI * (0.35 + 1.3 * i as f32 / 14.0);
                pts.push(q(r, 8.0 + 6.0 * a.cos(), 8.0 + 6.0 * a.sin()));
            }
            painter.add(epaint::PathShape::line(pts, s));
            let a0 = std::f32::consts::PI * 0.35;
            let a1 = std::f32::consts::PI * 1.65;
            let p0 = (8.0 + 6.0 * a0.cos(), 8.0 + 6.0 * a0.sin());
            let p1 = (8.0 + 6.0 * a1.cos(), 8.0 + 6.0 * a1.sin());
            dashed(p1, p0);
            node(p0.0, p0.1, true);
            node(p1.0, p1.1, true);
        }
        Pic::PenPreview => {
            arch(1.5, 9.0, 12.0, 6.0, s);
            node(9.0, 12.0, true);
            dashed((9.0, 12.0), (13.0, 4.0));
            // The pointer's cross hair.
            line((13.0, 1.0), (13.0, 7.0), thin);
            line((10.0, 4.0), (16.0, 4.0), thin);
        }
        Pic::AutoAddDelete => {
            arch(1.5, 14.5, 13.0, 7.0, s);
            node(8.0, 8.5, true);
            line((1.0, 3.0), (5.0, 3.0), s);
            line((3.0, 1.0), (3.0, 5.0), s);
            line((11.0, 3.0), (15.0, 3.0), s);
        }
        Pic::StretchNodes | Pic::RotateNodes => {
            let rr = Rect::from_min_max(q(r, 3.5, 3.5), q(r, 12.5, 12.5));
            let pts = [(3.5, 3.5), (12.5, 3.5), (12.5, 12.5), (3.5, 12.5)];
            for i in 0..4 {
                dashed(pts[i], pts[(i + 1) % 4]);
            }
            let _ = rr;
            if pic == Pic::StretchNodes {
                for (x, y) in pts {
                    node(x, y, true);
                }
                line((12.5, 3.5), (15.0, 1.0), thin);
                arrow((15.0, 1.0), (1.0, -1.0));
            } else {
                let mut arc = Vec::new();
                for i in 0..=8 {
                    let a = -std::f32::consts::FRAC_PI_2 * i as f32 / 8.0;
                    arc.push(q(r, 8.0 + 6.5 * a.cos(), 8.0 + 6.5 * a.sin()));
                }
                painter.add(epaint::PathShape::line(arc, s));
                arrow((8.0, 1.5), (-1.0, 0.0));
                node(8.0, 8.0, false);
            }
        }
        Pic::AlignNodes => {
            line((1.0, 9.0), (15.0, 9.0), thin);
            for x in [3.0, 8.0, 13.0] {
                node(x, 9.0, true);
            }
            arrow((3.0, 7.0), (0.0, 1.0));
            arrow((13.0, 11.0), (0.0, -1.0));
        }
        Pic::ReflectH => {
            dashed((8.0, 1.0), (8.0, 15.0));
            node(3.0, 8.0, true);
            node(13.0, 8.0, true);
            arrow((1.0, 4.0), (-1.0, 0.0));
            arrow((15.0, 4.0), (1.0, 0.0));
            line((1.5, 4.0), (6.0, 4.0), thin);
            line((10.0, 4.0), (14.5, 4.0), thin);
        }
        Pic::ReflectV => {
            dashed((1.0, 8.0), (15.0, 8.0));
            node(8.0, 3.0, true);
            node(8.0, 13.0, true);
            arrow((4.0, 1.0), (0.0, -1.0));
            arrow((4.0, 15.0), (0.0, 1.0));
            line((4.0, 1.5), (4.0, 6.0), thin);
            line((4.0, 10.0), (4.0, 14.5), thin);
        }
        Pic::Elastic => {
            let pts: Vec<Pos2> = [
                (1.0, 8.0),
                (3.0, 8.0),
                (4.5, 4.0),
                (6.5, 12.0),
                (8.5, 4.0),
                (10.5, 12.0),
                (12.0, 8.0),
                (15.0, 8.0),
            ]
            .iter()
            .map(|(x, y)| q(r, *x, *y))
            .collect();
            painter.add(epaint::PathShape::line(pts, s));
            node(1.5, 8.0, true);
            node(14.5, 8.0, true);
        }
        Pic::SelectAllNodes => {
            arch(1.5, 14.5, 13.0, 9.0, s);
            for (x, y) in [
                (1.5, 13.0),
                (4.5, 6.5),
                (8.0, 4.0),
                (11.5, 6.5),
                (14.5, 13.0),
            ] {
                node(x, y, true);
            }
        }
        Pic::ReduceNodes => {
            arch(1.5, 14.5, 13.0, 9.0, s);
            node(1.5, 13.0, true);
            node(14.5, 13.0, true);
            for (x, y) in [(4.5, 6.5), (11.5, 6.5)] {
                node(x, y, false);
            }
            line((5.5, 1.5), (10.5, 1.5), s);
        }
        Pic::Star | Pic::ComplexStar => {
            let vertex = |i: usize, rad: f32| {
                let a = std::f32::consts::FRAC_PI_2 - i as f32 * std::f32::consts::TAU / 10.0;
                (8.0 + rad * a.cos(), 8.6 - rad * a.sin())
            };
            let pts: Vec<(f32, f32)> = if pic == Pic::Star {
                (0..10)
                    .map(|i| vertex(i, if i % 2 == 0 { 7.2 } else { 3.0 }))
                    .collect()
            } else {
                // Every second vertex of five: the sides cross.
                [0, 4, 8, 2, 6].iter().map(|i| vertex(*i, 7.2)).collect()
            };
            painter.add(epaint::PathShape::closed_line(
                pts.iter().map(|(x, y)| q(r, *x, *y)).collect(),
                s,
            ));
        }
        _ => draw_arrange_pic(painter, r, pic, color),
    }
}

/// Fill a simple polygon, convex or not (cut into triangles by ear
/// clipping), with an edge stroke so the border is smooth.
fn fill_polygon(painter: &Painter, pts: &[Pos2], color: Color32, edge: f32) {
    let n = pts.len();
    if n < 3 {
        return;
    }
    let area: f32 = (0..n)
        .map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    let turn = |a: Pos2, b: Pos2, c: Pos2| (b - a).x * (c - b).y - (b - a).y * (c - b).x;
    let inside = |p: Pos2, a: Pos2, b: Pos2, c: Pos2| {
        let (d1, d2, d3) = (turn(a, b, p), turn(b, c, p), turn(c, a, p));
        (d1 >= 0.0 && d2 >= 0.0 && d3 >= 0.0) || (d1 <= 0.0 && d2 <= 0.0 && d3 <= 0.0)
    };
    let mut mesh = epaint::Mesh::default();
    for p in pts {
        mesh.colored_vertex(*p, color);
    }
    let mut idx: Vec<usize> = (0..n).collect();
    while idx.len() > 3 {
        let m = idx.len();
        let ear = (0..m).find(|&i| {
            let (a, b, c) = (idx[(i + m - 1) % m], idx[i], idx[(i + 1) % m]);
            let t = turn(pts[a], pts[b], pts[c]);
            t * area > 0.0
                && !idx
                    .iter()
                    .any(|&j| j != a && j != b && j != c && inside(pts[j], pts[a], pts[b], pts[c]))
        });
        let Some(i) = ear else {
            break;
        };
        let (a, b, c) = (idx[(i + m - 1) % m], idx[i], idx[(i + 1) % m]);
        mesh.add_triangle(a as u32, b as u32, c as u32);
        idx.remove(i);
    }
    if idx.len() == 3 {
        mesh.add_triangle(idx[0] as u32, idx[1] as u32, idx[2] as u32);
    }
    painter.add(mesh);
    painter.add(epaint::PathShape::closed_line(
        pts.to_vec(),
        Stroke::new(edge, color),
    ));
}

/// The arranging pictures. The shaping ones show a square (behind) and a
/// circle (in front, centred on the square's lower right corner); the
/// result is filled, a removed object dashed, a kept one outlined.
fn draw_arrange_pic(painter: &Painter, r: Rect, pic: Pic, color: Color32) {
    let k = r.width() / 16.0;
    let thin = Stroke::new(0.8 * k, color);
    let edge = 0.6 * k;
    let p = |x: f32, y: f32| q(r, x, y);
    // The circle's points from angle `a0` to `a1` (degrees, y down).
    let arc = |cx: f32, cy: f32, rad: f32, a0: f32, a1: f32| -> Vec<Pos2> {
        (0..=16)
            .map(|i| {
                let t = (a0 + (a1 - a0) * i as f32 / 16.0).to_radians();
                p(cx + rad * t.cos(), cy + rad * t.sin())
            })
            .collect()
    };
    let square = [p(1.5, 1.5), p(10.0, 1.5), p(10.0, 10.0), p(1.5, 10.0)];
    let circle = || arc(10.0, 10.0, 5.0, 0.0, 360.0);
    let union = || {
        let mut v = vec![p(1.5, 1.5), p(10.0, 1.5)];
        v.extend(arc(10.0, 10.0, 5.0, -90.0, 180.0));
        v.push(p(1.5, 10.0));
        v
    };
    let back_minus_front = || {
        let mut v = vec![p(1.5, 1.5), p(10.0, 1.5)];
        v.extend(arc(10.0, 10.0, 5.0, -90.0, -180.0));
        v.push(p(1.5, 10.0));
        v
    };
    let front_minus_back = || {
        let mut v = arc(10.0, 10.0, 5.0, -90.0, 180.0);
        v.push(p(10.0, 10.0));
        v
    };
    let both = || {
        let mut v = vec![p(10.0, 10.0)];
        v.extend(arc(10.0, 10.0, 5.0, -90.0, -180.0));
        v
    };
    let outline = |pts: Vec<Pos2>, st: Stroke| {
        painter.add(epaint::PathShape::closed_line(pts, st));
    };
    let dashed = |mut pts: Vec<Pos2>| {
        if let Some(first) = pts.first().copied() {
            pts.push(first);
        }
        painter.extend(egui::Shape::dashed_line(&pts, thin, 1.3 * k, 1.7 * k));
    };
    // Corner marks around a box, as a group's selection shows.
    let brackets = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let l = 2.5;
        for (cx, cy, dx, dy) in [
            (x0, y0, 1.0, 1.0),
            (x1, y0, -1.0, 1.0),
            (x1, y1, -1.0, -1.0),
            (x0, y1, 1.0, -1.0),
        ] {
            painter.add(epaint::PathShape::line(
                vec![p(cx + dx * l, cy), p(cx, cy), p(cx, cy + dy * l)],
                thin,
            ));
        }
    };
    match pic {
        Pic::Weld => fill_polygon(painter, &union(), color, edge),
        Pic::Trim => {
            fill_polygon(painter, &back_minus_front(), color, edge);
            outline(circle(), thin);
        }
        Pic::Intersect => {
            outline(square.to_vec(), thin);
            outline(circle(), thin);
            fill_polygon(painter, &both(), color, edge);
        }
        Pic::Simplify => {
            outline(back_minus_front(), thin);
            fill_polygon(painter, &circle(), color, edge);
        }
        Pic::FrontMinusBack => {
            dashed(square.to_vec());
            fill_polygon(painter, &front_minus_back(), color, edge);
        }
        Pic::BackMinusFront => {
            dashed(circle());
            fill_polygon(painter, &back_minus_front(), color, edge);
        }
        Pic::Boundary => {
            outline(square.to_vec(), thin);
            outline(circle(), thin);
            // The outline around both, a little outside them.
            let mut v = vec![p(0.5, 0.5), p(11.0, 0.5)];
            v.extend(arc(10.0, 10.0, 6.0, -80.0, 170.0));
            v.push(p(0.5, 11.0));
            dashed(v);
        }
        Pic::Combine => {
            // One object with both outlines: where they overlap is a hole.
            fill_polygon(painter, &back_minus_front(), color, edge);
            fill_polygon(painter, &front_minus_back(), color, edge);
        }
        Pic::BreakApart => {
            fill_polygon(
                painter,
                &[p(1.0, 1.0), p(7.0, 1.0), p(7.0, 7.0), p(1.0, 7.0)],
                color,
                edge,
            );
            fill_polygon(painter, &arc(11.5, 11.5, 3.5, 0.0, 360.0), color, edge);
            painter.line_segment([p(5.2, 10.8), p(10.8, 5.2)], thin);
            for (a, b, c) in [
                ((4.5, 11.5), (4.5, 8.8), (7.2, 11.5)),
                ((11.5, 4.5), (8.8, 4.5), (11.5, 7.2)),
            ] {
                painter.add(epaint::PathShape::convex_polygon(
                    vec![p(a.0, a.1), p(b.0, b.1), p(c.0, c.1)],
                    color,
                    Stroke::NONE,
                ));
            }
        }
        Pic::Group | Pic::Ungroup | Pic::UngroupAll => {
            fill_polygon(
                painter,
                &[p(3.5, 3.5), p(8.5, 3.5), p(8.5, 8.5), p(3.5, 8.5)],
                color,
                edge,
            );
            fill_polygon(painter, &arc(10.5, 10.5, 2.8, 0.0, 360.0), color, edge);
            match pic {
                Pic::Group => brackets(1.0, 1.0, 15.0, 15.0),
                Pic::Ungroup => {
                    brackets(1.5, 1.5, 9.5, 9.5);
                    brackets(6.8, 6.8, 14.5, 14.5);
                }
                _ => {
                    brackets(0.5, 0.5, 15.5, 15.5);
                    brackets(2.3, 2.3, 9.7, 9.7);
                    brackets(6.9, 6.9, 14.1, 14.1);
                }
            }
        }
        Pic::AlignDistribute => {
            painter.line_segment([p(2.0, 1.0), p(2.0, 15.0)], thin);
            for (y, w) in [(2.5, 10.0), (6.5, 6.5), (10.5, 12.5)] {
                fill_polygon(
                    painter,
                    &[
                        p(3.0, y),
                        p(3.0 + w, y),
                        p(3.0 + w, y + 3.0),
                        p(3.0, y + 3.0),
                    ],
                    color,
                    edge,
                );
            }
        }
        _ => {}
    }
}

pub(crate) fn frame(ui: &Ui, rect: Rect, hovered: bool, pressed: bool) {
    crate::theme::paint_icon_button(ui.painter(), rect, hovered, pressed);
}

/// An icon button of the bar; `pressed` draws it pushed in.
pub fn pic_button(ui: &mut Ui, pic: Pic, tip: &str, enabled: bool, pressed: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::splat(btn()),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    frame(ui, rect, enabled && resp.hovered(), pressed);
    draw_pic(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(Tokens::prop_icon())),
        pic,
        icon_color(enabled),
    );
    let mut resp = resp.rich_tip(tip);
    bar_command_hit(&pic_command(pic), tip, enabled, &mut resp);
    resp
}

/// The command id of a bar button showing `pic`, for a shortcut of the
/// user's (#5040).
pub fn pic_command(pic: Pic) -> String {
    format!("{BAR_COMMAND}{pic:?}")
}

/// The command id of a bar button picking `tool`.
pub fn tool_command(tool: crate::tools::Tool) -> String {
    format!("{BAR_COMMAND}tool.{}", tool.id())
}

/// What the ids of the property bar's buttons start with (#5040).
pub const BAR_COMMAND: &str = "bar.";

thread_local! {
    /// The bar button a shortcut of the user's asked for, and how many
    /// frames it has waited; the one the bar being drawn runs.
    static BAR_FIRE: std::cell::RefCell<(Option<(String, u8)>, Option<String>)> =
        const { std::cell::RefCell::new((None, None)) };
    /// The property bar's buttons drawn this run, by id, with their
    /// names: the Commands page lists them (#5040).
    static BAR_SEEN: std::cell::RefCell<std::collections::BTreeMap<String, String>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// A shortcut of the user's for the bar button `id`: the property bar
/// runs it as if clicked, when it shows that button and it can run.
pub fn fire_bar_command(id: &str) {
    BAR_FIRE.with(|f| f.borrow_mut().0 = Some((id.to_string(), 0)));
}

/// Each frame, before the keys are read: a button asked for that no bar
/// ran within two frames is given up. Its id, to say so.
pub fn age_bar_command() -> Option<String> {
    BAR_FIRE.with(|f| {
        let mut f = f.borrow_mut();
        match f.0.as_mut() {
            Some((_, age)) if *age >= 2 => f.0.take().map(|(id, _)| id),
            Some((_, age)) => {
                *age += 1;
                None
            }
            None => None,
        }
    })
}

/// The property bar starts: the button asked for is the one it runs.
pub fn arm_bar_command() {
    BAR_FIRE.with(|f| {
        let mut f = f.borrow_mut();
        f.1 = f.0.take().map(|(id, _)| id);
    });
}

/// The property bar ends: the button it was to run, when none ran.
pub fn disarm_bar_command() -> Option<String> {
    BAR_FIRE.with(|f| f.borrow_mut().1.take())
}

/// A bar button drawn: kept for the Commands page, and clicked when a
/// shortcut asked for it and it can run.
fn bar_command_hit(id: &str, tip: &str, enabled: bool, resp: &mut Response) {
    if bar_command_asked(id, tip, enabled) {
        resp.flags.insert(egui::response::Flags::FAKE_PRIMARY_CLICKED);
    }
}

/// A bar command with no button of its own drawn, as each row of a list
/// on the bar (the text alignments, #6583): kept for the Commands page
/// under `tip`'s first line, and true when a shortcut asked for it and it
/// can run.
pub fn bar_command_asked(id: &str, tip: &str, enabled: bool) -> bool {
    if crate::ui::menus::invoke::active() {
        return false;
    }
    let name = tip.lines().next().unwrap_or("").trim().to_string();
    if !name.is_empty() {
        BAR_SEEN.with(|s| {
            let mut s = s.borrow_mut();
            if s.get(id) != Some(&name) {
                s.insert(id.to_string(), name);
            }
        });
    }
    if !enabled {
        return false;
    }
    BAR_FIRE.with(|f| {
        let mut f = f.borrow_mut();
        if f.1.as_deref() == Some(id) {
            f.1 = None;
            true
        } else {
            false
        }
    })
}

/// The property bar's buttons seen this run: id and name, by id.
pub fn seen_bar_commands() -> Vec<(String, String)> {
    BAR_SEEN.with(|s| s.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

/// The name of the bar button `id`: as its tip has it, else made from
/// its id ("bar.AddNode" reads "Add Node").
pub fn bar_command_name(id: &str) -> String {
    if let Some(n) = BAR_SEEN.with(|s| s.borrow().get(id).cloned()) {
        return n;
    }
    if let Some(n) = crate::ui::toolbar::text_align_command_name(id) {
        return n;
    }
    let raw = id.strip_prefix(BAR_COMMAND).unwrap_or(id);
    if let Some(tool) = raw.strip_prefix("tool.") {
        if let Some(t) = crate::tools::Tool::ALL.iter().find(|t| t.id() == tool) {
            return t.name();
        }
    }
    let mut out = String::new();
    for (i, c) in raw.chars().enumerate() {
        if i > 0 && c.is_uppercase() {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// The colour of a bar icon: the theme's icon colour, or its colour for
/// commands that cannot run now. That was the panels' line colour, which
/// on the Dark theme is darker than the bar, so the Shape tool's node
/// buttons, greyed with no node chosen, could hardly be seen (#2065).
pub fn icon_color(enabled: bool) -> egui::Color32 {
    if enabled {
        Tokens::icon()
    } else {
        Tokens::icon_off()
    }
}

/// An icon button of the bar showing a tool's own icon (the toolbox's),
/// for a button that picks that tool; `pressed` draws it pushed in
/// (#1485).
pub fn tool_button(
    ui: &mut Ui,
    tool: crate::tools::Tool,
    tip: &str,
    enabled: bool,
    pressed: bool,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::splat(btn()),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    frame(ui, rect, enabled && resp.hovered(), pressed);
    let color = if enabled {
        crate::ui::icons::tool_color(tool, Tokens::icon())
    } else {
        icon_color(false)
    };
    crate::ui::icons::draw(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(Tokens::prop_icon())),
        tool,
        color,
    );
    let mut resp = resp.rich_tip(tip);
    bar_command_hit(&tool_command(tool), tip, enabled, &mut resp);
    resp
}

thread_local! {
    /// The property bar's hint of this frame, while its buttons show
    /// their pictures only, and the one the status bar shows (#4567).
    static BAR_HINT: std::cell::RefCell<(Option<String>, Option<String>)> =
        const { std::cell::RefCell::new((None, None)) };
}

/// A grey sentence at the end of a bar saying how to use the tool. In a
/// property bar showing its pictures only it goes to the status bar,
/// after the tool's hint, instead of taking room on the bar (#4567).
pub fn bar_hint(ui: &mut Ui, text: impl Into<String>) {
    let text = text.into();
    if crate::ui::btn_icons::icons_only() {
        BAR_HINT.with(|h| h.borrow_mut().0 = Some(text));
        return;
    }
    ui.label(
        egui::RichText::new(text)
            .color(crate::theme::Tokens::text_dim())
            .size(11.0),
    );
}

/// Start gathering the property bar's hint for the status bar.
pub fn begin_bar_hint() {
    BAR_HINT.with(|h| h.borrow_mut().0 = None);
}

/// The property bar has been drawn: its hint goes to the status bar.
pub fn end_bar_hint() {
    BAR_HINT.with(|h| {
        let mut h = h.borrow_mut();
        h.1 = h.0.take();
    });
}

/// The property bar's hint the status bar shows, if the bar gave one.
pub fn status_bar_hint() -> Option<String> {
    BAR_HINT.with(|h| h.borrow().1.clone())
}

/// A thin separator between groups.
pub fn sep(ui: &mut Ui) {
    // A wrapping bar may start its next row here instead (#4566).
    if crate::ui::overflow::bar_split(ui) {
        crate::ui::overflow::bar_split_done(ui);
        return;
    }
    sep_line(ui);
    crate::ui::overflow::bar_split_done(ui);
}

/// The line of [`sep`].
fn sep_line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9.0, BAR_H), Sense::hover());
    let x = rect.center().x.round() + 0.5;
    ui.painter().vline(
        x,
        (rect.top() + 2.0)..=(rect.bottom() - 2.0),
        Stroke::new(1.0, crate::theme::Tokens::border()),
    );
}

/// A small label picture before a field.
pub(crate) fn label_pic(ui: &mut Ui, pic: Pic, tip: &str) {
    // A drag on the picture slides the field after it (#3044).
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(16.0, ROW), Sense::DRAG);
    crate::ui::field::label_slides(ui, &resp);
    draw_pic(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(13.0)),
        pic,
        Tokens::icon(),
    );
    resp.rich_tip(tip);
}

/// A row with a label picture and what follows it (a field), all of it
/// showing the tip of `key` (its name and the `key_desc` description).
pub(crate) fn tip_row<R>(ui: &mut Ui, pic: Pic, key: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let tip = crate::ui::tips::keyed(key);
    crate::ui::tips::tip_over(ui, &tip, |ui| {
        row(ui, |ui| {
            draw_label_pic(ui, pic);
            add(ui)
        })
    })
}

/// [`tip_row`] with a text label ("X:") in place of the picture.
pub(crate) fn tip_text_row<R>(
    ui: &mut Ui,
    label: &str,
    key: &str,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let tip = crate::ui::tips::keyed(key);
    crate::ui::tips::tip_over(ui, &tip, |ui| {
        row(ui, |ui| {
            label_text(ui, label);
            add(ui)
        })
    })
}

/// A label picture without a tip of its own.
fn draw_label_pic(ui: &mut Ui, pic: Pic) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(16.0, ROW), Sense::DRAG);
    crate::ui::field::label_slides(ui, &resp);
    draw_pic(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(13.0)),
        pic,
        Tokens::icon(),
    );
}

thread_local! {
    // Set each frame from the settings on the thread that draws.
    static NAMES_ABOVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Customization > Appearance > "Names above the property bar's fields"
/// (#4750).
pub fn set_names_above(on: bool) {
    NAMES_ABOVE.with(|d| d.set(on));
}

fn names_above() -> bool {
    NAMES_ABOVE.with(std::cell::Cell::get)
}

/// The height of a field's name drawn above it, points.
const NAME_ABOVE_H: f32 = 12.0;

/// A field the bar names with words, added by `add`: the name beside it,
/// as the bars have it, or with the option in small letters above it, so
/// the bar takes less width (#4750). Where the name above does not fit
/// (two fields stacked in the bar's height), it stays beside.
pub(crate) fn named<R>(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    if !names_above() || ui.available_height() < ROW + 4.0 + NAME_ABOVE_H {
        ui.label(name);
        return add(ui);
    }
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add(
            egui::Label::new(
                egui::RichText::new(name.trim_end_matches(':'))
                    .size(10.0)
                    .color(Tokens::text_dim()),
            )
            .wrap_mode(egui::TextWrapMode::Extend),
        );
        ui.horizontal(|ui| add(ui)).inner
    })
    .inner
}

/// A text label before a field ("X:", "Units:").
pub(crate) fn label_text(ui: &mut Ui, text: &str) {
    let resp = ui.add_sized(
        [16.0, ROW],
        egui::Label::new(egui::RichText::new(text).size(12.0)).sense(Sense::DRAG),
    );
    crate::ui::field::label_slides(ui, &resp);
}

/// A distance field in the ruler unit, through the drawing scale (a
/// position, a size, an offset); with spin arrows when `step` is given (in
/// the unit). Returns the new value in mm once committed.
pub(crate) fn distance(
    ui: &mut Ui,
    app: &App,
    mm: f64,
    width: f32,
    step: Option<f64>,
) -> Option<f64> {
    distance_in(ui, app, mm, width, step, app.units.world_mm())
}

/// A distance field showing `mm` in units of `unit_mm` millimetres.
fn distance_in(
    ui: &mut Ui,
    app: &App,
    mm: f64,
    width: f32,
    step: Option<f64>,
    unit_mm: f64,
) -> Option<f64> {
    distance_in_mixed(ui, app, mm, width, step, unit_mm, false)
}

/// [`distance`] for a value the selected objects do not share: the field
/// is empty, a typed value goes to all of them.
pub(crate) fn distance_mixed(
    ui: &mut Ui,
    app: &App,
    mm: f64,
    width: f32,
    mixed: bool,
) -> Option<f64> {
    distance_in_mixed(ui, app, mm, width, Some(1.0), app.units.world_mm(), mixed)
}

fn distance_in_mixed(
    ui: &mut Ui,
    app: &App,
    mm: f64,
    width: f32,
    step: Option<f64>,
    unit_mm: f64,
    mixed: bool,
) -> Option<f64> {
    let u = app.units;
    let d = app.settings.precision.min(6) as usize;
    let unit_mm = if unit_mm.is_finite() && unit_mm > 0.0 {
        unit_mm
    } else {
        1.0
    };
    let mut v = mm / unit_mm;
    // The field's own arrows and wheel step by `step` units; the bar had
    // a second pair beside them doing the same (#488).
    let r = ui.add_sized(
        [width, ROW],
        crate::ui::field::NumField::new(&mut v)
            .length_decimals(d)
            .suffix(format!(" {}", u.short()))
            .unit_mm(u.mm())
            .step(step.unwrap_or(1.0))
            .mixed(mixed),
    );
    // Typed values apply with Enter or when the field is left.
    if r.changed() && (mixed || (v * unit_mm - mm).abs() > 1e-12) {
        return Some(v * unit_mm);
    }
    None
}

/// Two rows stacked in the bar's height.
pub(crate) fn stacked<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        Vec2::new(0.0, BAR_H),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            // The second field's top border is the first one's bottom.
            ui.spacing_mut().item_spacing.y = -1.0;
            ui.spacing_mut().interact_size.y = ROW;
            ui.spacing_mut().button_padding.y = 0.0;
            add(ui)
        },
    )
    .inner
}

pub(crate) fn row<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.spacing_mut().button_padding.y = 0.0;
        ui.set_height(ROW);
        add(ui)
    })
    .inner
}

// ----- the page bar -------------------------------------------------------

/// Pick tool with nothing selected: page size, orientation, the pages it
/// applies to, units, nudge and duplicate distances, "treat as filled".
/// The property bar with guidelines selected and no object: the kind of
/// the one selected guideline and its x, y and angle (counted from the
/// ruler origin, as the Guidelines panel shows them), each moving it as
/// typed; with several selected, how many.
pub fn guide_bar(app: &mut App, ui: &mut Ui) {
    use crate::ui::layout_options::GuideKind;
    use tracedraw_core::document::GuideLine;
    let guides = app.page_guides();
    let single = match app.selected_guides.as_slice() {
        [i] => guides.get(*i).cloned(),
        _ => None,
    };
    let Some(g) = single else {
        ui.label(crate::i18n::trf(
            "toolbar.guides_selected",
            &[("n", &app.selected_guides.len().to_string())],
        ));
        return;
    };
    let kind = GuideKind::of(&g.line);
    ui.label(tr(kind.key()));
    sep(ui);
    let (o, _) = g.line.point_and_direction();
    let r = app.to_ruler(o);
    let (mut x, mut y) = (r.x, r.y);
    let mut angle = match g.line {
        GuideLine::Angled { angle, .. } => angle,
        _ => 0.0,
    };
    let mut changed = false;
    let unit = app.units.world_mm();
    if kind != GuideKind::Horizontal {
        if let Some(v) = named(ui, &tr("guides.x"), |ui| {
            distance_in(ui, app, x, 90.0, Some(1.0), unit)
        }) {
            x = v;
            changed = true;
        }
    }
    if kind != GuideKind::Vertical {
        if let Some(v) = named(ui, &tr("guides.y"), |ui| {
            distance_in(ui, app, y, 90.0, Some(1.0), unit)
        }) {
            y = v;
            changed = true;
        }
    }
    if kind == GuideKind::Angled {
        if named(ui, &tr("guides.angle"), |ui| {
            ui.add_sized(
                [70.0, ROW],
                crate::ui::field::NumField::new(&mut angle)
                    .speed(1.0)
                    .max_decimals(2)
                    .suffix("°"),
            )
            .changed()
        }) {
            changed = true;
        }
    }
    if g.locked {
        sep(ui);
        ui.label(tr("guides.locked"));
    }
    if changed {
        let p = app.from_ruler(Point::new(x, y));
        let line = match kind {
            GuideKind::Horizontal => GuideLine::Horizontal { y: p.y },
            GuideKind::Vertical => GuideLine::Vertical { x: p.x },
            GuideKind::Angled => GuideLine::Angled {
                x: p.x,
                y: p.y,
                angle,
            },
        };
        app.set_selected_guide_line(line);
    }
}

/// The page bar's list of sizes: the presets by group, then Custom
/// (#650), which is the one ticked when the page matches no preset and
/// opens the Page Size dialog with the page's width and height to type
/// any size, and Edit This List, which opens Document Setup > Page Size
/// to save or delete sizes.
fn page_size_list(app: &mut App, ui: &mut Ui, current: &str, size: Size) {
    let saved = app.settings.page_sizes.clone();
    if let Some((_, s)) = crate::ui::dialogs::paper_preset_menu(ui, current, &saved) {
        let landscape = size.width > size.height;
        let s = if landscape {
            Size::new(s.height.max(s.width), s.height.min(s.width))
        } else {
            Size::new(s.width.min(s.height), s.width.max(s.height))
        };
        resize_pages(app, s);
        app.fit_pending = true;
    }
    ui.separator();
    let custom = crate::ui::dialogs::paper_name(size, &saved).is_none();
    if ui
        .iselectable(custom, "toolbar.custom_page")
        .clicked()
    {
        app.dialog = crate::ui::dialogs::Dialog::PageSize {
            width: size.width,
            height: size.height,
            all_pages: app.settings.page_size_all,
        };
    }
    if ui.ibutton("toolbar.edit_page_sizes").clicked() {
        app.dialog = crate::ui::dialogs::Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::PageSize;
        ui.close();
    }
}

/// Autofit Page's popup (there is one property bar).
pub(crate) fn autofit_popup_id() -> egui::Id {
    egui::Id::new("autofit_page_popup")
}

pub fn page_bar(app: &mut App, ui: &mut Ui) {
    let size = app.page_size();
    let current = crate::ui::dialogs::paper_name(size, &app.settings.page_sizes)
        .unwrap_or_else(|| tr("toolbar.custom"));
    ui.allocate_ui_with_layout(
        Vec2::new(200.0, BAR_H),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            crate::ui::keynav::ComboBox::from_id_salt("page_size_bar")
                .selected_text(current.clone())
                .width(192.0)
                .height(400.0)
                .show_ui(ui, |ui| page_size_list(app, ui, &current, size))
                .response
                .rich_tip(crate::ui::tips::keyed("toolbar.page_size"));
        },
    );
    let mut new_size = None;
    stacked(ui, |ui| {
        tip_row(ui, Pic::PageWidth, "toolbar.page_width", |ui| {
            if let Some(w) = distance(ui, app, size.width, 92.0, Some(1.0)) {
                new_size = Some(Size::new(w, size.height));
            }
        });
        tip_row(ui, Pic::PageHeight, "toolbar.page_height", |ui| {
            if let Some(h) = distance(ui, app, size.height, 92.0, Some(1.0)) {
                new_size = Some(Size::new(size.width, h));
            }
        });
    });
    if let Some(s) = new_size {
        if s.width > 0.1 && s.height > 0.1 {
            resize_pages(app, s);
        }
    }
    // Fit page to drawing, as Layout has it (#236); pale on an empty
    // page, or with All Pages on when no page has anything on it.
    let has_objects = |p: &tracedraw_core::Page| p.layers.iter().any(|l| !l.shapes.is_empty());
    let has_objects = if app.settings.page_size_all {
        app.doc().pages.iter().any(has_objects)
    } else {
        app.doc().page(app.page).ok().is_some_and(has_objects)
    };
    // Autofit Page: a popup with the margin to leave around the drawing
    // (kept in the preferences) and the button that fits the page.
    let fit = pic_button(
        ui,
        Pic::FitPage,
        &tr("toolbar.fit_page_tip"),
        has_objects,
        false,
    );
    let popup_id = autofit_popup_id();
    // Just opened: the margin field takes the keys, its value selected,
    // so a number typed replaces it and Enter fits the page (#4407).
    let mut focus_margin = false;
    if fit.clicked() {
        egui::Popup::toggle_id(ui.ctx(), popup_id);
        focus_margin = egui::Popup::is_id_open(ui.ctx(), popup_id);
    }
    let ctx = ui.ctx().clone();
    let mut fitted = false;
    // Clicks inside (the margin field, the Live preview box) keep it
    // open, so the preview can be switched and watched (#659).
    egui::Popup::new(popup_id, ctx.clone(), fit.rect, ui.layer_id())
        .open_memory(None)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(190.0);
            // The Live preview box on the margin's row, right of the field.
            ui.horizontal(|ui| {
                ui.label(tr("toolbar.fit_margin"));
                ui.add_space(8.0);
                let unit = app.units.mm();
                let mut v = app.settings.fit_page_margin.max(0.0) / unit;
                let r = ui.add_sized(
                    [88.0, ROW],
                    crate::ui::field::NumField::new(&mut v)
                        .length_decimals(app.settings.precision.min(6) as usize)
                        .suffix(format!(" {}", app.units.short()))
                        .unit_mm(unit)
                        .step(1.0)
                        .focus(focus_margin),
                );
                if r.changed() {
                    app.settings.fit_page_margin = (v * unit).max(0.0);
                }
                // Enter in the field applies the margin and fits the page.
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    fitted = true;
                }
                ui.add_space(6.0);
                ui.checkbox(
                    &mut app.settings.fit_page_preview,
                    tr("toolbar.autofit_live_preview"),
                );
            });
            // Enter with nothing in the popup holding the keys fits too.
            if ui.memory(|m| m.focused().is_none())
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                fitted = true;
            }
            ui.add_space(4.0);
            if ui
                .add_sized(
                    Vec2::new(ui.available_width(), 24.0),
                    crate::ui::btn_icons::Ib::new("toolbar.autofit_page"),
                )
                .clicked()
            {
                fitted = true;
            }
        });
    // While the popup is open the page it would make shows on the canvas,
    // following the margin as it is typed (#594), unless Live preview is
    // off (#659).
    let preview = app.settings.fit_page_preview && egui::Popup::is_id_open(&ctx, popup_id);
    app.autofit_preview = preview.then(|| {
        (
            app.settings.fit_page_margin.max(0.0),
            ctx.cumulative_frame_nr(),
        )
    });
    if fitted {
        app.autofit_pages(app.settings.fit_page_margin, app.settings.page_size_all);
        app.fit_pending = true;
        egui::Popup::close_id(&ctx, popup_id);
    }
    sep(ui);
    let portrait = size.height >= size.width;
    if pic_button(ui, Pic::Portrait, &tr("dialog.portrait"), true, portrait).clicked() && !portrait
    {
        turn_pages(app, size);
    }
    if pic_button(ui, Pic::Landscape, &tr("dialog.landscape"), true, !portrait).clicked()
        && portrait
    {
        turn_pages(app, size);
    }
    sep(ui);
    if pic_button(
        ui,
        Pic::AllPages,
        &tr("toolbar.all_pages_tip"),
        true,
        app.settings.page_size_all,
    )
    .clicked()
    {
        app.settings.page_size_all = true;
    }
    if pic_button(
        ui,
        Pic::CurrentPage,
        &tr("toolbar.current_page_tip"),
        true,
        !app.settings.page_size_all,
    )
    .clicked()
    {
        app.settings.page_size_all = false;
    }
    sep(ui);
    ui.label(tr("toolbar.units_label"));
    let mut u = app.units;
    crate::ui::keynav::ComboBox::from_id_salt("units_bar")
        .selected_text(u.label())
        .width(120.0)
        .height(400.0)
        .show_ui(ui, |ui| {
            for v in Units::ALL {
                ui.selectable_value(&mut u, v, v.label());
            }
        })
        .response
        .rich_tip(crate::ui::tips::keyed("toolbar.units"));
    app.units = u;
    crate::ui::dimension_bar::drawing_scale_combo(app, ui, "page_drawing_scale");
    sep(ui);
    nudge_part(app, ui);
    sep(ui);
    let dup = app.duplicate_offset;
    let mut new_dup = None;
    stacked(ui, |ui| {
        tip_row(ui, Pic::DupX, "toolbar.duplicate_x_tip", |ui| {
            if let Some(x) = distance(ui, app, dup.x, 92.0, Some(0.1)) {
                new_dup = Some(tracedraw_core::geometry::Vec2::new(x, dup.y));
            }
        });
        tip_row(ui, Pic::DupY, "toolbar.duplicate_y_tip", |ui| {
            if let Some(y) = distance(ui, app, dup.y, 92.0, Some(0.1)) {
                new_dup = Some(tracedraw_core::geometry::Vec2::new(dup.x, y));
            }
        });
    });
    if let Some(d) = new_dup {
        app.duplicate_offset = d;
    }
    sep(ui);
    let filled = app.settings.treat_all_filled;
    if pic_button(
        ui,
        Pic::TreatFilled,
        &tr("options.treat_all_filled"),
        true,
        filled,
    )
    .clicked()
    {
        app.settings.treat_all_filled = !filled;
    }
}

/// The nudge distances the arrow keys move the selection by: Nudge, then
/// Super nudge (Shift) over Micro nudge (Ctrl), the values Document
/// Options > Rulers sets, here with nothing selected and with objects
/// selected so they change without opening the dialog (#2608).
pub fn nudge_part(app: &mut App, ui: &mut Ui) {
    tip_row(ui, Pic::Nudge, "toolbar.nudge_tip", |ui| {
        if let Some(n) = distance(ui, app, app.nudge_mm, 84.0, Some(0.1)) {
            if n > 0.0 {
                app.nudge_mm = n;
            }
        }
        nudge_presets_menu(app, ui);
    });
    let (sup, micro) = (app.settings.super_nudge_mm, app.settings.micro_nudge_mm);
    let (mut new_sup, mut new_micro) = (None, None);
    stacked(ui, |ui| {
        tip_row(ui, Pic::SuperNudge, "toolbar.super_nudge_tip", |ui| {
            new_sup = distance(ui, app, sup, 84.0, Some(0.1));
        });
        tip_row(ui, Pic::MicroNudge, "toolbar.micro_nudge_tip", |ui| {
            new_micro = distance(ui, app, micro, 84.0, Some(0.01));
        });
    });
    if let Some(v) = new_sup.filter(|v| *v > 0.0) {
        app.settings.super_nudge_mm = v;
    }
    if let Some(v) = new_micro.filter(|v| *v > 0.0) {
        app.settings.micro_nudge_mm = v;
    }
}

/// The list beside the Nudge field (#4797): the kept distances, one click
/// each, and the commands that keep or drop the current one.
fn nudge_presets_menu(app: &mut App, ui: &mut Ui) {
    ui.menu_button("\u{23F7}", |ui| {
        let units = app.units;
        let mut pick = None;
        for &mm in &app.settings.nudge_presets_mm {
            let on = (mm - app.nudge_mm).abs() < 1e-9;
            if ui
                .selectable_label(on, format!("{} {}", fmt_number(units.world_from_mm(mm)), units.short()))
                .clicked()
            {
                pick = Some(mm);
                ui.close();
            }
        }
        if let Some(mm) = pick {
            app.nudge_mm = mm;
        }
        if !app.settings.nudge_presets_mm.is_empty() {
            ui.separator();
        }
        let kept = app.nudge_preset_kept();
        if ui
            .add_enabled(!kept, crate::ui::btn_icons::Ib::new("toolbar.nudge_add"))
            .rich_tip(crate::ui::tips::keyed("toolbar.nudge_add"))
            .clicked()
        {
            app.keep_nudge_preset();
            ui.close();
        }
        if ui
            .add_enabled(kept, crate::ui::btn_icons::Ib::new("toolbar.nudge_remove"))
            .rich_tip(crate::ui::tips::keyed("toolbar.nudge_remove"))
            .clicked()
        {
            app.drop_nudge_preset();
            ui.close();
        }
    })
    .response
    .rich_tip(crate::ui::tips::keyed("toolbar.nudge_presets"));
}

/// A number with only the decimals it needs, at most four.
fn fmt_number(v: f64) -> String {
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" { "0".into() } else { s.to_string() }
}

impl App {
    /// Whether the current nudge distance is in the kept list.
    pub fn nudge_preset_kept(&self) -> bool {
        self.settings.nudge_presets_mm.iter().any(|m| (m - self.nudge_mm).abs() < 1e-9)
    }

    /// Keep the current nudge distance in the list, smallest first.
    pub fn keep_nudge_preset(&mut self) {
        if self.nudge_mm > 0.0 && !self.nudge_preset_kept() {
            let list = &mut self.settings.nudge_presets_mm;
            list.push(self.nudge_mm);
            list.sort_by(f64::total_cmp);
            list.truncate(20);
        }
    }

    /// Layout > Nudge Distance: its window, on the distance now.
    pub fn open_nudge_distance(&mut self) {
        let v = self.units.world_from_mm(self.nudge_mm);
        self.dialog = crate::ui::dialogs::Dialog::NudgeDistance {
            text: fmt_number(v),
            focused: false,
        };
    }

    /// Take the current nudge distance out of the list.
    pub fn drop_nudge_preset(&mut self) {
        let n = self.nudge_mm;
        self.settings.nudge_presets_mm.retain(|m| (m - n).abs() >= 1e-9);
    }
}

/// The Drop Shadow bar's feather direction, edges and merge mode.
pub const MORE_SHADOW_FEATHER: &str = "shadow_feather";
/// The Dimension tools' prefix and suffix fields.
pub const MORE_DIM_TEXT: &str = "dimension_text";
/// The Dimension tools' drawing scale list.
pub const MORE_DIM_SCALE: &str = "dimension_scale";
/// The Shape tool's bulge field and button.
pub const MORE_NODE_BULGE: &str = "node_bulge";
/// The Shape tool's stretch, rotate and align node buttons.
pub const MORE_NODE_TRANSFORM: &str = "node_transform";
/// The Shape tool's reflect and elastic buttons.
pub const MORE_NODE_REFLECT: &str = "node_reflect";
/// The Action Lines tool's length, width and spacing variations and taper.
pub const MORE_ACTION_VARIATION: &str = "action_variation";
/// The nudge distances of the object bar.
pub const MORE_NUDGE: &str = "nudge";
/// The seven shaping buttons, one drop-down otherwise.
pub const MORE_SHAPING: &str = "shaping";
/// Where the groups taken off the bar are kept in `settings.bar_items`.
/// Every group is on the bar unless taken off with "···" (0.55.1: the
/// groups of #4568 waited under "···" by default, which hid the shaping
/// buttons and the nudge distances; a new key, so they all come back).
const OFF_BAR: &str = "property_off_bar";

/// Whether the group `id` is on the property bar rather than under its
/// "..." button (#4568).
pub fn on_bar(app: &App, id: &str) -> bool {
    !app.settings
        .bar_items
        .get(OFF_BAR)
        .is_some_and(|ids| ids.iter().any(|i| i == id))
}

/// Put the group `id` on the property bar, or under "...".
pub fn set_on_bar(app: &mut App, id: &str, on: bool) {
    let ids = app.settings.bar_items.entry(OFF_BAR.to_string()).or_default();
    ids.retain(|i| i != id);
    if !on {
        ids.push(id.to_string());
    }
    if ids.is_empty() {
        app.settings.bar_items.remove(OFF_BAR);
    }
}

/// The More button ("···") at the end of the object bar (#4568): the controls
/// kept off the bar (the nudge distances), and for each group a box that
/// puts it on the bar.
pub fn more_button(app: &mut App, ui: &mut Ui) {
    more_menu(
        app,
        ui,
        "object",
        &[
            (MORE_NUDGE, "toolbar.nudge_tip", true),
            // Ticked, the seven commands are buttons of their own; the box
            // said "Combine Shapes", which read as "put them together" and
            // so seemed to work the wrong way round (#4810).
            (MORE_SHAPING, "bars.shaping_separate", false),
        ],
        |app, ui, id| {
            if id == MORE_NUDGE {
                ui.horizontal(|ui| nudge_part(app, ui));
            }
        },
    );
}

/// A tool bar's More button ("···", #4568): under it, the less used
/// groups of controls that are not on the bar, each under its name and
/// drawn by `body` (the groups whose `bool` is false only change how they
/// look on the bar and have nothing to draw here), then Show on the Bar
/// with a box for each group, and Reset, which puts them all back on it.
/// `salt` keeps the popups of the bars apart.
pub fn more_menu(
    app: &mut App,
    ui: &mut Ui,
    salt: &str,
    groups: &[(&str, &str, bool)],
    mut body: impl FnMut(&mut App, &mut Ui, &str),
) {
    let r = ui
        .add(egui::Button::new(egui::RichText::new("···").size(16.0)))
        .rich_tip(crate::ui::tips::pair("bars.more_controls", "bars.more_controls_tip"));
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("more_menu_button", salt)), r.rect));
    egui::Popup::menu(&r)
        .id(egui::Id::new(("bar_more_menu", salt)))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(220.0);
            for &(id, key, has_body) in groups {
                if has_body && !on_bar(app, id) {
                    ui.label(egui::RichText::new(tr(key)).strong());
                    body(app, ui, id);
                    ui.separator();
                }
            }
            ui.label(egui::RichText::new(tr("bars.show_on_bar")).strong());
            for &(id, key, _) in groups {
                let mut on = on_bar(app, id);
                if ui.checkbox(&mut on, tr(key)).changed() {
                    set_on_bar(app, id, on);
                }
            }
            let any = groups.iter().any(|(id, _, _)| !on_bar(app, id));
            if ui
                .add_enabled(any, crate::ui::btn_icons::Ib::new("bars.more_reset"))
                .rich_tip(tr("bars.more_reset_tip"))
                .clicked()
            {
                for (id, _, _) in groups {
                    set_on_bar(app, id, true);
                }
            }
        });
}

/// Resize the current page, or every page when "all pages" is on, as one
/// undo step.
/// Portrait or Landscape on the property bar: the pages turned, the zoom
/// and the page's centre on screen kept (#3434).
pub fn turn_pages(app: &mut App, size: Size) {
    app.keeping_page_centre(|app| resize_pages(app, Size::new(size.height, size.width)));
}

pub fn resize_pages(app: &mut App, size: Size) {
    let pages: Vec<_> = if app.settings.page_size_all {
        app.doc().pages.iter().map(|p| p.id).collect()
    } else {
        vec![app.page]
    };
    app.resize_pages_about_centre(&pages, size, "Page Size");
}

// ----- the object bar ---------------------------------------------------

/// The reference point the X and Y fields show: (column, row) of the 3 x 3
/// object origin selector, (1, 1) the centre.
pub fn origin_point(b: tracedraw_core::geometry::Rect, origin: (u8, u8)) -> Point {
    let x = match origin.0 {
        0 => b.x0,
        1 => b.center().x,
        _ => b.x1,
    };
    // Row 0 is the top (largest y).
    let y = match origin.1 {
        0 => b.y1,
        1 => b.center().y,
        _ => b.y0,
    };
    Point::new(x, y)
}

/// The 3 x 3 object origin selector.
fn origin_selector(ui: &mut Ui, app: &mut App) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, BAR_H), Sense::click());
    let resp = resp.rich_tip(tr("toolbar.object_origin"));
    let cell = 5.0;
    let gap = 2.0;
    let total = cell * 3.0 + gap * 2.0;
    let o = Pos2::new(
        (rect.center().x - total / 2.0).round(),
        (rect.center().y - total / 2.0).round(),
    );
    for j in 0..3u8 {
        for i in 0..3u8 {
            let r = Rect::from_min_size(
                o + Vec2::new(i as f32 * (cell + gap), j as f32 * (cell + gap)),
                Vec2::splat(cell),
            );
            if app.object_origin == (i, j) {
                ui.painter().rect_filled(r, 0.0, Tokens::icon());
            } else {
                ui.painter()
                    .rect_filled(r, 0.0, crate::theme::Tokens::field());
                ui.painter().rect_stroke(
                    r,
                    0.0,
                    Stroke::new(1.0, Tokens::icon()),
                    egui::StrokeKind::Inside,
                );
            }
            if resp.clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    if r.expand(gap / 2.0).contains(p) {
                        app.object_origin = (i, j);
                    }
                }
            }
        }
    }
}

/// The move, scale, turn or slant the Pick tool is dragging now, which
/// the document takes only on release: the bar shows it live (#4468).
fn live_drag(app: &App) -> Option<Affine> {
    if !app.transforming() {
        return None;
    }
    match &app.drag {
        crate::app::Drag::Move { total, .. } => Some(Affine::translate(*total)),
        crate::app::Drag::MoveGuide { .. } => None,
        d => app.preview_transform_of(d),
    }
}

/// The selection's box `b` with `t` applied. A move or a scale along
/// the page's axes takes the box's corners exactly; a turn or a slant
/// takes each object's outline through it (the box widens as the
/// outlines do), or the corners for a large selection.
fn live_bounds(app: &App, b: GeoRect, t: Affine) -> GeoRect {
    use tracedraw_core::geometry::Shape as _;
    let [a, bb, c, d, _, _] = t.as_coeffs();
    let axis_aligned = bb.abs() < 1e-12 && c.abs() < 1e-12 && a > 0.0 && d > 0.0;
    let shapes = app.selected_rc();
    if !axis_aligned && shapes.len() <= 64 {
        let doc = app.doc();
        let mut out: Option<GeoRect> = None;
        for s in shapes.iter() {
            let parent = doc.parent_transform(s.id).unwrap_or(Affine::IDENTITY);
            let r = (t * parent * s.transform * s.local_path()).bounding_box();
            if r.width().is_finite() && r.height().is_finite() {
                out = Some(out.map_or(r, |o| o.union(r)));
            }
        }
        if let Some(r) = out {
            return r;
        }
    }
    let p = |x: f64, y: f64| t * Point::new(x, y);
    GeoRect::from_points(p(b.x0, b.y0), p(b.x1, b.y1))
        .union_pt(p(b.x1, b.y0))
        .union_pt(p(b.x0, b.y1))
}

/// The rotation of the single selected object (degrees), from its
/// transform (and the turn being dragged, #4468).
fn selection_angle(app: &App) -> f64 {
    let shapes = app.selected_rc();
    let live = live_drag(app);
    let angle_of = |t: Affine| {
        let c = t.as_coeffs();
        c[1].atan2(c[0]).to_degrees()
    };
    let tidy = |a: f64| if a.abs() < 1e-9 { 0.0 } else { a };
    let Some(first) = shapes.first() else {
        return 0.0;
    };
    // Several objects show their angle when they all have the same one,
    // and while being turned the angle they are turned by when they had
    // different ones; the field stayed at 0 for several objects (#5504).
    let lead = angle_of(live.unwrap_or(Affine::IDENTITY) * first.transform);
    let same = shapes.iter().skip(1).all(|s| {
        let d = (angle_of(live.unwrap_or(Affine::IDENTITY) * s.transform) - lead).rem_euclid(360.0);
        d.min(360.0 - d) < 1e-3
    });
    if same {
        tidy(lead)
    } else {
        tidy(live.map_or(0.0, angle_of))
    }
}

/// Position, size, scale, rotation and mirroring of the selection.
/// The rotation angle: the selection's own, turned by what is typed or
/// stepped, each arrow click or wheel turn on its own, about the centre of
/// rotation the user moved, else about `refp` (#2478: a typed angle
/// turned about the box's centre even with the centre of rotation moved).
fn rotation_field(app: &mut App, ui: &mut Ui, refp: Point) -> egui::Response {
    let refp = app.moved_rotation_center().unwrap_or(refp);
    let angle = if drawn_box(app).is_some() {
        0.0
    } else {
        selection_angle(app)
    };
    let mut a = angle;
    let r = ui.add_sized(
        [64.0, ROW + 4.0],
        crate::ui::field::NumField::new(&mut a)
            .speed(1.0)
            .fixed_decimals(1)
            .suffix(" \u{00B0}"),
    );
    if r.changed() && (a - angle).abs() > 1e-9 {
        app.transform_selection(
            Affine::translate(refp.to_vec2())
                * Affine::rotate((a - angle).to_radians())
                * Affine::translate(-refp.to_vec2()),
        );
    }
    r
}

/// The scale that takes a selection `now` wide and high to the size
/// typed, `to`. A side with no size (a horizontal line's height, a
/// vertical line's width) cannot scale and stays as it is, so the other
/// side can still be typed (#2762). `None` when nothing would change.
pub(crate) fn size_scale(now: (f64, f64), to: (f64, f64)) -> Option<(f64, f64)> {
    let axis = |old: f64, new: f64| -> Option<f64> {
        if old <= 1e-9 {
            Some(1.0)
        } else if new > 1e-6 {
            Some(new / old)
        } else {
            None
        }
    };
    let f = (axis(now.0, to.0)?, axis(now.1, to.1)?);
    ((f.0 - 1.0).abs() > 1e-12 || (f.1 - 1.0).abs() > 1e-12).then_some(f)
}

/// A percentage follows a single object's own axes. Several objects
/// retain the property bar's relative page-axis scaling.
fn percentage_scale_transform(app: &App, sx: f64, sy: f64, reference: Point) -> Option<Affine> {
    if !sx.is_finite()
        || !sy.is_finite()
        || sx <= 0.0
        || sy <= 0.0
        || !reference.x.is_finite()
        || !reference.y.is_finite()
    {
        return None;
    }
    let shapes = app.selected_rc();
    let scale = Affine::scale_non_uniform(sx, sy);
    let linear = match shapes.as_slice() {
        [shape] if sx != sy => {
            let [a, b, c, d, _, _] = shape.transform.as_coeffs();
            let basis = Affine::new([a, b, c, d, 0.0, 0.0]);
            let (x, y) = tracedraw_core::document::axis_scale(basis);
            let determinant = basis.determinant();
            if !basis.as_coeffs().iter().all(|v| v.is_finite())
                || !determinant.is_finite()
                || determinant.abs() <= 1e-12 * x * y
            {
                return None;
            }
            basis * scale * basis.inverse()
        }
        _ => scale,
    };
    let transform =
        Affine::translate(reference.to_vec2()) * linear * Affine::translate(-reference.to_vec2());
    (transform.as_coeffs().iter().all(|v| v.is_finite())
        && shapes.iter().all(|shape| {
            (transform * shape.transform)
                .as_coeffs()
                .iter()
                .all(|v| v.is_finite())
        }))
    .then_some(transform)
}

/// The box of the shape being drawn with a shape tool, which the bar
/// shows while the pointer drags it out (#4424).
pub(crate) fn drawn_box(app: &App) -> Option<GeoRect> {
    use tracedraw_core::geometry::Shape as _;
    let crate::app::Drag::Box {
        start,
        current,
        from_center,
    } = app.drag
    else {
        return None;
    };
    // The bars ask up to four times a frame for the same drag: the box is
    // worked out once for it (#4771).
    type Key = (u64, u64, u64, u64, bool, crate::tools::Tool, u64, u64);
    thread_local! {
        static LAST: std::cell::Cell<Option<(Key, Option<GeoRect>)>> = const { std::cell::Cell::new(None) };
    }
    let key: Key = (
        start.x.to_bits(),
        start.y.to_bits(),
        current.x.to_bits(),
        current.y.to_bits(),
        from_center,
        app.tool,
        app.engine.revision(),
        app.engine.instance(),
    );
    if let Some((k, b)) = LAST.with(|c| c.get()) {
        if k == key {
            return b;
        }
    }
    let b = app
        .creation_preview(start, current, from_center)
        .map(|p| p.bounding_box())
        .filter(|b| b.width().is_finite() && b.height().is_finite());
    LAST.with(|c| c.set(Some((key, b))));
    b
}

/// The box the property bar shows: the selection's, where the drag has
/// it while it is dragged (#4468: the values stayed as they were until
/// the release).
pub(crate) fn shown_selection_bounds(app: &App) -> Option<GeoRect> {
    if let Some(b) = drawn_box(app) {
        return Some(b);
    }
    let b = app.selection_bounds()?;
    Some(live_drag(app).map_or(b, |t| live_bounds(app, b, t)))
}

pub fn object_bar(app: &mut App, ui: &mut Ui) {
    let Some(b) = shown_selection_bounds(app) else {
        return;
    };
    let live = live_drag(app);
    origin_selector(ui, app);
    let o = app.ruler_origin();
    let refp = origin_point(b, app.object_origin);
    let mut moved: Option<Point> = None;
    stacked(ui, |ui| {
        tip_text_row(ui, "X:", "toolbar.object_x", |ui| {
            if let Some(x) = distance(ui, app, refp.x - o.x, 100.0, None) {
                moved = Some(Point::new(x + o.x, refp.y));
            }
        });
        tip_text_row(ui, "Y:", "toolbar.object_y", |ui| {
            if let Some(y) = distance(ui, app, refp.y - o.y, 100.0, None) {
                moved = Some(Point::new(refp.x, y + o.y));
            }
        });
    });
    if let Some(p) = moved {
        app.transform_selection(Affine::translate(p - refp));
    }
    // Size, about the reference point; the lock keeps proportions.
    let (w, h) = (b.width(), b.height());
    let mut size: Option<(f64, f64)> = None;
    let locked = app.scale_locked;
    stacked(ui, |ui| {
        tip_row(ui, Pic::Width, "toolbar.object_width", |ui| {
            if let Some(nw) = distance(ui, app, w, 92.0, None) {
                let nh = if locked && w > 1e-9 { h * nw / w } else { h };
                size = Some((nw, nh));
            }
        });
        tip_row(ui, Pic::Height, "toolbar.object_height", |ui| {
            if let Some(nh) = distance(ui, app, h, 92.0, None) {
                let nw = if locked && h > 1e-9 { w * nh / h } else { w };
                size = Some((nw, nh));
            }
        });
    });
    // Scale factors: one object shows how far it is scaled from the size
    // it was drawn or imported at (#2693); several show 100%. A value
    // typed scales the selection from what it shows.
    let drawing = drawn_box(app).is_some();
    let shown = if drawing {
        (100.0, 100.0)
    } else {
        app.scale_shown_with(live)
    };
    let mut scale: Option<Affine> = None;
    stacked(ui, |ui| {
        for horizontal in [true, false] {
            let key = if horizontal {
                "toolbar.scale_x"
            } else {
                "toolbar.scale_y"
            };
            let now = if horizontal { shown.0 } else { shown.1 };
            crate::ui::tips::tip_over(ui, crate::ui::tips::keyed(key), |ui| {
                row(ui, |ui| {
                    let mut pct = now;
                    let r = ui.add_sized(
                        [64.0, ROW],
                        crate::ui::field::NumField::new(&mut pct)
                            .speed(0.5)
                            .fixed_decimals(1)
                            .suffix(" %"),
                    );
                    if r.changed() && (pct - now).abs() > 1e-9 && pct > 0.0 && now > 1e-9 {
                        let f = pct / now;
                        let (sx, sy) = if locked {
                            (f, f)
                        } else if horizontal {
                            (f, 1.0)
                        } else {
                            (1.0, f)
                        };
                        scale = percentage_scale_transform(app, sx, sy, refp);
                    }
                })
            });
        }
    });
    // The lock over the 100% button, which makes the size as it is now
    // read 100% in the scale fields (#2761); stacked so the bar keeps its
    // width.
    stacked(ui, |ui| {
        let w = btn().max(30.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, ROW), Sense::click());
        frame(ui, rect, resp.hovered(), locked);
        draw_pic(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(ROW - 4.0)),
            Pic::Lock(locked),
            icon_color(true),
        );
        if resp.rich_tip(tr("toolbar.lock_ratio")).clicked() {
            app.scale_locked = !locked;
        }
        if ui
            .add_sized(
                [w, ROW],
                egui::Button::new(egui::RichText::new("100%").size(10.0))
                    .wrap_mode(egui::TextWrapMode::Extend),
            )
            .rich_tip(crate::ui::tips::keyed("toolbar.scale_set_100"))
            .clicked()
        {
            app.set_scale_as_100();
        }
    });
    if let Some((nw, nh)) = size {
        if let Some((sx, sy)) = size_scale((w, h), (nw, nh)) {
            scale = Some(
                Affine::translate(refp.to_vec2())
                    * Affine::scale_non_uniform(sx, sy)
                    * Affine::translate(-refp.to_vec2()),
            );
        }
    }
    if let Some(transform) = scale {
        app.transform_selection(transform);
    }
    sep(ui);
    crate::ui::tips::tip_over(ui, crate::ui::tips::keyed("toolbar.rotation_angle"), |ui| {
        draw_label_pic(ui, Pic::Rotate);
        rotation_field(app, ui, refp);
    });
    sep(ui);
    if pic_button(ui, Pic::MirrorH, &tr("toolbar.mirror_h"), true, false).clicked() {
        app.mirror(true);
    }
    if pic_button(ui, Pic::MirrorV, &tr("toolbar.mirror_v"), true, false).clicked() {
        app.mirror(false);
    }
}

/// Outline widths the list offers in millimetres.
pub(crate) const OUTLINE_WIDTHS_MM: [f64; 10] =
    [0.1, 0.2, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0];
/// ... in points.
const OUTLINE_WIDTHS_PT: [f64; 13] = [
    0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 10.0, 12.0, 16.0,
];
/// ... in inches.
const OUTLINE_WIDTHS_IN: [f64; 9] = [0.003, 0.005, 0.01, 0.015, 0.02, 0.03, 0.05, 0.08, 0.1];
/// ... in pixels.
const OUTLINE_WIDTHS_PX: [f64; 10] = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 16.0];

/// The units an outline width can be shown and typed in.
pub const OUTLINE_UNITS: [Units; 5] = [
    Units::Points,
    Units::Millimeters,
    Units::Centimeters,
    Units::Inches,
    Units::Pixels,
];

/// The widths the outline width lists offer in unit `u`: round values in
/// that unit, given back in millimetres (the model's unit). The property
/// bar, the callout bar and the Outline Pen dialog all offer this one list.
pub fn outline_width_presets(u: Units) -> Vec<f64> {
    let list: &[f64] = match u {
        Units::Points => &OUTLINE_WIDTHS_PT,
        Units::Inches => &OUTLINE_WIDTHS_IN,
        Units::Pixels => &OUTLINE_WIDTHS_PX,
        _ => return OUTLINE_WIDTHS_MM.to_vec(),
    };
    list.iter().map(|v| u.to_mm(*v)).collect()
}

/// Decimals an outline width shows in unit `u`.
fn outline_decimals(u: Units) -> usize {
    match u {
        Units::Pixels => 1,
        Units::Points => 2,
        Units::Inches => 4,
        _ => 3,
    }
}

/// An outline width (mm) as a number in unit `u`, without the unit
/// ("0.75"): what the Outline Pen dialog's list shows beside its unit box.
pub fn outline_width_number(w: f64, u: Units) -> String {
    crate::ui::field::format_number(u.from_mm(w), false, 0, Some(outline_decimals(u)))
}

/// An outline width (mm) in unit `u`, as the lists show it ("0.75 pt").
pub fn outline_width_label(w: f64, u: Units) -> String {
    format!("{} {}", outline_width_number(w, u), u.short())
}

/// Text for an outline width in the outline unit ("Hairline", "None").
pub fn outline_text(app: &App, width: Option<f64>) -> String {
    match width {
        None => tr("toolbar.none"),
        Some(w) if w <= tracedraw_core::Stroke::HAIRLINE + 1e-9 => tr("toolbar.hairline"),
        Some(w) => outline_width_label(w, app.outline_units()),
    }
}

/// The outline unit picker (points, millimetres, ...), next to a width.
pub(crate) fn outline_unit_combo(ui: &mut Ui, salt: &str, current: Units) -> Option<Units> {
    let mut picked = None;
    crate::ui::keynav::ComboBox::from_id_salt(salt)
        .selected_text(current.short())
        .width(44.0)
        .show_ui(ui, |ui| {
            for u in OUTLINE_UNITS {
                if ui.selectable_label(u == current, u.short()).clicked() {
                    picked = Some(u);
                }
            }
        })
        .response
        .rich_tip(tr("toolbar.outline_units"));
    picked
}

/// What an outline width box's text asks for: no outline (`Some(None)`),
/// a width in millimetres, or nothing readable. Words are "none" and
/// "hairline" (in English or the interface language); numbers are in
/// `units` unless a unit is typed after them.
pub(crate) fn parse_outline_width(text: &str, units: Units) -> Option<Option<f64>> {
    let t = text.trim();
    let is = |key: &str, en: &str| t.eq_ignore_ascii_case(en) || t.eq_ignore_ascii_case(&tr(key));
    if t.is_empty() || is("toolbar.none", "none") {
        return Some(None);
    }
    if is("toolbar.hairline", "hairline") {
        return Some(Some(tracedraw_core::Stroke::HAIRLINE));
    }
    let v = crate::ui::field::parse(t, Some(units.mm()))?;
    let mm = units.to_mm(v);
    (mm.is_finite() && mm >= 0.0).then(|| {
        if mm <= tracedraw_core::Stroke::HAIRLINE {
            Some(tracedraw_core::Stroke::HAIRLINE)
        } else {
            Some(mm.min(1000.0))
        }
    })
}

/// The widest outline the wheel steps to, mm (what a typed width is
/// held to).
const OUTLINE_WHEEL_MAX_MM: f64 = 1000.0;

/// The width the wheel steps to from `width` in the outline width list
/// (no outline, hairline, then the widths of unit `u`): the next one up
/// (wheel up) or down. Past the list's widest width the wheel goes on in
/// steps of the list's last gap (16, 20, 24 pt and on), up to 1000 mm; it
/// stopped at the widest (16 pt), so wider outlines had to be typed
/// (#3050). `None` at the end (#663).
pub(crate) fn outline_width_step(width: Option<f64>, up: bool, u: Units) -> Option<Option<f64>> {
    let hair = tracedraw_core::Stroke::HAIRLINE;
    let presets = outline_width_presets(u);
    let list: Vec<Option<f64>> = [None, Some(hair)]
        .into_iter()
        .chain(presets.iter().copied().map(Some))
        .collect();
    // Where `width` falls among the list's widths (no outline below all).
    let key = |w: Option<f64>| w.map_or(-1.0, |w| w.max(hair));
    let at = key(width);
    let eps = 1e-9;
    // Beyond the widest: a grid of the last gap, in the unit's own
    // numbers so the steps read round.
    let n = presets.len();
    if n >= 2 {
        let last = u.from_mm(presets[n - 1]);
        let gap = last - u.from_mm(presets[n - 2]);
        let v = u.from_mm(at.max(0.0));
        let max = u.from_mm(OUTLINE_WHEEL_MAX_MM);
        if gap > 0.0 && v > last - eps * last.max(1.0) {
            let k = (v - last) / gap;
            let on = (k - k.round()).abs() < 1e-6;
            if up {
                let next = last + gap * if on { k.round() + 1.0 } else { k.ceil() };
                return (next <= max + 1e-9).then(|| Some(u.to_mm(next)));
            }
            let below = if on { k.round() - 1.0 } else { k.floor() };
            if below >= 0.0 {
                return Some(Some(u.to_mm(last + gap * below)));
            }
        }
    }
    if up {
        list.into_iter().find(|w| key(*w) > at + eps)
    } else {
        list.into_iter().rev().find(|w| key(*w) < at - eps)
    }
}

/// Take the outline off the selection, or off new objects when nothing is
/// selected.
fn set_no_outline(app: &mut App) {
    if app.selection.is_empty() {
        app.request_default_change(crate::defaults::DefaultChange::Outline(None));
    } else {
        let shapes = app.selection.clone();
        app.run(Command::SetStroke {
            shapes,
            stroke: None,
        });
    }
}

/// The height of a row of the outline width list: a row's own height with
/// the outline its frame gains under the pointer.
fn outline_list_row(ui: &Ui) -> f32 {
    ui.spacing().interact_size.y + 2.0
}

/// The width and height the outline width list needs for its rows.
fn outline_list_size(app: &App, ui: &Ui) -> (f32, f32) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let measure = |t: String| {
        ui.painter()
            .layout_no_wrap(t, font.clone(), crate::theme::Tokens::text())
            .size()
            .x
    };
    let presets = outline_width_presets(app.outline_units());
    let widest = presets
        .iter()
        .map(|w| measure(outline_text(app, Some(*w))))
        .chain([measure(tr("toolbar.none")), measure(tr("toolbar.hairline"))])
        .fold(0.0_f32, f32::max);
    let pad = ui.spacing().button_padding.x * 2.0;
    // Room for a row's picture too.
    let w = widest + pad + ui.spacing().interact_size.y + ui.spacing().item_spacing.x + 4.0;
    let row = outline_list_row(ui) + ui.spacing().item_spacing.y;
    let h = (presets.len() + 2) as f32 * row + ui.spacing().window_margin.sum().y;
    (w, h)
}

/// The rows of the outline width list: None, Hairline and the usual
/// widths; returns the one clicked. A width and its unit stay on one row
/// and the list grows wider than the box when they need it ("0.75 pt"
/// broke in two in a narrow list, #2651).
fn outline_width_rows(
    app: &App,
    ui: &mut Ui,
    width: Option<f64>,
    mixed: bool,
) -> Option<Option<f64>> {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    // Each row as wide as the list, so the highlight of the row under the
    // pointer or picked with the keys reaches the list's right edge
    // (#5434).
    ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
        outline_width_row_items(app, ui, width, mixed)
    })
    .inner
}

/// The rows of [`outline_width_rows`], laid out by it.
fn outline_width_row_items(
    app: &App,
    ui: &mut Ui,
    width: Option<f64>,
    mixed: bool,
) -> Option<Option<f64>> {
    // Every row in a box of one size: a row under the pointer gains its
    // frame's outline and grew by two pixels, pushing the rows beneath
    // down and back as the pointer moved over the list (#6257).
    let size = egui::vec2(ui.available_width(), outline_list_row(ui));
    let mut picked = None;
    if ui
        .add_sized(
            size,
            crate::ui::btn_icons::Ib::selectable(!mixed && width.is_none(), "toolbar.none"),
        )
        .clicked()
    {
        picked = Some(None);
    }
    if ui
        .add_sized(size, crate::ui::btn_icons::Ib::selectable(false, "toolbar.hairline"))
        .clicked()
    {
        picked = Some(Some(tracedraw_core::Stroke::HAIRLINE));
    }
    for w in outline_width_presets(app.outline_units()) {
        if ui
            .add_sized(size, egui::Button::selectable(false, outline_text(app, Some(w))))
            .clicked()
        {
            picked = Some(Some(w));
        }
    }
    picked
}

/// The outline width: a box typed into (Enter or leaving it applies, Esc
/// puts it back) and an arrow dropping the usual widths; with `wheel`,
/// the mouse wheel over it steps through those widths. Returns the width
/// picked, typed or stepped to.
fn outline_width_box(
    app: &mut App,
    ui: &mut Ui,
    width: Option<f64>,
    mixed: bool,
    wheel: bool,
) -> Option<Option<f64>> {
    let ctx = ui.ctx().clone();
    let popup_id = ui.make_persistent_id("outline_width_list");
    let id = ui.make_persistent_id("outline_width_box");
    // Objects with different widths: the box is empty until one is typed.
    let shown = if mixed {
        String::new()
    } else {
        outline_text(app, width)
    };
    let mut picked: Option<Option<f64>> = None;
    let inner = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let stored = ui.data(|d| d.get_temp::<String>(id));
        let mut buf = stored.clone().unwrap_or_else(|| shown.clone());
        let resp = ui
            .add(
                egui::TextEdit::singleline(&mut buf)
                    .id(id)
                    .margin(egui::Margin::symmetric(4, 0))
                    .vertical_align(egui::Align::Center)
                    .desired_width(72.0),
            )
            .rich_tip(tr("toolbar.outline_width"));
        crate::ui::field::select_all_when_focused(ui, &resp, stored.is_none(), &buf);
        if resp.has_focus() {
            ui.data_mut(|d| d.insert_temp(id, buf.clone()));
        } else if stored.is_some() || resp.lost_focus() {
            ui.data_mut(|d| d.remove::<String>(id));
            let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if !escaped && buf != shown {
                picked = parse_outline_width(&buf, app.outline_units());
            }
        }
        let (arrow_rect, arrow) = ui.allocate_exact_size(
            egui::vec2(16.0, resp.rect.height()),
            egui::Sense::click_and_drag(),
        );
        let arrow = arrow.rich_tip(crate::ui::tips::pair(
            "toolbar.outline_width",
            "toolbar.outline_widths_desc",
        ));
        if arrow.hovered() {
            ui.painter().rect_filled(
                arrow_rect.shrink(1.0),
                1.0,
                crate::theme::Tokens::tool_hover(),
            );
        }
        let c = arrow_rect.center();
        ui.painter().add(egui::epaint::PathShape::convex_polygon(
            vec![
                c + egui::vec2(-4.0, -2.0),
                c + egui::vec2(4.0, -2.0),
                c + egui::vec2(0.0, 3.0),
            ],
            crate::theme::Tokens::icon(),
            egui::Stroke::NONE,
        ));
        if arrow.clicked() {
            egui::Popup::toggle_id(&ctx, popup_id);
        }
        crate::ui::keynav::list_button_keys(&ctx, &arrow, popup_id);
        (resp.rect.union(arrow_rect), arrow)
    });
    let (anchor, arrow) = inner.inner;
    // A drag left or right (down or up) on the arrow or on the pen picture
    // before the box slides the width through the list, a step every few
    // pixels, as on the other number fields (#3862, #1303).
    let drag_id = id.with("drag");
    let apart = crate::ui::field::take_label_drag(ui, anchor).filter(|d| *d != egui::Vec2::ZERO);
    let dragged = arrow.dragged() && !crate::ui::overflow::finger_sliding(&ctx);
    if dragged || apart.is_some() {
        ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        let d = apart.unwrap_or_default() + if dragged { arrow.drag_delta() } else { egui::Vec2::ZERO };
        let acc = ui.data(|m| m.get_temp::<f32>(drag_id)).unwrap_or(0.0) + d.x - d.y;
        let steps = (acc / crate::ui::field::DRAG_PX_PER_STEP).trunc() as i32;
        ui.data_mut(|m| {
            m.insert_temp(
                drag_id,
                acc - steps as f32 * crate::ui::field::DRAG_PX_PER_STEP,
            )
        });
        if steps != 0 {
            ui.data_mut(|d| d.remove::<String>(id));
            let mut w = width;
            for _ in 0..steps.unsigned_abs().min(64) {
                match outline_width_step(w, steps > 0, app.outline_units()) {
                    Some(next) => w = next,
                    None => break,
                }
            }
            if w != width {
                picked = Some(w);
            }
        }
    } else {
        ui.data_mut(|m| m.remove::<f32>(drag_id));
    }
    // The wheel over the closed list: the next width up or down, one step
    // per notch (#663). An event of a notch or more is one step whatever
    // its size (browsers send a notch as 100 points or 3 lines); parts of
    // a notch from a touchpad or a fine wheel add up until they make one,
    // and start again when the wheel turns the other way or the pointer
    // leaves the box.
    let acc_id = id.with("wheel");
    if wheel && !egui::Popup::is_id_open(&ctx, popup_id) && ui.rect_contains_pointer(anchor) {
        if let Some(steps) = crate::ui::field::wheel_steps(ui, acc_id) {
            if steps != 0 {
                // A width being typed goes; the step counts from the one held.
                ui.data_mut(|d| d.remove::<String>(id));
                ui.memory_mut(|m| m.surrender_focus(id));
                let mut w = width;
                for _ in 0..steps.unsigned_abs().min(64) {
                    match outline_width_step(w, steps > 0, app.outline_units()) {
                        Some(next) => w = next,
                        None => break,
                    }
                }
                if w != width {
                    picked = Some(w);
                }
            }
        }
    } else {
        ui.data_mut(|d| d.remove::<f32>(acc_id));
    }
    // The list is as wide as its widest row and as tall as its rows from
    // the start: sized from what it showed the frame before, it grew and
    // shrank while the pointer moved over it, and the rows jumped; and it
    // scrolls only when the window is too short for it (#4434).
    let (list_w, list_h) = outline_list_size(app, ui);
    let room = (ctx.content_rect().bottom() - anchor.bottom() - 12.0).max(120.0);
    egui::Popup::new(popup_id, ctx.clone(), anchor, ui.layer_id())
        .open_memory(None)
        .width(anchor.width().max(list_w))
        .show(|ui| {
            ui.set_min_width(anchor.width().max(list_w));
            if list_h <= room {
                if let Some(p) = outline_width_rows(app, ui, width, mixed) {
                    picked = Some(p);
                }
            } else {
                egui::ScrollArea::vertical()
                    .max_height(room)
                    .show(ui, |ui| {
                        if let Some(p) = outline_width_rows(app, ui, width, mixed) {
                            picked = Some(p);
                        }
                        crate::ui::keynav::scroll_into_view(ui);
                    });
            }
        });
    if picked.is_some() {
        egui::Popup::close_id(&ctx, popup_id);
    }
    picked
}

/// Outline width and the line style and arrowheads of the selection's
/// outline.
pub fn outline_part(app: &mut App, ui: &mut Ui) {
    use tracedraw_core::patch::StrokeField;
    // The first object's outline; values that differ across the selection
    // show empty. Each control changes only its own value on each object.
    let first = app.first_paint_target();
    // Nothing selected (a drawing tool): the outline new objects get, set
    // here before drawing (#1892).
    let defaults = app.selection.is_empty();
    let stroke = if defaults {
        app.default_stroke()
    } else {
        first.as_ref().and_then(|s| s.stroke.clone())
    };
    let mix = app.selection_stroke_mix();
    label_pic(ui, Pic::Pen, &tr("toolbar.outline_width"));
    let width = stroke.as_ref().map(|s| s.width);
    // The wheel changes the selection's outline only, never asks about
    // the outline of new objects at each notch.
    let wheel = !app.selection.is_empty();
    match outline_width_box(
        app,
        ui,
        width,
        mix.presence || mix.has(StrokeField::Width),
        wheel,
    ) {
        Some(None) => set_no_outline(app),
        Some(Some(w)) => app.apply_outline_width(w),
        None => {}
    }
    // A shorter bar asked in Options (#4868): no unit list here, the
    // unit stays the one chosen before (Options and the Outline panel).
    let lean = app.settings.lean_property_bar;
    if !lean {
        if let Some(u) = outline_unit_combo(ui, "outline_units_bar", app.outline_units()) {
            app.set_outline_units(u);
        }
    }
    // Line style: solid or one of the dash presets.
    let dash = stroke.as_ref().map(|s| s.dash.clone()).unwrap_or_default();
    let dash_shown = !mix.has(StrokeField::Dash);
    crate::ui::keynav::ComboBox::from_id_salt("line_style_bar")
        .selected_text(if dash_shown {
            dash_label(&dash)
        } else {
            String::new()
        })
        .width(96.0)
        .show_ui(ui, |ui| {
            let custom = app.settings.custom_dashes.clone();
            let all: Vec<&[f64]> = DASHES
                .iter()
                .copied()
                .chain(custom.iter().map(|d| d.as_slice()))
                .collect();
            for d in all {
                if dash_item(ui, dash_shown && dash.as_slice() == d, d) {
                    if defaults {
                        let mut st = stroke.clone().unwrap_or_default();
                        st.set_dash(d);
                        app.request_default_change(crate::defaults::DefaultChange::Outline(Some(
                            st,
                        )));
                        continue;
                    }
                    // Each object (each one in a group too) keeps the
                    // rest of its own outline.
                    let cmds: Vec<Command> = app
                        .paint_targets()
                        .iter()
                        .filter_map(|s| {
                            let mut st = s.stroke.clone()?;
                            // Round dots take round caps (#3404).
                            st.set_dash(d);
                            Some(Command::SetStroke {
                                shapes: vec![s.id],
                                stroke: Some(st),
                            })
                        })
                        .collect();
                    if let Err(e) = app.engine.run_batch("Line Style", &cmds) {
                        app.status = e.to_string();
                    }
                }
            }
            ui.separator();
            if ui.ibutton("docker.edit_line_style").clicked() {
                crate::ui::line_style::request(ui);
            }
        })
        .response
        .rich_tip(crate::ui::tips::keyed("toolbar.line_style"));
    // Arrowheads at the start and the end; on the shorter bar only for
    // lines: the curve tools, or a selection that holds an open curve
    // (#4868).
    let heads = !lean || lean_bar_shows_arrowheads(app);
    for start in [true, false].into_iter().filter(|_| heads) {
        let current = stroke
            .as_ref()
            .map(|s| {
                if start {
                    s.start_arrow.clone()
                } else {
                    s.end_arrow.clone()
                }
            })
            .unwrap_or_default();
        let shown = !mix.has(if start {
            StrokeField::StartArrow
        } else {
            StrokeField::EndArrow
        });
        crate::ui::keynav::ComboBox::from_id_salt(if start {
            "arrow_start_bar"
        } else {
            "arrow_end_bar"
        })
        .selected_text(if shown {
            arrow_label(&current)
        } else {
            String::new()
        })
        .width(56.0)
        .show_ui(ui, |ui| {
            for a in tracedraw_core::Arrowhead::ALL {
                if ui
                    .selectable_label(shown && current == a, arrow_label(&a))
                    .clicked()
                {
                    if defaults {
                        let mut st = stroke.clone().unwrap_or_default();
                        if start {
                            st.start_arrow = a.clone();
                        } else {
                            st.end_arrow = a.clone();
                        }
                        app.request_default_change(crate::defaults::DefaultChange::Outline(Some(
                            st,
                        )));
                        continue;
                    }
                    // Each object (each one in a group too) keeps the
                    // rest of its own outline.
                    let cmds: Vec<Command> = app
                        .paint_targets()
                        .iter()
                        .filter_map(|s| {
                            let mut st = s.stroke.clone()?;
                            if start {
                                st.start_arrow = a.clone();
                            } else {
                                st.end_arrow = a.clone();
                            }
                            Some(Command::SetStroke {
                                shapes: vec![s.id],
                                stroke: Some(st),
                            })
                        })
                        .collect();
                    if let Err(e) = app.engine.run_batch("Arrowheads", &cmds) {
                        app.status = e.to_string();
                    }
                }
            }
        })
        .response
        .rich_tip(crate::ui::tips::keyed(if start {
            "toolbar.start_arrow"
        } else {
            "toolbar.end_arrow"
        }));
    }
}

/// Dash presets (multiples of the outline width); the first is solid.
pub(crate) const DASHES: &[&[f64]] = &[
    &[],
    &[4.0, 2.0],
    &[1.0, 2.0],
    &[8.0, 3.0],
    &[6.0, 2.0, 1.0, 2.0],
    &[6.0, 2.0, 1.0, 2.0, 1.0, 2.0],
    // Round dots (#3404): dashes of no length with round caps.
    &tracedraw_core::Stroke::ROUND_DOTS,
    // The fuller set (#3881): dotted, dashed, long dash, dash dot, dash
    // dot dot and dash triple dot in fine to coarse steps.
    &[1.0, 1.0],
    &[1.0, 4.0],
    &[2.0, 2.0],
    &[3.0, 3.0],
    &[6.0, 3.0],
    &[12.0, 4.0],
    &[16.0, 4.0, 4.0, 4.0],
    &[10.0, 3.0, 1.0, 3.0],
    &[12.0, 3.0, 1.0, 3.0, 1.0, 3.0],
    &[12.0, 3.0, 1.0, 2.0, 1.0, 2.0, 1.0, 3.0],
    &[8.0, 2.0, 2.0, 2.0, 2.0, 2.0],
];

/// A list item showing the dash pattern `d` drawn (#3881: the characters
/// could not tell fine dots from coarse ones); true when clicked.
pub(crate) fn dash_item(ui: &mut Ui, selected: bool, d: &[f64]) -> bool {
    let r = ui.add_sized([84.0, 16.0], egui::Button::selectable(selected, ""));
    crate::ui::line_style::paint_dash(ui.painter(), r.rect.shrink2(egui::vec2(6.0, 0.0)), d);
    r.clicked()
}

pub(crate) fn dash_label(d: &[f64]) -> String {
    if d.is_empty() {
        return "\u{2015}\u{2015}\u{2015}\u{2015}\u{2015}".into();
    }
    // A few characters drawing the pattern.
    let mut s = String::new();
    for (i, v) in d.iter().cycle().take(d.len() * 3).enumerate() {
        let n = (*v / 2.0).round().clamp(1.0, 4.0) as usize;
        let c = match (i % 2 == 0, *v <= 0.0) {
            // A dash of no length is a round dot (#3404).
            (true, true) => '\u{2022}',
            (true, false) => '\u{2015}',
            _ => ' ',
        };
        for _ in 0..n {
            s.push(c);
        }
        if s.chars().count() > 12 {
            break;
        }
    }
    s
}

/// The shorter property bar (#4868) shows the arrowheads only for lines:
/// with a curve tool, or when a selected object is an open curve.
pub(crate) fn lean_bar_shows_arrowheads(app: &App) -> bool {
    use crate::tools::Tool;
    if matches!(
        app.tool,
        Tool::Freehand
            | Tool::Bezier
            | Tool::Pen
            | Tool::Polyline
            | Tool::TwoPointLine
            | Tool::BSpline
            | Tool::CurvaturePen
            | Tool::ThreePointCurve
    ) {
        return true;
    }
    app.selected_rc().iter().any(|s| match &s.kind {
        ShapeKind::Path { path, .. } => !path
            .elements()
            .iter()
            .any(|e| matches!(e, tracedraw_core::geometry::PathEl::ClosePath)),
        _ => false,
    })
}

pub(crate) fn arrow_label(a: &tracedraw_core::Arrowhead) -> String {
    use tracedraw_core::Arrowhead as A;
    match a {
        A::None => "\u{2015}".into(),
        A::Arrow => "\u{2015}\u{25B6}".into(),
        A::OpenArrow => "\u{2015}>".into(),
        A::Circle => "\u{2015}\u{23FA}".into(),
        A::Square => "\u{2015}\u{25A0}".into(),
        A::Bar => "\u{2015}|".into(),
        A::Diamond => "\u{2015}\u{2666}".into(),
        A::Custom { name, .. } => name.clone(),
    }
}

// ----- shape parts ------------------------------------------------------

/// Ellipse, pie or arc, the start and end angles and the direction, for
/// new ellipses and the selected ones.
pub fn ellipse_part(app: &mut App, ui: &mut Ui) {
    // The selection's arc when an ellipse is selected, else the tool's.
    let selected: Vec<(tracedraw_core::ShapeId, tracedraw_core::geometry::Rect)> = app
        .selected_rc()
        .iter()
        .filter_map(|s| match &s.kind {
            ShapeKind::Ellipse { rect, .. } => Some((s.id, *rect)),
            _ => None,
        })
        .collect();
    let current = app
        .selected_rc()
        .iter()
        .find_map(|s| match &s.kind {
            ShapeKind::Ellipse { arc, .. } => Some(*arc),
            _ => None,
        })
        .unwrap_or(app.ellipse_arc);
    let mode = match current {
        None => 0,
        Some(a) if a.pie => 1,
        Some(_) => 2,
    };
    let mut arc = current.unwrap_or(crate::app::DEFAULT_ELLIPSE_ARC);
    let mut new = current;
    for (i, pic, key) in [
        (0, Pic::Ellipse, "toolbar.ellipse_tip"),
        (1, Pic::Pie, "toolbar.pie_tip"),
        (2, Pic::Arc, "toolbar.arc_tip"),
    ] {
        if pic_button(ui, pic, &tr(key), true, mode == i).clicked() && mode != i {
            new = match i {
                0 => None,
                k => {
                    arc.pie = k == 1;
                    Some(arc)
                }
            };
        }
    }
    let angles_on = mode != 0;
    stacked(ui, |ui| {
        for start in [true, false] {
            let key = if start {
                "toolbar.arc_start"
            } else {
                "toolbar.arc_end"
            };
            crate::ui::tips::tip_over(ui, crate::ui::tips::keyed(key), |ui| {
                row(ui, |ui| {
                    let mut v = if start { arc.start_deg } else { arc.end_deg };
                    let r = ui.add_enabled(
                        angles_on,
                        crate::ui::field::NumField::new(&mut v)
                            .speed(1.0)
                            .fixed_decimals(1)
                            .suffix(" \u{00B0}"),
                    );
                    if angles_on && r.changed() {
                        if start {
                            arc.start_deg = v;
                        } else {
                            arc.end_deg = v;
                        }
                        new = Some(arc);
                    }
                })
            });
        }
    });
    if pic_button(
        ui,
        Pic::ArcDirection,
        &tr("toolbar.arc_direction"),
        angles_on,
        false,
    )
    .clicked()
    {
        std::mem::swap(&mut arc.start_deg, &mut arc.end_deg);
        new = Some(arc);
        // New pies and arcs keep their angles as typed, now the other
        // way round (Options > Tools > Ellipse, #1436).
        app.settings.ellipse_clockwise = !app.settings.ellipse_clockwise;
    }
    // A pie's inner radius makes it a ring sector, a thick arc.
    let ring_on = mode == 1;
    let mut inner = (arc.inner * 100.0).round();
    let r = ui
        .add_enabled(
            ring_on,
            crate::ui::field::NumField::new(&mut inner)
                .range(0.0..=99.0)
                .speed(1.0)
                .prefix(tr("toolbar.arc_inner_prefix"))
                .suffix(" %"),
        )
        .rich_tip(crate::ui::tips::pair(
            "toolbar.arc_inner",
            "toolbar.arc_inner_desc",
        ));
    if ring_on && r.changed() {
        arc.inner = (inner / 100.0).clamp(0.0, 0.99);
        new = Some(arc);
    }
    // Divide into Slices (#4209): the selected ellipses or pies into
    // that many equal wedges.
    if !selected.is_empty() {
        let id = egui::Id::new("divide_slices_count");
        let mut n: u32 = ui.data_mut(|d| d.get_temp(id)).unwrap_or(4);
        let r = ui
            .add(
                crate::ui::field::NumField::new(&mut n)
                    .range(2..=crate::slices::MAX_PARTS)
                    .width(44.0),
            )
            .rich_tip(crate::ui::tips::pair(
                "toolbar.slices",
                "toolbar.slices_desc",
            ));
        if r.changed() {
            ui.data_mut(|d| d.insert_temp(id, n));
        }
        if ui
            .add_enabled(app.can_divide_slices(), crate::ui::btn_icons::Ib::new("toolbar.slices"))
            .rich_tip(crate::ui::tips::pair(
                "toolbar.slices",
                "toolbar.slices_desc",
            ))
            .clicked()
        {
            app.divide_into_slices(n.clamp(2, crate::slices::MAX_PARTS));
            return;
        }
    }
    if new != current {
        app.ellipse_arc = new;
        let cmds: Vec<Command> = selected
            .iter()
            .map(|(id, rect)| Command::SetShapeKind {
                shape: *id,
                kind: ShapeKind::Ellipse {
                    rect: *rect,
                    arc: new,
                },
            })
            .collect();
        if !cmds.is_empty() {
            if let Err(e) = app.engine.run_batch("Ellipse", &cmds) {
                app.status = e.to_string();
            }
        }
    }
}

/// A star's sharpness from the percent typed in a sharpness field: 1 to
/// 99, or -1 to -99 for an inverted star whose inner points lie past the
/// centre (#1331). 0 would be no star: it keeps the side of `was`, at 1.
pub fn sharpness_from_pct(pct: f64, was: f64) -> f64 {
    if !pct.is_finite() {
        return was;
    }
    let pct = pct.round().clamp(-99.0, 99.0);
    if pct == 0.0 {
        if was < 0.0 {
            -0.01
        } else {
            0.01
        }
    } else {
        pct / 100.0
    }
}

/// Points and sharpness of polygons and stars (sharpness 1 to 99, or
/// -1 to -99 inverted);
/// complex stars count their sharpness in
/// steps (1 up to what their points allow). With the Star tool, the Star
/// and Complex Star buttons pick what it draws.
pub fn polygon_part(app: &mut App, ui: &mut Ui, star: bool) {
    use tracedraw_core::geometry::{complex_star_max_sharpness, COMPLEX_STAR_MIN_POINTS};
    type Sel = (
        tracedraw_core::ShapeId,
        tracedraw_core::geometry::Rect,
        u32,
        f64,
        Option<u32>,
        f64,
        f64,
    );
    let selected: Vec<Sel> = app
        .selected_rc()
        .iter()
        .filter_map(|s| match &s.kind {
            ShapeKind::Polygon {
                rect,
                points,
                sharpness,
                complex,
                twist,
                bend,
            } => Some((s.id, *rect, *points, *sharpness, *complex, *twist, *bend)),
            _ => None,
        })
        .collect();
    if star && app.tool == crate::tools::Tool::Star {
        for (complex, pic, tip) in [
            (false, Pic::Star, "toolbar.star_tool"),
            (true, Pic::ComplexStar, "toolbar.complex_star_tool"),
        ] {
            if pic_button(ui, pic, &tr(tip), true, app.star_complex == complex).clicked() {
                app.star_complex = complex;
            }
        }
        sep(ui);
    }
    let complex = match selected.first() {
        Some(s) => s.4.is_some(),
        None => star && app.star_complex,
    };
    if complex {
        let (mut n, mut k) = selected
            .first()
            .map(|s| (s.2, s.4.unwrap_or(1)))
            .unwrap_or((app.complex_points, app.complex_sharpness));
        let (n0, k0) = (n, k);
        crate::ui::tips::tip_over(ui, crate::ui::tips::keyed("toolbar.points_tip"), |ui| {
            named(ui, &tr("toolbar.points_sides"), |ui| {
                ui.add_sized(
                    [56.0, ROW + 4.0],
                    crate::ui::field::NumField::new(&mut n).range(COMPLEX_STAR_MIN_POINTS..=500),
                )
            });
        });
        let max = complex_star_max_sharpness(n);
        crate::ui::tips::tip_over(
            ui,
            crate::ui::tips::keyed("toolbar.complex_sharpness_tip"),
            |ui| {
                named(ui, &tr("toolbar.sharpness"), |ui| {
                    ui.add_sized(
                        [56.0, ROW + 4.0],
                        crate::ui::field::NumField::new(&mut k).range(1..=max),
                    )
                });
            },
        );
        let k = k.clamp(1, complex_star_max_sharpness(n));
        if n != n0 || k != k0 {
            app.complex_points = n;
            app.complex_sharpness = k;
            let cmds: Vec<Command> = selected
                .iter()
                .filter(|s| s.4.is_some())
                .map(|(id, rect, ..)| Command::SetShapeKind {
                    shape: *id,
                    kind: ShapeKind::Polygon {
                        rect: *rect,
                        points: n,
                        sharpness: 0.0,
                        complex: Some(k),
                        twist: 0.0,
                        bend: 0.0,
                    },
                })
                .collect();
            if !cmds.is_empty() {
                if let Err(e) = app.engine.run_batch("Complex Star", &cmds) {
                    app.status = e.to_string();
                }
            }
        }
        return;
    }
    let (mut n, mut sharp) = selected
        .first()
        .map(|s| (s.2, s.3))
        .unwrap_or((app.polygon_points, app.star_sharpness));
    let star = star
        || selected
            .first()
            .is_some_and(|s| tracedraw_core::geometry::is_star_sharpness(s.3));
    let (n0, s0) = (n, sharp);
    crate::ui::tips::tip_over(ui, crate::ui::tips::keyed("toolbar.points_tip"), |ui| {
        named(ui, &tr("toolbar.points_sides"), |ui| {
            ui.add_sized(
                [56.0, ROW + 4.0],
                crate::ui::field::NumField::new(&mut n).range(3..=500),
            )
        });
    });
    if star {
        crate::ui::tips::tip_over(ui, crate::ui::tips::keyed("toolbar.sharpness_tip"), |ui| {
            let mut pct = (sharp * 100.0).round();
            if named(ui, &tr("toolbar.sharpness"), |ui| {
                ui.add_sized(
                    [56.0, ROW + 4.0],
                    crate::ui::field::NumField::new(&mut pct).range(-99.0..=99.0),
                )
                .changed()
            }) {
                sharp = sharpness_from_pct(pct, sharp);
            }
        });
    }
    if n != n0 || (sharp - s0).abs() > 1e-9 {
        app.polygon_points = n;
        // A plain polygon's 0 is not a star sharpness: keeping it made
        // the Star tool draw polygons afterwards (#4857).
        if tracedraw_core::geometry::is_star_sharpness(sharp) {
            app.star_sharpness = sharp;
        }
        let cmds: Vec<Command> = selected
            .iter()
            .filter(|s| s.4.is_none())
            .map(|(id, rect, _, old, _, twist, bend)| Command::SetShapeKind {
                shape: *id,
                kind: ShapeKind::Polygon {
                    rect: *rect,
                    points: n,
                    sharpness: if tracedraw_core::geometry::is_star_sharpness(*old) || star {
                        sharp
                    } else {
                        0.0
                    },
                    complex: None,
                    // A twisted star keeps its turn, and bent sides
                    // their bend (#2451).
                    twist: *twist,
                    bend: *bend,
                },
            })
            .collect();
        if !cmds.is_empty() {
            if let Err(e) = app.engine.run_batch("Polygon", &cmds) {
                app.status = e.to_string();
            }
        }
    }
    // Divide into Triangles (#4210): the selected polygons or stars into
    // one triangle per side, to the centre.
    if !selected.is_empty()
        && ui
            .add_enabled(
                app.can_divide_triangles(),
                crate::ui::btn_icons::Ib::new("toolbar.triangles"),
            )
            .rich_tip(crate::ui::tips::pair(
                "toolbar.triangles",
                "toolbar.triangles_desc",
            ))
            .clicked()
    {
        app.divide_into_triangles();
    }
}

/// The horizontal and vertical character offsets (percent of the font
/// size) and the character angle (degrees) of the characters being edited:
/// the Text tool's selection, the Shape tool's chosen character nodes, or
/// every character of the selected texts. Each change is one undo step.
pub fn char_offset_part(app: &mut App, ui: &mut Ui) {
    let Some((mut h, mut v, mut a)) = app.char_attrs() else {
        return;
    };
    let (h0, v0, a0) = (h, v, a);
    let field = |ui: &mut Ui,
                 tip: &str,
                 label: &str,
                 val: &mut f64,
                 range: std::ops::RangeInclusive<f64>,
                 suffix: &str| {
        crate::ui::tips::tip_over(ui, crate::ui::tips::keyed(tip), |ui| {
            named(ui, label, |ui| {
                ui.add_sized(
                    [72.0, ROW + 4.0],
                    crate::ui::field::NumField::new(val)
                        .range(range)
                        .max_decimals(1)
                        .suffix(suffix),
                )
            });
        });
    };
    field(
        ui,
        "toolbar.char_h_offset",
        "x:",
        &mut h,
        -500.0..=500.0,
        " %",
    );
    field(
        ui,
        "toolbar.char_v_offset",
        "y:",
        &mut v,
        -500.0..=500.0,
        " %",
    );
    field(
        ui,
        "toolbar.char_angle",
        "\u{00B0}",
        &mut a,
        -360.0..=360.0,
        " \u{b0}",
    );
    if (h - h0).abs() > 1e-9 {
        app.set_char_attrs("Character Offset", move |sp| sp.offset_x_pct = h);
    }
    if (v - v0).abs() > 1e-9 {
        app.set_char_attrs("Character Offset", move |sp| {
            sp.baseline_shift_pt = v / 100.0 * sp.size_pt
        });
    }
    if (a - a0).abs() > 1e-9 {
        app.set_char_attrs("Character Angle", move |sp| sp.angle_deg = a);
    }
}

/// The character width (#2190) and the Superscript and Subscript buttons
/// (#2164) of the characters being edited, as [`char_offset_part`]
/// finds them: the Shape tool's chosen character nodes, else every
/// character of the selected texts. A click on the lit button puts the
/// characters back on the baseline. Each change is one undo step.
pub fn char_width_position_part(app: &mut App, ui: &mut Ui) {
    use tracedraw_core::TextPosition;
    let Some((mut width, position)) = app.char_width_position() else {
        return;
    };
    let w0 = width;
    crate::ui::tips::tip_over(ui, crate::ui::tips::keyed("docker.char_width"), |ui| {
        crate::ui::text_docker::char_width_icon(ui);
        ui.add_sized(
            [72.0, ROW + 4.0],
            crate::ui::field::NumField::new(&mut width)
                .range(crate::ui::text_docker::CHAR_WIDTH_RANGE)
                .max_decimals(1)
                .suffix(" %"),
        );
    });
    if (width - w0).abs() > 1e-9 {
        app.set_char_attrs("Character Width", move |sp| sp.width_pct = width);
    }
    for (p, valign, key) in [
        (
            TextPosition::Superscript,
            egui::Align::TOP,
            "docker.superscript",
        ),
        (
            TextPosition::Subscript,
            egui::Align::BOTTOM,
            "docker.subscript",
        ),
    ] {
        let on = position == p;
        // An X with a small 2 raised or lowered beside it, laid out so no
        // font needs the superscript or subscript digit.
        let color = ui.visuals().text_color();
        let mut label = egui::text::LayoutJob::default();
        label.append(
            "X",
            0.0,
            egui::TextFormat::simple(egui::FontId::proportional(13.0), color),
        );
        label.append(
            "2",
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(8.0),
                color,
                valign,
                ..Default::default()
            },
        );
        if ui
            .add_sized([28.0, ROW + 4.0], egui::Button::selectable(on, label))
            .rich_tip(crate::ui::tips::keyed(key))
            .clicked()
        {
            let target = if on { TextPosition::Normal } else { p };
            app.set_char_attrs("Character Position", move |sp| sp.position = target);
        }
    }
}

/// A change the rectangle part of the bar makes to corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CornerEdit {
    Kind(CornerKind),
    /// One corner's size (page mm); with the lock every corner gets it.
    Size(usize, f64),
    /// Relative corner scaling on or off.
    Scaling(bool),
    /// Every edge's bow, 0 straight to 1 a quarter circle (#2188).
    Bulge(f64),
}

impl CornerEdit {
    /// `c` (measured on the page) after the edit.
    pub fn apply(self, mut c: Corners, together: bool) -> Corners {
        match self {
            CornerEdit::Kind(k) => c.kind = k,
            CornerEdit::Size(i, v) => {
                let v = if v.is_finite() { v.max(0.0) } else { 0.0 };
                if together {
                    c.radii = [v; 4];
                } else if let Some(r) = c.radii.get_mut(i) {
                    *r = v;
                }
            }
            CornerEdit::Scaling(relative) => c.fixed = !relative,
            CornerEdit::Bulge(v) => {
                let v = if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                c.bulge = [v; 4];
            }
        }
        c
    }
}

/// Apply a corner edit to the selected rectangles, or to the defaults for
/// new ones when none is selected. A size is for the corner seen at that
/// position on the page: on a rectangle turned by 180 degrees, flipped
/// or stretched across its own side, the top left field edits the corner
/// that lies at the top left (#1670).
pub fn edit_corners(app: &mut App, edit: CornerEdit) {
    let together = app.corners_together;
    let cmds: Vec<Command> = app
        .selected_rc()
        .iter()
        .filter_map(|s| {
            let t = app.seen_transform(s);
            let mut seen = edit.apply(s.page_corners()?.as_seen(t), together);
            // A corner style picked on square corners would change nothing
            // to see (#4605): the corners get a size too, a tenth of the
            // shorter side as it measures on the page.
            if matches!(edit, CornerEdit::Kind(_)) && seen.radii.iter().all(|r| *r <= 0.0) {
                if let Some((rect, _)) = s.kind.rect_corners() {
                    let (sx, sy) = tracedraw_core::document::axis_scale(s.transform);
                    let side = (rect.width().abs() * sx).min(rect.height().abs() * sy);
                    if side.is_finite() && side > 0.0 {
                        seen.radii = [side * 0.1; 4];
                    }
                }
            }
            let kind = s.with_page_corners(Corners::from_seen(seen, t))?;
            (kind != s.kind).then_some(Command::SetShapeKind { shape: s.id, kind })
        })
        .collect();
    let any_rect = app
        .selected_rc()
        .iter()
        .any(|s| matches!(s.kind, ShapeKind::Rect { .. }));
    if !any_rect {
        app.rect_corners = edit.apply(app.rect_corners, together);
        return;
    }
    if cmds.is_empty() {
        return;
    }
    let label = match edit {
        CornerEdit::Kind(_) => "Corner Style",
        CornerEdit::Size(..) => "Corner Radius",
        CornerEdit::Scaling(_) => "Corner Scaling",
        CornerEdit::Bulge(_) => "Edge Bulge",
    };
    if let Err(e) = app.engine.run_batch(label, &cmds) {
        app.status = e.to_string();
    }
}

/// Rectangle corners: the corner style, the four sizes (top left over
/// bottom left, then top right over bottom right, each the corner seen at
/// that position on the page) with the lock that edits them together, and
/// relative corner scaling.
pub fn rectangle_part(app: &mut App, ui: &mut Ui) {
    let current = app
        .selected_rc()
        .iter()
        .find_map(|s| app.corners_as_seen(s))
        .unwrap_or(app.rect_corners);
    // Values that differ across the selected rectangles show as mixed.
    let mix = app.selection_corner_mix().map_or([false; 6], |(_, m)| m);
    let mut edit = None;
    for (kind, pic, tip) in [
        (CornerKind::Round, Pic::CornerRound, "toolbar.corner_round"),
        (
            CornerKind::Scallop,
            Pic::CornerScallop,
            "toolbar.corner_scallop",
        ),
        (
            CornerKind::Chamfer,
            Pic::CornerChamfer,
            "toolbar.corner_chamfer",
        ),
    ] {
        if pic_button(ui, pic, &tr(tip), true, !mix[0] && current.kind == kind).clicked() {
            edit = Some(CornerEdit::Kind(kind));
        }
    }
    sep(ui);
    for column in [
        [Corners::TOP_LEFT, Corners::BOTTOM_LEFT],
        [Corners::TOP_RIGHT, Corners::BOTTOM_RIGHT],
    ] {
        stacked(ui, |ui| {
            for i in column {
                let key = match i {
                    Corners::TOP_LEFT => "toolbar.corner_top_left",
                    Corners::TOP_RIGHT => "toolbar.corner_top_right",
                    Corners::BOTTOM_LEFT => "toolbar.corner_bottom_left",
                    _ => "toolbar.corner_bottom_right",
                };
                crate::ui::tips::tip_over(ui, crate::ui::tips::keyed(key), |ui| {
                    row(ui, |ui| {
                        let mixed = mix.get(i + 1).copied().unwrap_or(false);
                        if let Some(v) = distance_mixed(ui, app, current.radii[i], 66.0, mixed) {
                            edit = Some(CornerEdit::Size(i, v));
                        }
                    })
                });
            }
        });
    }
    let together = app.corners_together;
    if pic_button(
        ui,
        Pic::Lock(together),
        &tr("toolbar.corners_together"),
        true,
        together,
    )
    .clicked()
    {
        app.corners_together = !together;
    }
    sep(ui);
    let relative = !current.fixed;
    if pic_button(
        ui,
        Pic::CornerScaling,
        &tr("toolbar.relative_corners"),
        true,
        relative && !mix[5],
    )
    .clicked()
    {
        edit = Some(CornerEdit::Scaling(!relative));
    }
    // The edges' bow (#2188): a share of a quarter circle, the largest
    // edge's when they differ; the Shape tool's edge handles bow one.
    // Shown with the Rectangle and Shape tools, or once a rectangle
    // bows, so the Pick tool's full bar keeps its room.
    let show_bulge = matches!(
        app.tool,
        crate::tools::Tool::Rectangle | crate::tools::Tool::Shape
    ) || current.has_bulge();
    if !show_bulge {
        if let Some(e) = edit {
            edit_corners(app, e);
        }
        return;
    }
    sep(ui);
    let mut bulge = ((0..4).map(|i| current.edge_bulge(i)).fold(0.0, f64::max) * 100.0).round();
    if named(ui, &tr("toolbar.edge_bulge_short"), |ui| {
        ui.add(
            crate::ui::field::NumField::new(&mut bulge)
                .range(0.0..=100.0)
                .suffix(" %")
                .width(44.0),
        )
        .rich_tip(crate::ui::tips::keyed("toolbar.edge_bulge"))
        .changed()
    }) {
        edit = Some(CornerEdit::Bulge(bulge / 100.0));
    }
    if let Some(e) = edit {
        edit_corners(app, e);
    }
}

/// The part that follows the object bar for the selected kind of object
/// (rectangle corners, ellipse arcs, polygon points); true when one was
/// drawn.
pub fn kind_part(app: &mut App, ui: &mut Ui) -> bool {
    let kinds: Vec<u8> = app
        .selected_rc()
        .iter()
        .map(|s| match s.kind {
            ShapeKind::Rect { .. } => 1,
            ShapeKind::Ellipse { .. } => 2,
            ShapeKind::Polygon { .. } => 3,
            _ => 0,
        })
        .collect();
    let Some(first) = kinds.first().copied() else {
        return false;
    };
    if first == 0 || kinds.iter().any(|k| *k != first) {
        return false;
    }
    match first {
        1 => rectangle_part(app, ui),
        2 => ellipse_part(app, ui),
        _ => polygon_part(app, ui, false),
    }
    true
}

// ----- the Zoom tool's bar ---------------------------------------------

pub fn zoom_bar(app: &mut App, ui: &mut Ui) {
    crate::ui::toolbar::zoom_box_pub(app, ui, "bar_zoom", 107.0);
    for (pic, key, f) in [
        (Pic::ZoomIn, "menu.view.zoom_in", 0),
        (Pic::ZoomOut, "menu.view.zoom_out", 1),
    ] {
        if pic_button(ui, pic, &tr(key), true, false).clicked() {
            app.zoom_step(f == 0);
        }
    }
    sep(ui);
    let has = !app.selection.is_empty();
    if pic_button(
        ui,
        Pic::ZoomSelected,
        &tr("toolbar.zoom_to_selected"),
        has,
        false,
    )
    .clicked()
    {
        app.zoom_to_selection();
    }
    if pic_button(ui, Pic::ZoomAll, &tr("toolbar.zoom_to_fit"), true, false).clicked() {
        app.zoom_to_fit();
    }
    sep(ui);
    if pic_button(ui, Pic::ZoomPage, &tr("toolbar.zoom_to_page"), true, false).clicked() {
        app.zoom_to_page();
    }
    if pic_button(
        ui,
        Pic::ZoomWidth,
        &tr("toolbar.zoom_to_width"),
        true,
        false,
    )
    .clicked()
    {
        app.zoom_to_page_width();
    }
    if pic_button(
        ui,
        Pic::ZoomHeight,
        &tr("toolbar.zoom_to_height"),
        true,
        false,
    )
    .clicked()
    {
        app.zoom_to_page_height();
    }
}

/// Order and conversion buttons after an object's properties.
/// Grouping, combining and shaping the selection (Pick tool, two or more
/// objects, a group, or a curve of several parts), after a separator:
/// shown only when one of them applies. Returns whether it was shown.
/// What the arrange part offers for the selected `shapes`: several
/// objects (group, combine, shape), a group (ungroup), a curve of several
/// parts (break apart); `None` when nothing applies.
pub fn arrange_offers(shapes: &[tracedraw_core::Shape]) -> Option<(bool, bool, bool)> {
    let many = shapes.len() >= 2;
    // A clip frame whose frame is a group ungroups, one whose frame is a
    // curve of several parts breaks apart (#1605, #1607).
    let groups = shapes
        .iter()
        .any(|s| matches!(s.kind, ShapeKind::Group { .. }) || s.is_clip_frame_of_group());
    let parts = shapes.iter().any(|s| match &s.kind {
        ShapeKind::Path { .. } | ShapeKind::ClipFrame { .. } => s.breaks_into_parts(),
        _ => false,
    });
    (many || groups || parts).then_some((many, groups, parts))
}

pub fn arrange_part(app: &mut App, ui: &mut Ui) -> bool {
    use crate::ops::Shaping;
    let shapes = app.selected_rc();
    let Some((many, groups, parts)) = arrange_offers(&shapes) else {
        return false;
    };
    sep(ui);
    let tip = |key: &str, keys: &str| {
        if keys.is_empty() {
            tr(key)
        } else {
            format!("{} ({keys})", tr(key))
        }
    };
    if pic_button(
        ui,
        Pic::Group,
        &tip("menu.object.group_group", "Ctrl+G"),
        many,
        false,
    )
    .clicked()
    {
        app.group_selection();
    }
    if pic_button(
        ui,
        Pic::Ungroup,
        &tip("menu.object.group_ungroup", "Ctrl+U"),
        groups,
        false,
    )
    .clicked()
    {
        app.ungroup_selection();
    }
    if pic_button(
        ui,
        Pic::UngroupAll,
        &tip("menu.object.group_ungroup_all", ""),
        groups,
        false,
    )
    .clicked()
    {
        app.ungroup_all();
    }
    sep(ui);
    if pic_button(
        ui,
        Pic::Combine,
        &tip("menu.object.combine", "Ctrl+L"),
        many,
        false,
    )
    .clicked()
    {
        app.combine();
    }
    if pic_button(
        ui,
        Pic::BreakApart,
        &tip("menu.object.break_apart", "Ctrl+K"),
        parts,
        false,
    )
    .clicked()
    {
        app.break_apart();
    }
    sep(ui);
    let shaping = [
        (
            Pic::Weld,
            "menu.object.weld",
            "docker.weld_hint",
            Shaping::Weld,
            true,
        ),
        (
            Pic::Trim,
            "menu.object.trim",
            "docker.trim_hint",
            Shaping::Trim,
            true,
        ),
        (
            Pic::Intersect,
            "menu.object.intersect",
            "docker.intersect_hint",
            Shaping::Intersect,
            true,
        ),
        (
            Pic::Simplify,
            "menu.object.simplify",
            "docker.simplify_hint",
            Shaping::Simplify,
            true,
        ),
        (
            Pic::FrontMinusBack,
            "menu.object.front_minus_back",
            "docker.front_minus_back_hint",
            Shaping::FrontMinusBack,
            true,
        ),
        (
            Pic::BackMinusFront,
            "menu.object.back_minus_front",
            "docker.back_minus_front_hint",
            Shaping::BackMinusFront,
            true,
        ),
        (
            Pic::Boundary,
            "menu.object.boundary",
            "docker.boundary_hint",
            Shaping::Boundary,
            false,
        ),
    ];
    let ready = |app: &App, op: Shaping, need_many: bool| {
        if need_many {
            app.shaping_ready(op)
        } else {
            !app.selected_rc().is_empty()
        }
    };
    if on_bar(app, MORE_SHAPING) {
        for (pic, key, hint, op, need_many) in shaping {
            let on = ready(app, op, need_many);
            let tip = format!("{}\n{}", tr(key), tr(hint));
            if pic_button(ui, pic, &tip, on, false).clicked() {
                app.shaping(op);
            }
        }
    } else {
        // The seven shaping commands in one drop-down (#4568).
        let r = pic_button(ui, Pic::Weld, &tr("menu.object.shaping"), true, false);
        egui::Popup::menu(&r).show(|ui| {
            for (_, key, hint, op, need_many) in shaping {
                let on = ready(app, op, need_many);
                if ui
                    .add_enabled(on, egui::Button::new(tr(key)))
                    .on_hover_text(tr(hint))
                    .clicked()
                {
                    app.shaping(op);
                    ui.close();
                }
            }
        });
    }
    sep(ui);
    if pic_button(
        ui,
        Pic::AlignDistribute,
        &tip("menu.object.align_distribute_docker", ""),
        true,
        false,
    )
    .clicked()
    {
        app.show_dockers = true;
        app.docker_tab = crate::app::DockerTab::AlignDistribute;
    }
    true
}

/// The key of a wrap style's name.
pub fn wrap_style_key(
    mode: tracedraw_core::WrapMode,
    side: tracedraw_core::WrapSide,
) -> &'static str {
    use tracedraw_core::{WrapMode as M, WrapSide as S};
    match (mode, side) {
        (M::Contour, S::Left) => "context.wrap_contour_left",
        (M::Contour, S::Right) => "context.wrap_contour_right",
        (M::Contour, S::Straddle) => "context.wrap_contour_straddle",
        (_, S::Left) => "context.wrap_square_left",
        (_, S::Right) => "context.wrap_square_right",
        (_, S::Straddle) => "context.wrap_square_straddle",
        (_, S::AboveBelow) => "context.wrap_square_above_below",
    }
}

/// The arrow beside Wrap Paragraph Text: the wrap styles and the text wrap
/// offset of the selected objects; picking one turns wrapping on.
fn wrap_style_list(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let popup_id = ui.make_persistent_id("wrap_style_list");
    let (on, current) = app.wrap_state();
    let button = ui
        .add_enabled(
            !app.selection.is_empty(),
            egui::Button::new("\u{23F7}").small(),
        )
        .rich_tip(tr("context.wrap_style"));
    if button.clicked() {
        egui::Popup::toggle_id(&ctx, popup_id);
    }
    crate::ui::keynav::list_button_keys(&ctx, &button, popup_id);
    egui::Popup::new(popup_id, ctx.clone(), button.rect, ui.layer_id())
        .open_memory(None)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(260.0)
        .show(|ui| {
            // As the reference program lists them (#661): a title, None,
            // the contour and the square styles under their headings, and
            // the offset, greyed out while nothing wraps (typing one
            // would turn wrapping back on).
            ui.label(egui::RichText::new(tr("context.wrap_style")).strong());
            if ui.iselectable(!on, "context.wrap_none").clicked() && on {
                let shapes = app.selection.clone();
                app.run(tracedraw_core::Command::SetWrapText {
                    shapes,
                    wrap: false,
                });
            }
            use tracedraw_core::WrapMode;
            for (heading, contour) in [
                ("context.wrap_contour", true),
                ("context.wrap_square", false),
            ] {
                ui.separator();
                ui.label(egui::RichText::new(tr(heading)).strong());
                for (mode, side) in tracedraw_core::TextWrap::STYLES {
                    if (mode == WrapMode::Contour) != contour {
                        continue;
                    }
                    let here = on && current.mode == mode && current.side == side;
                    if ui.selectable_label(here, tr(wrap_side_key(side))).clicked() {
                        app.set_wrap_style(mode, side);
                    }
                }
            }
            ui.separator();
            ui.add_enabled_ui(on, |ui| wrap_offset_field(app, ui, current.offset));
        });
}

/// A wrap style's side under its Contour or Square heading.
fn wrap_side_key(side: tracedraw_core::WrapSide) -> &'static str {
    use tracedraw_core::WrapSide as S;
    match side {
        S::Left => "context.wrap_flows_left",
        S::Right => "context.wrap_flows_right",
        S::Straddle => "context.wrap_straddle",
        S::AboveBelow => "context.wrap_above_below",
    }
}

/// The text wrap offset field (property bar list and context menu).
pub fn wrap_offset_field(app: &mut App, ui: &mut Ui, offset: f64) {
    ui.horizontal(|ui| {
        let mut v = offset;
        if named(ui, &tr("context.wrap_offset"), |ui| {
            crate::ui::text_docker::length(ui, app, &mut v)
        }) {
            app.set_wrap_offset(v);
        }
    });
}

/// Wrap Paragraph Text and its list of wrap styles, for the selected
/// objects: on every object's bar, so that paragraph text alone, a
/// picture alone or any one object shows it, not only a mixed selection
/// (#2620, discussion #2618).
pub fn wrap_part(app: &mut App, ui: &mut Ui) {
    let wrap = app.selected_rc().iter().any(|s| s.wrap_text);
    if pic_button(
        ui,
        Pic::WrapText,
        &tr("context.wrap_paragraph_text"),
        !app.selection.is_empty(),
        wrap,
    )
    .clicked()
    {
        let ids = app.selection.clone();
        app.run(tracedraw_core::Command::SetWrapText {
            shapes: ids,
            wrap: !wrap,
        });
    }
    wrap_style_list(app, ui);
}

/// Wrap Paragraph Text, To Front and To Back of the layer and Convert to
/// Curves, for the selected objects.
pub fn order_part(app: &mut App, ui: &mut Ui) {
    wrap_part(app, ui);
    if pic_button(ui, Pic::ToFront, &tr("toolbar.to_front"), true, false).clicked() {
        app.order_page(true);
    }
    if pic_button(ui, Pic::ToBack, &tr("toolbar.to_back"), true, false).clicked() {
        app.order_page(false);
    }
    let curves_ok = app.can_convert_to_curves();
    if pic_button(
        ui,
        Pic::ToCurves,
        &format!("{} (Ctrl+Q)", tr("menu.object.convert_to_curves")),
        curves_ok,
        false,
    )
    .clicked()
    {
        app.convert_to_curves();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #4868: the shorter bar keeps the arrowheads for the curve tools and
    /// leaves them out for the tools that draw closed shapes.
    #[test]
    fn the_shorter_bar_keeps_arrowheads_for_lines() {
        use crate::tools::Tool;
        let mut app = App::headless();
        app.tool = Tool::Rectangle;
        assert!(!lean_bar_shows_arrowheads(&app));
        app.tool = Tool::Bezier;
        assert!(lean_bar_shows_arrowheads(&app));
        app.tool = Tool::TwoPointLine;
        assert!(lean_bar_shows_arrowheads(&app));
    }

    /// The object bar shows the nudge distances and the seven shaping
    /// buttons (0.55.1); "..." can take them off (#4568), which makes the
    /// bar shorter, and putting them back makes it longer again.
    #[test]
    fn less_used_controls_wait_under_more() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        app.show_welcome = false;
        for x in [10.0, 80.0] {
            app.new_shape(tracedraw_core::document::ShapeKind::Rect {
                rect: tracedraw_core::geometry::Rect::new(x, 10.0, x + 40.0, 40.0),
                radius: 0.0,
                corners: None,
            });
        }
        app.select_all();
        let natural = |app: &mut App| -> f32 {
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0, 900.0),
                    )),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| crate::ui::root(app, ui));
                out.textures_delta.clear();
            }
            let salt = crate::ui::bars::Bar::Property.salt();
            ctx.data(|d| d.get_temp::<f32>(egui::Id::new(("bar_natural", salt))))
                .expect("the property bar's length")
        };
        assert!(on_bar(&app, MORE_NUDGE) && on_bar(&app, MORE_SHAPING));
        let long = natural(&mut app);
        set_on_bar(&mut app, MORE_NUDGE, false);
        set_on_bar(&mut app, MORE_SHAPING, false);
        let short = natural(&mut app);
        assert!(long > short + 250.0, "{short} then {long}");
        set_on_bar(&mut app, MORE_NUDGE, true);
        set_on_bar(&mut app, MORE_SHAPING, true);
        assert!(!app.settings.bar_items.contains_key(OFF_BAR));
        assert_eq!(natural(&mut app), long);
    }

    /// The Drop Shadow, Shape, Action Lines and Dimension bars end with a
    /// "···" button too (#4568); a group put on the bar makes it longer,
    /// and Reset takes it off again.
    #[test]
    fn every_tool_bar_with_less_used_controls_has_more() {
        use crate::tools::Tool;
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        app.show_welcome = false;
        app.new_shape(tracedraw_core::document::ShapeKind::Rect {
            rect: tracedraw_core::geometry::Rect::new(10.0, 10.0, 50.0, 40.0),
            radius: 0.0,
            corners: None,
        });
        app.select_all();
        // A curve: the Shape tool's node bar (a rectangle has its own).
        app.convert_to_curves();
        let draw = |app: &mut App| -> f32 {
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(2400.0, 900.0),
                    )),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| crate::ui::root(app, ui));
                out.textures_delta.clear();
            }
            let salt = crate::ui::bars::Bar::Property.salt();
            ctx.data(|d| d.get_temp::<f32>(egui::Id::new(("bar_natural", salt))))
                .expect("the property bar's length")
        };
        for (tool, salt, group) in [
            (Tool::DropShadow, "shadow", MORE_SHADOW_FEATHER),
            (Tool::Shape, "shape_tool", MORE_NODE_BULGE),
            (Tool::ActionLines, "action_lines", MORE_ACTION_VARIATION),
            (Tool::ParallelDimension, "dimension", MORE_DIM_TEXT),
        ] {
            app.set_tool(tool);
            let id = egui::Id::new(("more_menu_button", salt));
            ctx.data_mut(|d| d.remove::<egui::Rect>(id));
            let long = draw(&mut app);
            assert!(
                ctx.data(|d| d.get_temp::<egui::Rect>(id)).is_some(),
                "{tool:?} has ···"
            );
            set_on_bar(&mut app, group, false);
            let short = draw(&mut app);
            assert!(long > short + 20.0, "{tool:?}: {short} then {long}");
            set_on_bar(&mut app, group, true);
            assert_eq!(draw(&mut app), long, "{tool:?}");
        }
    }
    use tracedraw_core::geometry::Rect as R;

    /// A horizontal line has no height and a vertical one no width: the
    /// other side typed on the bar still sizes it (#2762).
    #[test]
    fn a_straight_line_takes_the_size_typed_on_its_long_side() {
        assert_eq!(size_scale((50.0, 0.0), (100.0, 0.0)), Some((2.0, 1.0)));
        assert_eq!(size_scale((0.0, 40.0), (0.0, 10.0)), Some((1.0, 0.25)));
        // Its missing side typed does nothing; nor does the same size.
        assert_eq!(size_scale((50.0, 0.0), (50.0, 30.0)), None);
        assert_eq!(size_scale((50.0, 20.0), (50.0, 20.0)), None);
        // A side typed as nothing is refused.
        assert_eq!(size_scale((50.0, 20.0), (0.0, 20.0)), None);
        assert_eq!(size_scale((50.0, 20.0), (25.0, 40.0)), Some((0.5, 2.0)));
    }

    #[test]
    fn single_object_scale_transform_rejects_invalid_matrices_and_values() {
        let mut app = App::headless();
        let kind = ShapeKind::Rect {
            rect: R::new(0.0, 0.0, 40.0, 20.0),
            radius: 0.0,
            corners: None,
        };
        let id = app.new_shape(kind.clone()).expect("rectangle");
        app.select(vec![id]);
        for (sx, sy) in [
            (0.0, 1.0),
            (-1.0, 1.0),
            (f64::NAN, 1.0),
            (2.0, f64::INFINITY),
        ] {
            assert!(percentage_scale_transform(&app, sx, sy, Point::ZERO).is_none());
        }
        assert!(percentage_scale_transform(&app, 2.0, 1.0, Point::new(f64::NAN, 0.0)).is_none());
        for transform in [
            Affine::new([1.0, 1.0, 1.0, 1.0, 0.0, 0.0]),
            Affine::new([f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0]),
            Affine::scale_non_uniform(f64::MAX, 1.0),
        ] {
            let id = app
                .new_shape_styled(kind.clone(), |s| s.transform = transform)
                .expect("rectangle");
            app.select(vec![id]);
            let before = app.engine.history_labels().0.len();
            assert!(percentage_scale_transform(&app, 2.0, 1.0, Point::ZERO).is_none());
            assert_eq!(app.engine.history_labels().0.len(), before);
        }
    }

    /// A bar button that cannot run now is drawn greyed but plain to see
    /// in every theme: on the Dark theme the Shape tool's node buttons,
    /// with no node chosen, were drawn in the panels' line colour, darker
    /// than the bar (#2065).
    #[test]
    fn greyed_bar_icons_stand_out_from_the_bar_in_every_theme() {
        fn luminance(c: egui::Color32) -> f32 {
            let f = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
        }
        fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        }
        let ctx = crate::theme::ui_context();
        for theme in crate::theme::Theme::ALL {
            crate::theme::set_theme(theme);
            let (off, on, bar) = (icon_color(false), icon_color(true), Tokens::panel());
            assert_eq!(off, Tokens::icon_off(), "{theme:?}");
            assert!(contrast(off, bar) >= 1.5, "{theme:?}: {off:?} on {bar:?}");
            // Still apart from the buttons that can run.
            assert_ne!(off, on, "{theme:?}");
            // The button paints its picture in that colour.
            let mut out = ctx.run_ui(Default::default(), |ui| {
                pic_button(ui, Pic::BreakCurve, "Break", false, false);
            });
            out.textures_delta.clear();
            fn collect(s: &epaint::Shape, out: &mut Vec<egui::Color32>) {
                match s {
                    epaint::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                    epaint::Shape::Path(p) => {
                        out.push(p.fill);
                        if let epaint::ColorMode::Solid(c) = p.stroke.color {
                            out.push(c);
                        }
                    }
                    epaint::Shape::LineSegment { stroke, .. } => out.push(stroke.color),
                    epaint::Shape::Circle(c) => out.extend([c.fill, c.stroke.color]),
                    epaint::Shape::Rect(r) => out.extend([r.fill, r.stroke.color]),
                    _ => {}
                }
            }
            let mut colours = Vec::new();
            for c in &out.shapes {
                collect(&c.shape, &mut colours);
            }
            assert!(colours.contains(&off), "{theme:?}: {colours:?}");
            assert!(
                !colours.contains(&Tokens::border()) || Tokens::border() == off,
                "{theme:?}"
            );
        }
        crate::theme::set_theme(crate::theme::Theme::Light);
    }

    /// The size and position fields show the decimals a value needs, at
    /// least one and up to the drawing precision, with no trailing zeros:
    /// 20.0 mm, 20.5 mm, 20.125 mm; a value typed with more decimals is
    /// kept as typed (#1761).
    #[test]
    fn distance_fields_show_only_the_decimals_needed() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        app.units = Units::Millimeters;
        app.settings.precision = 3;
        let run = |app: &App, mm: f64, events: Vec<egui::Event>| {
            let mut got = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| got = distance(ui, app, mm, 90.0, Some(1.0)),
            );
            out.textures_delta.clear();
            let texts: Vec<(String, egui::Rect)> = out
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    epaint::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.galley.rect.translate(t.pos.to_vec2()),
                    )),
                    _ => None,
                })
                .collect();
            (got, texts)
        };
        for (mm, shown) in [
            (20.0, "20.0 mm"),
            (20.5, "20.5 mm"),
            (20.125, "20.125 mm"),
            (0.0, "0.0 mm"),
            (-0.0001, "0.0 mm"),
            (-3.25, "-3.25 mm"),
            (20.12345, "20.123 mm"),
            (19.9999, "20.0 mm"),
        ] {
            let (_, texts) = run(&app, mm, Vec::new());
            assert!(texts.iter().any(|(t, _)| t == shown), "{mm}: {texts:?}");
        }
        // More precision in Options shows more decimals, still trimmed.
        app.settings.precision = 5;
        let (_, texts) = run(&app, 20.12345, Vec::new());
        assert!(texts.iter().any(|(t, _)| t == "20.12345 mm"), "{texts:?}");
        let (_, texts) = run(&app, 20.5, Vec::new());
        assert!(texts.iter().any(|(t, _)| t == "20.5 mm"), "{texts:?}");
        // No decimals asked for: none shown.
        app.settings.precision = 0;
        let (_, texts) = run(&app, 20.0, Vec::new());
        assert!(texts.iter().any(|(t, _)| t == "20 mm"), "{texts:?}");
        // Typed with more decimals than shown: kept as typed.
        app.settings.precision = 3;
        let (_, texts) = run(&app, 20.0, Vec::new());
        let at = texts
            .iter()
            .find(|(t, _)| t == "20.0 mm")
            .map(|(_, r)| r.center())
            .expect("the field");
        run(&app, 20.0, vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            run(
                &app,
                20.0,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        run(&app, 20.0, vec![egui::Event::Text("20.12345".into())]);
        let key = |k: egui::Key| egui::Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let (got, _) = run(&app, 20.0, vec![key(egui::Key::Enter)]);
        assert_eq!(got, Some(20.12345));
    }

    /// The rotation field's arrows turn the selection a degree at each
    /// click, also when the box was clicked into first (its value
    /// selected): only the first click used to turn it, the one that took
    /// the focus from the box. The wheel over the box turns it too.
    #[test]
    fn every_click_on_the_rotation_arrows_turns_the_selection() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: R::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![id]);
        let origin = egui::pos2(100.0, 100.0);
        let run = |app: &mut App, events: Vec<egui::Event>| -> egui::Rect {
            let mut rect = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600.0, 400.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::Area::new(egui::Id::new("rotation"))
                        .fixed_pos(origin)
                        .show(ui.ctx(), |ui| {
                            rect = rotation_field(app, ui, Point::new(35.0, 25.0)).rect;
                        });
                },
            );
            out.textures_delta.clear();
            rect
        };
        run(&mut app, Vec::new());
        let field = run(&mut app, Vec::new());
        let click = |app: &mut App, at: egui::Pos2| {
            run(app, vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                run(
                    app,
                    vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            run(app, Vec::new());
        };
        let up = egui::pos2(
            field.right() + crate::ui::field::SPIN_W / 2.0,
            field.top() + field.height() * 0.25,
        );
        // Into the box (its value selected), then the up arrow twice.
        click(&mut app, field.center());
        click(&mut app, up);
        click(&mut app, up);
        assert!(
            (selection_angle(&app) - 2.0).abs() < 1e-6,
            "{}",
            selection_angle(&app)
        );
        // Once more, the box no longer holding the focus.
        click(&mut app, up);
        assert!(
            (selection_angle(&app) - 3.0).abs() < 1e-6,
            "{}",
            selection_angle(&app)
        );
        // The wheel over the box: down a degree.
        run(&mut app, vec![egui::Event::PointerMoved(field.center())]);
        run(
            &mut app,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -1.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            (selection_angle(&app) - 2.0).abs() < 1e-6,
            "{}",
            selection_angle(&app)
        );
        // One undo step a click.
        app.undo();
        assert!((selection_angle(&app) - 3.0).abs() < 1e-6);
        // With the centre of rotation moved to a corner, the arrow turns
        // the object about that corner, which stays put (#2478).
        let corner = |app: &App| {
            app.doc().shape_on_page(id).expect("rect").transform * Point::new(10.0, 10.0)
        };
        let before = corner(&app);
        app.set_pivot(before);
        click(&mut app, up);
        assert!(
            (selection_angle(&app) - 4.0).abs() < 1e-6,
            "{}",
            selection_angle(&app)
        );
        let after = corner(&app);
        assert!((after - before).hypot() < 1e-6, "{before:?} -> {after:?}");
    }

    /// #5504: with several objects selected the angle box shows their
    /// angle when they all have the same one (it stayed at 0), and 0
    /// when their angles differ.
    #[test]
    fn several_objects_show_their_shared_angle() {
        let mut app = App::headless();
        let rect = |app: &mut App, x: f64| {
            app.new_shape(ShapeKind::Rect {
                rect: R::new(x, 10.0, x + 20.0, 30.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect")
        };
        let a = rect(&mut app, 10.0);
        let b = rect(&mut app, 50.0);
        app.select(vec![a, b]);
        assert_eq!(selection_angle(&app), 0.0);
        app.transform_selection(Affine::rotate(30f64.to_radians()));
        assert!((selection_angle(&app) - 30.0).abs() < 1e-6, "{}", selection_angle(&app));
        // One turned on its own: the angles differ.
        app.select(vec![b]);
        app.transform_selection(Affine::rotate(10f64.to_radians()));
        app.select(vec![a, b]);
        assert_eq!(selection_angle(&app), 0.0);
    }

    /// #1331: the sharpness box takes a negative value, which inverts the
    /// selected star, and shows it back as negative.
    #[test]
    fn the_sharpness_box_takes_a_negative_value() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let id = app
            .new_shape(ShapeKind::Polygon {
                rect: R::new(10.0, 10.0, 50.0, 50.0),
                points: 5,
                sharpness: 0.5,
                complex: None,
                twist: 0.0,
                bend: 0.0,
            })
            .expect("star");
        app.select(vec![id]);
        let key = |key: egui::Key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let sharpness = |app: &App| match &app.engine.document().find_shape(id).expect("star").kind
        {
            ShapeKind::Polygon { sharpness, .. } => *sharpness,
            k => panic!("{k:?}"),
        };
        let run = |app: &mut App, events: Vec<egui::Event>| -> String {
            let mut shown = String::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600.0, 200.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.horizontal(|ui| polygon_part(app, ui, false));
                },
            );
            for shape in out.shapes.iter() {
                if let egui::epaint::Shape::Text(t) = &shape.shape {
                    shown.push_str(t.galley.text());
                    shown.push('|');
                }
            }
            out.textures_delta.clear();
            shown
        };
        run(&mut app, Vec::new());
        // Tab to the points box, Tab to the sharpness box, type, Enter.
        run(&mut app, vec![key(egui::Key::Tab)]);
        run(&mut app, vec![key(egui::Key::Tab)]);
        run(&mut app, vec![egui::Event::Text("-40".into())]);
        run(&mut app, vec![key(egui::Key::Enter)]);
        run(&mut app, Vec::new());
        assert!((sharpness(&app) + 0.4).abs() < 1e-9, "{}", sharpness(&app));
        assert!((app.star_sharpness + 0.4).abs() < 1e-9);
        // The box shows it back.
        let shown = run(&mut app, Vec::new());
        assert!(shown.contains("-40"), "{shown}");
        // The outline is the inverted star: inner points past the centre.
        let inner = match &app.engine.document().find_shape(id).expect("star").kind {
            ShapeKind::Polygon { rect, .. } => {
                let path = app
                    .engine
                    .document()
                    .find_shape(id)
                    .expect("star")
                    .local_path();
                let c = rect.center();
                let second = path.elements()[1].end_point().expect("point");
                (second - c).y
            }
            k => panic!("{k:?}"),
        };
        // The first inner point (right of the top vertex, above the
        // centre on a plain star) lies below the centre.
        assert!(inner < 0.0, "{inner}");
        // 0 is no star: the box keeps the star's side.
        assert_eq!(sharpness_from_pct(0.0, -0.4), -0.01);
        assert_eq!(sharpness_from_pct(0.0, 0.4), 0.01);
        assert_eq!(sharpness_from_pct(-150.0, 0.4), -0.99);
        assert_eq!(sharpness_from_pct(f64::NAN, -0.4), -0.4);
    }

    #[test]
    fn shaping_and_grouping_show_for_several_objects_groups_and_parts() {
        use tracedraw_core::geometry::Shape as _;
        use tracedraw_core::{Shape, ShapeId};
        let rect = |id: u64, x: f64| {
            Shape::new(
                ShapeId(id),
                ShapeKind::Rect {
                    rect: R::new(x, 0.0, x + 10.0, 10.0),
                    radius: 0.0,
                    corners: None,
                },
            )
        };
        // One plain object: nothing to arrange.
        assert_eq!(arrange_offers(&[rect(1, 0.0)]), None);
        assert_eq!(arrange_offers(&[]), None);
        // Two objects: group, combine and the shaping buttons.
        assert_eq!(
            arrange_offers(&[rect(1, 0.0), rect(2, 20.0)]),
            Some((true, false, false))
        );
        // A group alone: ungroup.
        let group = Shape::new(
            ShapeId(3),
            ShapeKind::Group {
                children: vec![rect(4, 0.0), rect(5, 20.0)],
            },
        );
        assert_eq!(arrange_offers(&[group]), Some((false, true, false)));
        // A curve of two parts: break apart.
        let mut path = R::new(0.0, 0.0, 5.0, 5.0).to_path(0.1);
        path.extend(R::new(10.0, 0.0, 15.0, 5.0).to_path(0.1));
        let curve = Shape::new(ShapeId(6), ShapeKind::Path { path, closed: true });
        assert_eq!(arrange_offers(&[curve]), Some((false, false, true)));
    }

    #[test]
    fn the_object_origin_picks_corners_edges_and_centre() {
        let b = R::new(10.0, 20.0, 30.0, 60.0);
        assert_eq!(origin_point(b, (1, 1)), Point::new(20.0, 40.0));
        assert_eq!(origin_point(b, (0, 0)), Point::new(10.0, 60.0));
        assert_eq!(origin_point(b, (2, 2)), Point::new(30.0, 20.0));
        assert_eq!(origin_point(b, (1, 2)), Point::new(20.0, 20.0));
    }

    /// The page bar draws with its Fit page to drawing button on a page
    /// with objects and on an empty one (where the button is pale), and
    /// the icon is on the 16-grid like the others (#236).
    /// #3450: the page bar (nothing selected) has the drawing scale
    /// beside Units, as the scale is the whole drawing's; it was only on
    /// the Dimension tools' bar.
    #[test]
    fn the_page_bar_shows_the_drawing_scale() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let p = crate::drawing_scale::PRESETS
            .iter()
            .find(|p| p.label == "1:100")
            .copied()
            .expect("1:100");
        app.set_drawing_scale_preset(&p);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(3000.0, 60.0),
            )),
            ..Default::default()
        };
        let input_again = input.clone();
        let mut out = ctx.run_ui(input, |ui| {
            ui.horizontal(|ui| page_bar(&mut app, ui));
        });
        out.textures_delta.clear();
        let mut texts = Vec::new();
        fn walk(s: &egui::Shape, texts: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => texts.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, texts)),
                _ => {}
            }
        }
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        assert!(texts.iter().any(|t| t == "1:100"), "{texts:?}");
        // The page's size is the real one, as the objects' sizes are.
        crate::app::set_drawing_scale(app.doc().metadata.rulers.world_per_page());
        let mut out = ctx.run_ui(input_again, |ui| {
            ui.horizontal(|ui| page_bar(&mut app, ui));
        });
        crate::app::set_drawing_scale(1.0);
        out.textures_delta.clear();
        let mut scaled = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut scaled));
        let real = format!("{:.0}", app.units.from_mm(app.page_size().width * 100.0));
        assert!(
            scaled.iter().any(|t| t.replace([',', ' '], "").starts_with(&real)),
            "{real}: {scaled:?}"
        );
        assert!(texts.contains(&tr("dimension.drawing_scale")), "{texts:?}");
    }

    #[test]
    fn the_page_bar_draws_with_its_fit_page_button() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let run = |app: &mut App| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.horizontal(|ui| page_bar(app, ui));
            });
            out.textures_delta.clear();
            out.shapes.len()
        };
        let empty = run(&mut app);
        app.new_shape(ShapeKind::Rect {
            rect: R::new(10.0, 10.0, 60.0, 40.0),
            radius: 0.0,
            corners: None,
        })
        .expect("a layer");
        app.select(Vec::new());
        let full = run(&mut app);
        assert!(empty > 0 && full > 0);
        // The icon itself.
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), Sense::hover());
            draw_pic(ui.painter(), rect, Pic::FitPage, Tokens::text());
        });
        out.textures_delta.clear();
    }

    /// The page bar's list of sizes ends with Custom..., ticked when the
    /// page matches no preset; clicking it opens the Page Size dialog with
    /// the page's own width and height (#650).
    #[test]
    fn the_page_size_list_offers_a_custom_size() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let size = Size::new(123.0, 45.0);
        let custom = tr("toolbar.custom_page");
        let run = |app: &mut App, events: Vec<egui::Event>| -> Option<egui::Rect> {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| page_size_list(app, ui, "Custom", size),
            );
            out.textures_delta.clear();
            out.shapes.iter().find_map(|c| match &c.shape {
                epaint::Shape::Text(t) if t.galley.text() == custom => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                _ => None,
            })
        };
        let at = run(&mut app, Vec::new()).expect("a Custom entry").center();
        run(&mut app, vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            run(
                &mut app,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        match app.dialog {
            crate::ui::dialogs::Dialog::PageSize { width, height, .. } => {
                assert!((width - 123.0).abs() < 1e-9 && (height - 45.0).abs() < 1e-9);
            }
            _ => panic!("the Page Size dialog"),
        }
    }

    /// With Live preview on the open popup shows the page Autofit Page
    /// would make; off, the page stays as it is (#659).
    #[test]
    fn the_autofit_popup_previews_only_with_live_preview_on() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        app.new_shape(ShapeKind::Rect {
            rect: R::new(10.0, 10.0, 60.0, 40.0),
            radius: 0.0,
            corners: None,
        })
        .expect("a layer");
        let run = |app: &mut App| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.horizontal(|ui| page_bar(app, ui));
            });
            out.textures_delta.clear();
        };
        run(&mut app);
        assert!(app.autofit_preview.is_none(), "closed");
        egui::Popup::open_id(&ctx, autofit_popup_id());
        assert!(app.settings.fit_page_preview, "on at first");
        run(&mut app);
        assert!(app.autofit_preview.is_some());
        assert!(app
            .autofit_preview_rect(ctx.cumulative_frame_nr())
            .is_some());
        app.settings.fit_page_preview = false;
        run(&mut app);
        assert!(egui::Popup::is_id_open(&ctx, autofit_popup_id()));
        assert!(app.autofit_preview.is_none());
        assert!(app
            .autofit_preview_rect(ctx.cumulative_frame_nr())
            .is_none());
    }

    #[test]
    fn page_size_changes_one_page_or_all_in_one_step() {
        let mut app = App::headless();
        app.add_page();
        let depth = app.engine.history_labels().0.len();
        app.settings.page_size_all = true;
        resize_pages(&mut app, Size::new(100.0, 50.0));
        assert!(app
            .doc()
            .pages
            .iter()
            .all(|p| p.size == Size::new(100.0, 50.0)));
        assert_eq!(app.engine.history_labels().0.len(), depth + 1);
        app.settings.page_size_all = false;
        resize_pages(&mut app, Size::new(70.0, 70.0));
        let sizes: Vec<Size> = app.doc().pages.iter().map(|p| p.size).collect();
        assert_eq!(
            sizes
                .iter()
                .filter(|s| **s == Size::new(70.0, 70.0))
                .count(),
            1
        );
    }

    /// The wheel steps through the outline width list: no outline,
    /// hairline, then the widths of the unit, from wherever the width is
    /// (#663).
    #[test]
    fn the_wheel_steps_through_the_outline_widths() {
        let hair = tracedraw_core::Stroke::HAIRLINE;
        for u in OUTLINE_UNITS {
            let p = outline_width_presets(u);
            assert_eq!(outline_width_step(None, true, u), Some(Some(hair)));
            assert_eq!(outline_width_step(None, false, u), None);
            assert_eq!(outline_width_step(Some(hair), false, u), Some(None));
            // The first width above the hairline (in inches the first is
            // the hairline itself).
            let above = p.iter().copied().find(|w| *w > hair + 1e-9);
            assert_eq!(outline_width_step(Some(hair), true, u), above.map(Some));
            assert_eq!(outline_width_step(Some(p[2]), true, u), Some(Some(p[3])));
            assert_eq!(outline_width_step(Some(p[2]), false, u), Some(Some(p[1])));
            if p[0] > hair {
                assert_eq!(outline_width_step(Some(p[0]), false, u), Some(Some(hair)));
            }
            // Between two widths: the one above or below.
            let mid = (p[1] + p[2]) / 2.0;
            assert_eq!(outline_width_step(Some(mid), true, u), Some(Some(p[2])));
            assert_eq!(outline_width_step(Some(mid), false, u), Some(Some(p[1])));
            // Past the widest it goes on in steps of the last gap, and
            // back down the same way to the list (#3050).
            let last = *p.last().expect("widths");
            let gap = u.from_mm(last) - u.from_mm(p[p.len() - 2]);
            let up1 = outline_width_step(Some(last), true, u)
                .flatten()
                .expect("a step past the widest");
            assert!(
                (u.from_mm(up1) - (u.from_mm(last) + gap)).abs() < 1e-9,
                "{u:?}"
            );
            let up2 = outline_width_step(Some(up1), true, u)
                .flatten()
                .expect("on");
            assert!((u.from_mm(up2) - (u.from_mm(last) + 2.0 * gap)).abs() < 1e-9);
            assert_eq!(outline_width_step(Some(up1), false, u), Some(Some(last)));
            // Off the grid: the grid step above or below.
            let off = u.to_mm(u.from_mm(last) + 1.5 * gap);
            let a = outline_width_step(Some(off), true, u)
                .flatten()
                .expect("up");
            assert!((a - up2).abs() < 1e-9);
            let b = outline_width_step(Some(off), false, u)
                .flatten()
                .expect("down");
            assert!((b - up1).abs() < 1e-9);
            // At 1000 mm it stops.
            assert_eq!(outline_width_step(Some(1000.0), true, u), None);
        }
        // In points: 16, then 20 and 24 pt.
        let pt = Units::Points;
        let p20 = outline_width_step(Some(pt.to_mm(16.0)), true, pt).flatten();
        assert!((pt.from_mm(p20.expect("20 pt")) - 20.0).abs() < 1e-9);
    }

    /// Object > Thicker Outline and Thinner Outline step the selection's
    /// outline through the width list as the wheel does (#2905), keep its
    /// colour, give an object without an outline a hairline and stop at
    /// the hairline going down.
    #[test]
    fn outline_width_commands_step_the_selection() {
        let mut app = App::headless();
        app.set_outline_units(Units::Points);
        let id = app
            .new_shape(tracedraw_core::document::ShapeKind::Rect {
                rect: tracedraw_core::geometry::Rect::new(10.0, 10.0, 40.0, 30.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.run(tracedraw_core::Command::SetStroke {
            shapes: vec![id],
            stroke: None,
        });
        app.select(vec![id]);
        let width = |app: &App| {
            app.doc()
                .find_shape(id)
                .expect("rect")
                .stroke
                .as_ref()
                .map(|s| s.width)
        };
        app.step_outline_width(true);
        assert_eq!(width(&app), Some(tracedraw_core::Stroke::HAIRLINE));
        let red = tracedraw_core::Color::rgb8(200, 0, 0);
        let mut k = app.doc().find_shape(id).expect("rect").stroke.clone().expect("outline");
        k.color = red;
        app.run(tracedraw_core::Command::SetStroke {
            shapes: vec![id],
            stroke: Some(k),
        });
        let mut w = width(&app);
        for _ in 0..4 {
            app.step_outline_width(true);
            let next = outline_width_step(w, true, Units::Points).expect("a step");
            assert_eq!(width(&app), next);
            w = next;
        }
        assert_eq!(
            app.doc().find_shape(id).expect("rect").stroke.as_ref().map(|s| s.color),
            Some(red),
            "its colour kept"
        );
        for _ in 0..20 {
            app.step_outline_width(false);
        }
        assert_eq!(width(&app), Some(tracedraw_core::Stroke::HAIRLINE), "down to a hairline");
        // Nothing selected: nothing changes.
        app.select(Vec::new());
        app.step_outline_width(true);
        assert_eq!(width(&app), Some(tracedraw_core::Stroke::HAIRLINE));
    }

    /// The outline width box in a property bar longer than the window:
    /// notch after notch the width steps and the bar stays where it is,
    /// on the frames between the notches too, where the smoothed scroll
    /// of a notch slid the bar and took the box away from under the
    /// pointer (#783).
    #[test]
    fn the_wheel_over_the_outline_width_in_a_long_bar_keeps_the_bar_still() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: R::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![id]);
        let p = outline_width_presets(app.outline_units());
        app.apply_outline_width(p[6]);
        let width = |app: &App| {
            app.doc()
                .find_shape(id)
                .and_then(|s| s.stroke.as_ref().map(|s| s.width))
        };
        let clock = std::cell::Cell::new(0.0f64);
        let run = |app: &mut App, events: Vec<egui::Event>| -> egui::Rect {
            let mut box_id = egui::Id::NULL;
            clock.set(clock.get() + 1.0 / 60.0);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(500.0, 300.0),
                    )),
                    events,
                    time: Some(clock.get()),
                    ..Default::default()
                },
                |ui| {
                    crate::ui::field::hold_taken_wheel(ui.ctx());
                    crate::ui::overflow::row(ui, "property_test", |ui| {
                        ui.add_space(200.0);
                        box_id = ui.make_persistent_id("outline_width_box");
                        outline_part(app, ui);
                        ui.add_space(900.0);
                    });
                },
            );
            out.textures_delta.clear();
            ctx.read_response(box_id)
                .map(|r| r.rect)
                .unwrap_or(egui::Rect::NOTHING)
        };
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let start = run(&mut app, Vec::new());
        assert!(start.is_positive(), "{start:?}");
        run(&mut app, vec![egui::Event::PointerMoved(start.center())]);
        // Clicked into: on a bar the wheel steps only the box clicked
        // into (#3589).
        let click = |pressed| egui::Event::PointerButton {
            pos: start.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(&mut app, vec![click(true)]);
        run(&mut app, vec![click(false)]);
        for k in 1..=5 {
            run(
                &mut app,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    // Down: the bar slides forward with it.
                    delta: egui::vec2(0.0, -1.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            for f in 0..5 {
                let now = run(&mut app, Vec::new());
                assert!(
                    (now.left() - start.left()).abs() < 0.5,
                    "notch {k}, frame {f}: {now:?} from {start:?}"
                );
            }
            assert_eq!(width(&app), Some(p[6 - k]), "notch {k}");
        }
    }

    /// A drag right on the outline width box's arrow slides the width up
    /// through the list, a drag left back down, as on the number fields
    /// (#3862).
    #[test]
    fn a_drag_on_the_outline_width_arrow_slides_the_width() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: R::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![id]);
        let p = outline_width_presets(app.outline_units());
        app.apply_outline_width(p[4]);
        let width = |app: &App| {
            app.doc()
                .find_shape(id)
                .and_then(|s| s.stroke.as_ref().map(|s| s.width))
                .unwrap_or_default()
        };
        let clock = std::cell::Cell::new(0.0f64);
        let run = |app: &mut App, events: Vec<egui::Event>| -> egui::Rect {
            let mut box_id = egui::Id::NULL;
            clock.set(clock.get() + 1.0 / 60.0);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 300.0),
                    )),
                    events,
                    time: Some(clock.get()),
                    ..Default::default()
                },
                |ui| {
                    ui.horizontal(|ui| {
                        box_id = ui.make_persistent_id("outline_width_box");
                        outline_part(app, ui);
                    });
                },
            );
            out.textures_delta.clear();
            ctx.read_response(box_id)
                .map(|r| r.rect)
                .unwrap_or(egui::Rect::NOTHING)
        };
        for _ in 0..3 {
            run(&mut app, Vec::new());
        }
        let field = run(&mut app, Vec::new());
        assert!(field.is_positive(), "{field:?}");
        let at = egui::pos2(field.right() + 8.0, field.center().y);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let before = width(&app);
        run(&mut app, vec![egui::Event::PointerMoved(at)]);
        run(&mut app, vec![button(at, true)]);
        for k in 1..=6 {
            run(
                &mut app,
                vec![egui::Event::PointerMoved(at + egui::vec2(6.0 * k as f32, 0.0))],
            );
        }
        let end = at + egui::vec2(36.0, 0.0);
        run(&mut app, vec![button(end, false)]);
        let up = width(&app);
        assert!(up > before, "{before} -> {up}");
    }

    /// The outline width list keeps each width and its unit on one row,
    /// however narrow the list (#2651: with short words for None and
    /// Hairline, as in Chinese, "0.75 pt" broke in two).
    #[test]
    fn the_outline_width_list_keeps_a_width_on_one_row() {
        let ctx = crate::theme::ui_context();
        App::setup_context(&ctx);
        for u in OUTLINE_UNITS {
            let mut app = App::headless();
            app.settings.outline_units = u.id().to_string();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.allocate_ui(egui::vec2(20.0, 600.0), |ui| {
                    ui.set_max_width(20.0);
                    outline_width_rows(&app, ui, None, false);
                });
            });
            out.textures_delta.clear();
            let rows: Vec<(String, usize)> = out
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => {
                        Some((t.galley.text().to_string(), t.galley.rows.len()))
                    }
                    _ => None,
                })
                .collect();
            for w in outline_width_presets(u) {
                let label = outline_text(&app, Some(w));
                let row = rows.iter().find(|(t, _)| *t == label);
                assert_eq!(row.map(|r| r.1), Some(1), "{u:?} {label}: {rows:?}");
            }
        }
    }

    /// #6257: the rows of the outline width list stay where they are
    /// while the pointer moves down over them; the row under the pointer
    /// grew by its frame's outline and the rows beneath it jumped down and
    /// back, so the list's text flickered.
    #[test]
    fn the_outline_width_rows_stay_put_under_the_pointer() {
        let ctx = crate::theme::ui_context();
        App::setup_context(&ctx);
        let mut app = App::headless();
        let mut seen: std::collections::HashMap<String, Vec<egui::Pos2>> = Default::default();
        for frame in 0..40 {
            let mut events = vec![];
            if frame >= 3 {
                let y = 40.0 + (frame - 3) as f32 * 9.0;
                events.push(egui::Event::PointerMoved(egui::pos2(60.0, y)));
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 900.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                if frame == 1 {
                    let id = ui.make_persistent_id("outline_width_list");
                    egui::Popup::open_id(ui.ctx(), id);
                }
                outline_width_box(&mut app, ui, Some(0.2), false, false);
            });
            out.textures_delta.clear();
            if frame < 2 {
                continue;
            }
            for c in &out.shapes {
                if let egui::Shape::Text(t) = &c.shape {
                    seen.entry(t.galley.text().to_string()).or_default().push(t.pos);
                }
            }
        }
        let label = outline_text(&app, Some(outline_width_presets(app.outline_units())[6]));
        assert!(seen.contains_key(&label), "the list is open: {:?}", seen.keys());
        for (text, at) in &seen {
            assert!(
                at.iter().all(|p| (p.y - at[0].y).abs() < 0.5 && (p.x - at[0].x).abs() < 0.5),
                "{text} moved: {at:?}"
            );
        }
    }

    /// #6328: rows and buttons that show their frame only under the
    /// pointer (selectable rows of the drop-down lists, the tabs of the
    /// Print dialog, menu items) keep their size when the pointer passes
    /// over them, so the ones after them don't jump; they grew by the
    /// width of the frame's stroke on each side while hovered.
    #[test]
    fn rows_framed_only_under_the_pointer_keep_their_place() {
        let ctx = crate::theme::ui_context();
        App::setup_context(&ctx);
        let mut seen: std::collections::HashMap<String, Vec<egui::Pos2>> = Default::default();
        for frame in 0..40 {
            let mut events = vec![];
            if frame >= 2 {
                let y = 4.0 + (frame - 2) as f32 * 6.0;
                events.push(egui::Event::PointerMoved(egui::pos2(30.0, y)));
                events.push(egui::Event::PointerMoved(egui::pos2(230.0, y)));
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 400.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        for i in 0..8 {
                            ui.selectable_label(i == 3, format!("row {i}"));
                        }
                    });
                    ui.vertical(|ui| {
                        for i in 0..8 {
                            ui.add(egui::Button::new(format!("item {i}")).frame_when_inactive(false));
                        }
                    });
                    ui.horizontal(|ui| {
                        for i in 0..4 {
                            ui.add(egui::Button::selectable(i == 0, format!("tab {i}")));
                        }
                    });
                });
            });
            out.textures_delta.clear();
            for c in &out.shapes {
                if let egui::Shape::Text(t) = &c.shape {
                    seen.entry(t.galley.text().to_string()).or_default().push(t.pos);
                }
            }
        }
        assert!(seen.contains_key("row 7") && seen.contains_key("item 7"));
        for (text, at) in &seen {
            assert!(
                at.iter().all(|p| (p.y - at[0].y).abs() < 0.5 && (p.x - at[0].x).abs() < 0.5),
                "{text} moved: {at:?}"
            );
        }
    }

    /// #5434: a row of the outline width list is as wide as the list, so
    /// the pointer near the list's right edge is over a row and its
    /// highlight reaches that edge.
    #[test]
    fn outline_width_rows_reach_the_right_edge() {
        let ctx = crate::theme::ui_context();
        App::setup_context(&ctx);
        let app = App::headless();
        let mut hovered_right = 0.0f32;
        for frame in 0..3 {
            let events = if frame == 0 {
                vec![]
            } else {
                vec![egui::Event::PointerMoved(egui::pos2(150.0, 40.0))]
            };
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                ui.allocate_ui(egui::vec2(160.0, 600.0), |ui| {
                    ui.set_min_width(160.0);
                    ui.set_max_width(160.0);
                    outline_width_rows(&app, ui, Some(0.5), false);
                });
            });
            out.textures_delta.clear();
            hovered_right = out
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Rect(r) if r.fill.a() > 0 && r.rect.contains(egui::pos2(150.0, 40.0)) => {
                        Some(r.rect.right())
                    }
                    _ => None,
                })
                .fold(0.0, f32::max);
        }
        assert!(hovered_right >= 155.0, "highlight ends at {hovered_right}");
    }

    /// The wheel over the property bar's outline width box changes the
    /// selection's outline to the next width up or down, one undo step a
    /// notch; with nothing selected it does nothing (#663).
    #[test]
    fn the_wheel_over_the_outline_width_changes_it() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: R::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![id]);
        let p = outline_width_presets(app.outline_units());
        app.apply_outline_width(p[2]);
        let width = |app: &App| {
            app.doc()
                .find_shape(id)
                .and_then(|s| s.stroke.as_ref().map(|s| s.width))
        };
        assert_eq!(width(&app), Some(p[2]));
        let origin = egui::pos2(100.0, 100.0);
        let run = |app: &mut App, events: Vec<egui::Event>| -> egui::Rect {
            let mut box_id = egui::Id::NULL;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 400.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::Area::new(egui::Id::new("outline_bar"))
                        .fixed_pos(origin)
                        .show(ui.ctx(), |ui| {
                            ui.horizontal(|ui| {
                                box_id = ui.make_persistent_id("outline_width_box");
                                outline_part(app, ui);
                            });
                        });
                },
            );
            out.textures_delta.clear();
            ctx.read_response(box_id)
                .map(|r| r.rect)
                .unwrap_or(egui::Rect::NOTHING)
        };
        // The bar settles over the first frames.
        run(&mut app, Vec::new());
        run(&mut app, Vec::new());
        let field = run(&mut app, Vec::new());
        assert!(field.is_positive() && field.top() >= origin.y, "{field:?}");
        let wheel = |app: &mut App, dy: f32| {
            run(app, vec![egui::Event::PointerMoved(field.center())]);
            run(
                app,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, dy),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        };
        let depth = app.engine.history_labels().0.len();
        wheel(&mut app, 1.0);
        assert_eq!(width(&app), Some(p[3]));
        wheel(&mut app, -1.0);
        wheel(&mut app, -1.0);
        assert_eq!(width(&app), Some(p[1]));
        assert_eq!(app.engine.history_labels().0.len(), depth + 3);
        // Parts of a notch (a touchpad, a fine wheel) add up: a quarter
        // does nothing, four of them make one step.
        for _ in 0..3 {
            wheel(&mut app, 0.25);
            assert_eq!(width(&app), Some(p[1]));
        }
        wheel(&mut app, 0.25);
        assert_eq!(width(&app), Some(p[2]));
        // A notch of three lines (Firefox) or 100 points (Chrome) is one
        // step.
        wheel(&mut app, 3.0);
        assert_eq!(width(&app), Some(p[3]));
        run(&mut app, vec![egui::Event::PointerMoved(field.center())]);
        run(
            &mut app,
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 100.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(width(&app), Some(p[4]));
        assert_eq!(app.engine.history_labels().0.len(), depth + 6);
        // Turning back drops the part of a notch gathered so far.
        wheel(&mut app, 0.75);
        wheel(&mut app, -0.5);
        wheel(&mut app, 0.5);
        assert_eq!(width(&app), Some(p[4]));
        // Nothing selected: nothing changes, nothing is asked.
        app.select(Vec::new());
        wheel(&mut app, 1.0);
        assert_eq!(width(&app), Some(p[4]));
        assert_eq!(app.engine.history_labels().0.len(), depth + 6);
        assert!(matches!(app.dialog, crate::ui::dialogs::Dialog::None));
    }

    #[test]
    fn outline_widths_can_be_typed() {
        let mm = Units::Millimeters;
        assert_eq!(parse_outline_width("0.35", mm), Some(Some(0.35)));
        assert_eq!(parse_outline_width("0,8 mm", mm), Some(Some(0.8)));
        assert_eq!(parse_outline_width("1 in", mm), Some(Some(25.4)));
        assert_eq!(parse_outline_width("2", Units::Inches), Some(Some(50.8)));
        assert_eq!(parse_outline_width("None", mm), Some(None));
        assert_eq!(
            parse_outline_width("hairline", mm),
            Some(Some(tracedraw_core::Stroke::HAIRLINE))
        );
        assert_eq!(parse_outline_width("thick", mm), None);
        assert_eq!(parse_outline_width("-1", mm), None);
        // Points: the number is points, stored in millimetres.
        let pt = parse_outline_width("2", Units::Points)
            .flatten()
            .expect("width");
        assert!((pt - 2.0 * 25.4 / 72.0).abs() < 1e-12);
    }

    #[test]
    fn the_width_presets_follow_the_outline_unit() {
        let pts = outline_width_presets(Units::Points);
        // Round point values, given in millimetres.
        assert!(pts.iter().any(|w| (w - 25.4 / 72.0).abs() < 1e-12));
        for w in &pts {
            let v = Units::Points.from_mm(*w);
            assert!((v * 4.0 - (v * 4.0).round()).abs() < 1e-9, "{v}");
        }
        assert_eq!(outline_width_label(pts[2], Units::Points), "0.75 pt");
        assert_eq!(
            outline_width_presets(Units::Millimeters),
            OUTLINE_WIDTHS_MM.to_vec()
        );
        let inches = outline_width_presets(Units::Inches);
        assert!((inches[2] - 0.254).abs() < 1e-12);
        assert_ne!(pts, outline_width_presets(Units::Pixels));
        for u in OUTLINE_UNITS {
            assert!(outline_width_presets(u)
                .iter()
                .all(|w| *w > 0.0 && w.is_finite()));
        }
    }

    #[test]
    fn outline_widths_read_in_the_outline_unit() {
        let mut app = App::headless();
        app.units = Units::Millimeters;
        // Points by default, whatever the ruler unit.
        assert_eq!(app.outline_units(), Units::Points);
        assert_eq!(outline_text(&app, Some(25.4 / 72.0)), "1 pt");
        assert_eq!(outline_text(&app, Some(0.2)), "0.57 pt");
        app.set_outline_units(Units::Millimeters);
        assert_eq!(app.settings.outline_units, "mm");
        assert_eq!(outline_text(&app, Some(0.2)), "0.2 mm");
        app.set_outline_units(Units::Inches);
        assert_eq!(outline_text(&app, Some(2.54)), "0.1 \"");
        assert_eq!(outline_text(&app, None), tr("toolbar.none"));
        assert_eq!(
            outline_text(&app, Some(tracedraw_core::Stroke::HAIRLINE)),
            tr("toolbar.hairline")
        );
    }

    #[test]
    fn corner_edits_change_the_selection_in_one_step_or_the_defaults() {
        let mut app = App::headless();
        // Nothing selected: the defaults for new rectangles.
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_LEFT, 3.0));
        assert_eq!(app.rect_corners.radii, [3.0; 4]);
        edit_corners(&mut app, CornerEdit::Kind(CornerKind::Chamfer));
        assert_eq!(app.rect_corners.kind, CornerKind::Chamfer);
        app.rect_corners = Corners::default();
        let id = app
            .new_shape(ShapeKind::rect_with_corners(
                R::new(0.0, 0.0, 40.0, 20.0),
                Corners::default(),
            ))
            .expect("a rectangle");
        app.select(vec![id]);
        app.transform_selection(Affine::scale(2.0));
        let depth = app.engine.history_labels().0.len();
        // Together: every corner; the sizes are page millimetres.
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_RIGHT, 6.0));
        let s = app.selected_rc()[0].clone();
        assert_eq!(s.page_corners().unwrap().radii, [6.0; 4]);
        assert_eq!(app.engine.history_labels().0.len(), depth + 1);
        assert_eq!(app.engine.undo_label(), Some("Corner Radius"));
        // Unlocked: one corner.
        app.corners_together = false;
        edit_corners(&mut app, CornerEdit::Size(Corners::BOTTOM_LEFT, 1.0));
        let s = app.selected_rc()[0].clone();
        assert_eq!(s.page_corners().unwrap().radii, [6.0, 6.0, 1.0, 6.0]);
        // Turning relative scaling off keeps the sizes on the page.
        edit_corners(&mut app, CornerEdit::Scaling(false));
        let s = app.selected_rc()[0].clone();
        let c = s.page_corners().unwrap();
        assert!(c.fixed);
        assert_eq!(c.radii, [6.0, 6.0, 1.0, 6.0]);
        // ... and scaling the rectangle again leaves them alone.
        app.transform_selection(Affine::scale(0.5));
        let s = app.selected_rc()[0].clone();
        assert_eq!(s.page_corners().unwrap().radii, [6.0, 6.0, 1.0, 6.0]);
        assert_eq!(app.rect_corners, Corners::default());
        // Undo goes back one edit at a time.
        app.undo();
        app.undo();
        let s = app.selected_rc()[0].clone();
        assert!(!s.page_corners().unwrap().fixed);
    }

    /// A corner field takes more than half the shorter side when the
    /// neighbouring corners leave room, and shows the size drawn when what
    /// is typed is more than the rectangle holds (#1757).
    #[test]
    fn a_corner_field_takes_what_the_neighbours_leave() {
        let mut app = App::headless();
        app.corners_together = false;
        let id = app
            .new_shape(ShapeKind::rect_with_corners(
                R::new(0.0, 0.0, 100.0, 80.0),
                Corners::tool_default(),
            ))
            .expect("a rectangle");
        app.select(vec![id]);
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_LEFT, 10.0));
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_RIGHT, 80.0));
        let s = app.selected_rc()[0].clone();
        assert_eq!(s.page_corners().unwrap().radii, [10.0, 80.0, 0.0, 0.0]);
        assert_eq!(
            app.corners_as_seen(&s).unwrap().radii,
            [10.0, 80.0, 0.0, 0.0]
        );
        // A quarter circle of 80 about (20, 0), down the whole right side.
        use tracedraw_core::geometry::Shape as _;
        let path = s.page_path();
        assert!(!path.contains(Point::new(95.0, 75.0)));
        assert!(!path.contains(Point::new(99.5, 30.0)));
        assert!(path.contains(Point::new(90.0, 30.0)));
        assert!(path.contains(Point::new(99.5, 0.5)));
        // 90 on the 80 mm right side: kept, and every corner is drawn and
        // shown at 80 / 90 of its size.
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_RIGHT, 90.0));
        let s = app.selected_rc()[0].clone();
        assert_eq!(s.page_corners().unwrap().radii, [10.0, 90.0, 0.0, 0.0]);
        let seen = app.corners_as_seen(&s).unwrap().radii;
        assert!((seen[0] - 80.0 / 9.0).abs() < 1e-9 && (seen[1] - 80.0).abs() < 1e-9);
        // Back within the side, the other corner is as typed again.
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_RIGHT, 70.0));
        let s = app.selected_rc()[0].clone();
        assert_eq!(
            app.corners_as_seen(&s).unwrap().radii,
            [10.0, 70.0, 0.0, 0.0]
        );
    }

    /// The corner fields are the corners as they lie on the page: on a
    /// rectangle turned by 180 degrees or flipped, the top left field
    /// shows and edits the corner seen at the top left (#1670).
    #[test]
    fn corner_fields_edit_the_corner_seen_at_their_position() {
        use std::f64::consts::PI;
        use tracedraw_core::geometry::Shape as _;
        let mut app = App::headless();
        app.corners_together = false;
        let id = app
            .new_shape(ShapeKind::rect_with_corners(
                R::new(0.0, 0.0, 40.0, 20.0),
                Corners::tool_default(),
            ))
            .expect("a rectangle");
        app.select(vec![id]);
        // Turned by 180 degrees about the origin: the page top left (-40,
        // 0) is the rectangle's own bottom right.
        app.transform_selection(Affine::rotate(PI));
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_LEFT, 5.0));
        let s = app.selected_rc()[0].clone();
        assert_eq!(s.page_corners().unwrap().radii, [0.0, 0.0, 0.0, 5.0]);
        assert_eq!(app.corners_as_seen(&s).unwrap().radii, [5.0, 0.0, 0.0, 0.0]);
        let (_, mix) = app.selection_corner_mix().unwrap();
        assert_eq!(mix, [false; 6]);
        let path = s.page_path();
        let b = path.bounding_box();
        assert!((b.x0 + 40.0).abs() < 1e-9 && b.y1.abs() < 1e-9, "{b:?}");
        // The cut is at the top left of the page, the other corners whole.
        assert!(!path.contains(Point::new(-39.5, -0.5)));
        for p in [(-0.5, -0.5), (-39.5, -19.5), (-0.5, -19.5)] {
            assert!(path.contains(Point::new(p.0, p.1)), "{p:?}");
        }
        // Flipped across as well: top left on the page is now the
        // rectangle's own bottom left.
        app.transform_selection(Affine::scale_non_uniform(-1.0, 1.0));
        edit_corners(&mut app, CornerEdit::Size(Corners::TOP_LEFT, 3.0));
        let s = app.selected_rc()[0].clone();
        assert_eq!(s.page_corners().unwrap().radii, [0.0, 0.0, 3.0, 5.0]);
        assert_eq!(app.corners_as_seen(&s).unwrap().radii, [3.0, 5.0, 0.0, 0.0]);
        let path = s.page_path();
        let b = path.bounding_box();
        assert!(!path.contains(Point::new(b.x0 + 0.5, b.y1 - 0.5)));
        assert!(!path.contains(Point::new(b.x1 - 0.5, b.y1 - 0.5)));
        assert!(path.contains(Point::new(b.x0 + 0.5, b.y0 + 0.5)));
        // Two rectangles whose top left corners, as seen, are the same
        // size are not mixed, whatever their own order.
        let other = app
            .new_shape(ShapeKind::rect_with_corners(
                R::new(50.0, 0.0, 90.0, 20.0),
                Corners {
                    radii: [3.0, 5.0, 0.0, 0.0],
                    ..Corners::tool_default()
                },
            ))
            .expect("a rectangle");
        app.select(vec![id, other]);
        let (shown, mix) = app.selection_corner_mix().unwrap();
        assert_eq!(shown.radii, [3.0, 5.0, 0.0, 0.0]);
        assert_eq!(mix, [false; 6]);
        // The lock sets every corner, wherever it lies.
        app.corners_together = true;
        edit_corners(&mut app, CornerEdit::Size(Corners::BOTTOM_RIGHT, 2.0));
        for s in app.selected_rc().iter() {
            assert_eq!(s.page_corners().unwrap().radii, [2.0; 4]);
        }
    }

    #[test]
    fn the_star_tool_draws_complex_stars_that_fill_the_drag() {
        let mut app = App::headless();
        app.tool = crate::tools::Tool::Star;
        app.star_complex = true;
        app.create_box_shape(Point::new(10.0, 10.0), Point::new(50.0, 30.0));
        let s = app.selected_rc()[0].clone();
        assert!(matches!(
            s.kind,
            ShapeKind::Polygon {
                points: 9,
                complex: Some(2),
                ..
            }
        ));
        let b = s.bounds();
        assert!(
            (b.x0 - 10.0).abs() < 1e-9 && (b.x1 - 50.0).abs() < 1e-9,
            "{b:?}"
        );
        assert!(
            (b.y0 - 10.0).abs() < 1e-9 && (b.y1 - 30.0).abs() < 1e-9,
            "{b:?}"
        );
        // The preview while dragging is the same star.
        let p = app.creation_preview(Point::new(10.0, 10.0), Point::new(50.0, 30.0), false);
        assert_eq!(
            p.map(|p| p.elements().len()),
            Some(s.local_path().elements().len())
        );
        // Perfect stars stay perfect.
        app.star_complex = false;
        app.create_box_shape(Point::new(10.0, 10.0), Point::new(50.0, 30.0));
        let s = app.selected_rc()[0].clone();
        assert!(matches!(s.kind, ShapeKind::Polygon { complex: None, .. }));
    }

    #[test]
    fn a_corner_style_on_square_corners_gives_them_a_size() {
        let mut app = App::headless();
        app.rect_corners = Corners::uniform(0.0, CornerKind::Round);
        app.tool = crate::tools::Tool::Rectangle;
        app.create_box_shape(Point::new(10.0, 10.0), Point::new(50.0, 30.0));
        edit_corners(&mut app, CornerEdit::Kind(CornerKind::Chamfer));
        let s = app.selected_rc()[0].clone();
        let (_, c) = s.kind.rect_corners().unwrap();
        assert_eq!(c.kind, CornerKind::Chamfer);
        assert!(c.radii.iter().all(|r| (r - 2.0).abs() < 1e-9), "{c:?}");
        // Corners that already have a size keep it.
        edit_corners(&mut app, CornerEdit::Size(0, 3.0));
        edit_corners(&mut app, CornerEdit::Kind(CornerKind::Scallop));
        let s = app.selected_rc()[0].clone();
        let (_, c) = s.kind.rect_corners().unwrap();
        assert_eq!(c.kind, CornerKind::Scallop);
        assert!(c.radii.iter().all(|r| (r - 3.0).abs() < 1e-9), "{c:?}");
    }

    #[test]
    fn the_rectangle_tool_draws_with_the_default_corners() {
        let mut app = App::headless();
        app.rect_corners = Corners::uniform(2.0, CornerKind::Scallop);
        app.tool = crate::tools::Tool::Rectangle;
        app.create_box_shape(Point::new(10.0, 10.0), Point::new(50.0, 30.0));
        let s = app.selected_rc()[0].clone();
        let (_, c) = s.kind.rect_corners().unwrap();
        assert_eq!(c, Corners::uniform(2.0, CornerKind::Scallop));
    }
}
